//! Core fuzzy search: the monomorphized BFS over grapheme storage and its helpers.
use crate::grapheme::{AsciiGraphemes, GraphemeStorage};
use crate::structs::{FxHashMap, LimitProfile, Node, NodeLimits, Similarity, State};
use crate::{
    FuzzyAhoCorasick, FuzzyLimits, FuzzyMatch, FuzzyMatches, NumEdits, Pattern, ProfileId,
    SearchError,
};
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use unicode_segmentation::UnicodeSegmentation;

/// Automaton node index (u32 for compact struct packing; >4B nodes is unrealistic).
type NodeIndex = u32;
/// Current position (grapheme index) in the haystack.
type HaystackPos = u32;
/// End grapheme index of the matched span in the haystack. Not derivable from the other state
/// fields — see [`VisitedKey`].
type MatchEnd = u32;

/// Everything the report path needs that does not vary per state or per window.
///
/// Bundled so that reporting is one `#[inline]` method callable from more than one place — the BFS
/// and the exact-chain walk both report, and the logic has to stay identical between them — without
/// duplicating 70-odd lines of scoring that would then be free to drift apart.
///
/// `best` is deliberately *not* a field. Held as one, it moved behind a `&mut` and cost 9% on a
/// 500-pattern corpus: the caller's local stopped being promotable and the map's internals spilled.
/// Passing it as an argument keeps it an ordinary local in the caller.
struct ReportCtx<'a, 't, 'g, G> {
    engine: &'a FuzzyAhoCorasick,
    /// The edit-limit profile the search runs under.
    profile: &'a LimitProfile,
    haystack: &'a str,
    /// Separate lifetime from `'a` on purpose: `text_chars` does not outlive the search, and
    /// forcing it to `'a` would tie it to the returned matches' lifetime and fail to borrow-check.
    text_chars: &'t [char],
    graphemes: &'g G,
    similarity_threshold: f32,
}

// `too_many_arguments` is allowed on both report methods deliberately. Bundling the per-state
// arguments into a `ReportState` struct is what clippy asks for, and it measured **4.4% slower** on
// a 500-pattern corpus (13 paired rounds, 0/13 pairs in favour): at this call site the struct is
// built and immediately destructured, and the scalar form stays in registers where the struct form
// does not. A lint suggestion is not automatically an improvement, so the arguments stay flat and
// the warning is silenced with this reason rather than obeyed.
#[allow(clippy::too_many_arguments)]
impl<'a, G: GraphemeStorage> ReportCtx<'a, '_, '_, G> {
    /// Offer the patterns ending at a state to `best`, keeping the best-scoring one per span.
    ///
    /// A no-op when the state ends no pattern. `start_byte` is fixed for the window rather than
    /// taken from the state, because a matched span always begins at the window's start.
    ///
    /// Generic over `MAX_EDITS_FAST` so that the limit test below is the same const-folded one the
    /// inline version had, rather than a runtime branch: at `255` some pattern carries its own
    /// limits and the per-pattern check applies, and otherwise a state simply cannot have spent
    /// more than the global budget.
    #[inline]
    fn report<const MAX_EDITS_FAST: u8>(
        &self,
        best: &mut FxHashMap<(usize, usize, usize), FuzzyMatch<'a>>,
        output: &[u32],
        start_byte: usize,
        matched_end: u32,
        penalties: f32,
        edits: NumEdits,
        packed_counts: u32,
    ) {
        // Almost every state ends no pattern — a node only carries `output` if some pattern is
        // exactly as long as its depth, so with patterns of length 11 every node above depth 10 is
        // empty — and for a long-pattern set the whole scoring body below is dead code for the
        // overwhelming majority of states. It is therefore kept out of line, with just the
        // emptiness test inlined here.
        //
        // Both halves matter. Inlining the body into the state loop cost 12% on a 500-pattern
        // corpus: it is far too large for LLVM's inliner, so `report` stopped being inlined at all
        // and *every* state paid a call. Splitting it makes this wrapper trivially inlinable, so
        // the call is only made by states that can actually report something.
        if output.is_empty() {
            return;
        }
        self.report_slow::<MAX_EDITS_FAST>(
            best,
            output,
            start_byte,
            matched_end,
            penalties,
            edits,
            packed_counts,
        );
    }

    /// The scoring and hash-map update behind [`Self::report`]. Out of line on purpose; see there.
    fn report_slow<const MAX_EDITS_FAST: u8>(
        &self,
        best: &mut FxHashMap<(usize, usize, usize), FuzzyMatch<'a>>,
        output: &[u32],
        start_byte: usize,
        matched_end: u32,
        penalties: f32,
        edits: NumEdits,
        packed_counts: u32,
    ) {
        let insertions = (packed_counts & 0xFF) as NumEdits;
        let deletions = ((packed_counts >> 8) & 0xFF) as NumEdits;
        let substitutions = ((packed_counts >> 16) & 0xFF) as NumEdits;
        let swaps = ((packed_counts >> 24) & 0xFF) as NumEdits;
        // The span's end, and hence the text slice, is a property of the state rather than of the
        // individual pattern ending here, so it is computed once for the whole `output` list.
        let end_byte = if (matched_end as usize) < self.text_chars.len() {
            self.graphemes.gs_byte_offset(matched_end as usize)
        } else {
            self.haystack.len()
        };
        let text = &self.haystack[start_byte..end_byte];
        for &pattern_index in output {
            let pattern_index = pattern_index as usize;
            if MAX_EDITS_FAST != 255 {
                if edits > MAX_EDITS_FAST {
                    continue;
                }
            } else if !self.profile.within_limits(
                self.profile.pattern_limits[pattern_index].as_ref(),
                edits,
                insertions,
                deletions,
                substitutions,
                swaps,
            ) {
                continue;
            }
            let key = (start_byte, end_byte, pattern_index);

            let total = self.engine.patterns[pattern_index].grapheme_len as f32;

            let similarity =
                (total - penalties) / total * self.engine.patterns[pattern_index].weight;

            if similarity < self.similarity_threshold {
                continue;
            }

            best.entry(key)
                .and_modify(|entry| {
                    if similarity > entry.similarity {
                        *entry = FuzzyMatch {
                            insertions,
                            deletions,
                            substitutions,
                            edits,
                            swaps,
                            pattern_index,
                            start: start_byte,
                            end: end_byte,
                            pattern: &self.engine.patterns[pattern_index],
                            similarity,
                            text,
                        };
                    }
                })
                .or_insert_with(|| FuzzyMatch {
                    insertions,
                    deletions,
                    substitutions,
                    edits,
                    swaps,
                    pattern_index,
                    start: start_byte,
                    end: end_byte,
                    pattern: &self.engine.patterns[pattern_index],
                    similarity,
                    text,
                });
        }
    }
}

// Counts states the search expands, per thread. Test-only; read by
// `property::one_edit_state_space_stays_bounded_without_the_dedup_table`. Thread-local because
// `cargo test` runs tests concurrently, and a shared counter would mix other tests' states into the
// measurement and make it meaningless.
#[cfg(test)]
thread_local! {
    pub(crate) static STATES_EXPANDED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The letters bound of a fuzzy search (see `search_unsorted_impl`) is computed when the automaton
/// has no more nodes than this for each grapheme of the text: filling its table takes time in
/// proportion to the nodes, the search to the text.
const LETTER_BOUND_NODES_PER_GRAPHEME: usize = 256;
/// A larger automaton has the table filled once the search has shown it to pay: when the states
/// its windows are projected to take, times this, reach the table's cells. A cell costs about a
/// nanosecond to fill and a state tens of them, so the table is then a small part of the work.
const LETTER_BOUND_STATES_PER_CELL: usize = 8;
/// A window is searched again with the table once the states the search has expanded without it,
/// times this, reach its cells. A cell costs about a nanosecond to fill and a state on an
/// automaton that large some tens of them, so the table then costs about twice what has been
/// spent: early enough to save most of a heavy first window, late enough that a search a few
/// thousand states long (strict limits on the same automaton) never fills it.
const LETTER_BOUND_SPENT_PER_CELL: usize = 128;
/// Nor more cells than this (16 MiB of them), whatever the search: the table is per search, and
/// searches may run in parallel. An automaton of 100k nodes and a text of 15 letters take 1.6M.
const LETTER_BOUND_MAX_CELLS: usize = 1 << 22;
/// The margins of the letters bound: its costs are taken a little low and the penalties compared
/// a little high, as the bound and a match's penalties are sums made in different orders.
const LETTER_BOUND_COST_MARGIN: f32 = 0.9999;
/// The lengths of the stretches of text the windowed letters bound is worked out for (see
/// [`FuzzyAhoCorasick::letter_bound`]), beside the whole rest of the text. A step of two measured
/// best: each length is a row per node to fill, and a coarser ladder drops fewer states.
const LETTER_BOUND_WINDOWS: [usize; 8] = [2, 4, 6, 8, 10, 12, 14, 18];
/// The windowed table is filled once the search has expanded this many states, and one more for
/// each so many of the table's cells: a search over before that is cheaper than the table (two
/// microseconds, and a quarter of a nanosecond a cell), one that goes on has most of its states
/// still ahead.
const LETTER_WINDOWS_SPENT: usize = 64;
const LETTER_WINDOWS_CELLS_PER_STATE: usize = 512;
/// Nor is it filled where no pattern may take this many edits: a window then takes few states,
/// whatever the text, and the table costs more than they do.
const LETTER_WINDOWS_MIN_EDITS: usize = 3;
#[cfg(test)]
thread_local! {
    /// How many windowed tables this thread's searches have filled.
    pub(crate) static WINDOWED_FILLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
const LETTER_BOUND_SLACK: f32 = 1e-4;

/// Whether the per-window state-dedup table is worth building, as a compile-time constant.
///
/// This is the hottest structure in the search -- one hash probe per expanded state -- and measured
/// against a 250 KiB / 500-pattern corpus, the probe is ~36% of the fuzzy path. So it is only built
/// where it can pay for itself.
///
/// It is not needed for an exact search (`MAX_EDITS_FAST == 0`), where the walk is a pure trie
/// traversal and every state sits on a distinct path. That has always been folded away.
///
/// It is also not needed at a budget of exactly **one** edit, which is the argument this predicate
/// exists to encode. Two things have to be true for that, and they are different things:
///
/// * *Collapsing duplicates is optional.* Two states agreeing on node, span and per-type edit counts
///   have identical futures, so expanding both produces the same results -- the table is a pure
///   optimisation, and dropping it changes work, never answers. (It is not the case that nothing ever
///   collapses at one edit: deleting pattern character `p` and deleting `p + 1` walk the same trie
///   path, because a deletion advances the pattern without consuming text, and can land on the same
///   node, position, span end and counts. Measured, it collapses a small but non-zero fraction.)
/// * *The state space is bounded.* This is the part that matters. Collapsing matters only because
///   insertions and deletions otherwise reach one position by exponentially many orderings, which is
///   unbounded in the haystack length. At a budget of one there are at most `O(m)` ways to place the
///   single edit along a pattern of `m` graphemes and then follow an exact chain, so a window's state
///   count depends on the pattern, not the input, and the total stays linear in the haystack. At a
///   budget of two it is `O(m^2)`, at six it is `O(m^7)`, and that is where the table earns its keep.
///
/// `property::one_edit_state_space_stays_bounded_without_the_dedup_table` checks the second point
/// directly, so widening this gate past one edit would fail rather than quietly explode.
///
/// A single-grapheme mapping is the one exception at a budget of one, and it is why the predicate
/// also requires `!MAPPINGS`: a one-to-one rule maps its haystack grapheme onto a different pattern
/// grapheme in a single step, landing on exactly the state the root's substitution loop would have
/// produced for that edge. A free (`score == 1.0`) mapping then collapses a costlier substitution --
/// different penalties, so this one is about picking the better alignment rather than about a bounded
/// state space. Rare, and cheap to keep correct.
const fn dedup_needed(max_edits_fast: u8, mappings: bool) -> bool {
    max_edits_fast > 1 || mappings
}

/// Key for the per-window state-dedup map: automaton position, the end of the matched span, and the
/// four per-edit-type counts packed into one `u32` (one byte each). Two states with equal keys behave
/// identically going forward, so only the lowest-penalty one needs expanding.
///
/// The span *start* is absent because it carries no information: it is always the current window's
/// start, so every state in a window agrees on it. The table is reset per window by epoch stamping,
/// so entries from another window cannot collide with it. See the `debug_assert` where
/// `matched_start_next` is computed, which is what makes that claim checkable rather than believed.
///
/// The span *end* has to be in the key, and it is *not* recoverable from the other fields. The
/// tempting shortcut is that it is a function of `j` and the insertion count, since `matched_end`
/// advances on exact / substitution / swap / mapping but not on an insertion. That is wrong: it
/// equals `j` minus the insertions taken *after* the last alignment, so two paths can reach the same
/// `j` with the same insertion count at different ends. For pattern `"yx"` on `"ybyyya"` at
/// `edits(2)`, `E I S` ends at `matched_end == 6` and `E S I` at `5`, both at penalty 1.95, and they
/// key identically without it — collapsing them silently drops one of the two matches. (A property
/// test against a brute-force reference caught this; the invariant it was justified by is false.)
///
/// The custom `Hash` impl packs the four fields into two `u64`s, so the whole key costs two
/// `FxHash` rounds (two dependent multiply chains) instead of one per field.
#[derive(Clone, Copy, PartialEq, Eq)]
struct VisitedKey {
    node: NodeIndex,
    j: HaystackPos,
    matched_end: MatchEnd,
    packed_counts: u32,
}

impl Hash for VisitedKey {
    #[inline]
    fn hash<H: Hasher>(&self, hasher: &mut H) {
        hasher.write_u64(u64::from(self.node) | (u64::from(self.j) << 32));
        hasher.write_u64(u64::from(self.matched_end) | (u64::from(self.packed_counts) << 32));
    }
}

// A line per expanded state, for debugging the search by hand: build with
// `RUSTFLAGS="--cfg fuzzy_trace"`. Not tied to `cfg(test)`: the sweeps expand millions of states,
// and libtest holds a test's captured output in memory until it ends -- gigabytes of it.
#[allow(unused_macros)]
#[cfg(fuzzy_trace)]
macro_rules! trace {
    ($($arg:tt)*) => { println!($($arg)*); };
}
#[allow(unused_macros)]
#[cfg(not(fuzzy_trace))]
macro_rules! trace {
    ($($arg:tt)*) => {};
}

/// The letters bound of a search: see [`FuzzyAhoCorasick::letter_bound`].
#[derive(Default)]
struct LetterBound {
    /// Per node and column: the most a state there can have spent and still complete a match.
    slack: Vec<f32>,
    /// Per position of the text (its length included): the column of the suffix from there.
    column_of: Vec<u32>,
    columns: usize,
}

impl FuzzyAhoCorasick {
    /// What a state at each node can afford, given the letters the rest of the text lacks: the
    /// most a pattern completed from the node tolerates at `similarity_threshold`, less what
    /// its remaining letters absent from the text's suffix cost at least. The columns are the
    /// distinct sets of letters the suffixes of `text_chars` lack.
    ///
    /// A letter is a grapheme's `char` ([`grapheme_char`](crate::structs::grapheme_char)). An edge
    /// of a single-`char` grapheme can be taken exactly only at a grapheme of the text that is that
    /// same `char`, so whether the rest of the text has its letter is decided exactly. An edge of
    /// several `char`s ([`MULTI_CHAR`]) may be taken exactly at any such grapheme of the text,
    /// which the `char` does not tell apart, so it is taken to be present everywhere and to cost
    /// nothing: the bound stays a bound, only a looser one.
    ///
    /// With `windows`, a letter need not be absent from the whole rest of the text to cost: the
    /// rest of a pattern, `m` graphemes of it, is matched within the next `m + k` of the text,
    /// where `k` is the insertions the match still takes -- each grapheme of the pattern takes at
    /// most one of the text, and so does each insertion. So a state affords the most, over `k`, of
    /// what its patterns tolerate less `k` insertions and less the letters absent from that
    /// stretch. It is worked out for a ladder of stretch lengths ([`LETTER_BOUND_WINDOWS`]) rather
    /// than each: a node takes the shortest that holds its reach for free, and each longer one
    /// for the insertions that get past the one before it; a pattern below the node that is
    /// shorter than its reach only has a stretch longer than it needs. There is then a column per
    /// position of the text. In a text of several words searched for words, this is what keeps
    /// the letters of the other words from counting for a pattern they are out of reach of.
    #[inline(never)]
    fn letter_bound(
        &self,
        text_chars: &[char],
        similarity_threshold: f32,
        windows: bool,
    ) -> Option<LetterBound> {
        use crate::structs::MULTI_CHAR;
        let mut column_of: Vec<u32> = vec![0; text_chars.len() + 1];
        // The suffixes of the text, from the empty one: a letter is absent from them up to the
        // column where it first appears (`present_from`), and present from there on. ASCII in an
        // array, the rest -- a handful of letters in any one text -- in a map.
        let mut present_ascii = [u32::MAX; 128];
        let mut present_other: FxHashMap<char, u32> = FxHashMap::default();
        // The letters of the text, each once: what an absent letter may be substituted for.
        let mut present: Vec<char> = Vec::new();
        let mut columns = 1usize;
        for (j, &ch) in text_chars.iter().enumerate().rev() {
            let first = match present_ascii.get_mut(ch as usize) {
                Some(first) => first,
                None => present_other.entry(ch).or_insert(u32::MAX),
            };
            if *first == u32::MAX {
                *first = columns as u32;
                present.push(ch);
                columns += 1;
            }
            column_of[j] = (columns - 1) as u32;
        }
        let present_from = |letter: char| -> usize {
            if letter == MULTI_CHAR {
                return 0;
            }
            let first = match present_ascii.get(letter as usize) {
                Some(&first) => first,
                None => present_other.get(&letter).copied().unwrap_or(u32::MAX),
            };
            (first as usize).min(columns)
        };
        // What a letter the text has none left of costs at least: deleted, or substituted
        // for the letter of the text most like it. Worked out for the letters met only, and
        // a little low, as a bound that is summed in another order than a match's penalties.
        let mut missing_ascii = [f32::NAN; 128];
        let mut missing_other: FxHashMap<char, f32> = FxHashMap::default();
        let mut cost_of = |letter: char| -> f32 {
            let cached = match missing_ascii.get_mut(letter as usize) {
                Some(cost) => cost,
                None => missing_other.entry(letter).or_insert(f32::NAN),
            };
            if cached.is_nan() {
                let mut least = self.penalties.deletion;
                for &other in &present {
                    if other == letter {
                        continue;
                    }
                    let sim = similarity_of(self.similarity, letter, other);
                    if sim >= self.min_symbol_similarity {
                        least = least.min(self.penalties.substitution * (1.0 - sim));
                    }
                }
                *cached = least.max(0.0) * LETTER_BOUND_COST_MARGIN;
            }
            *cached
        };
        let plan = self
            .fill_plan
            .get_or_init(|| crate::structs::FillPlan::new(&self.nodes, &self.patterns))
            .as_ref()?;
        if windows {
            #[cfg(test)]
            WINDOWED_FILLS.with(|fills| fills.set(fills.get() + 1));
            // The classes of stretches: one per length of the ladder that some pattern's rest
            // is not well within, and the whole rest of the text. `table` has a row per node and
            // class -- what the node's patterns tolerate less their letters absent from the
            // stretch of that length from each position -- and `letter_rows` what each letter
            // costs there. A node needs no class shorter than its own reach, nor do its
            // ancestors, whose reach is longer: those rows are left unfilled.
            let reach = plan.reach[0] as usize;
            let lens = &LETTER_BOUND_WINDOWS
                [..LETTER_BOUND_WINDOWS.partition_point(|&len| len <= reach + 2)];
            let classes = lens.len() + 1;
            let cols = text_chars.len() + 1;
            let width = classes * cols;
            let mut letter_rows = vec![0f32; plan.letters.len() * width];
            // How far the next occurrence of the letter is from each position (past any stretch
            // where there is none).
            let mut ahead: Vec<usize> = vec![0; cols];
            for (row, &letter) in letter_rows.chunks_exact_mut(width).zip(plan.letters.iter()) {
                if letter == MULTI_CHAR {
                    continue;
                }
                let cost = cost_of(letter);
                if present_from(letter) >= columns {
                    row.fill(cost);
                    continue;
                }
                let mut next = usize::MAX;
                for (j, ahead) in ahead.iter_mut().enumerate().rev() {
                    if text_chars.get(j) == Some(&letter) {
                        next = j;
                    }
                    *ahead = next.wrapping_sub(j).min(usize::MAX - j);
                }
                for (class, &len) in row.chunks_exact_mut(cols).zip(lens) {
                    for (slot, &ahead) in class.iter_mut().zip(&ahead) {
                        *slot = if ahead >= len { cost } else { 0.0 };
                    }
                }
                for (slot, &ahead) in row[lens.len() * cols..].iter_mut().zip(&ahead) {
                    *slot = if ahead >= cols { cost } else { 0.0 };
                }
            }
            let insertion = self.penalties.insertion * LETTER_BOUND_COST_MARGIN;
            let mut table: Vec<f32> = vec![0.0; self.nodes.len() * width];
            let mut slack: Vec<f32> = vec![0.0; self.nodes.len() * cols];
            for i in (0..self.nodes.len()).rev() {
                let node = plan.nodes[i];
                let children = node.first_child as usize..plan.nodes[i + 1].first_child as usize;
                let reach = plan.reach[i] as usize;
                let first = lens.partition_point(|&len| len < reach);
                let from = first * cols;
                let (head, below) = table.split_at_mut((i + 1) * width);
                let row = &mut head[i * width + from..];
                row.fill(node.own_len - node.own_over_weight * similarity_threshold);
                for c in children {
                    let cost = &letter_rows[plan.nodes[c].letter as usize * width + from..];
                    let child = &below[(c - i - 1) * width + from..(c - i) * width];
                    for ((best, &below), &cost) in row.iter_mut().zip(child).zip(cost) {
                        *best = best.max(below - cost);
                    }
                }
                // What a state here affords: the rest of its pattern lies within the shortest
                // stretch that holds the node's reach, or within a longer one at the price of
                // the insertions it takes to get past the one before.
                let out = &mut slack[i * cols..(i + 1) * cols];
                out.copy_from_slice(&row[..cols]);
                for c in first + 1..classes {
                    let charge = insertion * (lens[c - 1] + 1 - reach) as f32;
                    let wider = &row[(c - first) * cols..(c - first + 1) * cols];
                    for (best, &wider) in out.iter_mut().zip(wider) {
                        *best = best.max(wider - charge);
                    }
                }
            }
            return Some(LetterBound {
                slack,
                column_of: (0..cols as u32).collect(),
                columns: cols,
            });
        }
        // Per letter of the automaton: the columns it is absent from, and what it costs there.
        // On the stack for the usual few dozen letters, as the table of a small automaton is
        // filled for every search.
        let mut cost = |letter: char| {
            let absent_below = present_from(letter);
            let cost = if absent_below > 0 {
                cost_of(letter)
            } else {
                0.0
            };
            (absent_below, cost)
        };
        let mut few = [(0usize, 0.0f32); 64];
        let many: Vec<(usize, f32)>;
        let letter_cost: &[(usize, f32)] = if plan.letters.len() <= few.len() {
            for (slot, &letter) in few.iter_mut().zip(plan.letters.iter()) {
                *slot = cost(letter);
            }
            &few[..plan.letters.len()]
        } else {
            many = plan.letters.iter().map(|&letter| cost(letter)).collect();
            &many
        };
        let mut slack: Vec<f32> = vec![0.0; self.nodes.len() * columns];
        // A child comes after its parent, so one pass from the last node settles every row before
        // its parent reads it.
        for i in (0..self.nodes.len()).rev() {
            let node = plan.nodes[i];
            let children = node.first_child as usize..plan.nodes[i + 1].first_child as usize;
            let (head, below) = slack.split_at_mut((i + 1) * columns);
            let row = &mut head[i * columns..];
            // What the patterns that end here tolerate: their ceiling.
            row.fill(node.own_len - node.own_over_weight * similarity_threshold);
            for c in children {
                let (absent_below, cost) = letter_cost[plan.nodes[c].letter as usize];
                let child = (c - i - 1) * columns;
                let child = &below[child..child + columns];
                for (k, (best, &below)) in row.iter_mut().zip(child).enumerate() {
                    let cost = if k < absent_below { cost } else { 0.0 };
                    *best = best.max(below - cost);
                }
            }
        }
        Some(LetterBound {
            slack,
            column_of,
            columns,
        })
    }
}

/// Similarity of a substituted pair, with the exact-match case short-circuited before the table
/// lookup. A free function so the hot loop can hoist the `&Similarity` out of `&self` (see the
/// locals bound at the top of `search_unsorted_impl`) instead of re-loading it for every candidate
/// edge — the BFS writes to `queue`/`visited`, which the optimiser must assume might alias the
/// engine.
#[inline]
fn similarity_of(similarity: &Similarity, a: char, b: char) -> f32 {
    // A grapheme of several `char`s is similar to nothing: the table is of `char`s, and two such
    // graphemes that are equal take the exact transition, never a substitution.
    if a == crate::structs::MULTI_CHAR || b == crate::structs::MULTI_CHAR {
        0.0
    } else if a == b {
        1.0
    } else {
        similarity.get(a, b)
    }
}

/// Where the exact scan's current position ends, in both units the scan needs: the grapheme index
/// (to derive each reported pattern's start) and the byte offset (the span's exclusive end).
#[derive(Clone, Copy)]
struct ExactEnd {
    grapheme: usize,
    byte: usize,
}

/// One slot of [`DedupTable`]. Key, value and generation stamp live inline so a probe reads a
/// single cache line.
#[derive(Clone, Copy)]
struct DedupSlot {
    /// Window generation this slot was written in. A slot stamped with an older generation is
    /// treated as empty, which is what makes the per-window reset O(1).
    epoch: u32,
    /// Full 64-bit fingerprint of the key. Checked before the key itself so that two distinct keys
    /// landing in the same slot are rejected without touching the 16-byte key.
    hash: u64,
    key: VisitedKey,
    penalty: f32,
}

/// Per-window state-dedup table: open addressing with linear probing over a power-of-two table.
///
/// This is the hottest structure in the search — one probe per expanded state, and 13M of them on
/// a 250 KiB haystack against a 500-pattern automaton — so it is hand-rolled rather than a
/// `HashMap` for three reasons:
/// * **O(1) reset.** Windows are started hundreds of thousands of times per search;
///   `HashMap::clear` memsets the whole control array each time, whereas bumping an epoch
///   invalidates every slot at once.
/// * **A cheaper hash.** One multiply-and-shift, versus two dependent `FxHash` rounds.
/// * **One cache line per probe.** Hashbrown keeps keys and values together but pays for a
///   separate control array and its group-probe bookkeeping; here the stamp, fingerprint, key and
///   penalty are contiguous in a single 32-byte slot.
///
/// The load factor is kept at or below 3/4 by growing, so linear probing stays short.
struct DedupTable {
    slots: Box<[DedupSlot]>,
    /// `slots.len() - 1`; the table length is always a power of two.
    mask: usize,
    /// Current window generation. Starts at 1 so that the all-zero `slots` read as empty.
    epoch: u32,
    /// Slots occupied in the current generation, used to decide when to grow.
    len: usize,
}

impl DedupTable {
    /// Multiplicative constant (Fibonacci hashing) for the slot index.
    const K: u64 = 0x9E37_79B9_7F4A_7C15;

    /// A table sized for `expected` states per window. `expected == 0` builds a table that is never
    /// used (the exact search, which needs no dedup at all).
    fn new(expected: usize) -> Self {
        let slots = expected
            .max(8)
            .checked_next_power_of_two()
            .unwrap_or(1 << 20);
        Self {
            slots: Self::empty_slots(slots),
            mask: slots - 1,
            epoch: 1,
            len: 0,
        }
    }

    /// Discard every entry, in constant time, by advancing the window generation.
    fn next_window(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            // Wrapped past `u32::MAX`: the stamps can no longer distinguish old slots from
            // empty ones, so wipe them. Unreachable in practice (a search is bounded by the
            // haystack's grapheme count), but cheap to keep correct.
            self.slots.iter_mut().for_each(|s| s.epoch = 0);
            self.epoch = 1;
        }
        self.len = 0;
    }

    /// Fingerprint of a key. The key's four `u32`s are folded into two words, mixed with one
    /// multiply, and the *high* half of the product picks the slot (classic Fibonacci hashing, so
    /// the low bits of the inputs still spread). Collisions cannot lose an entry: the full
    /// fingerprint and then the key itself are compared before any slot is overwritten.
    #[inline]
    fn hash_key(key: &VisitedKey) -> u64 {
        let a = u64::from(key.node) | (u64::from(key.j) << 32);
        let b = u64::from(key.matched_end) | (u64::from(key.packed_counts) << 32);
        (a ^ b.rotate_left(29)).wrapping_mul(Self::K)
    }

    /// Record that `key` has been expanded with `penalty`, and report the penalty of a
    /// previously-expanded equal key if it is `<=` the new one.
    ///
    /// The caller skips the state when this returns `Some(seen) <= penalties`: an equal or better
    /// (lower-penalty) state with the same automaton position, span and edit counts was already
    /// expanded, and being identical in every respect that affects the future, its subtree has
    /// been (or is being) explored at least as well. A stored *higher* penalty is overwritten,
    /// since this state is strictly better for the same future.
    #[inline]
    fn probe_and_update(&mut self, key: VisitedKey, penalty: f32) -> Option<f32> {
        let hash = Self::hash_key(&key);
        let mut idx = ((hash >> 32) as usize) & self.mask;
        loop {
            let slot = &mut self.slots[idx];
            if slot.epoch == self.epoch {
                if slot.hash == hash && slot.key == key {
                    if slot.penalty <= penalty {
                        return Some(slot.penalty);
                    }
                    slot.penalty = penalty;
                    return None;
                }
            } else {
                slot.epoch = self.epoch;
                slot.hash = hash;
                slot.key = key;
                slot.penalty = penalty;
                self.len += 1;
                if self.len * 4 > self.slots.len() * 3 {
                    self.grow();
                }
                return None;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    /// Double the table and reinsert the current window's entries, keeping the load factor at or
    /// below 3/4 so linear probes stay short.
    fn grow(&mut self) {
        let old = std::mem::take(&mut self.slots);
        // The length must stay a power of two: `mask = len - 1` is what turns the linear probe
        // into a wrap-around, and that only works if `len` is a power of two.
        self.slots = Self::empty_slots(old.len() * 2);
        self.mask = self.slots.len() - 1;
        self.len = 0;
        for slot in old {
            if slot.epoch == self.epoch {
                self.reinsert(slot);
            }
        }
    }

    /// Insert a known-unoccupied key/value pair during a rehash (no growth check).
    #[inline]
    fn reinsert(&mut self, slot: DedupSlot) {
        let mut idx = ((slot.hash >> 32) as usize) & self.mask;
        while self.slots[idx].epoch == self.epoch {
            idx = (idx + 1) & self.mask;
        }
        self.slots[idx] = DedupSlot {
            epoch: self.epoch,
            ..slot
        };
        self.len += 1;
    }

    /// `len` zeroed slots. An `epoch` of 0 marks them all as empty, which is why the generation
    /// counter starts at 1.
    fn empty_slots(len: usize) -> Box<[DedupSlot]> {
        debug_assert!(
            len.is_power_of_two(),
            "probe mask requires a power-of-two table"
        );
        vec![
            DedupSlot {
                epoch: 0,
                hash: 0,
                key: VisitedKey {
                    node: 0,
                    j: 0,
                    matched_end: 0,
                    packed_counts: 0,
                },
                penalty: 0.0,
            };
            len
        ]
        .into_boxed_slice()
    }
}

/// Edit-limit gates of one profile (see [`LimitProfile`]).
impl LimitProfile {
    /// The edit budget a walk sitting at `node` is gated on: the union over every pattern that
    /// could still be completed from there, not the limits of the single pattern ending at it.
    ///
    /// `None` means no pattern carries its own limits, so the engine-wide limits already describe
    /// every pattern and the per-node table is empty.
    #[inline]
    fn get_node_limits(&self, node: u32) -> Option<&NodeLimits> {
        self.node_limits.get(node as usize)
    }

    /// The five bounds a transition is checked against: the per-node union when patterns carry
    /// their own limits, otherwise the engine-wide limits.
    #[inline]
    fn gate_bounds(&self, node_limits: Option<&NodeLimits>) -> NodeLimits {
        match node_limits {
            Some(l) => *l,
            None => self
                .limits
                .as_ref()
                .map_or_else(NodeLimits::default, FuzzyLimits::effective_bounds),
        }
    }

    /// Check ahead whether an insertion would stay within the allowed limits.
    #[inline]
    fn within_limits_insertion_ahead(
        &self,
        node_limits: Option<&NodeLimits>,
        edits: NumEdits,
        insertions: NumEdits,
    ) -> bool {
        let b = self.gate_bounds(node_limits);
        edits < b.edits && insertions < b.insertions
    }

    /// Check ahead whether a deletion would stay within the allowed limits.
    #[inline]
    fn within_limits_deletion_ahead(
        &self,
        node_limits: Option<&NodeLimits>,
        edits: NumEdits,
        deletions: NumEdits,
    ) -> bool {
        let b = self.gate_bounds(node_limits);
        edits < b.edits && deletions < b.deletions
    }

    /// Check ahead whether a swap (transposition) would stay within the allowed limits.
    #[inline]
    fn within_limits_swap_ahead(
        &self,
        node_limits: Option<&NodeLimits>,
        edits: NumEdits,
        swaps: NumEdits,
    ) -> bool {
        let b = self.gate_bounds(node_limits);
        edits < b.edits && swaps < b.swaps
    }

    /// Check ahead whether a substitution would stay within the allowed limits.
    #[inline]
    fn within_limits_subst(
        &self,
        node_limits: Option<&NodeLimits>,
        edits: NumEdits,
        substitutions: NumEdits,
    ) -> bool {
        let b = self.gate_bounds(node_limits);
        edits < b.edits && substitutions < b.substitutions
    }

    /// General limits check: given all edit counts, returns whether they are
    /// acceptable under either the node-specific limits or the global default.
    #[inline]
    fn within_limits(
        &self,
        limits: Option<&FuzzyLimits>,
        edits: NumEdits,
        insertions: NumEdits,
        deletions: NumEdits,
        substitutions: NumEdits,
        swaps: NumEdits,
    ) -> bool {
        if let Some(max) = limits.or(self.limits.as_ref()) {
            max.edits.is_none_or(|max| edits <= max)
                && max.insertions.is_none_or(|max| insertions <= max)
                && max.deletions.is_none_or(|max| deletions <= max)
                && max.substitutions.is_none_or(|max| substitutions <= max)
                && max.swaps.is_none_or(|max| swaps <= max)
        } else {
            edits == 0 && insertions == 0 && deletions == 0 && substitutions == 0 && swaps == 0
        }
    }
}

/// Fuzzy Aho—Corasick engine
impl FuzzyAhoCorasick {
    /// The limit data of `profile`, or [`SearchError::UnknownProfile`] when this automaton has no
    /// such profile (an id issued by another automaton's builder).
    pub(crate) fn limit_profile(&self, profile: ProfileId) -> Result<&LimitProfile, SearchError> {
        self.profiles
            .get(profile.index())
            .ok_or(SearchError::UnknownProfile {
                profile,
                profiles: self.profiles.len(),
            })
    }

    /// The number of edit-limit profiles: [`ProfileId::DEFAULT`] plus one per
    /// [`FuzzyAhoCorasickBuilder::profile`](crate::FuzzyAhoCorasickBuilder::profile) call.
    #[must_use]
    pub fn profile_count(&self) -> usize {
        self.profiles.len()
    }

    /// Returns the list of patterns the automaton was built with.
    #[must_use]
    pub fn patterns(&self) -> &[Pattern] {
        &self.patterns
    }

    /// Core fuzzy search over the haystack producing raw matches without any global ordering or
    /// overlap resolution. Explores all state transitions (substitutions, swaps, insertions,
    /// deletions) from each grapheme position, keeping the best match per unique
    /// (`start_byte`, `end_byte`, `pattern_index`) span above `similarity_threshold`. The public
    /// [`search`](Self::search) applies ranking/overlap on top of this.
    ///
    /// # Errors
    /// Returns [`SearchError::HaystackTooLarge`] if `haystack` has more than `u32::MAX` grapheme
    /// clusters — see [`search`](Self::search).
    #[inline]
    pub(crate) fn search_raw<'a>(
        &'a self,
        haystack: &'a str,
        similarity_threshold: f32,
        profile: ProfileId,
    ) -> Result<FuzzyMatches<'a>, SearchError> {
        let profile = self.limit_profile(profile)?;
        // With no edit budget at all, the general BFS below degenerates into a trie walk restarted
        // at every start position — O(n x states-per-window) for a job one left-to-right pass does
        // in O(n). Hand those configurations to the single-pass Aho-Corasick scan instead. Skipped
        // when the root itself has output (an empty pattern), whose "match everywhere" semantics
        // the scan does not model.
        if profile.max_edits_fast == 0 && self.nodes[0].output.is_empty() {
            return Ok(if haystack.is_ascii() {
                let g = AsciiGraphemes::new(haystack, self.case_insensitive, self.edge_skip);
                if u32::try_from(g.gs_len()).is_err() {
                    return Err(SearchError::HaystackTooLarge {
                        graphemes: g.gs_len(),
                    });
                }
                self.search_exact(haystack, similarity_threshold, &g)
            } else {
                let g = self.build_unicode_graphemes(haystack);
                if u32::try_from(g.gs_len()).is_err() {
                    return Err(SearchError::HaystackTooLarge {
                        graphemes: g.gs_len(),
                    });
                }
                self.search_exact(haystack, similarity_threshold, &g)
            });
        }
        // Precompute a Vec<char> for the text so search_unsorted_impl can use direct slice
        // indexing instead of the GraphemeStorage::gs_first_char method (which has a match on
        // the enum discriminant, albeit predictable). This eliminates the enum dispatch overhead
        // in the hot loop (~2 calls per expanded state).
        Ok(if haystack.is_ascii() {
            let g = AsciiGraphemes::new(haystack, self.case_insensitive, self.edge_skip);
            if u32::try_from(g.gs_len()).is_err() {
                return Err(SearchError::HaystackTooLarge {
                    graphemes: g.gs_len(),
                });
            }
            let text_chars: Vec<char> = (0..g.gs_len()).map(|i| g.gs_first_char(i)).collect();
            if self.mappings.is_empty() {
                match profile.max_edits_fast {
                    1 => self.search_unsorted_impl::<false, true, 1, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    2 => self.search_unsorted_impl::<false, false, 2, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    3 => self.search_unsorted_impl::<false, false, 3, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    4 => self.search_unsorted_impl::<false, false, 4, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    5 => self.search_unsorted_impl::<false, false, 5, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    6 => self.search_unsorted_impl::<false, false, 6, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    _ => self.search_unsorted_impl::<false, false, 255, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                }
            } else {
                match profile.max_edits_fast {
                    1 => self.search_unsorted_impl::<true, true, 1, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    2 => self.search_unsorted_impl::<true, false, 2, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    3 => self.search_unsorted_impl::<true, false, 3, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    4 => self.search_unsorted_impl::<true, false, 4, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    5 => self.search_unsorted_impl::<true, false, 5, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    6 => self.search_unsorted_impl::<true, false, 6, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    _ => self.search_unsorted_impl::<true, false, 255, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                }
            }
        } else {
            let g = self.build_unicode_graphemes(haystack);
            if u32::try_from(g.gs_len()).is_err() {
                return Err(SearchError::HaystackTooLarge {
                    graphemes: g.gs_len(),
                });
            }
            let text_chars: Vec<char> = (0..g.gs_len()).map(|i| g.gs_first_char(i)).collect();
            if self.mappings.is_empty() {
                match profile.max_edits_fast {
                    1 => self.search_unsorted_impl::<false, true, 1, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    2 => self.search_unsorted_impl::<false, false, 2, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    3 => self.search_unsorted_impl::<false, false, 3, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    4 => self.search_unsorted_impl::<false, false, 4, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    5 => self.search_unsorted_impl::<false, false, 5, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    6 => self.search_unsorted_impl::<false, false, 6, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    _ => self.search_unsorted_impl::<false, false, 255, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                }
            } else {
                match profile.max_edits_fast {
                    1 => self.search_unsorted_impl::<true, true, 1, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    2 => self.search_unsorted_impl::<true, false, 2, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    3 => self.search_unsorted_impl::<true, false, 3, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    4 => self.search_unsorted_impl::<true, false, 4, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    5 => self.search_unsorted_impl::<true, false, 5, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    6 => self.search_unsorted_impl::<true, false, 6, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                    _ => self.search_unsorted_impl::<true, false, 255, _>(
                        haystack,
                        similarity_threshold,
                        &g,
                        &text_chars,
                        profile,
                    ),
                }
            }
        })
    }

    /// Single-pass exact search: a classic Aho-Corasick scan over the grapheme stream.
    ///
    /// Used when `max_edits_fast == 0`, where the general BFS is a pure trie walk restarted at
    /// every start position. That costs O(n x states-per-window); this is O(n) amortised, because
    /// the automaton's failure links carry the partial match across positions instead of
    /// rediscovering it. Measured on a 250 KiB haystack with 4 patterns: 15.8 ns/byte down to
    /// ~1.7, which is parity with the purpose-built `aho-corasick` crate (1.6 ns/byte).
    ///
    /// The builder already propagates each node's `output` along the failure chain, so a node's
    /// output list is exactly the set of patterns that are suffixes of the text consumed so far.
    /// Each is reported at its own span `[end - grapheme_len, end)`, which is where this also
    /// becomes *more* correct than the BFS: restarting at each start position, the walk consults
    /// the fail-propagated output of a node it reached by consuming more graphemes than the
    /// pattern has, so a pattern that is a suffix of a longer match gets reported a second time
    /// at the walker's whole span — `"cd"` came back as `[0,4)` / `"abcd"` for the patterns
    /// `["abcd", "cd"]` on `"abcd"`. A single pass knows each pattern's length, so it reports the
    /// real span only, and that spurious match disappears.
    fn search_exact<'a, G: GraphemeStorage>(
        &'a self,
        haystack: &'a str,
        similarity_threshold: f32,
        graphemes: &G,
    ) -> FuzzyMatches<'a> {
        let text_len = graphemes.gs_len();
        if text_len == 0 {
            return FuzzyMatches {
                haystack,
                inner: vec![],
            };
        }
        let mut inner: Vec<FuzzyMatch> = Vec::new();

        let nodes = &self.nodes;
        // Hoisted: whether any pattern is a proper suffix of another, and so whether a failure
        // ancestor can have output of its own. False for all but the most nested pattern sets.
        let has_suffix_patterns = self.has_suffix_patterns;
        let mut state: u32 = 0;
        let mut i = 0;
        while i < text_len {
            // When no match is in progress (`state` is the root), a grapheme with no outgoing
            // root edge cannot start one, and consuming it would leave the state at the root
            // anyway. Skip the whole run of such graphemes in one go. This is the same
            // first-occurrence prefilter `aho-corasick` and `regex` apply, and it is what closes
            // most of the remaining gap to them on text where matches are sparse.
            if state == 0 {
                i = graphemes.gs_skip_unstartable(i);
                if i >= text_len {
                    break;
                }
            }
            let ch = graphemes.gs_first_char(i);
            // Whether the grapheme is an ASCII byte, which the edge bitmap can answer for. An
            // ASCII first `char` is not enough: it may begin a longer grapheme (`a` with a
            // combining accent), which has an edge of its own.
            let ch_ascii = (ch as u32) < 128 && (G::SINGLE_BYTE || graphemes.gs_text(i).len() == 1);
            // Advance one grapheme, descending failure links until some state has a transition on
            // `ch` (or we fall off the root, which matches the empty string). Amortised O(1):
            // every failure-link step strictly decreases the state's depth, and each successful
            // transition increases it by one.
            loop {
                let node = &nodes[state as usize];
                // O(1) reject before the edge scan: on real text nearly every transition misses,
                // and the bitmap answers "does this state have an edge for this ASCII char?"
                // exactly (see `Node::edge_bits`). Non-ASCII `ch` has no bit and always scans.
                if ch_ascii && (node.edge_bits >> (ch as u32)) & 1 == 0 {
                    if state == 0 {
                        break;
                    }
                    state = node.fail;
                    continue;
                }
                if let Some(next) = graphemes.gs_find_transition(node, i, ch) {
                    state = next;
                    break;
                }
                if state == 0 {
                    break;
                }
                state = node.fail;
            }

            // Report every pattern ending at this position. Kept out of line so that the common
            // position -- no pattern ends here -- costs one test and no extra code in the loop body.
            //
            // `output` holds only the patterns that end at their own node, so a pattern that is a
            // *suffix* of the consumed text lives on a failure ancestor; `report_exact_at` walks
            // the chain for those when the engine says any exist. When none do -- the usual case --
            // the reached node is the only candidate and the walk is skipped entirely.
            if !nodes[state as usize].output.is_empty() || has_suffix_patterns {
                let end_grapheme = i + 1;
                let end_byte = if end_grapheme == text_len {
                    haystack.len()
                } else {
                    graphemes.gs_byte_offset(end_grapheme)
                };
                self.report_exact_at(
                    haystack,
                    graphemes,
                    similarity_threshold,
                    ExactEnd {
                        grapheme: end_grapheme,
                        byte: end_byte,
                    },
                    state,
                    &mut inner,
                );
            }
            i += 1;
        }

        // No dedup pass is needed, and this is worth spelling out: the span of a reported pattern
        // is `(end - grapheme_len, end)`, so `(start, end, pattern_index)` is in bijection with
        // `(end, pattern_index)`. The loop visits each end position once and each node's `output`
        // holds no duplicate indices, so every pushed match is a distinct key — the general
        // search's `(start, end, pattern)` -> best-penalty map has nothing to merge here. The
        // output is therefore in ascending end order, which `search_unsorted` leaves unspecified
        // and every ranked/overlap-resolved order sorts anyway.
        FuzzyMatches { haystack, inner }
    }

    /// Append every match of the exact scan that ends at `end`.
    ///
    /// Out of line on purpose: the exact scan's inner loop is the hot path for large haystacks, and
    /// most positions report nothing, so this body should not sit in it.
    #[inline(never)]
    fn report_exact_at<'a, G: GraphemeStorage>(
        &'a self,
        haystack: &'a str,
        graphemes: &G,
        similarity_threshold: f32,
        end: ExactEnd,
        state: u32,
        inner: &mut Vec<FuzzyMatch<'a>>,
    ) {
        let nodes = &self.nodes;
        let mut reporter = state;
        while reporter != 0 {
            let node = &nodes[reporter as usize];
            for &pattern_index in &node.output {
                let pattern = &self.patterns[pattern_index as usize];
                // No edits are permitted on this path, so every match scores exactly its weight.
                let similarity = pattern.weight;
                if similarity < similarity_threshold {
                    continue;
                }
                // A reported pattern ends at this position, so its length can never exceed the
                // graphemes consumed and this cannot underflow.
                let start_byte = graphemes.gs_byte_offset(end.grapheme - pattern.grapheme_len);
                inner.push(FuzzyMatch {
                    insertions: 0,
                    deletions: 0,
                    substitutions: 0,
                    edits: 0,
                    swaps: 0,
                    pattern_index: pattern_index as usize,
                    start: start_byte,
                    end: end.byte,
                    pattern,
                    similarity,
                    text: &haystack[start_byte..end.byte],
                });
            }
            if !self.has_suffix_patterns {
                // Nothing inherits through failure links, so the reached node was the only
                // candidate.
                break;
            }
            reporter = node.fail;
        }
    }

    /// Build the `Vec<(usize, Cow<str>)>` grapheme list for non-ASCII haystacks.
    fn build_unicode_graphemes<'a>(&'a self, haystack: &'a str) -> Vec<(usize, Cow<'a, str>)> {
        let folding = self.folding();
        // A folded copy is allocated only for a grapheme that folding changes; spaces, digits,
        // punctuation and already-lowercase ASCII letters — the bulk of typical text — are
        // borrowed.
        haystack
            .grapheme_indices(true)
            .map(|(byte, g)| (byte, folding.fold(g)))
            .collect()
    }

    fn search_unsorted_impl<
        'a,
        const MAPPINGS: bool,
        const WINDOW_SKIP: bool,
        const MAX_EDITS_FAST: u8,
        G: GraphemeStorage,
    >(
        &'a self,
        haystack: &'a str,
        similarity_threshold: f32,
        graphemes: &G,
        text_chars: &[char],
        profile: &'a LimitProfile,
    ) -> FuzzyMatches<'a> {
        if text_chars.is_empty() {
            return FuzzyMatches {
                haystack,
                inner: vec![],
            };
        }
        // Grapheme count as `u32` for comparisons against the `u32` state positions. The public
        // `search_unsorted` has already rejected haystacks whose grapheme count exceeds `u32::MAX`,
        // so this cast never truncates.
        let text_len = text_chars.len() as u32;

        // Keyed by (start_byte, end_byte, pattern_index). Uses the fast FxHash hasher instead of
        // the default SipHash: keys are small integer tuples looked up on every accepted match.
        let mut best: FxHashMap<(usize, usize, usize), FuzzyMatch> = FxHashMap::default();
        // Reserve only a token amount. `best` holds one entry per accepted match span, and an entry
        // is ~90 bytes (a 24-byte key plus the full `FuzzyMatch`), so sizing the table off the
        // pattern count is a bad proxy: a 500-pattern automaton used to reserve ~90 KiB per search
        // call even when the search finds nothing at all. The overwhelming majority of searches
        // return a handful of matches, and growing from a small table costs a couple of rehashes
        // against a search that has already done thousands of expansions. `reserve` is a capacity
        // hint only — results are unaffected.
        best.reserve(8);

        // Pre-allocate the queue. A state's count per window is bounded by the search's branching
        // factor, not by the haystack, so this is deliberately small: capping it by the haystack
        // length keeps short inputs from paying for a large allocation they can never use, while
        // long ones still get the default. `reserve` is a capacity hint only.
        let mut queue: Vec<State> = Vec::with_capacity(
            self.beam_width
                .unwrap_or(128)
                .min(16usize.saturating_add(text_len as usize)),
        );

        // Visited set for state deduplication, reused (reset) per start window. Insertions and
        // deletions can reach the same automaton position via exponentially many distinct paths;
        // without dedup this BFS explodes in time and memory on long haystacks. Two states that
        // agree on automaton position, matched span, and per-edit-type counts behave identically
        // in the future, so only the lowest-penalty one needs to be expanded.
        //
        // With `MAX_EDITS_FAST == 0` the search is a pure trie walk: only exact transitions fire,
        // and a trie node has exactly one path from the root, so every state in a window sits on a
        // distinct path and the table can never report a duplicate. Every use below is therefore
        // behind a `MAX_EDITS_FAST != 0` const guard, which compiles the exact search down to no
        // hashing and no per-window reset at all — it used to pay a hash insert for every start
        // position, which was pure overhead. (The table itself is still built, so a tiny allocation
        // remains; making it conditional on the const generic measured *slower* everywhere, the
        // extra branch on the state loop costing more than the one small allocation saves.)
        // `dedup_needed` is a `const fn` called with two const generics, so this is a compile-time
        // constant and every `if dedup` below is eliminated before codegen -- the exact and one-edit
        // searches carry no hashing and no per-window reset at all, not a runtime branch.
        let dedup = dedup_needed(MAX_EDITS_FAST, MAPPINGS);
        let mut visited = DedupTable::new(if dedup {
            // Size for the states one window is expected to expand. The dead-end filter keeps
            // that well below the raw branching factor, and the table grows itself if a window
            // turns out to be wider, so this only has to avoid the first few rehashes.
            let cap = match MAX_EDITS_FAST {
                1 => 64,
                2 => 128,
                _ => 256,
            };
            (text_len as usize * 4).clamp(16, cap).next_power_of_two()
        } else {
            // Never probed: the exact and one-edit searches need no dedup (see `dedup_needed`).
            0
        });

        // Global penalty ceiling, used for the cheap push-time guards below: a state carrying more
        // penalty than this can never reach the threshold. The root reaches every pattern, so its
        // per-node coefficients give exactly the global bound (longest/heaviest pattern). See
        // `Node::prune_len` for the derivation.
        let root = &self.nodes[0];
        let max_penalties = root.prune_len - root.prune_len_over_weight * similarity_threshold;
        // Per-substitution similarity floor (0.0 = no floor); hoisted out of the hot loop.
        let min_symbol_similarity = self.min_symbol_similarity;
        // Fast-path edit ceiling: MAX_EDITS_FAST is a const generic so the compiler can
        // eliminate the `!= 255` checks and dead-code the `else` (within_limits) branches.
        // `255` disables the fast path; otherwise the hot loop checks `edits <= MAX_EDITS_FAST`
        // (or `<` for ahead-checks) instead of calling `within_limits_*`.
        let has_pattern_limits = profile.has_pattern_limits;
        // The rest of the engine's immutable configuration, hoisted into locals. `self` is only
        // ever shared-borrowed here, but the BFS writes to `queue`/`visited` and the optimiser has
        // to assume those writes might alias the engine, so each access would otherwise be a
        // re-load from memory — once per expanded state, for a handful of fields the loop reads
        // repeatedly. Binding them up front keeps them in registers.
        //
        // Named `trie` rather than `nodes` because the debug-only `notes` bindings below shadow
        // closely enough to trip `clippy::similar_names`, and `trie` is what the automaton is
        // called everywhere else anyway.
        let trie = &self.nodes;
        let pen = &self.penalties;
        let similarity = self.similarity;
        // Whether an edge may be looked up by the first `char` of a text grapheme: only when that
        // `char` is the whole grapheme, on both sides. Otherwise the grapheme is looked up whole —
        // `a` with a combining accent is not the `a` it begins with.
        let char_edges = !MAPPINGS && self.single_char_edges;
        // The transition from `node` on the text's grapheme at `idx`, and whether there is one:
        // by its `char` where that is exact (`char_edges`), sparing the multi-byte graphemes of a
        // text outside ASCII a hash lookup of their `&str` each.
        macro_rules! transition {
            ($node:expr, $idx:expr) => {{
                let idx: usize = $idx;
                if char_edges {
                    $node.find_transition_char_no_mappings(text_chars[idx])
                } else {
                    graphemes.gs_find_transition($node, idx, text_chars[idx])
                }
            }};
        }
        macro_rules! has_edge {
            ($node:expr, $idx:expr) => {{
                let idx: usize = $idx;
                if char_edges {
                    $node.has_edge_char(text_chars[idx])
                } else {
                    $node.has_matching_edge_grapheme(graphemes.gs_text(idx))
                }
            }};
        }

        // 2-gram window skip for 1-edit search: precompute bitmaps of root edge chars
        // (first chars) and root children's edge chars (second chars). A window can only
        // yield a match if text[start] is a first or second char (exact match or deletion),
        // or text[start+1] is a second char (substitution dead-end filter passes). This
        // skips ~70% of windows for typical inputs, saving the visited-check + edge-scan
        // overhead for non-matching windows. Only applies when: exactly 1 edit, no
        // multi-char mappings, root has no output (no empty patterns), and no root child
        // has an output (no 1-char patterns).
        let window_skip: Option<(u128, u128)> =
            if WINDOW_SKIP && !MAPPINGS && root.output.is_empty() {
                let mut first = root.single_char_edge_bits();
                let mut second = 0u128;
                let mut child_output = false;
                for edge in &root.edges {
                    let child = &trie[edge.next() as usize];
                    let child_bits = child.single_char_edge_bits();
                    second |= child_bits;
                    first |= child_bits;
                    if !child.output.is_empty() {
                        child_output = true;
                    }
                }
                (!child_output).then_some((first, second))
            } else {
                None
            };

        // Effective beam width. Starts at the explicit `beam_width` (if any); otherwise it stays
        // `None` (exact) until the automatic-beam budget is exhausted, at which point it drops to the
        // configured width to bound a runaway exploration. `states_expanded` is counted across all
        // start windows so the budget caps total work, not per-window work.
        // The report path, factored out so that the BFS and the exact-chain walk can share it.
        // Reporting is shared between the BFS and the exact-chain walk, so it lives in a
        // `ReportCtx` rather than inline; see its doc comment for why `best` stays a local here.
        let rctx = ReportCtx {
            engine: self,
            profile,
            haystack,
            text_chars,
            graphemes,
            similarity_threshold,
        };

        // Whether a state that has spent its whole edit budget can be walked in place instead of
        // being pushed onto the queue.
        //
        // At a budget of one, such a state can only report and follow exact transitions, so the
        // queue round-trip — build a 24-byte `State`, append, index it back out, re-read it — is
        // most of what it costs. And at a budget of one they are the *bulk* of the states: the
        // substitution and deletion children of the unsaturated chain are all saturated, and each
        // then runs a short exact chain of its own. Walking those inline shrinks the queue from
        // roughly sixty entries per start position to the handful of unsaturated ones.
        //
        // Three conditions, each for a different reason:
        //
        // * `MAX_EDITS_FAST == 1` — the only budget where this is a large enough share to pay for
        //   the extra code. It is also the budget at which the dedup table is already folded away
        //   (see `dedup_needed`), so there is no interaction with it: a saturated chain is walked
        //   exactly once and never needs deduplicating.
        // * `!MAPPINGS` — a mapping transition costs an edit, so a saturated state cannot take one,
        //   but the *entry* into the walk happens on the transition that spends the budget, and a
        //   multi-grapheme mapping lands the state somewhere a plain exact chain would not model.
        // * No beam configured — the only order-sensitive part of this search. `select_nth` on the
        //   frontier keeps the lowest-penalty states and breaks ties by position, so re-ordering
        //   the walk can change which of several equal-penalty candidates survives. Both beams are
        //   opt-in and default to `None`; when either is set, this stays off and the traversal
        //   order is exactly what it was.
        let inline_saturated = MAX_EDITS_FAST == 1
            && !MAPPINGS
            && self.beam_width.is_none()
            && self.auto_beam.is_none();

        // Walk a saturated state to the end of its exact chain, reporting as it goes.
        //
        // `best` is an argument rather than a capture, for the same reason as in `ReportCtx`: held
        // by the closure it stops being a promotable local in the caller.
        let walk_saturated = |best: &mut FxHashMap<(usize, usize, usize), FuzzyMatch<'a>>,
                              mut node: u32,
                              mut j: u32,
                              mut matched_end: u32,
                              penalties: f32,
                              edits: NumEdits,
                              packed_counts: u32,
                              start_byte: usize| {
            loop {
                let n = &trie[node as usize];
                // Same ceiling test the BFS applies, in the same order: a state over its node's
                // budget is dropped before it can report, and the rest of the chain is dropped
                // with it since penalties only grow.
                if penalties > n.prune_len - n.prune_len_over_weight * similarity_threshold {
                    return;
                }
                // The emptiness test is here rather than inside `report` so that the walk's hot
                // path is a plain branch and no call is set up at all. It is nearly always taken:
                // for a long-pattern set a node only carries `output` when some pattern is exactly
                // as long as its depth, so almost every step of almost every chain reports nothing,
                // and paying a call to discover that measured 16.8% of the walk.
                if !n.output.is_empty() {
                    rctx.report::<MAX_EDITS_FAST>(
                        best,
                        &n.output,
                        start_byte,
                        matched_end,
                        penalties,
                        edits,
                        packed_counts,
                    );
                }
                // The budget is spent, so an exact transition is the only one left.
                if j >= text_len {
                    return;
                }
                let Some(next) = transition!(n, j as usize) else {
                    return;
                };
                node = next;
                j += 1;
                matched_end = j;
            }
        };

        // Whether a state at `node` carrying `penalties` is within the node's ceiling, the test a
        // state is dropped by when it is expanded (see "Early pruning" in the loop). Applied to a
        // child before it is queued: a child over its ceiling would only be queued, entered in
        // the dedup table and then dropped — and on an automaton of many patterns, whose root
        // ceiling (the push-time guards' bound) is far looser than most nodes', that is close to
        // half of all states. Not with a beam, which selects among the queued states, so that
        // what it keeps is unchanged.
        let prune_at_push = self.beam_width.is_none() && self.auto_beam.is_none();
        // The ceiling of a state at node `n` with the text consumed up to `j`: the penalty above
        // which no pattern reachable from `n` can still be matched above the threshold.
        //
        // A pattern of length `L` tolerates `L * (1 - threshold / weight)`, so the ceiling is
        // that of the longest pattern reachable (`Node::prune_len`). But a pattern longer than
        // what is left of the text cannot be completed for free: each of its graphemes takes one
        // of the text's or is deleted, so one of length `L` reached from depth `d` with `t`
        // graphemes of text left costs at least `(L - d - t)` deletions more. Where a deletion
        // costs more than the tolerance a grapheme adds (`clamp_to_text`, the usual case), the
        // longer pattern is thus the harder to complete, and the ceiling is that of a pattern of
        // length `d + t` at most. Near the end of the text — which for a short text is most of
        // it — that is far below the longest pattern's.
        //
        // Not with mappings, where several pattern graphemes can take a single one of the text;
        // and not with a beam, which is left to select among the states it always has.
        let root_tolerance =
            1.0 - similarity_threshold * (root.prune_len_over_weight / root.prune_len);
        let clamp_to_text = !MAPPINGS && prune_at_push && pen.deletion >= root_tolerance;
        let ceiling = |n: &Node, j: u32| -> f32 {
            let longest = n.prune_len - n.prune_len_over_weight * similarity_threshold;
            if !clamp_to_text {
                return longest;
            }
            let completable = (n.depth + (text_len - j)) as f32;
            if completable >= n.prune_len {
                longest
            } else {
                // The same bound for the shorter length, with a margin for rounding: this one is
                // not computed the way a match's similarity is.
                let tolerance =
                    1.0 - similarity_threshold * (n.prune_len_over_weight / n.prune_len);
                completable * tolerance * 1.000_01 + 1e-5
            }
        };

        // The letters bound. A letter of a pattern that the rest of the text does not have is
        // deleted or substituted, whichever way the match goes on (a swap takes two letters of
        // the text for two of the pattern; an insertion takes none of the pattern's). So a state
        // at a node, with the text consumed up to `j`, can afford no more than the most a
        // pattern completed from the node tolerates, less what that pattern's remaining letters
        // absent from `text[j..]` cost at least. `slack[node * columns + column_of[j]]` is that
        // amount; the columns are the distinct sets of letters the text's suffixes lack, far
        // fewer than its positions.
        //
        // The table costs a pass over the whole automaton per column, so it is for the searches
        // it pays for: those that may make two edits or more and whose longest pattern tolerates
        // two missing letters. Not with mappings, where one grapheme of the text can take several
        // of the pattern, and not with a beam, as the ceiling is not.
        //
        // When the automaton is small beside the text it is filled up front. Otherwise whether it
        // pays depends on how many states the search expands, which only the search tells: the
        // same automaton and text take hundreds of times more states under loose limits than
        // under strict ones. So the first windows are searched without it, and it is filled once
        // the states they took, carried over the windows left, outweigh its cells -- the way
        // `auto_beam` caps a search by what it has spent. Bounding a search part-way is sound:
        // the bound only drops states that cannot reach a match.
        //
        // Made of const generics only, so a constant in each instantiation.
        let boundable = !MAPPINGS && MAX_EDITS_FAST >= 2;
        // The limits path (`MAX_EDITS_FAST == 255`: edit limits per pattern or profile), whose
        // states cost the most and are the most numerous, also tests the bound on a state before
        // it is queued, as the ceiling is, and not only once it is dequeued (7-20% there), and
        // restarts a window that turns out heavy with the bound (below). On the fixed-budget
        // paths, whose searches are typically a few microseconds, either measured 2-10% slower,
        // so they leave the test to the dequeue and fill the bound between windows only.
        let limits_path = MAX_EDITS_FAST == 255;
        let can_bound =
            boundable && prune_at_push && max_penalties >= 2.0 * pen.deletion.min(pen.substitution);
        // An upper bound on the table's cells: a column per distinct letter of the text, and one.
        let bound_cells = trie.len().saturating_mul(text_chars.len() + 1);
        let mut bound: Option<LetterBound> = None;
        // The windowed table (see `letter_bound`), which takes the place of the plain one once
        // the search has shown itself long enough to pay for it. On the limits path only, whose
        // states are the costly ones; where the text goes on well past the longest pattern, as the
        // stretches a pattern is held to are otherwise most of the text anyway; and where the
        // patterns have edits enough to spend that a window takes many states.
        let window_cells = bound_cells.saturating_mul(LETTER_BOUND_WINDOWS.len() + 1);
        let mut windows_pending = limits_path
            && can_bound
            && pen.insertion > 0.0
            && text_chars.len() as f32 > root.prune_len + 2.0
            && window_cells <= LETTER_BOUND_MAX_CELLS
            && {
                let most = profile.gate_bounds(profile.get_node_limits(0));
                let each = usize::from(most.insertions)
                    + usize::from(most.deletions)
                    + usize::from(most.substitutions)
                    + usize::from(most.swaps);
                each.min(usize::from(most.edits)) >= LETTER_WINDOWS_MIN_EDITS
            };
        // The states expanded while it is pending.
        let mut seen_states = 0usize;
        // Whether filling the table is still to be decided.
        let mut bound_pending = can_bound && bound_cells <= LETTER_BOUND_MAX_CELLS;
        if bound_pending && trie.len() <= LETTER_BOUND_NODES_PER_GRAPHEME * text_chars.len() {
            bound = self.letter_bound(text_chars, similarity_threshold, false);
            bound_pending = false;
        }
        // The windows searched so far without the table, and the states they queued.
        let mut unbounded_windows = 0usize;
        let mut unbounded_states = 0usize;

        let mut effective_beam = self.beam_width;
        let mut states_expanded = 0usize;

        trace!(
            "=== fuzzy_search on {haystack:?} (similarity_threshold {similarity_threshold:.2}) ===",
        );
        for start in 0..text_chars.len() {
            // 2-gram window skip: cheaply reject windows that cannot produce a match.
            if let Some((first_bits, second_bits)) = window_skip {
                // The bitmaps hold single-byte edges, so they speak for a text grapheme only if it
                // is a single byte too: an ASCII `char` may just be the first of a longer grapheme
                // (`a` with a combining accent), which matches other edges.
                let single_byte = |idx: usize| G::SINGLE_BYTE || graphemes.gs_text(idx).len() == 1;
                let ch = text_chars[start];
                let ch_idx = ch as u32;
                if ch_idx < 128 && single_byte(start) && (first_bits >> ch_idx) & 1 == 0 {
                    // text[start] is not a first or second char.
                    // Check if text[start+1] is a second char (substitution dead-end filter).
                    let next_idx = start + 1;
                    if next_idx >= text_len as usize {
                        continue; // no next char — no match possible
                    }
                    let next_ch = text_chars[next_idx];
                    let next_ch_idx = next_ch as u32;
                    if next_ch_idx < 128
                        && single_byte(next_idx)
                        && (second_bits >> next_ch_idx) & 1 == 0
                    {
                        continue; // text[start+1] not a second char — skip
                    }
                    // Non-ASCII next_ch or in second_chars: don't skip
                }
                // text[start] in first_chars or non-ASCII: don't skip
            }

            trace!(
                "=== new window at grapheme #{start} ({:?}) ===",
                graphemes.gs_text(start)
            );

            if bound_pending && unbounded_windows > 0 {
                let windows_left = text_chars.len() - start;
                let projected = unbounded_states / unbounded_windows * windows_left;
                if projected.saturating_mul(LETTER_BOUND_STATES_PER_CELL) >= bound_cells {
                    bound = self.letter_bound(text_chars, similarity_threshold, false);
                    bound_pending = false;
                }
            }
            // Where in this window's queue the windowed table falls due.
            let windows_at = if windows_pending {
                (LETTER_WINDOWS_SPENT + window_cells / LETTER_WINDOWS_CELLS_PER_STATE)
                    .saturating_sub(seen_states)
            } else {
                usize::MAX
            };
            // On the limits path, a window that turns out to expand enough states to pay for the
            // table on its own is not left to finish without it: the table is filled and the
            // window searched again from its start, which reports nothing the first attempt did
            // not or would not have (`best` keeps the best match of each span). What the first
            // attempt spent is about half of what the table then costs.
            let mut restart_at = if bound_pending {
                (bound_cells / LETTER_BOUND_SPENT_PER_CELL).saturating_sub(unbounded_states)
            } else {
                usize::MAX
            }
            .min(windows_at);
            let mut resume = false;
            let mut q_idx = 0;
            'attempt: loop {
                let (slack, column_of, columns) = match &bound {
                    Some(b) => (b.slack.as_slice(), b.column_of.as_slice(), b.columns),
                    None => (&[][..], &[][..], 0),
                };
                // A compile-time `false` where the bound can never be filled.
                let bounded = boundable && bound.is_some();
                // Macros rather than closures: as closures, the one capturing the other and
                // both the bound's slices, they stopped being inlined into the push sites, and
                // the searches that never fill the bound measured 5-15% slower for it.
                macro_rules! affordable {
                    ($node:expr, $penalties:expr, $j:expr) => {
                        !bounded
                            || $penalties
                                <= slack[$node as usize * columns + column_of[$j as usize] as usize]
                                    + LETTER_BOUND_SLACK
                    };
                }
                macro_rules! live_at {
                    ($node:expr, $penalties:expr, $j:expr) => {{
                        let (node, penalties, j): (u32, f32, u32) = ($node, $penalties, $j);
                        !prune_at_push
                            || (penalties <= ceiling(&trie[node as usize], j)
                                && (!limits_path || affordable!(node, penalties, j)))
                    }};
                }

                if !resume {
                    queue.clear();
                    if dedup {
                        visited.next_window();
                    }
                }
                let start = start as u32;
                // Every state in this window starts its span here, so the span's start byte offset is
                // fixed for the window: computed once instead of per reporting state. The old code
                // carried a `matched_start` field in `State` purely to be able to recompute this.
                let start_byte = graphemes.gs_byte_offset(start as usize);
                if !resume {
                    queue.push(State {
                        node: 0,
                        j: start,
                        matched_end: start,
                        penalties: 0.,
                        edits: 0,
                        packed_counts: 0,
                        #[cfg(debug_assertions)]
                        notes: vec![],
                    });
                    q_idx = 0;
                }
                while q_idx < queue.len() {
                    if limits_path && q_idx >= restart_at {
                        // The windowed table takes over where the search is: what it drops
                        // could not have matched, so the states queued so far stand.
                        let windows = q_idx >= windows_at;
                        bound = self.letter_bound(text_chars, similarity_threshold, windows);
                        bound_pending = false;
                        windows_pending &= !windows;
                        restart_at = if windows { usize::MAX } else { windows_at };
                        resume = windows;
                        continue 'attempt;
                    }
                    // Beam pruning: if queue grows too large, keep only best candidates
                    if let Some(bw) = effective_beam {
                        let remaining = queue.len() - q_idx;
                        if remaining > bw * 2 {
                            // Keep only the `bw` lowest-penalty states. We don't need them sorted
                            // (the dedup and best-map logic is order-independent for the final result),
                            // so use a partial selection (O(n)) instead of a full sort (O(n log n)).
                            queue[q_idx..].select_nth_unstable_by(bw - 1, |a, b| {
                                a.penalties.total_cmp(&b.penalties)
                            });
                            queue.truncate(q_idx + bw);
                        }
                    }
                    let State {
                        node,
                        j,
                        matched_end,
                        penalties,
                        edits,
                        packed_counts,
                        ..
                    } = queue[q_idx];
                    #[cfg(debug_assertions)]
                    let notes = queue[q_idx].notes.clone();
                    q_idx += 1;

                    // State deduplication: skip if an equal-or-better (lower-penalty) state with the
                    // same automaton position, matched span, and per-edit-type counts was already
                    // expanded. This collapses the exponential set of insertion/deletion paths that
                    // reach the same position into a polynomial number of distinct states.
                    //
                    // Skipped entirely when no edit is permitted: the walk is then a pure trie
                    // traversal, whose states all have distinct nodes, so the map could never match.
                    #[cfg(test)]
                    if !dedup {
                        STATES_EXPANDED.with(|c| c.set(c.get() + 1));
                    }

                    if dedup
                        && visited
                            .probe_and_update(
                                VisitedKey {
                                    node,
                                    j,
                                    matched_end,
                                    packed_counts,
                                },
                                penalties,
                            )
                            .is_some_and(|seen| seen <= penalties)
                    {
                        continue;
                    }

                    let node_ref = &trie[node as usize];

                    // Early pruning against this node's own (tight) ceiling: a state whose penalties
                    // exceed what the longest/heaviest pattern still reachable from here allows cannot
                    // yield an above-threshold match, and neither can any descendant (edits only add
                    // penalties) — so pruning here cuts the entire subtree. This is tighter than the
                    // global `max_penalties` used for the push guards, and it reuses the node reference
                    // already loaded below, so it costs nothing extra on the hot path.
                    if penalties > ceiling(node_ref, j) || !affordable!(node, penalties, j) {
                        continue;
                    }

                    let Node { output, edges, .. } = node_ref;

                    // Remaining penalty budget for push-time guards. Computing this once saves
                    // an FP add per guard (substitution, swap, insertion, deletion).
                    let remaining = max_penalties - penalties;

                    // Per-node limits are the same for every edit-type check below; compute once instead
                    // of re-deriving them (a pattern lookup) up to four times per state. Skip the lookup
                    // entirely in the common case where no pattern has its own limits.
                    let node_limits = if has_pattern_limits {
                        profile.get_node_limits(node)
                    } else {
                        None
                    };

                    // Guard hoisted to the call site for the same reason as in the walk.
                    if !output.is_empty() {
                        rctx.report::<MAX_EDITS_FAST>(
                            &mut best,
                            output,
                            start_byte,
                            matched_end,
                            penalties,
                            edits,
                            packed_counts,
                        );
                    }

                    //
                    // 1) Same or similar symbol — only within the text
                    //
                    let is_last_edit = MAX_EDITS_FAST != 255 && edits + 1 >= MAX_EDITS_FAST;
                    // Per edit type: whether a child reached by one more edit of that type can edit no
                    // further, so it can only report or follow exact transitions — the condition for
                    // the dead-end filters below. On the fast path that is `is_last_edit`. On the
                    // limits path it is decided by this node's bounds, which cover every pattern still
                    // reachable and so every bound the child will be gated on (a child reaches a subset
                    // of those patterns): saturated here means saturated there.
                    let (last_sub, last_ins, last_del) = if MAX_EDITS_FAST == 255 {
                        let b = profile.gate_bounds(node_limits);
                        let saturated_after = |shift: u32| {
                            let count = |s: u32| {
                                ((packed_counts >> s) & 0xFF) as NumEdits
                                    + NumEdits::from(s == shift)
                            };
                            edits.saturating_add(1) >= b.edits
                                || (count(0) >= b.insertions
                                    && count(8) >= b.deletions
                                    && count(16) >= b.substitutions
                                    && count(24) >= b.swaps)
                        };
                        (saturated_after(16), saturated_after(0), saturated_after(8))
                    } else {
                        (is_last_edit, is_last_edit, is_last_edit)
                    };
                    // Compute current_ch once and reuse in both the exact-match section (inside
                    // `if j < text_len`) and the deletion section (outside it), avoiding a
                    // redundant `gs_first_char(j)` call per state.
                    let current_ch = if j < text_len {
                        text_chars[j as usize]
                    } else {
                        '\0'
                    };
                    if j < text_len {
                        // For dead-end filtering: if at the last edit level, check
                        // whether text[j+1] can match any child's outgoing edge.
                        // Only compute when edits are still available (i.e., at the
                        // last edit level where dead-end filtering is applicable);
                        // for non-root states with exhausted edit budget, the
                        // substitution/insertion blocks are skipped, so this is dead.
                        let next_ch_opt = if (last_sub || last_ins)
                            && (MAX_EDITS_FAST == 255 || edits < MAX_EDITS_FAST)
                            && j + 1 < text_len
                        {
                            Some(text_chars[(j + 1) as usize])
                        } else {
                            None
                        };
                        // The *grapheme* at `j + 1`, for the dead-end filters. Held separately from
                        // `next_ch_opt` because that one is the swap's `char` while the filters need the
                        // whole grapheme -- and because a closure capturing `graphemes` and `j` measured
                        // 17% slower in this loop than one capturing nothing.
                        // Whether anything has been aligned yet, i.e. the engine's original
                        // `matched_start != matched_end || matched_start != j` with `matched_start`
                        // replaced by this window's `start`. See the window loop for why that field is
                        // gone.
                        let aligned = matched_end != start || start != j;

                        // Exact transition: for ASCII storage, `gs_find_transition` goes straight
                        // to the char-based edge scan, skipping `&str` creation and byte-length check.
                        // When every edge and every text grapheme is a single `char`, the first `char`
                        // identifies the edge, so the scan can skip the single-byte check too.
                        let exact_next = transition!(node_ref, j as usize);
                        if let Some(next_node) = exact_next {
                            trace!(
                                "  match   {:>8} ─ok→ node={}  sim=1.00",
                                graphemes.gs_text(j as usize),
                                next_node
                            );
                            if live_at!(next_node, penalties, j + 1) {
                                queue.push(State {
                                    node: next_node,
                                    j: j + 1,
                                    matched_end: j + 1,
                                    penalties,
                                    edits,
                                    packed_counts,
                                    #[cfg(debug_assertions)]
                                    notes: notes.clone(),
                                });
                            }
                        }

                        // Substitutions require scanning every outgoing edge, so only do so when a
                        // substitution is still within limits. When it is not, the exact lookup above
                        // already covered the only reachable transition.
                        let subst_ok = if MAX_EDITS_FAST == 255 {
                            profile.within_limits_subst(
                                node_limits,
                                edits,
                                (packed_counts >> 16) as NumEdits,
                            )
                        } else {
                            edits < MAX_EDITS_FAST
                        };
                        if subst_ok {
                            // `current_ch` was already computed above from `gs_first_char(j)`.
                            for edge in edges {
                                let next_node = edge.next();
                                // Skip the exact transition (already enqueued above). Its target is
                                // reached with zero penalty and no extra edit, so any edge leading to
                                // the same node — possible after minimisation merges siblings — is
                                // strictly dominated by it and needs no substitution branch.
                                if Some(next_node) == exact_next {
                                    continue;
                                }
                                // substitution
                                let sim = similarity_of(similarity, edge.first_char, current_ch);
                                // Weakest-link floor: reject a too-dissimilar character outright.
                                if sim < min_symbol_similarity {
                                    continue;
                                }
                                let penalty = pen.substitution * (1.0 - sim);

                                // Skip substitutions that would push the state past the global ceiling.
                                if penalty > remaining {
                                    continue;
                                }

                                // Dead-end filter: at the last edit level, the child state can
                                // only do exact match and output check. If the child has no
                                // output and no edge matching text[j+1], skip the push.
                                if last_sub {
                                    let child = &trie[next_node as usize];
                                    if child.output.is_empty()
                                        && (next_ch_opt.is_none()
                                            || !has_edge!(child, (j + 1) as usize))
                                    {
                                        continue;
                                    }
                                }

                                trace!(
                                    "  subst {:>8?} ─sub→ {current_ch:?} \
                                 node={}  sim={:.2} pen={:.2} edits->{}",
                                    edge.first_char,
                                    next_node,
                                    sim,
                                    penalty,
                                    edits + 1
                                );
                                #[cfg(debug_assertions)]
                                let mut notes = notes.clone();
                                #[cfg(debug_assertions)]
                            notes.push(format!("sub {:?} -> {current_ch:?} (sim={sim:.2}, pen={penalty:.2}) (subst->{}, edits->{})", edge.first_char, ((packed_counts >> 16) & 0xFF) + 1, edits + 1));

                                if inline_saturated {
                                    // Spends the budget, so the child cannot edit again. Rather than
                                    // hand the child straight to the walk, take its one guaranteed exact
                                    // step here and test the *grandchild* for liveness first.
                                    //
                                    // Measured on 500 patterns, chains run 2.04 steps: the dead-end
                                    // filter above guarantees the child's step succeeds, and the step
                                    // after it misses 96% of the time. Left to the walk, every one of
                                    // those dead grandchildren was still loaded, pruned and
                                    // report-checked only to be discarded. A dead-end test here costs one
                                    // load and one compare instead.
                                    let child_pen = penalties + penalty;
                                    let child_counts = packed_counts + 0x1_0000;
                                    let child = &trie[next_node as usize];
                                    if child_pen
                                        <= child.prune_len
                                            - child.prune_len_over_weight * similarity_threshold
                                    {
                                        if !child.output.is_empty() {
                                            rctx.report::<MAX_EDITS_FAST>(
                                                &mut best,
                                                &child.output,
                                                start_byte,
                                                j + 1,
                                                child_pen,
                                                edits + 1,
                                                child_counts,
                                            );
                                        }
                                        if j + 1 < text_len {
                                            if let Some(grand) =
                                                transition!(child, (j + 1) as usize)
                                            {
                                                // The walk's own dead-end test, so a chain dropped
                                                // here is one the walk would have walked to no effect.
                                                // Pruning stays with the walk: a grandchild that is
                                                // pruned but ends a pattern still reports.
                                                let gnode = &trie[grand as usize];
                                                let continues = j + 2 < text_len
                                                    && has_edge!(gnode, (j + 2) as usize);
                                                if !gnode.output.is_empty() || continues {
                                                    walk_saturated(
                                                        &mut best,
                                                        grand,
                                                        j + 2,
                                                        j + 2,
                                                        child_pen,
                                                        edits + 1,
                                                        child_counts,
                                                        start_byte,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                } else if live_at!(next_node, penalties + penalty, j + 1) {
                                    queue.push(State {
                                        node: next_node,
                                        j: j + 1,
                                        matched_end: j + 1,
                                        penalties: penalties + penalty,
                                        edits: edits + 1,
                                        packed_counts: packed_counts + 0x1_0000,
                                        #[cfg(debug_assertions)]
                                        notes,
                                    });
                                }
                            }

                            //
                            // 1b) Multi-character mappings (opt-in; e.g. "æ"↔"ae", "ks"↔"x")
                            //
                            // Compiled out entirely when `MAPPINGS` is false (the common case), so the hot
                            // loop is unchanged for callers without mappings. Each precomputed mapping
                            // consumes a fixed haystack grapheme sequence and jumps to the node the
                            // mapping's pattern-side reaches, counting as one substitution.
                            if MAPPINGS && let Some(mapping_transitions) = self.mappings.get(&node)
                            {
                                for mt in mapping_transitions {
                                    // A mapping's haystack side is a handful of graphemes at most.
                                    let hlen = mt.haystack.len() as u32;
                                    if j + hlen > text_len {
                                        continue;
                                    }
                                    let hay_matches =
                                        mt.haystack.iter().enumerate().all(|(k, g)| {
                                            graphemes.gs_text(j as usize + k) == g.as_ref()
                                        });
                                    if !hay_matches {
                                        continue;
                                    }
                                    let new_penalties = penalties + mt.penalty;
                                    if new_penalties > max_penalties {
                                        continue;
                                    }
                                    #[cfg(debug_assertions)]
                                    let mut notes = notes.clone();
                                    #[cfg(debug_assertions)]
                                    notes.push(format!(
                                        "map {:?} (pen={:.2}) (subst->{}, edits->{})",
                                        mt.haystack,
                                        mt.penalty,
                                        ((packed_counts >> 16) & 0xFF) + 1,
                                        edits + 1
                                    ));
                                    if live_at!(mt.next, new_penalties, j + hlen) {
                                        queue.push(State {
                                            node: mt.next,
                                            j: j + hlen,
                                            matched_end: j + hlen,
                                            penalties: new_penalties,
                                            edits: edits + 1,
                                            packed_counts: packed_counts + 0x1_0000,
                                            #[cfg(debug_assertions)]
                                            notes,
                                        });
                                    }
                                }
                            }
                        }

                        //
                        // 2) Swap (transposition of two neighboring graphemes)
                        //
                        // Fast-path edit-limit check before the transition lookups: for 1-edit
                        // search, most non-root states have edits >= MAX_EDITS_FAST, so the
                        // two gs_find_transition calls below would be wasted work. The const
                        // generic lets the compiler dead-code the outer guard for the slow
                        // path (MAX_EDITS_FAST == 255) and eliminate the inner guard for the
                        // fast path.
                        if j + 1 < text_len
                            && pen.swap <= remaining
                            && (MAX_EDITS_FAST == 255 || edits < MAX_EDITS_FAST)
                        {
                            // Reuse next_ch_opt when available (1-edit: always Some here);
                            // fall back to gs_first_char for multi-edit where is_last_edit is false.
                            let next_ch = match next_ch_opt {
                                Some(ch) => ch,
                                None => text_chars[(j + 1) as usize],
                            };
                            if let Some(node2) = if char_edges {
                                node_ref
                                    .find_transition_char_no_mappings(next_ch)
                                    .and_then(|x| {
                                        trie[x as usize]
                                            .find_transition_char_no_mappings(current_ch)
                                    })
                            } else {
                                graphemes
                                    .gs_find_transition(node_ref, (j + 1) as usize, next_ch)
                                    .and_then(|x| {
                                        graphemes.gs_find_transition(
                                            &self.nodes[x as usize],
                                            j as usize,
                                            current_ch,
                                        )
                                    })
                            } && (MAX_EDITS_FAST != 255
                                || profile.within_limits_swap_ahead(
                                    profile.get_node_limits(node2),
                                    edits,
                                    (packed_counts >> 24) as NumEdits,
                                ))
                            {
                                #[cfg(debug_assertions)]
                                let mut notes = notes.clone();
                                #[cfg(debug_assertions)]
                                notes.push(format!(
                                    "swap a:{current_ch:?} b:{next_ch:?} (swaps->{}, edits->{})",
                                    ((packed_counts >> 24) & 0xFF) + 1,
                                    edits + 1
                                ));
                                if inline_saturated {
                                    // Spends the budget, so the child cannot edit again: walk it here.
                                    // A swap consumes two text graphemes, so it resumes two positions
                                    // on.
                                    walk_saturated(
                                        &mut best,
                                        node2,
                                        j + 2,
                                        j + 2,
                                        penalties + pen.swap,
                                        edits + 1,
                                        packed_counts + 0x100_0000,
                                        start_byte,
                                    );
                                } else if live_at!(node2, penalties + pen.swap, j + 2) {
                                    queue.push(State {
                                        node: node2,
                                        j: j + 2,
                                        matched_end: j + 2,
                                        penalties: penalties + pen.swap,
                                        edits: edits + 1,
                                        packed_counts: packed_counts + 0x100_0000,
                                        #[cfg(debug_assertions)]
                                        notes,
                                    });
                                }
                            }
                        }

                        //
                        // 3a) Insertion (skip a haystack character)
                        //
                        if aligned
                            && pen.insertion <= remaining
                            && if MAX_EDITS_FAST == 255 {
                                profile.within_limits_insertion_ahead(
                                    node_limits,
                                    edits,
                                    (packed_counts & 0xFF) as NumEdits,
                                )
                            } else {
                                edits < MAX_EDITS_FAST
                            }
                            && !(last_ins
                                && output.is_empty()
                                && (next_ch_opt.is_none()
                                    || !has_edge!(node_ref, (j + 1) as usize)))
                        {
                            #[cfg(debug_assertions)]
                            let mut notes = notes.clone();
                            #[cfg(debug_assertions)]
                            notes.push(format!(
                                "ins {:?} (ins->{} , edits->{})",
                                graphemes.gs_text(j as usize),
                                (packed_counts & 0xFF) + 1,
                                edits + 1
                            ));
                            if inline_saturated {
                                // Spends the budget, so the child cannot edit again: walk it here.
                                // The node and `matched_end` carry over unchanged — an insertion skips
                                // a *text* grapheme, not a pattern one — so the walk resumes on the
                                // same pattern at the next text position.
                                walk_saturated(
                                    &mut best,
                                    node,
                                    j + 1,
                                    matched_end,
                                    penalties + pen.insertion,
                                    edits + 1,
                                    packed_counts + 1,
                                    start_byte,
                                );
                            } else if live_at!(node, penalties + pen.insertion, j + 1) {
                                queue.push(State {
                                    node,
                                    j: j + 1,
                                    matched_end,
                                    penalties: penalties + pen.insertion,
                                    edits: edits + 1,
                                    packed_counts: packed_counts + 1,
                                    #[cfg(debug_assertions)]
                                    notes,
                                });
                            }
                        }
                    }

                    //
                    // 3b) Deletion (skip a pattern character) — always, even if j == len
                    //
                    if pen.deletion <= remaining
                        && if MAX_EDITS_FAST == 255 {
                            profile.within_limits_deletion_ahead(
                                node_limits,
                                edits,
                                ((packed_counts >> 8) & 0xFF) as NumEdits,
                            )
                        } else {
                            edits < MAX_EDITS_FAST
                        }
                    {
                        // At the last edit level the child state can only do exact match
                        // and output check. If the child has no output and no edge matching
                        // the current text char, it's a dead end — skip the push to avoid
                        // wasted pop+dedup+find_transition work.
                        let current_ch_opt = if last_del && j < text_len {
                            Some(current_ch)
                        } else {
                            None
                        };
                        for edge in edges {
                            let next_node2 = edge.next();
                            if last_del {
                                let child = &self.nodes[next_node2 as usize];
                                if child.output.is_empty()
                                    && (current_ch_opt.is_none() || !has_edge!(child, j as usize))
                                {
                                    continue;
                                }
                            }
                            trace!("  delete to node={next_node2} penalty={:.2}", pen.deletion);
                            #[cfg(debug_assertions)]
                            let mut notes = notes.clone();
                            #[cfg(debug_assertions)]
                            notes.push(format!(
                                "edge_g2 {:?} (del->{:?})",
                                edge.first_char,
                                ((packed_counts >> 8) & 0xFF) + 1
                            ));
                            if inline_saturated {
                                // Spends the budget, so the child cannot edit again. `j` and
                                // `matched_end` are carried over unchanged -- a deletion skips a
                                // *pattern* grapheme, not a text one -- so the walk starts at the
                                // parent's position. Two-step liveness, as in the substitution loop.
                                //
                                // At this budget `j` and `matched_end` are in fact the same value:
                                // every unsaturated state is either the window's root or reached from
                                // it by exact transitions only, and both set `matched_end = j`. So
                                // passing `j` would behave identically, and does -- deliberately not
                                // asserted, since there is nothing to assert. `matched_end` is passed
                                // because it is what the child actually carries, so this stays correct
                                // if that invariant ever stops holding.
                                let child_pen = penalties + pen.deletion;
                                let child_counts = packed_counts + 0x100;
                                let child = &trie[next_node2 as usize];
                                if child_pen
                                    <= child.prune_len
                                        - child.prune_len_over_weight * similarity_threshold
                                {
                                    if !child.output.is_empty() {
                                        rctx.report::<MAX_EDITS_FAST>(
                                            &mut best,
                                            &child.output,
                                            start_byte,
                                            matched_end,
                                            child_pen,
                                            edits + 1,
                                            child_counts,
                                        );
                                    }
                                    if j < text_len {
                                        if let Some(grand) = transition!(child, j as usize) {
                                            let gnode = &trie[grand as usize];
                                            let continues = j + 1 < text_len
                                                && has_edge!(gnode, (j + 1) as usize);
                                            if !gnode.output.is_empty() || continues {
                                                walk_saturated(
                                                    &mut best,
                                                    grand,
                                                    j + 1,
                                                    j + 1,
                                                    child_pen,
                                                    edits + 1,
                                                    child_counts,
                                                    start_byte,
                                                );
                                            }
                                        }
                                    }
                                }
                            } else if live_at!(next_node2, penalties + pen.deletion, j) {
                                queue.push(State {
                                    node: next_node2,
                                    j,
                                    matched_end,
                                    penalties: penalties + pen.deletion,
                                    edits: edits + 1,
                                    packed_counts: packed_counts + 0x100,
                                    #[cfg(debug_assertions)]
                                    notes,
                                });
                            }
                        }
                    }
                }
                break;
            }

            if bound_pending {
                unbounded_windows += 1;
                unbounded_states += queue.len();
            }
            if windows_pending {
                seen_states += queue.len();
            }
            // Automatic beam: accumulate the states this window expanded and, once the running total
            // crosses the budget, beam the frontier for all remaining windows. Checked per window
            // (not per state) so the exact default path carries no hot-loop cost. `queue.len()` is
            // the number of states expanded this window (the frontier is drained to the end).
            if let Some((budget, width)) = self.auto_beam
                && effective_beam.is_none()
            {
                states_expanded += queue.len();
                if states_expanded > budget {
                    effective_beam = Some(width);
                }
            }
        }
        // Collect matches from the `best` map. The order is the hash-bucket order of FxHashMap,
        // which is deterministic (FxHash has no random seed) but unrelated to match position.
        // Downstream sort functions (`default_sort`, `non_overlapping`) use `sort_unstable_by`,
        // which produces deterministic results given a deterministic input order, so no pre-sort
        // is needed here. Users of `search_unsorted` are documented to receive matches "in no
        // particular order."
        let inner: Vec<FuzzyMatch> = best
            .into_values()
            .map(|mut m| {
                m.text = &haystack[m.start..m.end];
                m
            })
            .collect();
        FuzzyMatches { haystack, inner }
    }
}

#[cfg(test)]
mod dedup_table_tests {
    use super::{DedupTable, VisitedKey};
    use std::collections::HashMap;

    fn key(a: u32) -> VisitedKey {
        VisitedKey {
            node: a,
            j: a.wrapping_mul(7),
            matched_end: a.wrapping_mul(11),
            packed_counts: a.wrapping_mul(3),
        }
    }

    /// The table must behave exactly like the `HashMap<VisitedKey, f32>` it replaced: report a
    /// stored penalty when it is `<=` the incoming one, overwrite when it is higher.
    #[test]
    fn matches_hashmap_semantics() {
        // A tiny table forces the growth path.
        let mut table = DedupTable::new(8);
        let mut reference: HashMap<VisitedKey, f32> = HashMap::new();

        let mut state = 12345u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as u32
        };

        for window in 0..200 {
            table.next_window();
            reference.clear();
            for step in 0..500 {
                let k = key(next() % 400);
                let penalty = (step % 17) as f32 * 0.25;

                let expected = match reference.get(&k) {
                    Some(&seen) if seen <= penalty => Some(seen),
                    // A stored higher penalty is overwritten: the new state is strictly better.
                    Some(_) | None => {
                        reference.insert(k, penalty);
                        None
                    }
                };
                assert_eq!(
                    table.probe_and_update(k, penalty),
                    expected,
                    "window {window} step {step}"
                );
                assert_eq!(reference.len(), table.len, "window {window} step {step}");
            }
        }
    }

    /// A stale slot from a previous window must read as empty, so the per-window reset cannot let
    /// an old key suppress a new state.
    #[test]
    fn reset_invalidates_previous_window() {
        let mut table = DedupTable::new(8);
        let k = key(1);
        assert_eq!(table.probe_and_update(k, 1.0), None);
        assert_eq!(table.probe_and_update(k, 1.0), Some(1.0));
        table.next_window();
        assert_eq!(table.probe_and_update(k, 1.0), None);
        assert_eq!(table.len, 1);
    }

    /// A better (lower-penalty) state for an already-expanded key must be admitted, not skipped.
    #[test]
    fn admits_strictly_better_state() {
        let mut table = DedupTable::new(8);
        let k = key(2);
        assert_eq!(table.probe_and_update(k, 5.0), None);
        assert_eq!(table.probe_and_update(k, 1.0), None);
        assert_eq!(table.probe_and_update(k, 1.0), Some(1.0));
        assert_eq!(table.probe_and_update(k, 9.0), Some(1.0));
    }

    /// The generation counter must keep working when it wraps.
    #[test]
    fn epoch_wrap_resets_slots() {
        let mut table = DedupTable::new(8);
        let k = key(3);
        table.probe_and_update(k, 1.0);
        table.epoch = u32::MAX;
        table.next_window();
        assert_eq!(table.epoch, 1);
        assert_eq!(table.probe_and_update(k, 1.0), None);
    }
}
