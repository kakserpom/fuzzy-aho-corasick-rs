use crate::grapheme::EdgeSkip;
use crate::structs::{FxHashMap, LimitProfile, NodeLimits, PRUNE_MARGIN, PRUNE_SLACK, Similarity};
use crate::{
    Edge, FuzzyAhoCorasick, FuzzyLimits, FuzzyPenalties, FuzzyReplacer, MappingTransition, Node,
    Pattern, ProfileId,
};
use std::collections::VecDeque;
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
        node_count: usize,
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
        let has_pattern_limits = pattern_limits.iter().any(Option::is_some);
        let mut node_limits: Vec<NodeLimits> = Vec::new();
        if has_pattern_limits {
            node_limits = vec![NodeLimits::default(); node_count];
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
                Some(lim) => match lim.edits {
                    Some(e)
                        if lim.insertions.is_none()
                            && lim.deletions.is_none()
                            && lim.substitutions.is_none()
                            && lim.swaps.is_none() =>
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
    /// top-K candidates with lowest penalties. This trades some accuracy for
    /// significant speed improvements when using high edit limits.
    ///
    /// Recommended values:
    /// - `None` (default): unlimited, explores all states (most accurate)
    /// - `Some(100-500)`: good balance for most use cases
    /// - `Some(50-100)`: faster but may miss some fuzzy matches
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

    /// Enable an *automatic* beam that only engages on pathological inputs. The search runs the
    /// exact unlimited exploration until the number of states it has expanded (across all start
    /// positions) exceeds `budget`; from that point on it beams the frontier to `width` lowest-
    /// penalty candidates for the rest of the search.
    ///
    /// This bounds the worst case (very high edit limits combined with a low similarity threshold,
    /// where the state space explodes but yields few if any extra matches) while leaving ordinary
    /// searches — which never approach `budget` — exact and unaffected. An explicit
    /// [`beam_width`](Self::beam_width) always takes precedence over this.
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

    /// Prefix‑membership‑function – the deeper we are inside a pattern, the
    /// lower the weight (ensures that complete matches rank higher than
    /// partial prefix matches).
    fn pmf(weight: f32, word_len: usize, prefix_len: usize) -> f32 {
        weight * ((word_len - prefix_len + 1) as f32 / word_len as f32)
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

    /// Renumber the trie's nodes breadth first, each node's children consecutive in the order its
    /// edges are scanned. The search's edge loops visit every child of a state's node; numbered in
    /// insertion order, a pattern at a time, the children of a wide node were scattered over the
    /// whole automaton, and each one cost a cache miss on a large one. A parent still comes before
    /// its children.
    fn breadth_first(nodes: Vec<Node>, paths: &mut [Vec<u32>]) -> Vec<Node> {
        let mut order: Vec<u32> = Vec::with_capacity(nodes.len());
        order.push(0);
        let mut i = 0;
        while i < order.len() {
            order.extend(nodes[order[i] as usize].transitions.values().copied());
            i += 1;
        }
        debug_assert_eq!(
            order.len(),
            nodes.len(),
            "the trie is a tree before it is compacted"
        );
        let mut renumbered = vec![0u32; nodes.len()];
        for (new, &old) in order.iter().enumerate() {
            renumbered[old as usize] = new as u32;
        }
        let mut slots: Vec<Option<Node>> = nodes.into_iter().map(Some).collect();
        let mut nodes: Vec<Node> = order
            .iter()
            .map(|&old| {
                slots[old as usize]
                    .take()
                    .expect("each node is visited once")
            })
            .collect();
        for node in &mut nodes {
            for next in node.transitions.values_mut() {
                *next = renumbered[*next as usize];
            }
            #[cfg(debug_assertions)]
            {
                node.parent = renumbered[node.parent as usize];
            }
        }
        for path in paths {
            for node in path {
                *node = renumbered[*node as usize];
            }
        }
        nodes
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

        let mut nodes = vec![Node::new(
            #[cfg(debug_assertions)]
            0,
            #[cfg(debug_assertions)]
            None,
        )];

        // Each pattern's path through the trie (the nodes below the root), which the per-profile
        // edit budgets are folded along once the trie is complete.
        let mut paths: Vec<Vec<u32>> = Vec::with_capacity(patterns.len());

        for (i, pattern) in patterns.iter().enumerate() {
            let mut current: usize = 0;
            let word_iter: Vec<String> =
                UnicodeSegmentation::graphemes(pattern.pattern.as_str(), true)
                    .map(|g| folding.fold(g).into_owned())
                    .collect();

            let mut path = Vec::with_capacity(word_iter.len());
            for (j, grapheme) in word_iter.iter().enumerate() {
                let next = if let Some(next_index) = nodes[current].transitions.get(grapheme) {
                    next_index as usize
                } else {
                    let new_index = nodes.len();
                    nodes[current]
                        .transitions
                        .insert(grapheme.clone(), new_index as u32);
                    #[cfg_attr(not(debug_assertions), allow(unused_variables))]
                    let parent = current as u32;
                    nodes.push(Node::new(
                        #[cfg(debug_assertions)]
                        parent,
                        #[cfg(debug_assertions)]
                        Some(grapheme),
                    ));
                    new_index
                };

                path.push(next as u32);
                current = next;

                let updated_weight = Self::pmf(pattern.weight, word_iter.len(), j + 1);
                nodes[current].weight = nodes[current].weight.max(updated_weight);
            }

            nodes[current].output.push(i as u32);
            nodes[current].weight = nodes[current].weight.max(pattern.weight);
            paths.push(path);
        }

        let mut nodes = Self::breadth_first(nodes, &mut paths);

        // build failure links...
        // Whether any node ends with a pattern of its own after at least one failure step, i.e.
        // whether some pattern is a proper suffix of another. Tracked here because the walk below
        // already visits nodes in increasing depth, and a failure target is always shallower than
        // the node pointing at it -- so `inherits[fallback]` is settled by the time it is needed.
        let mut inherits = vec![false; nodes.len()];
        let mut has_suffix_patterns = false;

        let mut queue: VecDeque<u32> = VecDeque::new();
        let root_children: Vec<u32> = nodes[0].transitions.values().copied().collect();
        for child in root_children {
            nodes[child as usize].fail = 0;
            queue.push_back(child);
        }

        while let Some(current_u32) = queue.pop_front() {
            let current = current_u32 as usize;
            let transitions: Vec<(String, u32)> = nodes[current]
                .transitions
                .iter()
                .map(|(g, &n)| (g.clone(), n))
                .collect();

            for (g, next) in transitions {
                let mut fail = nodes[current].fail;
                while fail != 0 && !nodes[fail as usize].transitions.contains_key(&g) {
                    fail = nodes[fail as usize].fail;
                }

                let fallback = nodes[fail as usize].transitions.get(&g).unwrap_or(0);
                nodes[next as usize].fail = fallback;

                // NB: a node's `output` deliberately holds only the patterns that end *at* that
                // node — not the ones it inherits along this failure link. The fuzzy search reports
                // `output` at the span its walk consumed, which is only correct for a pattern whose
                // own graphemes end there; an inherited one is a suffix of what the walk consumed
                // and would be reported at the wrong span, with the walk's penalties rather than its
                // own alignment. (It is also never the only way to find that match: the search
                // restarts at every start position, so the pattern's own window finds it.)
                //
                // The exact single-pass scan still needs the inherited set, and gets it by walking
                // the failure chain from the reached state — the classic output-link traversal.
                // Doing it there instead of here also drops a build-time quadratic `contains` per
                // inherited entry.

                let inherits_here =
                    !nodes[fallback as usize].output.is_empty() || inherits[fallback as usize];
                inherits[next as usize] = inherits_here;
                has_suffix_patterns |= inherits_here;

                if nodes[next as usize].weight < nodes[fallback as usize].weight {
                    nodes[next as usize].weight = nodes[fallback as usize].weight;
                }

                queue.push_back(next);
            }
        }

        // propagate weights up the fail chain (Horák)
        for i in (1..nodes.len()).rev() {
            let f = nodes[i].fail as usize;
            if nodes[f].weight > nodes[i].weight {
                nodes[i].weight = nodes[f].weight;
            }
        }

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
        // limits, then each extra profile from its rule. Built before the trie is compacted below.
        let mut profiles = Vec::with_capacity(1 + self.profiles.len());
        profiles.push(Self::limit_profile(
            nodes.len(),
            &paths,
            patterns.iter().map(|p| p.limits.clone()).collect(),
            effective_limits,
        ));
        for rule in &self.profiles {
            profiles.push(Self::limit_profile(
                nodes.len(),
                &paths,
                patterns
                    .iter()
                    .map(|p| (rule.0)(p).map(FuzzyLimits::finalize))
                    .collect(),
                None,
            ));
        }
        drop(paths);

        // Materialise the flat edge list the search hot path iterates over, now that the trie
        // (including any minimisation) is final. Order follows `transitions`' iteration order —
        // deterministic given the fixed-seed hasher — which is exactly the order the search
        // previously iterated the map in, so tie-breaking among equal-similarity matches is
        // unchanged.
        for node in &mut nodes {
            node.edges = node
                .transitions
                .iter()
                .map(|(g, &next)| Edge::new(crate::structs::grapheme_char(g), next, g.len() == 1))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            // Precompute the ASCII edge-char bitmap the dead-end filter probes (see `Node::edge_bits`).
            // Only single-byte graphemes can have a first `char` < 128, so the bitmap answers every
            // ASCII probe exactly.
            let mut bits = 0u128;
            for edge in &node.edges {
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
            if node.edges.len() >= Node::DENSE_MIN_DEGREE
                && node.edges.iter().all(|e| e.is_single_byte())
            {
                let mut table = Box::new([0u32; 128]);
                for edge in &node.edges {
                    let idx = edge.first_char as usize;
                    debug_assert!(idx < 128, "single-byte edge has a non-ASCII first char");
                    table[idx] = edge.next();
                }
                node.dense = Some(table);
            }
        }

        // Per-node reachable bounds (longest pattern / heaviest weight reachable from each node).
        // Seed each node from the patterns that complete at it, then propagate descendants' values
        // up the transition edges to a fixpoint. The `max` update is monotone and bounded, so this
        // converges even if minimisation turned the trie into a DAG with shared subtrees.
        let mut reach_len: Vec<usize> = vec![0; nodes.len()];
        let mut reach_weight: Vec<f32> = vec![0.0; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            for &p in &node.output {
                reach_len[i] = reach_len[i].max(patterns[p as usize].grapheme_len);
                reach_weight[i] = reach_weight[i].max(patterns[p as usize].weight);
            }
        }
        // Iterate high index → low: in the freshly built trie a child always has a higher index
        // than its parent, so descendants are finalised before their parent and a single pass
        // suffices. The `changed` loop only does extra work if minimisation turned the trie into a
        // DAG; `max` is monotone and bounded, so it still converges.
        let mut changed = true;
        while changed {
            changed = false;
            for i in (0..nodes.len()).rev() {
                let (mut best_len, mut best_weight) = (reach_len[i], reach_weight[i]);
                for &child in nodes[i].transitions.values() {
                    best_len = best_len.max(reach_len[child as usize]);
                    best_weight = best_weight.max(reach_weight[child as usize]);
                }
                // `max` is monotone, so a change can only be an increase.
                if best_len > reach_len[i] || best_weight > reach_weight[i] {
                    reach_len[i] = best_len;
                    reach_weight[i] = best_weight;
                    changed = true;
                }
            }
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
        // Each node's depth: a parent has the lower index, so one pass in index order settles a
        // trie; the loop only repeats if minimisation merged nodes of different depths.
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..nodes.len() {
                let below = nodes[i].depth + 1;
                let children: Vec<u32> = nodes[i].transitions.values().copied().collect();
                for child in children {
                    let child = &mut nodes[child as usize];
                    if child.depth < below {
                        child.depth = below;
                        changed = true;
                    }
                }
            }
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
            for start in 0..nodes.len() {
                let mut mts: Vec<MappingTransition> = Vec::new();
                for (pat, hay, penalty) in &directed {
                    let mut cur: usize = start;
                    let mut ok = true;
                    for g in pat {
                        if let Some(nx) = nodes[cur].transitions.get(g) {
                            cur = nx as usize;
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
                            next: cur as u32,
                            penalty: *penalty,
                        });
                    }
                }
                if !mts.is_empty() {
                    mappings.insert(start as u32, mts.into_boxed_slice());
                }
            }
        }

        // Compact the finished trie. The build needs every edge in `transitions`, but the search
        // only consults the map for a multi-byte grapheme (`Node::find_transition`,
        // `Node::has_matching_edge_grapheme`): single-byte edges are answered from `edges` and
        // `edge_bits`. Keeping the single-byte entries cost a hash table plus a heap-allocated
        // `String` key per edge, which dominated the memory of a small automaton; an ASCII-only
        // node now carries an empty map, which allocates nothing. Spare `Vec` capacity left over
        // from the build is returned as well.
        for node in &mut nodes {
            node.transitions.retain(|grapheme| grapheme.len() > 1);
            node.output.shrink_to_fit();
        }
        nodes.shrink_to_fit();

        let mut patterns = patterns;
        patterns.shrink_to_fit();
        let edge_skip = EdgeSkip::new(nodes[0].edge_bits);
        // An edge's `char` is `MULTI_CHAR` for a grapheme of several, and for that `char` itself,
        // which an edge would then be taken for such a grapheme of the text: neither is allowed.
        let single_char_edges = nodes.iter().all(|node| {
            node.edges
                .iter()
                .all(|edge| edge.first_char != crate::structs::MULTI_CHAR)
        });
        FuzzyAhoCorasick {
            single_char_edges,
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
