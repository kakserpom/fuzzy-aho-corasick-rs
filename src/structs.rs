use crate::grapheme::EdgeSkip;
use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};
use unicode_segmentation::UnicodeSegmentation;

/// Combined similarity data: hashmap for non-ASCII and precomputed ASCII table for O(1) lookup.
#[derive(Clone)]
pub struct Similarity {
    /// Similarity map for non-ASCII fallback
    map: FxHashMap<(char, char), f32>,
    /// Precomputed ASCII similarity table indexed by [char1][char2] for chars < 128
    ascii_table: Box<[[f32; 128]; 128]>,
}

impl fmt::Debug for Similarity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Similarity").finish_non_exhaustive()
    }
}

impl Similarity {
    /// Build similarity data from `(char, char) -> score` pairs (e.g. a `HashMap` or an array of
    /// tuples). Each pair maps an ordered character substitution to its similarity in `0.0..=1.0`;
    /// unlisted substitutions score `0.0`, and exact matches always score `1.0`.
    // The `try_into` below is infallible — the vec is built with exactly 128 rows — so the `expect`
    // can never fire; hence no `# Panics` section is warranted.
    #[allow(clippy::missing_panics_doc)]
    #[must_use]
    pub fn from_map(pairs: impl IntoIterator<Item = ((char, char), f32)>) -> Self {
        let map: FxHashMap<(char, char), f32> = pairs.into_iter().collect();

        // Build directly on the heap as a boxed slice (avoids a 64 KiB stack temporary), then narrow
        // to a fixed-size `[[f32; 128]; 128]` so the row count lives in the type and `get` can index
        // safely without bounds checks.
        let mut ascii_table = vec![[0.0f32; 128]; 128].into_boxed_slice();

        // Set diagonal to 1.0 (exact matches)
        for (i, row) in ascii_table.iter_mut().enumerate() {
            row[i] = 1.0;
        }

        // Fill from the similarity map
        for (&(a, b), &sim) in &map {
            if (a as u32) < 128 && (b as u32) < 128 {
                ascii_table[a as usize][b as usize] = sim;
            }
        }

        // The map only answers pairs the table cannot, so it keeps only those: left empty, as it
        // is for the default table, a pair outside ASCII is answered without hashing.
        let mut map = map;
        map.retain(|&(a, b), _| (a as u32) >= 128 || (b as u32) >= 128);
        map.shrink_to_fit();
        Self {
            map,
            ascii_table: ascii_table.try_into().expect("built with 128 rows"),
        }
    }

    /// Largest off-diagonal (non-identical-pair) similarity in the table, i.e. the highest score any
    /// substitution between two *different* symbols can earn. Used by the bit-parallel pre-filter to
    /// bound the cheapest possible substitution penalty; returns `0.0` when the table has no fuzzy
    /// pairs (every substitution then costs the full penalty).
    #[must_use]
    pub fn max_off_diagonal(&self) -> f32 {
        let mut max = 0.0f32;
        for (i, row) in self.ascii_table.iter().enumerate() {
            for (j, &sim) in row.iter().enumerate() {
                if i != j {
                    max = max.max(sim);
                }
            }
        }
        for (&(a, b), &sim) in &self.map {
            if a != b {
                max = max.max(sim);
            }
        }
        max
    }

    /// The similarities of an ASCII `a` to each ASCII `char`, by its code: what [`get`](Self::get)
    /// returns for them. `None` for any other `a`.
    #[inline]
    pub(crate) fn of_ascii(&self, a: char) -> Option<&[f32; 128]> {
        self.ascii_table.get(a as usize)
    }

    /// Get similarity between two characters.
    /// Uses fast ASCII lookup when possible, falls back to hashmap for non-ASCII.
    #[inline]
    #[must_use]
    pub fn get(&self, a: char, b: char) -> f32 {
        let a_idx = a as u32;
        let b_idx = b as u32;
        if a_idx < 128 && b_idx < 128 {
            // Both indices are provably < 128 here, and `ascii_table` is a fixed `[[f32; 128]; 128]`,
            // so the optimizer elides these bounds checks — safe indexing.
            self.ascii_table[a_idx as usize][b_idx as usize]
        } else if self.map.is_empty() {
            0.0
        } else {
            *self.map.get(&(a, b)).unwrap_or(&0.0)
        }
    }
}

/// A fast hasher for string keys - uses `FxHash` algorithm
#[derive(Default)]
pub(crate) struct FxHasher {
    hash: u64,
}

/// Multiplicative constant of the `FxHash` algorithm.
const K: u64 = 0x517c_c1b7_2722_0a95;

impl FxHasher {
    #[inline]
    fn add(&mut self, i: u64) {
        self.hash = (self.hash.rotate_left(5) ^ i).wrapping_mul(K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        // Mix a whole word at a time instead of one byte per multiply. The dedup and `best` maps
        // are keyed by integer tuples, so their `write_*` hooks below are what run hottest; this
        // path only matters for the string-keyed transition map.
        while bytes.len() >= 8 {
            let (chunk, rest) = bytes.split_at(8);
            self.add(u64::from_le_bytes(chunk.try_into().unwrap()));
            bytes = rest;
        }
        if bytes.len() >= 4 {
            let (chunk, rest) = bytes.split_at(4);
            self.add(u64::from(u32::from_le_bytes(chunk.try_into().unwrap())));
            bytes = rest;
        }
        for &byte in bytes {
            self.add(u64::from(byte));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
}

pub(crate) type FxHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// Edit count type - u8 is sufficient for practical edit distances (max 255)
pub type NumEdits = u8;

/// Internal search state. The grapheme positions are `u32` (haystacks far below 4 GiB) to keep the
/// struct — copied on every enqueue — compact and cache-dense.
#[derive(Clone)]
pub(crate) struct State {
    pub(crate) node: u32,
    pub(crate) j: u32,
    /// End of the matched span. The *start* is not carried: it is always the current window's start
    /// position, so it is the same for every state in a window and is held in the search loop
    /// instead. Shrinking `State` matters because the BFS writes and reads one of these per
    /// transition.
    pub(crate) matched_end: u32,
    pub(crate) penalties: f32,
    pub(crate) edits: NumEdits,
    /// Packed edit counts: byte 0 = insertions, byte 1 = deletions,
    /// byte 2 = substitutions, byte 3 = swaps. Storing this directly avoids
    /// repacking at every dedup-key construction on the hot path.
    pub(crate) packed_counts: u32,
    #[cfg(debug_assertions)]
    pub(crate) notes: Vec<String>,
}

/// Stands for a grapheme of several `char`s wherever a grapheme is represented by one `char` (an
/// edge's [`Edge::first_char`], the search's text array). Such a grapheme is not its first `char`
/// — `e` with a combining accent is not `e` — so it gets a `char` no single-`char` grapheme can
/// be: this one is a noncharacter. Nothing may conclude from two of these being equal that the
/// graphemes are; see [`grapheme_char`].
pub(crate) const MULTI_CHAR: char = char::MAX;

/// The `char` a grapheme is represented by: itself if it is a single one, else [`MULTI_CHAR`].
#[inline]
pub(crate) fn grapheme_char(grapheme: &str) -> char {
    let mut chars = grapheme.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) => only,
        (None, _) => '\0',
        _ => MULTI_CHAR,
    }
}

/// The `char` a grapheme is told apart from every other by, among the edges: itself if it is a
/// single one other than [`MULTI_CHAR`]. `None` for a grapheme of several `char`s, for
/// [`MULTI_CHAR`] itself and for the empty grapheme, which a node keeps in its
/// [`Node::transitions`] instead.
#[inline]
pub(crate) fn told_by_char(grapheme: &str) -> Option<char> {
    let mut chars = grapheme.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) if only != MULTI_CHAR => Some(only),
        _ => None,
    }
}

/// A single outgoing edge, materialised once after the trie is built. Duplicates the information
/// in [`Node::transitions`] but in a flat, `Copy`, iteration-friendly layout: the substitution and
/// deletion scans walk every edge of a node on the hot path, and this avoids re-decoding the
/// grapheme's first `char` and chasing hash buckets on each visit.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Edge {
    /// The edge's grapheme as a `char` ([`grapheme_char`]: [`MULTI_CHAR`] if it has several),
    /// precomputed for the similarity lookup.
    pub(crate) first_char: char,
    /// Target node index in the low 31 bits, with bit 31 set iff the edge's grapheme is a single
    /// ASCII byte (the former `grapheme_len == 1` fast-path marker: `first_char` then fully
    /// identifies the edge, so the exact-transition scan can short-circuit instead of hashing the
    /// `transitions` map). Packing the marker into the spare bit keeps `Edge` at 8 bytes — a `char`
    /// forces 4-byte alignment, so a separate `u8` cost 4 bytes of padding. Node indices fit in 31
    /// bits (2^31 nodes). Never read this directly; use [`Edge::next`] / [`Edge::is_single_byte`].
    packed_next: u32,
}

impl Edge {
    const SINGLE_BYTE: u32 = 1 << 31;
    const NEXT_MASK: u32 = !Self::SINGLE_BYTE;

    #[inline]
    pub(crate) fn new(first_char: char, next: u32, single_byte: bool) -> Self {
        debug_assert!(
            next <= Self::NEXT_MASK,
            "node index {next} exceeds the 31-bit edge target range"
        );
        Self {
            first_char,
            packed_next: if single_byte {
                next | Self::SINGLE_BYTE
            } else {
                next
            },
        }
    }

    /// Target node index.
    #[inline]
    pub(crate) fn next(self) -> u32 {
        self.packed_next & Self::NEXT_MASK
    }

    /// Whether the edge's grapheme is a single ASCII byte (the former `grapheme_len == 1`).
    #[inline]
    pub(crate) fn is_single_byte(self) -> bool {
        self.packed_next & Self::SINGLE_BYTE != 0
    }
}

/// A precomputed multi-character mapping transition available from a node. It consumes a fixed
/// sequence of haystack graphemes and jumps to the node reached by walking the mapping's pattern-side
/// sequence through the trie, counting as one substitution (see [`FuzzyAhoCorasickBuilder::mapping`]).
#[derive(Clone, Debug)]
pub(crate) struct MappingTransition {
    /// Haystack graphemes that must appear (in order) starting at the current position.
    pub(crate) haystack: Box<[Box<str>]>,
    /// Node reached after walking the mapping's pattern-side sequence from this node.
    pub(crate) next: u32,
    /// Penalty added when the mapping is applied: `substitution * (1 - score)`.
    pub(crate) penalty: f32,
}

/// A single node inside the internal Aho–Corasick automaton.
///
/// Field order is deliberate: the hot-path fields (`edges`, `output`, prune
/// coefficients) are placed first so they share a single L1 cache line.
/// A node's outgoing edges keyed by grapheme (see [`Node::transitions`]): a hash map behind one
/// pointer, absent while empty. Only the edges an edge's `char` does not tell apart are kept here
/// ([`told_by_char`]), so almost every node has none, and an inline map would cost each of them
/// 32 bytes.
#[derive(Debug, Default, Clone)]
pub(crate) struct Transitions(Option<Box<FxHashMap<String, u32>>>);

impl Transitions {
    #[inline]
    pub(crate) fn get(&self, grapheme: &str) -> Option<u32> {
        self.0.as_ref()?.get(grapheme).copied()
    }

    #[inline]
    pub(crate) fn contains_key(&self, grapheme: &str) -> bool {
        self.0
            .as_ref()
            .is_some_and(|map| map.contains_key(grapheme))
    }

    pub(crate) fn insert(&mut self, grapheme: String, next: u32) {
        self.0.get_or_insert_default().insert(grapheme, next);
    }

    /// The edges, in the map's iteration order.
    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &u32)> {
        self.0.iter().flat_map(|map| map.iter())
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |map| map.len())
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A stretch of one of the automaton's two arrays: a node's edges in
/// [`FuzzyAhoCorasick::edges`], or the patterns that end at it in [`FuzzyAhoCorasick::outputs`].
///
/// Each node owned its edges and its patterns once, a heap block for each: two allocations a
/// node to build an automaton and two to drop it, which was a fifth of building one, and the
/// edges of neighbouring nodes nowhere near each other.
///
/// # Invariant
///
/// A `Span` other than the empty one is made by [`Span::new`] alone, which the builder calls for
/// one of the two arrays of the automaton it is building and which checks that the stretch lies
/// within it; the arrays are never changed afterwards. [`Span::of`] relies on that to read the
/// stretch unchecked, so it must only be given the array of the automaton the span was made
/// for. The element type keeps the two arrays apart; a debug build checks the bounds again.
pub(crate) struct Span<T> {
    at: u32,
    len: u32,
    of: std::marker::PhantomData<fn() -> T>,
}

impl<T> Clone for Span<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Span<T> {}

impl<T> Default for Span<T> {
    fn default() -> Self {
        Self {
            at: 0,
            len: 0,
            of: std::marker::PhantomData,
        }
    }
}

impl<T> std::fmt::Debug for Span<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}..{}", self.at, self.at + self.len)
    }
}

impl<T> Span<T> {
    /// The stretch `at..at + len` of `all`.
    ///
    /// # Panics
    /// If it is not within the array, or the array is too long for the `u32`s it is kept in.
    pub(crate) fn new(at: usize, len: usize, all: &[T]) -> Self {
        assert!(at + len <= all.len() && u32::try_from(all.len()).is_ok());
        Self {
            at: at as u32,
            len: len as u32,
            of: std::marker::PhantomData,
        }
    }

    #[inline]
    pub(crate) fn is_empty(self) -> bool {
        self.len == 0
    }

    #[inline]
    pub(crate) fn len(self) -> usize {
        self.len as usize
    }

    /// The stretch of `all`, which must be the array this was made a stretch of (see the type's
    /// invariant).
    #[inline]
    pub(crate) fn of(self, all: &[T]) -> &[T] {
        let (at, len) = (self.at as usize, self.len as usize);
        debug_assert!(at + len <= all.len());
        // SAFETY: by the type's invariant the stretch lies within `all`. Unchecked because the
        // check is not free here: every edge loop of the search begins with this, and the bounds
        // test (or a checked `get`) measured 3-10% of a search.
        unsafe { all.get_unchecked(at..at + len) }
    }
}

#[derive(Clone, Debug)]
// Field order is load-bearing, hence `repr(C)`: the fields read on *every* expanded state -- the
// edges, the patterns that end here, the edge bitmap, the pruning floats and the depth -- come
// first and so sit together. Left to its own reordering, adding `dense` shuffled them and cost
// 3.6% on a 4-pattern corpus (15 paired rounds, 0/15 in favour) at an unchanged struct size:
// which fields are neighbours matters more here than the total size. `dense` sits past that
// group because it is only read on a *hit*, after the bitmap has already rejected the misses that
// dominate a narrow automaton.
//
// 64 bytes in all, and aligned to them, so that a node is one cache line and reading one never
// takes two; a wide automaton is mostly nodes, so their size is its memory too. (A debug build's
// nodes carry two more fields, and are two lines.)
#[repr(C, align(64))]
pub(crate) struct Node {
    /// The node's edges, a stretch of [`FuzzyAhoCorasick::edges`]: flat, for the hot path to
    /// iterate. The nodes are numbered breadth first, so they are the edges to consecutive nodes.
    pub(crate) edges: Span<Edge>,

    /// All patterns that end *at* this state — the patterns whose own graphemes are exactly the
    /// path from the root to here — as a stretch of [`FuzzyAhoCorasick::outputs`].
    ///
    /// Deliberately excludes the patterns a node inherits along its [`Node::fail`] chain. Those are
    /// a suffix of what the walk consumed rather than an ending of it, so a search must not report
    /// them at the consuming walk's span; the exact scan reaches them by walking the failure chain
    /// itself, and the fuzzy search reaches them from the pattern's own start position.
    pub(crate) output: Span<u32>,

    /// Bitmap of this node's single-byte (ASCII) edge chars: bit `i` set iff `edges` contains an
    /// edge with `first_char == i` and `is_single_byte()`. Derived from `edges` in the same pass.
    ///
    /// A multi-byte grapheme always has a first `char` ≥ `U+0080` (a UTF-8 leading byte is ≥ 0xC0),
    /// so for any ASCII `ch` this bitmap is an *exact* answer to "does this node have an edge for
    /// `ch`?" — no scan needed. Only [`Node::has_matching_edge_char`] consults it: that check
    /// probes a *different* (cold) node once per candidate transition, which on a wide automaton
    /// is the most expensive test in the search. The exact-transition lookups deliberately keep
    /// their plain linear scan, since the node they probe is already in cache and its edge list
    /// is usually short — there a bitmap probe measured slower than simply scanning.
    pub(crate) edge_bits: u128,

    /// Two precomputed coefficients of this node's pruning ceiling. A state at this node can only
    /// complete a pattern still reachable from here (its own `output` plus its transition subtree);
    /// for the longest/heaviest such pattern `(len - pen) / len * weight >= threshold` rearranges to
    /// `pen <= len - (len / weight) * threshold`. Storing `len` and `len / weight` lets the hot path
    /// evaluate the ceiling as `prune_len - prune_len_over_weight * threshold` — no division, no
    /// per-search allocation — while pruning short-pattern branches far earlier than a global bound.
    ///
    /// Both are stored a little loose ([`PRUNE_MARGIN`], [`PRUNE_SLACK`]): the ceiling only saves
    /// work, and whether a match is at or above the threshold is decided by its similarity alone.
    pub(crate) prune_len: f32,

    pub(crate) prune_len_over_weight: f32,

    /// Direct-index table for the exact-transition lookup: `ascii_byte -> target node`, 0 for
    /// absent. Present only on wide nodes — see [`Node::DENSE_MIN_DEGREE`] — and `None` elsewhere.
    ///
    /// This exists because the lookup it replaces is the search's hot instruction. Finding an edge
    /// used to mean scanning the flat `edges` list, which on a 500-pattern automaton lands on a
    /// degree-9-to-18 node about 43% of the time: those 27 nodes receive 43% of all state visits and
    /// carry roughly 78% of the scan's work. A u128 bitmap already rejects misses in O(1), but a
    /// *hit* still walked the list with an unpredictable exit, and a redundant pass over `edges`
    /// measured 35% of runtime once the saturated walk became the hot loop.
    ///
    /// Deliberately additive rather than a reordering of `edges`. Sorting the list by `first_char`
    /// would allow the same O(1) answer via a popcount rank, with no allocation at all, but it would
    /// change the order the substitution and deletion scans push states in — and that order is the
    /// `transitions` map's, chosen precisely so tie-breaking among equal-similarity matches is
    /// unchanged. `Option` costs 8 bytes here and touches 27 nodes; reordering would have cost
    /// nothing and changed results for anyone using a beam.
    pub(crate) dense: Option<Box<[u32; 128]>>,

    /// Failure link (classic AC fallback state).
    pub(crate) fail: u32,

    /// How many pattern graphemes lead to this node from the root (the longest way, should
    /// minimisation have merged nodes of different depths).
    pub(crate) depth: u32,

    // ---- cold fields (second cache line) ----
    /// The outgoing edges an edge's `char` does not tell apart, keyed by grapheme: those of
    /// several `char`s, of [`MULTI_CHAR`] and of the empty grapheme ([`told_by_char`]). Any other
    /// is looked up among `edges` (and `edge_bits`) by its `char`.
    pub(crate) transitions: Transitions,

    /// Index of the parent state – only present in *debug* builds to make
    /// visualising / debugging the trie easier.
    #[cfg(debug_assertions)]
    #[allow(dead_code)]
    pub(crate) parent: u32,

    /// Character that leads from `parent` to this node – stored only in
    /// *debug* builds for introspection.
    #[allow(dead_code)]
    #[cfg(debug_assertions)]
    pub(crate) grapheme: Option<String>,
}

/// Caps on how far a fuzzy match may deviate from a pattern, set with the chainable builders.
///
/// Two ways to bound the fuzziness:
/// - A **total** budget via [`edits`](Self::edits): a match may use up to that many edits of *any*
///   mix of types.
/// - **Per-type** budgets ([`insertions`](Self::insertions), [`deletions`](Self::deletions),
///   [`substitutions`](Self::substitutions), [`swaps`](Self::swaps)): each named type is capped at
///   its value, and — unless a total `edits` budget is set — every *unset* type defaults to `0`
///   (disallowed). So a [`FuzzyLimits::new`] with nothing set means exact matching.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct FuzzyLimits {
    pub(crate) insertions: Option<NumEdits>,
    pub(crate) deletions: Option<NumEdits>,
    pub(crate) substitutions: Option<NumEdits>,
    pub(crate) swaps: Option<NumEdits>,
    pub(crate) edits: Option<NumEdits>,
}

impl FuzzyLimits {
    /// Blank limits — no fuzziness until a total [`edits`](Self::edits) budget or a per-type cap is
    /// set. Equivalent to [`FuzzyLimits::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Cap the number of **inserted** graphemes (extra characters present in the haystack but not
    /// the pattern).
    #[must_use]
    pub fn insertions(mut self, num: NumEdits) -> Self {
        self.insertions = Some(num);
        self
    }
    // Fill in the defaults the search hot path expects: with no total `edits` budget, any per-type
    // cap left unset means that edit type is disallowed (`0`); with an `edits` budget, per-type caps
    // stay `None` (bounded only by the total).
    #[must_use]
    pub(crate) fn finalize(mut self) -> Self {
        if self.edits.is_none() {
            if self.insertions.is_none() {
                self.insertions = Some(0);
            }
            if self.deletions.is_none() {
                self.deletions = Some(0);
            }
            if self.substitutions.is_none() {
                self.substitutions = Some(0);
            }
            if self.swaps.is_none() {
                self.swaps = Some(0);
            }
        }
        self
    }
    /// Cap the number of **deleted** graphemes (pattern characters missing from the haystack).
    #[must_use]
    pub fn deletions(mut self, num: NumEdits) -> Self {
        self.deletions = Some(num);
        self
    }
    /// Cap the number of **substituted** graphemes (one character replaced by another).
    #[must_use]
    pub fn substitutions(mut self, num: NumEdits) -> Self {
        self.substitutions = Some(num);
        self
    }
    /// Cap the number of **transpositions** (two adjacent characters swapped).
    #[must_use]
    pub fn swaps(mut self, num: NumEdits) -> Self {
        self.swaps = Some(num);
        self
    }

    /// Cap the **total** number of edits, of any mix of types. When set, a per-type cap left unset
    /// is bounded only by this total, and one that is set holds beside it
    /// (`edits(3).substitutions(1)`: three edits, at most one of them a substitution); when
    /// *unset*, only the per-type caps apply and every unset type defaults to `0`.
    #[must_use]
    pub fn edits(mut self, num: NumEdits) -> Self {
        self.edits = Some(num);
        self
    }

    /// Collapse these limits into five concrete upper bounds, applying the same interpretation
    /// `finalize` sets up.
    ///
    /// An unset per-type cap means `0` when there is no total budget, and is bounded by that budget
    /// when there is one; a cap that is set holds beside the total, so it is the lesser of the
    /// two. An unset *total* means there is no total constraint at all — a pattern limited only
    /// to, say, two deletions is not limited to zero edits overall — and either way the total is
    /// no more than the kinds come to together.
    ///
    /// These are what a search is gated on, so each is as low as the limits make it: a state
    /// that has made more edits of a kind than a pattern's cap is reported for no match of it,
    /// whatever the total leaves.
    pub(crate) fn effective_bounds(&self) -> NodeLimits {
        let total = self.edits.unwrap_or(NumEdits::MAX);
        let unset = self.edits.unwrap_or(0);
        let bound = |cap: Option<NumEdits>| cap.map_or(unset, |cap| cap.min(total));
        let (insertions, deletions, substitutions, swaps) = (
            bound(self.insertions),
            bound(self.deletions),
            bound(self.substitutions),
            bound(self.swaps),
        );
        let of_kinds = u32::from(insertions)
            + u32::from(deletions)
            + u32::from(substitutions)
            + u32::from(swaps);
        NodeLimits {
            edits: NumEdits::try_from(of_kinds).map_or(total, |of_kinds| of_kinds.min(total)),
            insertions,
            deletions,
            substitutions,
            swaps,
        }
    }
}

/// The union of the edit budgets of every pattern whose trie path includes a given node.
///
/// A search walk sitting at a node is not necessarily on its way to the pattern that *ends* there:
/// it may equally be part of the way to a longer pattern sharing that prefix, and that longer pattern
/// may have a much larger budget. Gating such a walk on the ending pattern's limits alone therefore
/// loses matches — with `["ab"` capped at 0 substitutions, `"abc"` allowed 1], `"abc"` cannot match
/// `"abx"`, because the substitution that leaves the `"ab"` node is refused.
///
/// Taking the element-wise maximum over all patterns on the node's path is sound: if any pattern `P`
/// admits a walk with `count[k]` of type `k`, then `count[k] < bound_P[k] <= bound[k]` for every
/// `k`, so the union admits it too. The union can admit walks that *no* single pattern admits, but
/// the per-pattern check when a match is reported is what decides that, and it stays authoritative.
///
/// Built once per automaton, and only when some pattern carries its own limits — otherwise the
/// engine-wide limits already describe every pattern.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NodeLimits {
    pub(crate) edits: NumEdits,
    pub(crate) insertions: NumEdits,
    pub(crate) deletions: NumEdits,
    pub(crate) substitutions: NumEdits,
    pub(crate) swaps: NumEdits,
}

impl NodeLimits {
    /// The edits a pattern within these bounds can make in all: its total, or what its kinds
    /// come to.
    pub(crate) fn in_all(self) -> usize {
        usize::from(self.edits).min(
            usize::from(self.insertions)
                + usize::from(self.deletions)
                + usize::from(self.substitutions)
                + usize::from(self.swaps),
        )
    }

    /// Widen these bounds to cover `other`, slot by slot.
    pub(crate) fn union_with(&mut self, other: NodeLimits) {
        self.edits = self.edits.max(other.edits);
        self.insertions = self.insertions.max(other.insertions);
        self.deletions = self.deletions.max(other.deletions);
        self.substitutions = self.substitutions.max(other.substitutions);
        self.swaps = self.swaps.max(other.swaps);
    }
}

/// The cost charged for each kind of edit. A match's similarity is reduced by the sum of the
/// penalties for the edits it used (scaled by how dissimilar the characters are), so a larger
/// penalty makes that edit hurt the score more. Tune these to fit which mistakes your domain
/// considers "cheap" (e.g. a dropped vowel) versus "expensive" (a changed first letter).
#[derive(Debug, Clone)]
pub struct FuzzyPenalties {
    /// Penalty for an inserted grapheme.
    pub insertion: f32,
    /// Penalty for a deleted grapheme.
    pub deletion: f32,
    /// Penalty for a substituted grapheme (before scaling by the character-pair similarity).
    pub substitution: f32,
    /// Penalty for a transposition (two adjacent characters swapped).
    pub swap: f32,
}

impl Default for FuzzyPenalties {
    fn default() -> Self {
        // Hand-tuned defaults: substitutions cost the most, insertions/swaps the least, deletions in
        // between; `m` scales the whole set together while keeping their relative weights.
        let m = 1.3;
        Self {
            substitution: 1.1 * m,
            insertion: 0.4 * m,
            deletion: 0.7 * m,
            swap: 0.4 * m,
        }
    }
}

impl FuzzyPenalties {
    /// Set the insertion penalty.
    #[must_use]
    pub fn insertion(mut self, penalty: f32) -> Self {
        self.insertion = penalty;
        self
    }
    /// Set the deletion penalty.
    #[must_use]
    pub fn deletion(mut self, penalty: f32) -> Self {
        self.deletion = penalty;
        self
    }
    /// Set the substitution penalty.
    #[must_use]
    pub fn substitution(mut self, penalty: f32) -> Self {
        self.substitution = penalty;
        self
    }
    /// Set the transposition (swap) penalty.
    #[must_use]
    pub fn swap(mut self, penalty: f32) -> Self {
        self.swap = penalty;
        self
    }
}

impl Node {
    /// Out-degree at which a node earns a direct-index [`Node::dense`] table.
    ///
    /// Calibrated on measurement, not taste. The table is 512 bytes, so it is only worth building
    /// where it replaces enough scanning: at 500 patterns over a 26-letter alphabet it is built for
    /// 27 nodes, costing 13 KiB, and those 27 nodes take 43% of all state visits. Below this degree
    /// the scan is short enough that the extra indirection is not repaid -- degree 1 alone is 36% of
    /// visits and is already the cheapest possible lookup.
    pub(crate) const DENSE_MIN_DEGREE: usize = 8;

    /// Helper used by the builder to create a brand‑new node.
    pub(crate) fn new(
        #[cfg(debug_assertions)] parent: u32,
        #[cfg(debug_assertions)] grapheme: Option<&str>,
    ) -> Node {
        Self {
            transitions: Transitions::default(),
            edges: Span::default(),
            edge_bits: 0,
            dense: None,
            fail: 0,
            depth: 0,
            output: Span::default(),
            prune_len: 0.0,
            prune_len_over_weight: 0.0,
            #[cfg(debug_assertions)]
            parent,
            #[cfg(debug_assertions)]
            grapheme: grapheme.map(str::to_string),
        }
    }

    /// Look up the target node for an exact transition on `grapheme`.
    ///
    /// Fast path: when the grapheme is a single byte (ASCII char), a linear scan of the flat
    /// `edges` list suffices — a single-byte grapheme can only match a single-char edge, and
    /// `first_char` then identifies it exactly. This avoids hashing the `transitions` map (the
    /// hottest lookup on the search path) for the overwhelmingly common ASCII case. Multi-byte
    /// graphemes fall back to the `HashMap`.
    #[inline]
    pub(crate) fn find_transition(&self, all: &[Edge], grapheme: &str) -> Option<u32> {
        let edges = self.edges.of(all);
        let bytes = grapheme.as_bytes();
        if bytes.len() == 1 {
            let ch = bytes[0] as char;
            for edge in edges {
                if edge.first_char == ch && edge.is_single_byte() {
                    return Some(edge.next());
                }
            }
            return None;
        }
        match told_by_char(grapheme) {
            // Not ASCII, so an edge of this `char` is of this grapheme: one of several `char`s
            // has `MULTI_CHAR`, the empty one `\0`.
            Some(ch) => edges
                .iter()
                .find(|edge| edge.first_char == ch)
                .map(|edge| edge.next()),
            None => self.transitions.get(grapheme),
        }
    }

    /// Whether any outgoing edge starts with the grapheme `g` -- the exact answer, for a grapheme
    /// rather than its first `char`.
    ///
    /// This replaces a `char` argument because a `char` is not enough. A non-ASCII `ch` arriving
    /// from the caller is only the *first* `char` of the next text grapheme, and the walk that
    /// follows resolves the grapheme whole -- for a multi-byte grapheme it looks the full string up in
    /// `transitions`. So the edges that can continue a chain are not only the single-byte ones: an
    /// edge whose grapheme is `ï` or `日` matches, and requiring `is_single_byte()` excluded exactly
    /// those. Testing `first_char == ch` cannot stand in either, because it is not injective: `ﬁ`
    /// starts with `f`, so a multi-byte edge and an ASCII `f` edge are indistinguishable that way.
    ///
    /// The consequence was that the push-time dead-end filter answered "no edge" for `ï` and `日` and
    /// dropped chains that would have matched: `naïve` lost its delete-the-first-grapheme match and a
    /// three-grapheme CJK pattern lost matches outright. Found by a differential test against the
    /// brute-force reference; every other sweep builds patterns and text from ASCII, where a grapheme
    /// is a byte and the distinction cannot arise.
    ///
    /// Answering "possibly" instead would be correct but costs 18% on a Unicode corpus, because the
    /// filter then never prunes there. This keeps the pruning.
    /// Whether the node has an edge for `ch`. Only correct when every edge of the automaton is a
    /// single `char` ([`FuzzyAhoCorasick::single_char_edges`]): an ASCII edge is then a single byte,
    /// so the bitmap answers ASCII exactly, and any other is told by its `char`.
    #[inline]
    pub(crate) fn has_edge_char(&self, all: &[Edge], ch: char) -> bool {
        if (ch as u32) < 128 {
            return (self.edge_bits >> ch as u32) & 1 != 0;
        }
        self.edges.of(all).iter().any(|edge| edge.first_char == ch)
    }

    #[inline]
    pub(crate) fn has_matching_edge_grapheme(&self, all: &[Edge], g: &str) -> bool {
        let bytes = g.as_bytes();
        if bytes.len() == 1 {
            return (self.edge_bits >> bytes[0]) & 1 != 0;
        }
        match told_by_char(g) {
            Some(ch) => self.edges.of(all).iter().any(|edge| edge.first_char == ch),
            None => self.transitions.contains_key(g),
        }
    }

    /// Bitmap of this node's single-byte (ASCII) edge chars, precomputed at build time. Used by the
    /// once-per-search window-skip pre-scan over the root and its children.
    #[inline]
    pub(crate) fn single_char_edge_bits(&self) -> u128 {
        self.edge_bits
    }

    /// Edge count at or above which a transition lookup tests `edge_bits` before scanning.
    ///
    /// The bitmap turns a miss into a couple of instructions, but a *hit* still has to scan, so on a
    /// node with a handful of edges the test is pure overhead -- measured ~10% slower on a
    /// 4-pattern automaton when applied unconditionally. A large automaton's root and first level
    /// have tens of edges, so that is where a scan starts to cost. Hence a degree gate rather than
    /// one unconditional rule.
    ///
    /// The win is bounded by how often lookups *miss*. On a corpus drawn from the patterns
    /// themselves, transitions mostly hit and the gate bought 7% fewer edge iterations; against
    /// unrelated patterns, where misses dominate, it should be worth considerably more. Both cases
    /// produce identical matches: the test only rejects a lookup that the scan would have missed.
    const BITMAP_MIN_DEGREE: usize = 8;

    /// Cheap exact reject: is there no edge for this ASCII `char`? Conservative for a non-ASCII
    /// `ch`, where it always answers "maybe" — see [`Node::edge_bits`].
    #[inline]
    fn has_no_edge_for(&self, ch: char) -> bool {
        let idx = ch as u32;
        idx < 128 && self.edges.len() >= Self::BITMAP_MIN_DEGREE && (self.edge_bits >> idx) & 1 == 0
    }

    /// Like `find_transition` but takes a `char` directly, skipping the `&str` creation,
    /// `as_bytes()`, and byte-length check. Correct only for single-byte graphemes
    /// (guaranteed by the caller via `GraphemeStorage::gs_find_transition`).
    #[inline]
    pub(crate) fn find_transition_char(&self, all: &[Edge], ch: char) -> Option<u32> {
        // Order matters, and it was measured. The bitmap rejects misses in O(1) for every node, so
        // running it first means a node with no table never has its `dense` field read at all —
        // which matters because on a narrow automaton that lookup is the common case (a degree-1
        // node misses 25 times out of 26) and reading one extra field per lookup measured 2.8% on a
        // 4-pattern corpus. Consulting the table first instead was ~20% on a wide corpus but cost
        // that much everywhere else.
        if self.has_no_edge_for(ch) {
            return None;
        }
        // A hit. Wide nodes answer from the direct-index table, which is exact for ASCII because it
        // is only built for nodes whose every edge is a single ASCII byte.
        if let Some(table) = &self.dense {
            let idx = ch as usize;
            if idx < 128 {
                let next = table[idx];
                debug_assert_ne!(
                    next, 0,
                    "the bitmap reports an edge the dense table does not have"
                );
                return Some(next);
            }
        }
        for edge in self.edges.of(all) {
            if edge.first_char == ch && edge.is_single_byte() {
                return Some(edge.next());
            }
        }
        None
    }

    /// Like `find_transition_char` but skips the single-byte check. Only correct when every edge
    /// of the automaton is a single `char` ([`FuzzyAhoCorasick::single_char_edges`]) and `ch` is
    /// the whole text grapheme: an edge is then identified by its first `char`.
    #[inline]
    pub(crate) fn find_transition_char_no_mappings(&self, all: &[Edge], ch: char) -> Option<u32> {
        if self.has_no_edge_for(ch) {
            return None;
        }
        for edge in self.edges.of(all) {
            if edge.first_char == ch {
                return Some(edge.next());
            }
        }
        None
    }
}

/// Identifies an edit-limit profile of an automaton: [`ProfileId::DEFAULT`], or one returned by
/// [`FuzzyAhoCorasickBuilder::profile`](crate::FuzzyAhoCorasickBuilder::profile). Selected per search
/// with [`SearchOptions::profile`](crate::SearchOptions::profile).
///
/// An id is only meaningful for the automaton whose builder issued it; a search with an id the
/// automaton does not have fails with [`SearchError::UnknownProfile`](crate::SearchError).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ProfileId(pub(crate) u16);

impl ProfileId {
    /// The profile every automaton has: the builder's [`fuzzy`](crate::FuzzyAhoCorasickBuilder::fuzzy)
    /// limits plus each pattern's own [`Pattern::limits`].
    pub const DEFAULT: ProfileId = ProfileId(0);

    /// The profile's position, `0` for [`ProfileId::DEFAULT`] and then in the order the builder's
    /// [`profile`](crate::FuzzyAhoCorasickBuilder::profile) calls were made.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Everything a search derives from edit limits, precomputed per profile at build time. The trie
/// itself does not depend on limits, so one automaton can serve several profiles: each carries
/// only its per-pattern limits, its per-node budget union and its fast-path ceiling.
#[derive(Clone, Debug)]
pub(crate) struct LimitProfile {
    /// Engine-wide limits: the fallback for a pattern with no limits of its own in this profile.
    pub(crate) limits: Option<FuzzyLimits>,
    /// Each pattern's own limits in this profile, indexed like `FuzzyAhoCorasick::patterns`.
    pub(crate) pattern_limits: Box<[Option<FuzzyLimits>]>,
    /// Whether any pattern carries its own limits. When false, the per-node limit lookup on the
    /// search hot path is skipped entirely and `limits` are used directly.
    pub(crate) has_pattern_limits: bool,
    /// Per-node union of the edit budgets of every pattern whose path includes the node. Empty
    /// unless some pattern carries its own limits. See [`NodeLimits`].
    pub(crate) node_limits: Box<[NodeLimits]>,
    /// Fast-path edit ceiling for the common case where `limits` only constrain total `edits`
    /// (all per-type fields `None`). Set to that ceiling so the hot loop can check
    /// `edits < max_edits_fast` / `edits <= max_edits_fast` without loading `limits` and branching
    /// on five `Option<u8>` fields. `255` means "no fast path" — the limits have per-type
    /// constraints or per-pattern limits exist, so the full `within_limits_*` machinery is still
    /// required; `0` means exact-only.
    pub(crate) max_edits_fast: u8,
    /// How many of the nodes are no deeper than the edits the patterns through them allow in
    /// all, where patterns carry limits of their own and the automaton is of the size that is
    /// told by it (`0` otherwise: [`FillPlan::within`] tells it then). A state gets to each of those whatever the text, by deleting its way
    /// there: what tells the nodes a state can be at is worth its passes where they are few.
    pub(crate) within_limit: u32,
    /// Per pattern, what a [`SharedSearch`](crate::SharedSearch) knows it by beside its text
    /// and weight: the hash of its key and its limits under this profile as one word. Made the
    /// first time the automaton takes part in one under the profile.
    pub(crate) shared_keys: std::sync::OnceLock<Box<[(u64, u64)]>>,
    /// Per node, what the passes that tell the nodes a state can be at read of it (`reachable`
    /// in `search.rs`), side by side: made the first time a search under the profile takes
    /// them.
    pub(crate) reach_nodes: std::sync::OnceLock<Box<[ReachNode]>>,
}

/// A node as [`LimitProfile::reach_nodes`] keeps it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReachNode {
    /// The node's first child; its last is the one before the next node's first.
    pub(crate) first_child: u32,
    /// The letter of the edge into the node, an index into [`FillPlan::letters`], or `u16::MAX`
    /// for one past what fits.
    pub(crate) letter: u16,
    /// The most edits the patterns through the node allow in all.
    pub(crate) limit: u8,
    /// Whether a pattern ends at the node.
    pub(crate) ends: bool,
}

/// The trie as the completion bound's table is filled from it: per node, what the fill reads of it,
/// side by side in one array instead of spread over the nodes and their edge lists.
///
/// The nodes are numbered breadth first, so the children of node `i` are the nodes
/// `nodes[i].first_child..nodes[i + 1].first_child`, and the fill, which goes from the last node
/// to the first, reads both arrays front to back in reverse.
#[derive(Clone)]
pub(crate) struct FillPlan {
    /// One per node, and one past the last for its `first_child`.
    pub(crate) nodes: Box<[FillNode]>,
    /// The distinct letters of the edges ([`Edge::first_char`]), indexed by [`FillNode::letter`].
    pub(crate) letters: Box<[char]>,
    /// How many of the nodes are no deeper than each of the first depths: `within[2]` are the
    /// root, its children and theirs.
    pub(crate) within: [u32; FillPlan::DEPTHS],
}

#[derive(Clone, Copy)]
pub(crate) struct FillNode {
    /// The node's first child; its last is the one before the next node's first.
    pub(crate) first_child: u32,
    /// The letter of the edge into the node, an index into [`FillPlan::letters`].
    pub(crate) letter: u32,
    /// The ceiling of the patterns that end at the node is `own_len - own_over_weight *
    /// threshold` (`NEG_INFINITY` where none does): the largest `len` with the smallest
    /// `len / weight`, so exactly that of the one pattern that usually ends there, and above that
    /// of each of several.
    pub(crate) own_len: f32,
    pub(crate) own_over_weight: f32,
}

impl FillPlan {
    /// The depths [`within`](Self::within) counts the nodes of.
    pub(crate) const DEPTHS: usize = 8;

    /// `None` if the children of some node are not numbered consecutively after those of the
    /// node before it, which the builder's breadth-first numbering guarantees.
    pub(crate) fn new(
        nodes: &[Node],
        edges: &[Edge],
        outputs: &[u32],
        patterns: &[Pattern],
    ) -> Option<Self> {
        // The letters met, numbered: ASCII in an array, the rest in a map.
        let mut ascii_letter = [u32::MAX; 128];
        let mut letter_of: FxHashMap<char, u32> = FxHashMap::default();
        let mut letters: Vec<char> = Vec::new();
        let mut plan: Vec<FillNode> = vec![
            FillNode {
                first_child: 0,
                letter: 0,
                own_len: f32::NEG_INFINITY,
                own_over_weight: 0.0,
            };
            nodes.len() + 1
        ];
        let mut next_child = 1u32;
        for (i, node) in nodes.iter().enumerate() {
            plan[i].first_child = next_child;
            for edge in node.edges.of(edges) {
                if edge.next() != next_child {
                    return None;
                }
                let slot = match ascii_letter.get_mut(edge.first_char as usize) {
                    Some(slot) => slot,
                    None => letter_of.entry(edge.first_char).or_insert(u32::MAX),
                };
                if *slot == u32::MAX {
                    *slot = letters.len() as u32;
                    letters.push(edge.first_char);
                }
                let letter = *slot;
                plan[next_child as usize].letter = letter;
                next_child += 1;
            }
            for &p in node.output.of(outputs) {
                let pattern = &patterns[p as usize];
                let len = pattern.grapheme_len as f32;
                let own = &mut plan[i];
                if own.own_len == f32::NEG_INFINITY {
                    own.own_over_weight = f32::INFINITY;
                }
                own.own_len = own.own_len.max(len * PRUNE_MARGIN + PRUNE_SLACK);
                own.own_over_weight = own.own_over_weight.min(len / pattern.weight * PRUNE_MARGIN);
            }
        }
        if next_child as usize != nodes.len() {
            return None;
        }
        plan[nodes.len()].first_child = next_child;
        let mut within = [0u32; Self::DEPTHS];
        for node in nodes {
            if let Some(at_depth) = within.get_mut(node.depth as usize) {
                *at_depth += 1;
            }
        }
        for depth in 1..Self::DEPTHS {
            within[depth] += within[depth - 1];
        }
        Some(Self {
            nodes: plan.into_boxed_slice(),
            letters: letters.into_boxed_slice(),
            within,
        })
    }
}

/// A compiled, immutable fuzzy Aho–Corasick automaton.
///
/// Built once from a set of [`Pattern`]s via [`FuzzyAhoCorasickBuilder`](crate::FuzzyAhoCorasickBuilder),
/// then queried repeatedly and shared across threads. Searching is driven by
/// [`SearchOptions`](crate::SearchOptions); see [`search`](crate::FuzzyAhoCorasick::search) and the
/// segmentation / replace / streaming helpers.
#[derive(Clone)]
// Independent settings, each a plain on/off.
#[allow(clippy::struct_excessive_bools)]
pub struct FuzzyAhoCorasick {
    /// Nodes
    pub(crate) nodes: Vec<Node>,
    /// Every node's edges, a node's after those of the node before it ([`Node::edges`]).
    pub(crate) edges: Box<[Edge]>,
    /// The patterns that end at each node, likewise ([`Node::output`]).
    pub(crate) outputs: Box<[u32]>,
    /// Patterns
    pub(crate) patterns: Vec<Pattern>,
    /// Similarity data (ASCII table + non-ASCII fallback map)
    pub(crate) similarity: &'static Similarity,
    /// Weight
    pub(crate) penalties: FuzzyPenalties,
    /// Case insensitivity
    pub(crate) case_insensitive: bool,
    /// Whether diacritics are folded (`FuzzyAhoCorasickBuilder::fold_diacritics`, with the
    /// `diacritics` feature; always false without it).
    pub(crate) fold_diacritics: bool,
    /// The edit-limit profiles a search can run under, indexed by [`ProfileId`]. Entry `0` is
    /// [`ProfileId::DEFAULT`]: the builder's [`fuzzy`](crate::FuzzyAhoCorasickBuilder::fuzzy) limits
    /// plus each pattern's own [`Pattern::limits`]. Further entries come from
    /// [`FuzzyAhoCorasickBuilder::profile`](crate::FuzzyAhoCorasickBuilder::profile). Every profile
    /// shares the one trie; only the limit data differs.
    pub(crate) profiles: Box<[LimitProfile]>,
    /// Which haystack bytes can begin a match, derived from the root's `edge_bits`. Precomputed
    /// once here rather than per search: enumerating the root's outgoing characters is a
    /// 128-iteration loop, which is real money on a short haystack.
    pub(crate) edge_skip: EdgeSkip,
    /// Whether any pattern is a *proper suffix* of another pattern's grapheme sequence — i.e.
    /// whether any node has a failure ancestor with patterns of its own.
    ///
    /// When false (the usual case) a node's [`Node::output`] already lists every pattern that can
    /// end at a position the scan reaches there, so the exact search skips walking the failure
    /// chain for suffix patterns entirely. Hoisted out of the haystack loop, so it costs one
    /// perfectly-predicted test per position rather than a node load.
    pub(crate) has_suffix_patterns: bool,
    /// The trie laid out for filling the completion bound's table (see [`FillPlan`]), made the first
    /// time a search fills one, so that an automaton which never does carries none.
    pub(crate) fill_plan: std::sync::OnceLock<Option<FillPlan>>,
    /// Multi-character mapping transitions, keyed by the node they apply from. Stored out-of-line
    /// (rather than on every `Node`) so the common no-mapping path keeps `Node` compact and pays
    /// only a single `is_empty()` check. Empty unless mappings were configured.
    pub(crate) mappings: FxHashMap<u32, Box<[MappingTransition]>>,
    /// Beam width for search - limits state explosion (None = unlimited)
    pub(crate) beam_width: Option<usize>,
    /// Automatic beam: `(budget, width)`. Once a search has expanded more than `budget` states it
    /// beams the frontier to `width` for the remainder. Bounds pathological blow-ups while leaving
    /// ordinary searches exact. Ignored when `beam_width` is set.
    pub(crate) auto_beam: Option<(usize, usize)>,
    /// Minimum per-character similarity for a substitution to be allowed (0.0 = no floor). A
    /// substitution whose similarity is below this is rejected outright, regardless of the overall
    /// score — the paper's "weakest link" bound, so one wildly-dissimilar character can't be hidden
    /// by an otherwise-good long match. Exact matches and explicit mappings are unaffected.
    pub(crate) min_symbol_similarity: f32,
    /// Whether every edge's grapheme is a single `char`, so that an edge is identified by its
    /// `char` alone, and that `char` is never [`MULTI_CHAR`], the one a grapheme of several of the
    /// text is represented by. False as soon as a pattern has a grapheme of several: `a` followed
    /// by a combining accent is one grapheme whose first `char` is the `a` of a plain `a` edge.
    pub(crate) single_char_edges: bool,
}

impl FuzzyAhoCorasick {
    /// How this automaton folds a grapheme, of a pattern or of a haystack.
    #[inline]
    pub(crate) fn folding(&self) -> crate::grapheme::Folding {
        crate::grapheme::Folding {
            case: self.case_insensitive,
            diacritics: self.fold_diacritics,
        }
    }
}

#[allow(clippy::missing_fields_in_debug)]
impl fmt::Debug for FuzzyAhoCorasick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = &mut f.debug_struct("FuzzyAhoCorasick");
        if let Some(limits) = &self.profiles[0].limits {
            s = s.field("limits", limits);
        }
        if self.profiles.len() > 1 {
            s = s.field("profiles", &self.profiles.len());
        }
        if self.fold_diacritics {
            s = s.field("fold_diacritics", &self.fold_diacritics);
        }
        if self.case_insensitive {
            s = s.field("case_insensitive", &self.case_insensitive);
        }
        s.field("patterns", &self.patterns).finish()
    }
}

/// Identity used to enforce pattern-uniqueness during overlap resolution
/// ([`Overlap::NonOverlappingUnique`](crate::Overlap)). Two matches count as "the same pattern" when
/// their `UniqueId`s are equal.
#[derive(Debug, Clone, Ord, PartialOrd, Eq, PartialEq)]
pub enum UniqueId {
    /// The pattern's index in the automaton (used when no [`custom_unique_id`](Pattern::custom_unique_id) was set).
    Automatic(usize),
    /// A caller-assigned id, so several distinct patterns can share one identity.
    Custom(usize),
}

/// One search pattern plus its per-pattern settings. Build with the `Pattern::from`
/// conversions and refine with the chainable setters; passed to
/// [`FuzzyAhoCorasickBuilder::build`](crate::FuzzyAhoCorasickBuilder::build).
#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    /// Length of the pattern in grapheme clusters (not bytes).
    pub grapheme_len: usize,
    /// The pattern text.
    pub pattern: String,
    /// Optional caller-assigned identity for pattern-unique overlap resolution (see [`UniqueId`]).
    pub custom_unique_id: Option<usize>,
    /// Score multiplier for this pattern (default `1.0`); a weight above `1.0` can push a match's
    /// similarity past `1.0` to prioritize it.
    pub weight: f32,
    /// Per-pattern fuzzy limits, overriding the builder's global limits for this pattern.
    pub limits: Option<FuzzyLimits>,
}

impl fmt::Display for Pattern {
    /// Formats the pattern as its underlying string.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.pattern)
    }
}

impl Pattern {
    /// The pattern text as a `&str`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.pattern.as_str()
    }

    /// Length of the pattern in **bytes** (for graphemes, use [`grapheme_len`](Self::grapheme_len)).
    #[must_use]
    pub fn len(&self) -> usize {
        self.pattern.len()
    }

    /// Whether the pattern is the empty string.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Set pattern weight. Default is 1.0
    #[must_use]
    pub fn weight(mut self, weight: f32) -> Self {
        self.weight = weight;
        self
    }

    /// Set per-pattern [`FuzzyLimits`], overriding the builder's global limits for this pattern.
    #[must_use]
    pub fn fuzzy(mut self, limits: FuzzyLimits) -> Self {
        self.limits = Some(limits.finalize());
        self
    }

    /// Assign a caller-defined identity for pattern-unique overlap resolution (see [`UniqueId`]).
    #[must_use]
    pub fn custom_unique_id(mut self, id: usize) -> Self {
        self.custom_unique_id = Some(id);
        self
    }
}

impl From<&str> for Pattern {
    fn from(s: &str) -> Self {
        Pattern {
            pattern: s.to_owned(),
            grapheme_len: s.graphemes(true).count(),
            weight: 1.,
            limits: None,
            custom_unique_id: None,
        }
    }
}

impl From<String> for Pattern {
    fn from(s: String) -> Self {
        Pattern {
            grapheme_len: s.graphemes(true).count(),
            pattern: s,
            custom_unique_id: None,
            weight: 1.,
            limits: None,
        }
    }
}

impl From<&String> for Pattern {
    fn from(s: &String) -> Self {
        Pattern {
            pattern: s.clone(),
            grapheme_len: s.graphemes(true).count(),
            weight: 1.,
            limits: None,
            custom_unique_id: None,
        }
    }
}

impl From<(&str, f32)> for Pattern {
    fn from((s, w): (&str, f32)) -> Self {
        Pattern {
            pattern: s.to_string(),
            grapheme_len: s.graphemes(true).count(),
            weight: w,
            limits: None,
            custom_unique_id: None,
        }
    }
}

impl From<(String, f32)> for Pattern {
    fn from((s, w): (String, f32)) -> Self {
        Pattern {
            grapheme_len: s.graphemes(true).count(),
            pattern: s,
            custom_unique_id: None,
            weight: w,
            limits: None,
        }
    }
}

impl From<(&String, f32)> for Pattern {
    fn from((s, w): (&String, f32)) -> Self {
        Pattern {
            pattern: s.clone(),
            grapheme_len: s.graphemes(true).count(),
            weight: w,
            limits: None,
            custom_unique_id: None,
        }
    }
}

impl<'a> From<(&'a str, f32, NumEdits)> for Pattern {
    fn from((s, w, max_edits): (&'a str, f32, NumEdits)) -> Self {
        Pattern {
            pattern: s.to_owned(),
            grapheme_len: s.graphemes(true).count(),
            weight: w,
            limits: Some(FuzzyLimits::default().edits(max_edits).finalize()),
            custom_unique_id: None,
        }
    }
}

impl From<(String, f32, NumEdits)> for Pattern {
    fn from((s, w, max_edits): (String, f32, NumEdits)) -> Self {
        Pattern {
            grapheme_len: s.graphemes(true).count(),
            pattern: s,
            weight: w,
            limits: Some(FuzzyLimits::default().edits(max_edits).finalize()),
            custom_unique_id: None,
        }
    }
}

/// Result returned by [`FuzzyAhoCorasick::search`].
#[derive(Debug, Clone, PartialEq)]
pub struct FuzzyMatch<'a> {
    /// Number of insertions.
    pub insertions: NumEdits,
    /// Number of deletions.
    pub deletions: NumEdits,
    /// Number of substitutions.
    pub substitutions: NumEdits,
    /// Number of swaps (transpositions)
    pub swaps: NumEdits,
    /// Total number of edits
    pub edits: NumEdits,
    /// Pattern indexed (0-based)
    pub pattern_index: usize,
    /// Pattern that has been matched.
    pub pattern: &'a Pattern,
    /// Inclusive start byte index.
    pub start: usize,
    /// Exclusive end byte index.
    pub end: usize,
    /// Final similarity score ∈ `[0,1]`.
    pub similarity: f32,
    /// Slice of the original text that produced the match.
    pub text: &'a str,
}

/// Result of [`FuzzyAhoCorasick::segment_iter`]: either a successful match or
/// an "unmatched" gap between them.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment<'a> {
    /// A matched span.
    Matched(FuzzyMatch<'a>),
    /// An unmatched gap between (or around) matches.
    Unmatched(UnmatchedSegment<'a>),
}
impl<'a> Segment<'a> {
    /// The inner [`FuzzyMatch`] if this is a [`Matched`](Segment::Matched) segment, else `None`.
    #[must_use]
    pub fn matched(&'a self) -> Option<&'a FuzzyMatch<'a>> {
        if let Segment::Matched(matched) = self {
            Some(matched)
        } else {
            None
        }
    }
    /// The inner [`UnmatchedSegment`] if this is an [`Unmatched`](Segment::Unmatched) segment, else `None`.
    #[must_use]
    pub fn unmatched(&'a self) -> Option<&'a UnmatchedSegment<'a>> {
        if let Segment::Unmatched(unmatched) = self {
            Some(unmatched)
        } else {
            None
        }
    }
}
/// An unmatched run of the haystack — the text between matches produced by
/// [`segment_iter`](crate::FuzzyAhoCorasick::segment_iter).
#[derive(Debug, Clone, PartialEq)]
pub struct UnmatchedSegment<'a> {
    /// Inclusive start byte index.
    pub start: usize,
    /// Exclusive end byte index.
    pub end: usize,
    /// Slice of the original text
    pub text: &'a str,
}

impl Segment<'_> {
    /// Byte length of the segment's text (matched or unmatched).
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Segment::Matched(m) => m.text.len(),
            Segment::Unmatched(u) => u.text.len(),
        }
    }
    /// Whether the segment's text is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The segment's slice of the haystack, whichever variant it is.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Segment::Matched(m) => m.text,
            Segment::Unmatched(u) => u.text,
        }
    }
}

/// The matches from a search — the result of [`FuzzyAhoCorasick::search`](crate::FuzzyAhoCorasick::search).
///
/// Derefs to `[FuzzyMatch]` (so it iterates and indexes like a slice) and carries the ranking
/// (`*_sort`), overlap-resolution (`non_overlapping*`), and segmentation/replace helpers.
#[derive(Debug)]
pub struct FuzzyMatches<'a> {
    pub(crate) haystack: &'a str,
    /// The matches themselves, in the current order.
    pub inner: Vec<FuzzyMatch<'a>>,
}
impl<'a, 'b> IntoIterator for &'b FuzzyMatches<'a> {
    type Item = &'b FuzzyMatch<'a>;
    type IntoIter = std::slice::Iter<'b, FuzzyMatch<'a>>;
    fn into_iter(self) -> Self::IntoIter {
        self.inner.iter()
    }
}
impl<'a, 'b> IntoIterator for &'b mut FuzzyMatches<'a> {
    type Item = &'b mut FuzzyMatch<'a>;
    type IntoIter = std::slice::IterMut<'b, FuzzyMatch<'a>>;
    fn into_iter(self) -> Self::IntoIter {
        self.inner.iter_mut()
    }
}
impl<'a> IntoIterator for FuzzyMatches<'a> {
    type Item = FuzzyMatch<'a>;
    type IntoIter = std::vec::IntoIter<FuzzyMatch<'a>>;
    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}
impl<'a> std::ops::Deref for FuzzyMatches<'a> {
    type Target = [FuzzyMatch<'a>];
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
impl std::ops::DerefMut for FuzzyMatches<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

/// Relative margin of a node's pruning ceiling over the bound it is derived from; see
/// [`Node::prune_len`].
pub(crate) const PRUNE_MARGIN: f32 = 1.000_01;
/// Absolute part of the same margin, for a ceiling near zero.
pub(crate) const PRUNE_SLACK: f32 = 1e-5;

#[cfg(test)]
mod dense_tests {
    use super::*;
    use crate::{FuzzyAhoCorasickBuilder, FuzzyLimits};

    /// The direct-index table must answer exactly what the scan it replaces would have.
    ///
    /// `find_transition_char` has two implementations now — one table lookup for wide nodes, one
    /// bitmap-then-scan for the rest — and only one of them can be exercised by any given corpus, so
    /// a differential test over *every* node and *every* ASCII character is the only thing that
    /// covers both on the same engine. It also pins when a table is built at all, since the two
    /// disagree if that threshold is wrong in either direction.
    #[test]
    fn dense_table_agrees_with_the_scan_on_every_node() {
        const ALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
        // A spread of widths, so both the tabled and the scanned branch are populated: 4 patterns
        // produce no wide node at all, 500 produces many.
        for count in [4usize, 12, 60, 300] {
            let mut seed = 0x1234_5678_9ABC_DEF0u64 ^ count as u64;
            let mut next = move || {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (seed >> 33) as usize
            };
            let patterns: Vec<String> = (0..count)
                .map(|_| {
                    (0..4 + next() % 4)
                        .map(|_| ALPHA[next() % ALPHA.len()] as char)
                        .collect()
                })
                .collect();
            let engine = FuzzyAhoCorasickBuilder::new()
                .fuzzy(FuzzyLimits::new().edits(1))
                .build(patterns.iter().map(|p| crate::Pattern::from(p.as_str())));

            let mut tabled = 0usize;
            for (idx, node) in engine.nodes.iter().enumerate() {
                let edges = node.edges.of(&engine.edges);
                let expect_table = edges.len() >= Node::DENSE_MIN_DEGREE
                    && edges.iter().all(|e| e.is_single_byte());
                assert_eq!(
                    node.dense.is_some(),
                    expect_table,
                    "node {idx} has {} edges; table presence disagrees with the rule",
                    edges.len()
                );
                if node.dense.is_some() {
                    tabled += 1;
                }

                for b in 0..128u8 {
                    let ch = b as char;
                    // What the scan alone would answer, computed independently of both paths.
                    let via_scan = edges
                        .iter()
                        .find(|e| e.first_char == ch && e.is_single_byte())
                        .map(|e| e.next());
                    assert_eq!(
                        node.find_transition_char(&engine.edges, ch),
                        via_scan,
                        "node {idx} disagrees for {ch:?}"
                    );
                }
            }
            // Note the threshold is per *node*, not per pattern set: even a dozen patterns earn a
            // table if they all start with different letters, because the root then has eight or
            // more edges. Only a set too narrow to fill the root at all can be sure of none.
            if count <= 4 {
                assert_eq!(
                    tabled,
                    0,
                    "{count} patterns cannot give the root {} edges, \
                     so no node should have earned a table",
                    Node::DENSE_MIN_DEGREE
                );
            }
            if count >= 60 {
                assert!(
                    tabled > 0,
                    "{count} patterns produced no dense table, so the tabled path went untested"
                );
            }
        }
    }
}
