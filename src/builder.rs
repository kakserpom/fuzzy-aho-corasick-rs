use crate::grapheme::EdgeSkip;
use crate::structs::{
    FxHashMap, LimitProfile, NodeLimits, PRUNE_MARGIN, PRUNE_SLACK, Similarity, Span,
};
use crate::{
    Edge, FuzzyAhoCorasick, FuzzyLimits, FuzzyPenalties, FuzzyReplacer, MappingTransition, Node,
    Pattern, ProfileId,
};
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

/// Builder for [`FuzzyAhoCorasick`].
///
/// ```rust
/// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, SearchOptions};
///
/// let engine = FuzzyAhoCorasickBuilder::new()
///     .case_insensitive(true)
///     .build(["hello", "world"]);
///
/// let result = engine.segment_text("justheLLowOrLd!", &SearchOptions::new().threshold(1.)).unwrap();
/// assert_eq!(result, "just heLLo wOrLd!");
/// ```
#[derive(Debug, Default)]
pub struct FuzzyAhoCorasickBuilder {
    similarity: Option<&'static Similarity>,
    limits: Option<FuzzyLimits>,
    penalties: FuzzyPenalties,
    case_insensitive: bool,
    fold_diacritics: bool,
    beam_width: Option<usize>,
    auto_beam: Option<(usize, usize)>,
    /// Multi-character mapping rules `(seq_a, seq_b, score)`, applied bidirectionally.
    mappings: Vec<(String, String, f32)>,
    min_symbol_similarity: f32,
    /// Extra edit-limit profiles, in [`ProfileId`] order starting at `1` (`0` is the default).
    profiles: Vec<ProfileLimits>,
}

/// A profile's rule: each pattern's limits under it. See [`FuzzyAhoCorasickBuilder::profile`].
type LimitsRule = Box<dyn Fn(&Pattern) -> Option<FuzzyLimits>>;

/// A profile's rule, wrapped so the builder can stay `Debug`.
struct ProfileLimits(LimitsRule);

impl std::fmt::Debug for ProfileLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProfileLimits(..)")
    }
}

impl FuzzyAhoCorasickBuilder {
    /// Start with sensible defaults (borrowed similarity map, 2 edits, etc.)
    #[must_use]
    pub fn new() -> Self {
        Self {
            similarity: None,
            limits: None,
            penalties: FuzzyPenalties::default(),
            case_insensitive: false,
            fold_diacritics: false,
            beam_width: None,
            auto_beam: None,
            mappings: Vec::new(),
            min_symbol_similarity: 0.0,
            profiles: Vec::new(),
        }
    }

    /// A builder with the settings of `engine` that every match depends on beside the patterns
    /// and their limits: for the automaton a [`SharedSearch`](crate::SharedSearch) searches in
    /// the place of several. No limits, profiles, mappings or beam.
    pub(crate) fn with_settings_of(engine: &FuzzyAhoCorasick) -> Self {
        Self {
            similarity: Some(engine.similarity),
            penalties: engine.penalties.clone(),
            case_insensitive: engine.case_insensitive,
            fold_diacritics: engine.fold_diacritics,
            min_symbol_similarity: engine.min_symbol_similarity,
            ..Self::new()
        }
    }

    /// Add an edit-limit profile: `limits` gives each pattern's limits under it (`None` = exact
    /// only). Returns the id to select it with [`SearchOptions::profile`](crate::SearchOptions::profile).
    ///
    /// The trie does not depend on edit limits, so one automaton serves every profile; each adds
    /// only its per-pattern limits and a few bytes of per-node budget. That replaces building one
    /// automaton per limit setting over the same patterns. A search under a profile returns exactly
    /// what an automaton built with those per-pattern limits would.
    ///
    /// A profile is independent of the builder's [`fuzzy`](Self::fuzzy) limits and of
    /// [`Pattern::fuzzy`]: those make up [`ProfileId::DEFAULT`], and `limits` alone decides here.
    ///
    /// ```
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};
    /// let mut builder = FuzzyAhoCorasickBuilder::new().case_insensitive(true);
    /// // Longer patterns tolerate more edits.
    /// let loose = builder.profile(|p| Some(FuzzyLimits::new().edits(if p.grapheme_len >= 6 { 2 } else { 1 })));
    /// let engine = builder.build(["ivanov", "petrov"]);
    ///
    /// let exact = engine.search("ivonav", &SearchOptions::new()).unwrap();
    /// assert!(exact.is_empty());
    /// let fuzzy = engine.search("ivonav", &SearchOptions::new().profile(loose)).unwrap();
    /// assert_eq!(fuzzy.iter().next().unwrap().pattern.as_str(), "ivanov");
    /// ```
    ///
    /// # Panics
    /// If more than `u16::MAX` profiles are added.
    pub fn profile(
        &mut self,
        limits: impl Fn(&Pattern) -> Option<FuzzyLimits> + 'static,
    ) -> ProfileId {
        self.profiles.push(ProfileLimits(Box::new(limits)));
        ProfileId(u16::try_from(self.profiles.len()).expect("at most u16::MAX profiles"))
    }

    /// The search-time limit data of one profile, given each pattern's limits under it, the
    /// engine-wide fallback, and each pattern's trie path (the nodes below the root it walks).
    fn limit_profile(
        nodes: &[Node],
        paths: &[Vec<u32>],
        pattern_limits: Box<[Option<FuzzyLimits>]>,
        limits: Option<FuzzyLimits>,
    ) -> LimitProfile {
        // Per-node edit budgets, needed only when some pattern carries its own limits: the search
        // gates a walk on the union of the budgets of every pattern that could still be completed
        // from the node it is sitting at. See `NodeLimits` for why a single pattern's limits are not
        // enough. Every pattern that passes through a node can be completed from it, so the node's
        // gate covers all of them, not just the one ending there; the root is on every path. A
        // pattern without limits of its own falls back to the engine-wide ones, and with none of
        // those either it is exact and contributes a zero budget.
        let mut has_pattern_limits = pattern_limits.iter().any(Option::is_some);
        let (mut pattern_limits, mut limits) = (pattern_limits, limits);
        // Limits that every pattern has alike are the engine's, whichever way they were given:
        // a search is then gated on them at every node, with no bounds to look up for each,
        // and where they come to a total alone it takes the path made for one. (Alike in what
        // they allow: the bounds they come to tell that, and two that are written differently
        // can come to the same.)
        if has_pattern_limits {
            let under = |own: &Option<FuzzyLimits>| {
                own.as_ref()
                    .or(limits.as_ref())
                    .map(FuzzyLimits::effective_bounds)
            };
            let first = under(&pattern_limits[0]);
            if first.is_some() && pattern_limits.iter().all(|own| under(own) == first) {
                limits = pattern_limits[0].take().or(limits);
                pattern_limits.fill(None);
                has_pattern_limits = false;
            }
        }
        let mut node_limits: Vec<NodeLimits> = Vec::new();
        if has_pattern_limits {
            node_limits = vec![NodeLimits::default(); nodes.len()];
            let global = limits.as_ref().map(FuzzyLimits::effective_bounds);
            for (path, own) in paths.iter().zip(&pattern_limits) {
                let Some(bounds) = own.as_ref().map(FuzzyLimits::effective_bounds).or(global)
                else {
                    continue;
                };
                node_limits[0].union_with(bounds);
                for &node in path {
                    node_limits[node as usize].union_with(bounds);
                }
            }
        }

        // The nodes no deeper than the edits their patterns allow in all: see the field. Counted
        // for an automaton of the size that is told by them, and not for the automaton of a
        // few hundred nodes that is built for one search and never asked.
        let within_limit = if nodes.len() >= crate::search::REACH_OWN_LIMITS_NODES {
            node_limits
                .iter()
                .zip(nodes)
                .filter(|&(bounds, node)| node.depth as usize <= bounds.in_all())
                .count() as u32
        } else {
            0
        };

        // Fast-path edit ceiling: when the global limits only constrain total `edits` (all
        // per-type fields `None`) and no pattern has its own limits, the hot loop can check
        // `edits <= max_edits_fast` without loading the limits or branching on five
        // `Option<u8>` fields. `255` disables the fast path (complex limits or per-pattern
        // limits); `0` means exact-only (no limits set at all).
        let max_edits_fast = if has_pattern_limits {
            255
        } else {
            match &limits {
                None => 0, // exact match only
                // A total alone -- or with caps that are no less, which then cap nothing.
                Some(lim) => match lim.edits {
                    Some(e)
                        if [lim.insertions, lim.deletions, lim.substitutions, lim.swaps]
                            .iter()
                            .all(|cap| cap.is_none_or(|cap| cap >= e)) =>
                    {
                        e
                    }
                    _ => 255,
                },
            }
        };

        LimitProfile {
            limits,
            pattern_limits,
            has_pattern_limits,
            node_limits: node_limits.into_boxed_slice(),
            max_edits_fast,
            within_limit,
            shared_keys: std::sync::OnceLock::new(),
            reach_nodes: std::sync::OnceLock::new(),
        }
    }

    /// Provide custom similarity data.
    #[must_use]
    pub fn similarity(mut self, similarity: &'static Similarity) -> Self {
        self.similarity = Some(similarity);
        self
    }

    /// Maximum edit operations (ins/del/sub) allowed while searching.
    #[must_use]
    pub fn fuzzy(mut self, limits: FuzzyLimits) -> Self {
        self.limits = Some(limits.finalize());
        self
    }

    /// Set custom penalty weights (see `FuzzyPenalties`)
    #[must_use]
    pub fn penalties(mut self, penalties: FuzzyPenalties) -> Self {
        self.penalties = penalties;
        self
    }

    /// Enable Unicode‑aware *case‑insensitive* matching.
    #[must_use]
    pub fn case_insensitive(mut self, value: bool) -> Self {
        self.case_insensitive = value;
        self
    }

    /// Match a letter and its accented variants as the same letter: `e`, `é`, `ë` and `e` with a
    /// combining accent all match each other exactly — at no penalty and without spending an
    /// edit, like upper and lower case under [`case_insensitive`](Self::case_insensitive).
    ///
    /// Patterns and haystacks are folded alike: a Latin, Greek or Cyrillic letter is decomposed
    /// and its combining marks dropped, whether it came precomposed (`é`) or not (`e` + U+0301).
    /// Spans are still reported on the haystack as given.
    ///
    /// What this does not fold: a letter with no canonical decomposition (`ø`, `ł`, `ß`, `æ`) —
    /// give those a [`mapping`](Self::mapping) or a similarity; and other scripts, where a
    /// combining mark is part of how a syllable is written rather than an accent on a letter.
    /// It does fold letters that an alphabet counts as separate but Unicode composes from a base
    /// and a mark: `ñ` matches `n`, `ё` matches `е` and `й` matches `и`.
    ///
    /// ```
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, SearchOptions};
    /// let engine = FuzzyAhoCorasickBuilder::new()
    ///     .fold_diacritics(true)
    ///     .build(["José", "Zoë"]);
    /// // No edits are allowed, yet every spelling of the accent matches.
    /// let found = engine
    ///     .search("Jose, Jose\u{301} and Zoe", &SearchOptions::new())
    ///     .unwrap();
    /// let texts: Vec<&str> = found.iter().map(|m| m.text).collect();
    /// assert_eq!(texts.len(), 3);
    /// assert!(found.iter().all(|m| m.edits == 0 && m.similarity == 1.0));
    /// ```
    ///
    /// Requires the `diacritics` feature, which brings in the Unicode normalization tables.
    #[cfg(feature = "diacritics")]
    #[cfg_attr(docsrs, doc(cfg(feature = "diacritics")))]
    #[must_use]
    pub fn fold_diacritics(mut self, value: bool) -> Self {
        self.fold_diacritics = value;
        self
    }

    /// Set beam width for search. Limits the number of active states to the
    /// top-K candidates with lowest penalties. This bounds the time and memory of a search
    /// whose state space explodes -- high edit limits with a low threshold -- at the cost of
    /// some accuracy, and of the exact search's own pruning: under a beam the completion bound
    /// is not used, so a search that needed no cap takes longer with one. Where the cap is for
    /// the rare input, use [`auto_beam`](Self::auto_beam).
    ///
    /// Recommended values:
    /// - `None` (default): unlimited, explores all states (most accurate)
    /// - `Some(100-500)`: good balance for most use cases
    /// - `Some(50-100)`: a tighter bound, but may miss some fuzzy matches
    ///
    /// With a beam, which states survive depends on every pattern of the automaton, so a
    /// pattern's matches are no longer independent of its neighbours: results cannot be shared
    /// between automata as [`FuzzyMatches::from_matches`](crate::FuzzyMatches::from_matches)
    /// describes. The same goes for [`auto_beam`](Self::auto_beam) once its budget is spent.
    #[must_use]
    pub fn beam_width(mut self, width: usize) -> Self {
        self.beam_width = Some(width);
        self
    }

    /// Enable an *automatic* beam that only engages on pathological inputs. The search is the
    /// exact one -- the very search an automaton with no beam makes, with all of its pruning
    /// and at its speed -- until the number of states it has expanded (across all start
    /// positions) exceeds `budget`; the start positions left are then searched with the
    /// frontier cut to the `width` lowest-penalty candidates.
    ///
    /// This bounds the worst case (very high edit limits combined with a low similarity threshold,
    /// where the state space explodes but yields few if any extra matches) while leaving ordinary
    /// searches — which never approach `budget` — exact and unaffected. An explicit
    /// [`beam_width`](Self::beam_width) always takes precedence over this.
    ///
    /// The budget is of the states the exact search expands, after its pruning. Up to 0.8.6
    /// it was of the states of a search made without the completion bound, several times as
    /// many: a budget is now spent later than it was, or not at all.
    #[must_use]
    pub fn auto_beam(mut self, budget: usize, width: usize) -> Self {
        self.auto_beam = Some((budget, width));
        self
    }

    /// Register a multi-character equivalence between two grapheme sequences (e.g. `"æ"` ↔ `"ae"`,
    /// `"ß"` ↔ `"ss"`, `"ks"` ↔ `"x"`). During search either side may stand in for the other; the
    /// substitution is exact (score `1.0`, no penalty) but still counts as one substitution against
    /// the edit limits, exactly like a single-character similarity substitution.
    ///
    /// Mappings are applied bidirectionally. Use [`mapping_scored`](Self::mapping_scored) for a
    /// near-equivalence that should carry a penalty.
    #[must_use]
    pub fn mapping(self, a: impl Into<String>, b: impl Into<String>) -> Self {
        self.mapping_scored(a, b, 1.0)
    }

    /// Like [`mapping`](Self::mapping) but with a similarity `score` in `0.0..=1.0`. The applied
    /// penalty is `substitution * (1 - score)`, so `1.0` is a free exact equivalence and lower
    /// scores make the mapping progressively more expensive.
    #[must_use]
    pub fn mapping_scored(
        mut self,
        a: impl Into<String>,
        b: impl Into<String>,
        score: f32,
    ) -> Self {
        self.mappings.push((a.into(), b.into(), score));
        self
    }

    /// Require every character-level substitution to have at least this similarity (`0.0..=1.0`;
    /// default `0.0`, i.e. no floor). A substitution whose similarity falls below the floor is
    /// rejected outright — a "weakest link" bound (see the Horák et al. paper) that prevents a
    /// single wildly-dissimilar character from being masked by an otherwise-good long match. Exact
    /// matches and explicit [`mapping`](Self::mapping)s (which carry their own scores) are unaffected.
    #[must_use]
    pub fn min_symbol_similarity(mut self, min: f32) -> Self {
        self.min_symbol_similarity = min;
        self
    }

    /// Build a [`FuzzyReplacer`] from `(pattern, replacement)` pairs: each pattern is matched
    /// fuzzily (with this builder's configuration) and substituted with its paired replacement.
    /// A turnkey alternative to [`build`](Self::build) + [`FuzzyAhoCorasick::replace`].
    #[must_use]
    pub fn build_replacer<T, R>(self, pairs: impl IntoIterator<Item = (T, R)>) -> FuzzyReplacer
    where
        T: Into<Pattern>,
        R: Into<String>,
    {
        let (patterns, replacements): (Vec<_>, Vec<_>) =
            pairs.into_iter().map(|(p, r)| (p.into(), r.into())).unzip();

        FuzzyReplacer {
            engine: self.build(patterns),
            replacements,
        }
    }

    /// Builds an immutable [`FuzzyAhoCorasick`] engine from pattern list.
    ///
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, SearchOptions};
    ///
    /// let engine = FuzzyAhoCorasickBuilder::new()
    ///     .case_insensitive(true)
    ///     .build([("Γειά", 1.0), ("σου", 1.0)]);
    ///
    /// assert!(!engine.search("γειά ΣΟΥ!", &SearchOptions::new().threshold(0.8).sorted()).unwrap().is_empty());
    /// ```
    pub fn build<T>(self, inputs: impl IntoIterator<Item = T>) -> FuzzyAhoCorasick
    where
        T: Into<Pattern>,
    {
        let patterns: Vec<Pattern> = inputs.into_iter().map(Into::into).collect();
        let similarity: &'static Similarity = self.similarity.unwrap_or(&DEFAULT_SIMILARITY);
        let folding = crate::grapheme::Folding {
            case: self.case_insensitive,
            diacritics: self.fold_diacritics,
        };

        // The trie, as it is first built: node `0` is the root, the others numbered in the order
        // they are made, a pattern at a time. Each is known by its parent and the grapheme of the
        // edge into it, interned, and a node's child on a grapheme is looked up in one map for all
        // of them -- a map per node, keyed by an owned `String` per edge, was most of what a build
        // cost.
        let mut graphemes: Vec<String> = Vec::new();
        let mut interned: FxHashMap<String, u32> = FxHashMap::default();
        // A pattern adds at most a node per byte, so a small automaton never outgrows this. A
        // large one shares most of its prefixes, and has the map grow rather than take a byte's
        // worth for each of them up front.
        let mut child_of: FxHashMap<u64, u32> = FxHashMap::default();
        child_of.reserve(
            patterns
                .iter()
                .map(|p| p.pattern.len())
                .sum::<usize>()
                .min(1 << 12),
        );
        // The node in the low half: `FxHasher` is one multiply, so the low bits of a hash -- the
        // ones a `HashMap` picks the bucket by -- are made of the key's low bits alone, and with
        // the grapheme there a trie's nodes were crowded into as many chains as it has letters.
        // That was two thirds of building 20,000 surnames.
        let key = |node: u32, grapheme: u32| u64::from(grapheme) << 32 | u64::from(node);
        let mut parent: Vec<u32> = vec![0];
        let mut edge_grapheme: Vec<u32> = vec![0];
        // Each pattern's path through the trie (the nodes below the root), which the per-profile
        // edit budgets are folded along once the trie is complete, and the node it ends at.
        let mut paths: Vec<Vec<u32>> = Vec::with_capacity(patterns.len());
        let mut split: Vec<&str> = Vec::new();
        // The graphemes met, as the patterns spell them, so that one is folded -- which may
        // allocate -- the first time only: by its byte if it is one, in a map if not.
        let mut met_byte = [u32::MAX; 128];
        let mut met: FxHashMap<&str, u32> = FxHashMap::default();
        for pattern in &patterns {
            let text = pattern.pattern.as_str();
            split.clear();
            if text.is_ascii() && !text.contains('\r') {
                // Each byte is a grapheme: only `\r\n` is a cluster within ASCII.
                split.extend((0..text.len()).map(|at| &text[at..=at]));
            } else {
                split.extend(UnicodeSegmentation::graphemes(text, true));
            }
            let mut path = Vec::with_capacity(split.len());
            let mut current = 0u32;
            for &grapheme in &split {
                let known = match *grapheme.as_bytes() {
                    [byte] => met_byte[byte as usize],
                    _ => met.get(grapheme).copied().unwrap_or(u32::MAX),
                };
                let g = if known == u32::MAX {
                    let folded = folding.fold(grapheme);
                    let g = if let Some(&g) = interned.get(folded.as_ref()) {
                        g
                    } else {
                        let g = graphemes.len() as u32;
                        graphemes.push(folded.clone().into_owned());
                        interned.insert(folded.into_owned(), g);
                        g
                    };
                    match *grapheme.as_bytes() {
                        [byte] => met_byte[byte as usize] = g,
                        _ => {
                            met.insert(grapheme, g);
                        }
                    }
                    g
                } else {
                    known
                };
                current = *child_of.entry(key(current, g)).or_insert_with(|| {
                    parent.push(current);
                    edge_grapheme.push(g);
                    (parent.len() - 1) as u32
                });
                path.push(current);
            }
            paths.push(path);
        }
        let node_count = parent.len();

        // A node's edges, in the order the search scans them: the order the per-node map they
        // were once kept in iterated them, which decides which of several equally good alignments
        // a search reports. That order is a hash map's, given only its keys and the order they
        // were inserted in -- the node's children in the order they were made -- so a map is
        // filled the same way to tell it, for the nodes with more than one child.
        let mut first_child: Vec<u32> = vec![0; node_count + 1];
        for &p in &parent[1..] {
            first_child[p as usize + 1] += 1;
        }
        for i in 0..node_count {
            first_child[i + 1] += first_child[i];
        }
        let mut children: Vec<u32> = vec![0; node_count - 1];
        let mut filled: Vec<u32> = first_child[..node_count].to_vec();
        for (child, &p) in parent.iter().enumerate().skip(1) {
            children[filled[p as usize] as usize] = child as u32;
            filled[p as usize] += 1;
        }
        drop(filled);
        for node in 0..node_count {
            let range = first_child[node] as usize..first_child[node + 1] as usize;
            if range.len() > 1 {
                let mut order: FxHashMap<&str, u32> = FxHashMap::default();
                for &child in &children[range.clone()] {
                    order.insert(&graphemes[edge_grapheme[child as usize] as usize], child);
                }
                for (slot, (_, &child)) in children[range].iter_mut().zip(order.iter()) {
                    *slot = child;
                }
            }
        }

        // Renumber the nodes breadth first, each node's children consecutive in that order. The
        // search's edge loops visit every child of a state's node, and numbered a pattern at a
        // time the children of a wide node were scattered over the whole automaton. A parent
        // still comes before its children, and `FillPlan` relies on the children of consecutive
        // nodes being consecutive.
        let mut order: Vec<u32> = Vec::with_capacity(node_count);
        order.push(0);
        let mut i = 0;
        while i < order.len() {
            let node = order[i] as usize;
            order.extend_from_slice(
                &children[first_child[node] as usize..first_child[node + 1] as usize],
            );
            i += 1;
        }
        drop(children);
        let mut renumbered = vec![0u32; node_count];
        for (new, &old) in order.iter().enumerate() {
            renumbered[old as usize] = new as u32;
        }
        for path in &mut paths {
            for node in path {
                *node = renumbered[*node as usize];
            }
        }
        // In the new numbering the children of node `i` are `child_start[i]..child_start[i + 1]`.
        let mut child_start: Vec<u32> = Vec::with_capacity(node_count + 1);
        let mut next_child = 1u32;
        for &old in &order {
            child_start.push(next_child);
            next_child += first_child[old as usize + 1] - first_child[old as usize];
        }
        child_start.push(next_child);
        drop(first_child);
        let edge_grapheme: Vec<u32> = order
            .iter()
            .map(|&old| edge_grapheme[old as usize])
            .collect();
        #[cfg(debug_assertions)]
        let parent: Vec<u32> = order
            .iter()
            .map(|&old| renumbered[parent[old as usize] as usize])
            .collect();
        #[cfg(not(debug_assertions))]
        drop(parent);
        drop(child_of);
        drop(order);
        drop(renumbered);
        let children_of = |node: usize| child_start[node] as usize..child_start[node + 1] as usize;
        // A node's child on a grapheme, now that a node's children are consecutive: found among
        // them, or for the root, which can have dozens, in a table by grapheme. (`0` is no child:
        // the root is no node's child.)
        let mut root_child = vec![0u32; graphemes.len()];
        for child in children_of(0) {
            root_child[edge_grapheme[child] as usize] = child as u32;
        }
        let find_child = |node: u32, grapheme: u32| -> Option<u32> {
            if node == 0 {
                Some(root_child[grapheme as usize]).filter(|&child| child != 0)
            } else {
                children_of(node as usize)
                    .find(|&child| edge_grapheme[child] == grapheme)
                    .map(|child| child as u32)
            }
        };

        #[cfg(debug_assertions)]
        let mut nodes: Vec<Node> = (0..node_count)
            .map(|i| {
                Node::new(
                    parent[i],
                    (i > 0).then(|| graphemes[edge_grapheme[i] as usize].as_str()),
                )
            })
            .collect();
        #[cfg(not(debug_assertions))]
        let mut nodes: Vec<Node> = (0..node_count).map(|_| Node::new()).collect();
        // The patterns that end at each node, in one array, a node's in the order they were
        // given: counted, then put where the counts say.
        let ends_at = |path: &Vec<u32>| path.last().map_or(0, |&n| n as usize);
        let mut output_from = vec![0u32; node_count + 1];
        for path in &paths {
            output_from[ends_at(path) + 1] += 1;
        }
        for i in 0..node_count {
            output_from[i + 1] += output_from[i];
        }
        let mut outputs = vec![0u32; paths.len()];
        for (i, path) in paths.iter().enumerate() {
            let slot = &mut output_from[ends_at(path)];
            outputs[*slot as usize] = i as u32;
            *slot += 1;
        }
        let outputs: Box<[u32]> = outputs.into_boxed_slice();
        // Each count has by now been moved on to where the node's patterns end.
        let mut at = 0usize;
        for (node, &end) in nodes.iter_mut().zip(&output_from) {
            node.output = Span::new(at, end as usize - at, &outputs);
            at = end as usize;
        }
        drop(output_from);

        // The engine-wide limits are exactly what the caller set. Nothing is derived from the
        // patterns here: the reason this once was, to stop a walk being blocked at a node no pattern
        // ends, is now handled properly by the per-node union above, which covers every pattern a
        // walk at that node could still complete.
        //
        // Deriving a set was actively wrong, because it became the authoritative fallback for a
        // pattern carrying no limits of its own. The derived set is not `finalize`d, so its unset
        // fields read as *unconstrained* rather than `0` -- mixing a limited pattern with a plain
        // one made the plain one match with unbounded edits. `FuzzyLimits::default` is documented as
        // "no fuzziness", so a pattern that sets no limits has to stay exact.
        let effective_limits = self.limits;

        // The limit data of every profile: the default one from the builder's and the patterns' own
        // limits, then each extra profile from its rule.
        // (Each node's depth first: a profile counts the nodes within its limits by it.)
        for i in 0..node_count {
            let below = nodes[i].depth + 1;
            for child in children_of(i) {
                nodes[child].depth = below;
            }
        }
        let mut profiles = Vec::with_capacity(1 + self.profiles.len());
        profiles.push(Self::limit_profile(
            &nodes,
            &paths,
            patterns.iter().map(|p| p.limits.clone()).collect(),
            effective_limits,
        ));
        for rule in &self.profiles {
            profiles.push(Self::limit_profile(
                &nodes,
                &paths,
                patterns
                    .iter()
                    .map(|p| (rule.0)(p).map(FuzzyLimits::finalize))
                    .collect(),
                None,
            ));
        }
        drop(paths);

        // The failure links, and whether any node ends with a pattern of its own after at least
        // one failure step, i.e. whether some pattern is a proper suffix of another. The walk
        // below visits nodes in increasing depth (their numbering), and a failure target is
        // always shallower than the node pointing at it -- so `inherits[fallback]` is settled
        // by the time it is needed.
        //
        // Only the exact scan reads them (`search_exact`), and a search takes it under a profile
        // that allows no edit at all: an automaton with no such profile is never searched that
        // way, and is spared the pass -- a sixth of what building a few hundred patterns costs.
        let mut has_suffix_patterns = false;
        if profiles.iter().any(|profile| profile.max_edits_fast == 0) {
            let mut inherits = vec![false; node_count];
            for current in 1..node_count {
                for next in children_of(current) {
                    let g = edge_grapheme[next];
                    let mut fail = nodes[current].fail;
                    let fallback = loop {
                        if let Some(child) = find_child(fail, g) {
                            break child;
                        }
                        if fail == 0 {
                            break 0;
                        }
                        fail = nodes[fail as usize].fail;
                    };
                    nodes[next].fail = fallback;

                    // NB: a node's `output` deliberately holds only the patterns that end *at*
                    // that node — not the ones it inherits along this failure link. The fuzzy
                    // search reports `output` at the span its walk consumed, which is only
                    // correct for a pattern whose own graphemes end there; an inherited one is a
                    // suffix of what the walk consumed and would be reported at the wrong span,
                    // with the walk's penalties rather than its own alignment. (It is also never
                    // the only way to find that match: the search restarts at every start
                    // position, so the pattern's own window finds it.)
                    //
                    // The exact single-pass scan still needs the inherited set, and gets it by
                    // walking the failure chain from the reached state — the classic output-link
                    // traversal.
                    let inherits_here =
                        !nodes[fallback as usize].output.is_empty() || inherits[fallback as usize];
                    inherits[next] = inherits_here;
                    has_suffix_patterns |= inherits_here;
                }
            }
        }

        // The flat edge list the search hot path iterates over, and the map of the edges an edge's
        // `char` does not tell apart: a grapheme of several `char`s, the `char` that stands for
        // one, and the empty grapheme (a lone mark folded away), whose `char` is `\0`'s. Any other
        // grapheme is looked up by its `char` among the edges (`Node::find_transition`).
        //
        // The edges are in one array, the edge into node `n` at `n - 1`: a node's children are
        // consecutive, so its edges are a stretch of it.
        let edges: Box<[Edge]> = (1..node_count)
            .map(|child| {
                let g = graphemes[edge_grapheme[child] as usize].as_str();
                Edge::new(crate::structs::grapheme_char(g), child as u32, g.len() == 1)
            })
            .collect();
        for (i, node) in nodes.iter_mut().enumerate() {
            let children = children_of(i);
            node.edges = Span::new(children.start - 1, children.len(), &edges);
            let node_edges = node.edges.of(&edges);
            for child in children_of(i) {
                let g = &graphemes[edge_grapheme[child] as usize];
                if crate::structs::told_by_char(g).is_none() {
                    node.transitions.insert(g.clone(), child as u32);
                }
            }
            // Precompute the ASCII edge-char bitmap the dead-end filter probes (see `Node::edge_bits`).
            // Only single-byte graphemes can have a first `char` < 128, so the bitmap answers every
            // ASCII probe exactly.
            let mut bits = 0u128;
            for edge in node_edges {
                if edge.is_single_byte() {
                    let idx = edge.first_char as u32;
                    if idx < 128 {
                        bits |= 1u128 << idx;
                    }
                }
            }
            node.edge_bits = bits;

            // Give wide, all-ASCII nodes a direct-index table so the exact-transition lookup is a
            // single load instead of a scan (see `Node::dense`). Only worth it above
            // `DENSE_MIN_DEGREE`: the table is 512 bytes and a short scan is cheaper than the
            // indirection. Restricted to nodes whose every edge is a single ASCII byte, because the
            // table is indexed by byte and cannot represent a multi-grapheme edge — those nodes
            // keep the scan.
            if node_edges.len() >= Node::DENSE_MIN_DEGREE
                && node_edges.iter().all(|e| e.is_single_byte())
            {
                let mut table = Box::new([0u32; 128]);
                for edge in node_edges {
                    let idx = edge.first_char as usize;
                    debug_assert!(idx < 128, "single-byte edge has a non-ASCII first char");
                    table[idx] = edge.next();
                }
                node.dense = Some(table);
            }
        }

        // Per-node reachable bounds (longest pattern / heaviest weight reachable from each node),
        // and each node's depth. A child comes after its parent, so one pass from the last node
        // settles the bounds and one from the first the depths.
        let mut reach_len: Vec<usize> = vec![0; node_count];
        let mut reach_weight: Vec<f32> = vec![0.0; node_count];
        for i in (0..node_count).rev() {
            let (mut best_len, mut best_weight) = (0usize, 0.0f32);
            for &p in nodes[i].output.of(&outputs) {
                best_len = best_len.max(patterns[p as usize].grapheme_len);
                best_weight = best_weight.max(patterns[p as usize].weight);
            }
            for child in children_of(i) {
                best_len = best_len.max(reach_len[child]);
                best_weight = best_weight.max(reach_weight[child]);
            }
            reach_len[i] = best_len;
            reach_weight[i] = best_weight;
        }
        for (i, node) in nodes.iter_mut().enumerate() {
            // Both coefficients carry a margin for rounding, so the ceiling they give is never
            // below the penalties of a match its pattern's own similarity test accepts. That test
            // (`(len - pen) / len * weight >= threshold`) and this ceiling are the same inequality
            // computed two ways; without the margin a match exactly at the threshold was pruned
            // or not according to which patterns the node reaches — pruned alone, found among
            // longer ones.
            let len = reach_len[i] as f32;
            node.prune_len = len * PRUNE_MARGIN + PRUNE_SLACK;
            node.prune_len_over_weight = len / reach_weight[i] * PRUNE_MARGIN;
        }

        // Precompute multi-character mapping transitions, keyed by the node they apply from. Each
        // configured rule becomes two directed rules (bidirectional); for every node we walk the
        // rule's pattern-side grapheme sequence through the trie and, when it forms a valid path,
        // record a transition that consumes the haystack-side sequence and jumps to the node the walk
        // reached. Both sides are grapheme-split and case-folded exactly like patterns, so they line
        // up with the trie edges and the (also folded) haystack graphemes at search time. Only nodes
        // with at least one applicable mapping get an entry.
        let mut mappings: FxHashMap<u32, Box<[MappingTransition]>> = FxHashMap::default();
        if !self.mappings.is_empty() {
            let fold = |s: &str| -> Vec<String> {
                UnicodeSegmentation::graphemes(s, true)
                    .map(|g| folding.fold(g).into_owned())
                    .collect()
            };
            let mut directed: Vec<(Vec<String>, Vec<String>, f32)> = Vec::new();
            for (a, b, score) in &self.mappings {
                let (ga, gb) = (fold(a), fold(b));
                if ga.is_empty() || gb.is_empty() || ga == gb {
                    continue;
                }
                let penalty = self.penalties.substitution * (1.0 - score);
                directed.push((ga.clone(), gb.clone(), penalty));
                directed.push((gb, ga, penalty));
            }
            for start in 0..node_count {
                let mut mts: Vec<MappingTransition> = Vec::new();
                for (pat, hay, penalty) in &directed {
                    let mut cur = start as u32;
                    let mut ok = true;
                    for g in pat {
                        if let Some(nx) = interned.get(g.as_str()).and_then(|&g| find_child(cur, g))
                        {
                            cur = nx;
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        mts.push(MappingTransition {
                            haystack: hay
                                .iter()
                                .map(|g| g.as_str().into())
                                .collect::<Vec<Box<str>>>()
                                .into_boxed_slice(),
                            next: cur,
                            penalty: *penalty,
                        });
                    }
                }
                if !mts.is_empty() {
                    mappings.insert(start as u32, mts.into_boxed_slice());
                }
            }
        }

        let mut patterns = patterns;
        patterns.shrink_to_fit();
        let edge_skip = EdgeSkip::new(nodes[0].edge_bits);
        // Every edge told by its `char` alone (`told_by_char`). An edge's `char` is `MULTI_CHAR`
        // for a grapheme of several, and for that `char` itself, which would be taken for such a
        // grapheme of the text; and `\0` for the empty grapheme, which would be taken for a `\0`.
        let single_char_edges = edges.iter().all(|edge| {
            edge.first_char != crate::structs::MULTI_CHAR
                && (edge.first_char != '\0' || edge.is_single_byte())
        });
        FuzzyAhoCorasick {
            edges,
            outputs,
            single_char_edges,
            fill_plan: std::sync::OnceLock::new(),
            nodes,
            patterns,
            similarity,
            penalties: self.penalties,
            case_insensitive: self.case_insensitive,
            fold_diacritics: self.fold_diacritics,
            profiles: profiles.into_boxed_slice(),
            edge_skip,
            has_suffix_patterns,
            mappings,
            beam_width: self.beam_width,
            auto_beam: self.auto_beam,
            min_symbol_similarity: self.min_symbol_similarity,
        }
    }
}

/* -------------------------------------------------------------------------
 *  Default similarity
 * ---------------------------------------------------------------------- */

/// Singleton that stores the lazily‑initialised vowel/consonant similarity data.
static DEFAULT_SIMILARITY: LazyLock<Similarity> = LazyLock::new(|| {
    let mut map = FxHashMap::default();
    let vowels = ['a', 'e', 'i', 'o', 'u'];
    let consonants = (b'a'..=b'z')
        .map(|b| b as char)
        .filter(|c| !vowels.contains(c))
        .collect::<Vec<_>>();

    // Vowel ↔ vowel similarities.
    for &a in &vowels {
        for &b in &vowels {
            if a != b {
                map.insert((a, b), 0.6);
            }
        }
    }
    // Consonant ↔ consonant similarities.
    for &a in &consonants {
        for &b in &consonants {
            if a != b {
                map.insert((a, b), 0.4);
            }
        }
    }
    // Common OCR/typo confusions
    map.insert(('o', '0'), 0.6);
    map.insert(('0', 'o'), 0.6);
    map.insert(('l', '1'), 0.7);
    map.insert(('1', 'l'), 0.7);
    map.insert(('i', '1'), 0.6);
    map.insert(('1', 'i'), 0.6);
    map.insert(('s', '5'), 0.5);
    map.insert(('5', 's'), 0.5);
    Similarity::from_map(map)
});
