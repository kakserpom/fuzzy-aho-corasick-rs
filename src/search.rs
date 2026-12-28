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

/// The completion bound of a fuzzy search (see [`FuzzyAhoCorasick::completion_bound`]) is filled
/// up front when the automaton has no more nodes than this for each grapheme of the text: its
/// table takes time in proportion to the nodes, the search to the text.
const BOUND_NODES_PER_GRAPHEME: usize = 16;
/// Under limits that stop a state before what it has spent does (see `worth` in
/// `search_unsorted_impl`), the table is filled where its rows are few and the automaton has no
/// more nodes than this for each grapheme of the text. Surnames under an insertion and a
/// substitution, searched in names of 15 to 30 letters: 2.5x faster at 2,000 nodes, 1.2-1.7x at
/// 7,000, the same at 13,000 to 19,000, and up to 2x slower past that were the table filled.
const BOUND_STRICT_NODES_PER_GRAPHEME: usize = 512;
/// A larger automaton has the table filled once the search has shown it to pay: when the states
/// its windows are projected to take, times this, reach the table's cells. A cell costs about
/// half a nanosecond to fill and a state tens of them.
const BOUND_STATES_PER_CELL: usize = 32;
/// And, on the limits path, in the middle of a window, once the states the search has queued
/// without the table, times this, reach its cells: early enough to save most of a heavy first
/// window. Queued, not expanded: without the table to hold them to, a state of a loose search
/// queues several, and by the time as many were expanded as the table is worth, five times as
/// many stood in the queue, to be taken and dropped one by one. (Under limits the table drops
/// little under -- see `worth` in `search_unsorted_impl` -- it is the states expanded: there a
/// state queues about one, and the table is not to be filled for the first few of a window.)
const BOUND_QUEUED_PER_CELL: usize = 256;
/// A table of few rows (`reachable`) costs by the nodes its passes go over, not by its cells,
/// and is filled once the states queued, times this, reach the automaton's nodes: a heavy
/// window queues that many at once (and on 20,000 surnames 1% more states are expanded than
/// with the table from the start), a window of a text of three letters never does.
const BOUND_NODES_PER_QUEUED: usize = 64;
/// Nor more cells than this (16 MiB of them), whatever the search: the table is per search, and
/// searches may run in parallel. An automaton of 100k nodes and a text of 15 letters take 1.6M.
/// A text too long for that has the table filled for a stretch of it at a time.
const BOUND_MAX_CELLS: usize = 1 << 22;
/// A table of no more cells than this is filled whatever the edits allowed (see `worth` in
/// `search_unsorted_impl`): it costs less than finding out.
const BOUND_SMALL_CELLS: usize = 2048;
/// The margins of the bound: its costs are taken a little low and the penalties compared a
/// little high, as the bound and a match's penalties are sums made in different orders.
const BOUND_COST_MARGIN: f32 = 0.9999;
const BOUND_SLACK: f32 = 1e-4;
#[cfg(test)]
thread_local! {
    /// How many bound tables this thread's searches have filled.
    pub(crate) static BOUND_FILLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How many of the tables filled were of the rows a state can be at only.
    pub(crate) static BOUND_SPARSE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How many windows this thread's searches have not entered, the table having no match
    /// start in them.
    pub(crate) static BOUND_WINDOWS_SKIPPED: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
    /// How many of the tables filled had their letters worked out the plain way (see
    /// `FILL_DIRECT_GRAPHEMES`).
    pub(crate) static BOUND_DIRECT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How many states this thread's searches have dropped as seen before.
    pub(crate) static STATES_SEEN_BEFORE: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
    /// How many parts of texts this thread's searches have gone over (see `Part`): one a
    /// search, and one more for a search whose automatic beam came.
    pub(crate) static SEARCH_PARTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How many queued states this thread's searches have dropped by a table filled in the
    /// middle of a window.
    pub(crate) static BOUND_SIFTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The positions a table covers and its margin, in place of those a search works out: a
    /// test's way to have a short text take several tables.
    pub(crate) static BOUND_STRETCH: std::cell::Cell<Option<(usize, usize)>> =
        const { std::cell::Cell::new(None) };
}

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

/// What a search works in and returns nothing of -- its queue, the states it has seen, the text
/// laid out a `char` a grapheme -- kept by the thread from one search to the next. A search of
/// a few patterns in a line is under a microsecond, and to ask the allocator for each of these
/// and hand it back, the table cleared, was a tenth of that. Up to [`SEARCH_SCRATCH_KEPT`].
#[derive(Default)]
struct SearchScratch {
    queue: Vec<State>,
    visited: Option<DedupTable>,
    text_chars: Vec<char>,
}

impl SearchScratch {
    /// What the thread has kept -- nothing, for the first search of a thread, for a search made
    /// in the middle of another, and for one made as the thread ends, from the destructor of
    /// something else it kept, when this is gone already.
    fn kept() -> Self {
        SEARCH_SCRATCH
            .try_with(std::cell::Cell::take)
            .unwrap_or_default()
    }

    /// Hands what a search worked in back to the thread -- but not what a long text or a heavy
    /// window made large.
    fn keep(mut self) {
        if self.queue.capacity() > SEARCH_SCRATCH_KEPT {
            self.queue = Vec::new();
        }
        if self
            .visited
            .as_ref()
            .is_some_and(|table| table.slots.len() > SEARCH_SCRATCH_KEPT)
        {
            self.visited = None;
        }
        if self.text_chars.capacity() > 4 * SEARCH_SCRATCH_KEPT {
            self.text_chars = Vec::new();
        }
        // (A thread that is ending keeps nothing more: see `kept`.)
        let _ = SEARCH_SCRATCH.try_with(|kept| kept.set(self));
    }
}

/// The most states of a queue and slots of a table of states seen that a thread keeps between
/// searches (a tenth of a megabyte each), and a quarter of the graphemes of a text.
const SEARCH_SCRATCH_KEPT: usize = 1 << 12;

thread_local! {
    static SEARCH_SCRATCH: std::cell::Cell<SearchScratch> = const {
        std::cell::Cell::new(SearchScratch {
            queue: Vec::new(),
            visited: None,
            text_chars: Vec::new(),
        })
    };
}

/// The states a window has queued before those taken from it are looked up among the states
/// seen (and put among them). A window of a handful of states has next to none that repeat --
/// ten of the 450 a search of two patterns in seventy letters takes -- and the lookup was a
/// sixth of such a search. The states taken before that are not among those seen: one of
/// them met again is expanded again, once, and what it queues is then found there.
///
/// Not under a beam, where every state is looked up as it was: a beam chooses among the
/// states queued, so what a state expanded again would queue again would be its to choose
/// from, and the matches of such a search are to be what they were.
const DEDUP_FROM_QUEUED: usize = 16;

/// The part of a text one call of `search_unsorted_impl` searches, and how: from which window,
/// under which beam, and for how many states expanded at most.
///
/// A search is one part -- the whole text, under the beam the automaton is given or under
/// none -- but for an automatic beam (`auto_beam`). That one caps a search by what it has
/// spent: until `budget` states it is the exact search, the very one an automaton with no beam
/// makes, with the completion bound's table and everything else a beam goes without; the
/// windows left when the budget is spent are another part, under the beam. The windows of a
/// text are searched each for itself, and a match starts where its window does, so what the
/// two parts find is what the search finds, with nothing found twice.
struct Part {
    /// The first window searched; on return, the first one not searched (the text's length,
    /// unless the budget was spent before).
    from: usize,
    /// The width the frontier of a window is cut to.
    beam: Option<usize>,
    /// The states the windows may expand between them before the part ends.
    budget: Option<usize>,
}

/// How a search is to have the completion bound's table, where it can: what
/// `search_unsorted_impl` reads of that, worked out before it is entered
/// ([`FuzzyAhoCorasick::bound_plan`]) -- a search that has none is entered by code that knows
/// of no table.
#[derive(Clone, Copy)]
struct BoundPlan {
    /// The cells of a table with a row for every node.
    cells: usize,
    /// The positions a table may cover, and how far short of its end it stops serving.
    span: usize,
    margin: usize,
    /// Whether the limits leave the table much to drop.
    worth: bool,
    /// Whether the rows no state can be at are left out of it (`reachable`).
    few_rows: bool,
    /// Whether it is filled before the first window, and not once the search has shown it to
    /// pay.
    at_once: bool,
}

impl BoundPlan {
    /// In the place of a plan, for the code that has none.
    const NONE: Self = Self {
        cells: 0,
        span: 0,
        margin: usize::MAX,
        worth: false,
        few_rows: false,
        at_once: false,
    };
}

/// The completion bound of a search: see [`FuzzyAhoCorasick::completion_bound`].
struct CompletionBound {
    /// Rows of `columns`, one per position of the text (its length included): in a node's
    /// row, the most a state there can have spent and still complete a match. The first row
    /// is that of every node that has none of its own, and affords nothing.
    slack: Vec<f32>,
    /// Per node, where its row starts in `slack` -- or nothing, where every node has a row of
    /// its own: they are then in the order of the nodes, the last node's first, and a row is
    /// found without being looked up.
    row_of: Vec<u32>,
    /// Where the row of the first node starts, when every node has one.
    top: usize,
    columns: usize,
    /// The position of the text the first column is for.
    from: usize,
    /// The window from which the table no longer serves, and is to be filled again from there:
    /// one of a long text covers a stretch of it (see `BOUND_MAX_CELLS`).
    until: usize,
}

impl CompletionBound {
    /// Whether a state at `node` that has spent `penalties`, with the text consumed up to `j`,
    /// can still complete a match: the search's own test of a state (`affordable!` there), for
    /// the one it asks of before a window.
    fn affords(&self, node: usize, penalties: f32, j: usize) -> bool {
        // Past the table's last position nothing is known, and all goes.
        let column = j.wrapping_sub(self.from);
        column >= self.columns || {
            let row = if self.row_of.is_empty() {
                self.top - node * self.columns
            } else {
                self.row_of[node] as usize
            };
            penalties <= self.slack[row + column] + BOUND_SLACK
        }
    }
}

impl FuzzyAhoCorasick {
    /// The trie as the bound's table is filled from it, made at the first call; `None` if it is
    /// not laid out for it (see [`FillPlan`](crate::structs::FillPlan)).
    fn fill_plan(&self) -> Option<&crate::structs::FillPlan> {
        self.fill_plan
            .get_or_init(|| {
                crate::structs::FillPlan::new(
                    &self.nodes,
                    &self.edges,
                    &self.outputs,
                    &self.patterns,
                )
            })
            .as_ref()
    }

    /// What a state at each node and position of the text can afford: the most, over the
    /// patterns completed from the node, of what the pattern tolerates at `similarity_threshold`
    /// less the least its remaining graphemes cost to match from that position on. A state that
    /// has spent more reaches no match, whatever it does.
    ///
    /// It is the search's own recurrence run backwards over the trie, a child before its parent
    /// and the text from its end. A state at a node and a position goes on in one of these ways,
    /// and affords the most any of them does:
    /// * it reports a pattern that ends at the node, which tolerates what it tolerates;
    /// * it deletes a child's grapheme: what the child affords at the same position, less a
    ///   deletion;
    /// * it takes the text's grapheme for a child's: what the child affords at the next position,
    ///   less the substitution -- nothing if they are the same;
    /// * it swaps: where the text has a child's grapheme next and that of one of the child's own
    ///   children before it, what that grandchild affords two positions on, less a swap;
    /// * it inserts: what the node itself affords at the next position, less an insertion.
    ///
    /// The edit limits take no part in the recurrence, so a state the bound keeps may still be
    /// one the limits stop. What they do tell is the nodes no state within them is at on its way
    /// to a match ([`reachable`]): those rows are not worked out, and afford nothing.
    ///
    /// Every cost is taken at least as low as the search takes it, which keeps this a bound:
    /// a letter is a grapheme's `char` ([`grapheme_char`](crate::structs::grapheme_char)), and two
    /// graphemes of several `char`s ([`MULTI_CHAR`](crate::structs::MULTI_CHAR)), which the `char`
    /// does not tell apart, are taken to be the same.
    ///
    /// The table is for the positions `from..=from + span` of the text, or to its end if that
    /// comes first. Where it stops short, nothing is known of the text past it, and a state at
    /// its last position is taken to afford all that its patterns tolerate; that is far too much
    /// only within a pattern's length of the end, so the table is to be filled again `margin`
    /// positions before it ([`CompletionBound::until`]).
    ///
    /// `None` if the trie is not laid out for it (see [`FillPlan`](crate::structs::FillPlan)).
    #[inline(never)]
    fn completion_bound(
        &self,
        text_chars: &[char],
        similarity_threshold: f32,
        from: usize,
        span: usize,
        margin: usize,
        profile: &LimitProfile,
    ) -> Option<CompletionBound> {
        let to = text_chars.len().min(from.saturating_add(span));
        let cut_short = to < text_chars.len();
        let text_chars = &text_chars[from..to];
        let plan = self.fill_plan()?;
        #[cfg(test)]
        BOUND_FILLS.with(|fills| fills.set(fills.get() + 1));
        let letters = &plan.letters;
        let len = text_chars.len();
        let columns = len + 1;
        let (deletion, insertion, swap) = (
            self.penalties.deletion * BOUND_COST_MARGIN,
            self.penalties.insertion * BOUND_COST_MARGIN,
            self.penalties.swap * BOUND_COST_MARGIN,
        );
        // Two, three and four insertions.
        let insertions = [insertion * 2.0, insertion * 3.0, insertion * 4.0];
        // (What a fill works in is kept from one to the next: see `FillScratch`. Nothing is,
        // for a search made as its thread ends: see `SearchScratch::kept`.)
        let mut scratch = FILL_SCRATCH
            .try_with(std::cell::Cell::take)
            .unwrap_or_default();
        let FillScratch {
            found,
            found_from,
            taken,
            wanted,
            kinds,
            kind_at,
            kind_slots,
            letter_of_kind,
            of_kind,
        } = &mut scratch;
        // Whether the rows no state can be at are told and left out (`reachable`): not of a table
        // stopped short of the text's end, which takes all the nodes -- at its last position a
        // node stands for what its children afford past it.
        let rows_few = !cut_short && shallow(plan, profile).is_some();
        // A table with a row for every node, of a text of a few graphemes: every letter is
        // wanted, and a text that short has as many kinds of grapheme as graphemes, so there
        // is nothing to gain by either and each has its cost to lose -- a letter's positions
        // and what it costs at each are then worked out in one go over the text for it.
        let direct = !rows_few && len <= FILL_DIRECT_GRAPHEMES;
        if direct {
            #[cfg(test)]
            BOUND_DIRECT.with(|direct| direct.set(direct.get() + 1));
            found.clear();
            found_from.clear();
            taken.clear();
            taken.resize(letters.len() * columns, 0.0);
            for (row, &letter) in taken.chunks_exact_mut(columns).zip(letters.iter()) {
                found_from.push(found.len() as u32);
                for (j, (cost, &ch)) in row.iter_mut().zip(text_chars).enumerate() {
                    *cost = if letter == ch {
                        found.push(j as u32);
                        0.0
                    } else {
                        let similarity = similarity_of(self.similarity, letter, ch);
                        if similarity < self.min_symbol_similarity {
                            f32::INFINITY
                        } else {
                            self.penalties.substitution * (1.0 - similarity) * BOUND_COST_MARGIN
                        }
                    };
                }
            }
            found_from.push(found.len() as u32);
        } else {
            // The distinct graphemes of the text, numbered as they are met, and which each position
            // has: a text has few beside its length (a name a dozen, a page three), and what a
            // letter of the automaton is to a grapheme is then worked out once for each.
            kinds.clear();
            kind_at.clear();
            kind_slots.clear();
            kind_slots.resize(64, 0);
            for &ch in text_chars {
                // Half full at most: a slot holds one more than a kind's number, or `0`.
                if kinds.len() * 2 >= kind_slots.len() {
                    let longer = kind_slots.len() * 2;
                    kind_slots.clear();
                    kind_slots.resize(longer, 0);
                    for (kind, &ch) in kinds.iter().enumerate() {
                        let mut slot = kind_slot(ch, longer);
                        while kind_slots[slot] != 0 {
                            slot = (slot + 1) & (longer - 1);
                        }
                        kind_slots[slot] = kind as u32 + 1;
                    }
                }
                let mask = kind_slots.len() - 1;
                let mut slot = kind_slot(ch, kind_slots.len());
                let kind = loop {
                    match kind_slots[slot] {
                        0 => {
                            kinds.push(ch);
                            kind_slots[slot] = kinds.len() as u32;
                            break kinds.len() as u32 - 1;
                        }
                        held if kinds[held as usize - 1] == ch => break held - 1,
                        _ => slot = (slot + 1) & mask,
                    }
                };
                kind_at.push(kind);
            }
            // Which letter of the automaton each is, if any: by its code if it has one below 128,
            // among the letters if not.
            let mut by_code = [u32::MAX; 128];
            for (letter, &ch) in letters.iter().enumerate() {
                if let Some(slot) = by_code.get_mut(ch as usize) {
                    *slot = letter as u32;
                }
            }
            letter_of_kind.clear();
            letter_of_kind.extend(kinds.iter().map(|&ch| {
                match by_code.get(ch as usize) {
                    Some(&letter) => letter,
                    None => letters
                        .iter()
                        .position(|&letter| letter == ch)
                        .map_or(u32::MAX, |letter| letter as u32),
                }
            }));
            // Where the text has each letter, a letter's positions together and in order. First
            // how many of each, a letter's count where the next letter's positions will start;
            // then, from the text's end, each position before the last put for its letter.
            found_from.clear();
            found_from.resize(letters.len() + 1, 0);
            for &kind in kind_at.iter() {
                if let Some(count) = found_from.get_mut(letter_of_kind[kind as usize] as usize) {
                    *count += 1;
                }
            }
            let mut in_all = 0;
            for end in found_from.iter_mut() {
                in_all += *end;
                *end = in_all;
            }
            found.clear();
            found.resize(in_all as usize, 0);
            for (j, &kind) in kind_at.iter().enumerate().rev() {
                if let Some(start) = found_from.get_mut(letter_of_kind[kind as usize] as usize) {
                    *start -= 1;
                    found[*start as usize] = j as u32;
                }
            }
        }
        let (found, found_from) = (&*found, &*found_from);
        // The nodes a state within the edit limits can be at, where that is told cheaply.
        let reached = if rows_few {
            reachable(plan, found, found_from, len, profile)
        } else {
            None
        };
        // Those have a row each, the others share one that affords nothing: no state completes
        // a match from them. A child's row comes before its parent's, and that one first of
        // all, so that a row is worked out from what lies before it. Rows for the nodes
        // reached only, and not one for each of the automaton's with most left as they were
        // made, is what keeps a table of few rows from costing as much as the automaton is
        // large.
        let rows = reached.as_ref().map_or(self.nodes.len(), Vec::len);
        #[cfg(test)]
        BOUND_SPARSE.with(|sparse| sparse.set(sparse.get() + u64::from(reached.is_some())));
        debug_assert!(u32::try_from((rows + 1) * columns).is_ok());
        let mut row_of: Vec<u32> = Vec::new();
        if let Some(reached) = &reached {
            row_of = vec![0; self.nodes.len()];
            for (nth, &node) in reached.iter().enumerate() {
                row_of[node as usize] = ((rows - nth) * columns) as u32;
            }
        }
        // Per letter of the automaton, what taking it for each grapheme of the text costs
        // (infinity where the two are too unlike to be substituted): for the letters into the
        // children of the nodes whose rows are filled, which of a table of few rows are few.
        // It was as much to work out for every letter as all the rows of a small automaton.
        if !direct {
            taken.clear();
            taken.resize(letters.len() * columns, 0.0);
            let mut cost_of = |letter: char, row: &mut [f32]| {
                let apart = |similarity: f32| {
                    if similarity < self.min_symbol_similarity {
                        f32::INFINITY
                    } else {
                        self.penalties.substitution * (1.0 - similarity) * BOUND_COST_MARGIN
                    }
                };
                // To each kind of grapheme the text has, then to each position by its kind. (A row
                // of the similarities at a time where the letter has one: the lookup is a load.)
                of_kind.clear();
                if let Some(similarities) = self.similarity.of_ascii(letter) {
                    of_kind.extend(kinds.iter().map(|&ch| {
                        let similarity = match similarities.get(ch as usize) {
                            Some(&similarity) => similarity,
                            None => similarity_of(self.similarity, letter, ch),
                        };
                        if letter == ch { 0.0 } else { apart(similarity) }
                    }));
                } else {
                    of_kind.extend(kinds.iter().map(|&ch| {
                        if letter == ch {
                            0.0
                        } else {
                            apart(similarity_of(self.similarity, letter, ch))
                        }
                    }));
                }
                for (cost, &kind) in row.iter_mut().zip(kind_at.iter()) {
                    *cost = of_kind[kind as usize];
                }
            };
            match &reached {
                Some(reached) => {
                    wanted.clear();
                    wanted.resize(letters.len(), false);
                    for &node in reached {
                        let node = node as usize;
                        for child in plan.nodes[node].first_child..plan.nodes[node + 1].first_child
                        {
                            wanted[plan.nodes[child as usize].letter as usize] = true;
                        }
                    }
                    for ((row, &letter), _) in taken
                        .chunks_exact_mut(columns)
                        .zip(letters.iter())
                        .zip(wanted.iter())
                        .filter(|&(_, &wanted)| wanted)
                    {
                        cost_of(letter, row);
                    }
                }
                None => {
                    for (row, &letter) in taken.chunks_exact_mut(columns).zip(letters.iter()) {
                        cost_of(letter, row);
                    }
                }
            }
        }
        // (Read from here on, and by the slice: not through what holds it from fill to fill.)
        let taken: &[f32] = taken;
        #[cfg(test)]
        let wanted: &[bool] = wanted;
        let top = rows * columns;
        let mut slack: Vec<f32> = vec![0.0; (rows + 1) * columns];
        slack[..columns].fill(f32::NEG_INFINITY);
        // Where a node's row starts (see `CompletionBound::row_of`).
        macro_rules! row_at {
            ($node:expr) => {
                if row_of.is_empty() {
                    top - $node * columns
                } else {
                    row_of[$node] as usize
                }
            };
        }
        // A node's row, from those of its children. (A macro, for a loop of its own over all
        // the nodes and one over those reached: as a closure called from both, or one loop
        // that takes its node from either, the fill of a whole table measured 3-6% slower.)
        macro_rules! fill {
            ($node:expr) => {{
                let i: usize = $node;
                let node = plan.nodes[i];
                let children = node.first_child as usize..plan.nodes[i + 1].first_child as usize;
                let (below, row) = slack.split_at_mut(row_at!(i));
                let row = &mut row[..columns];
                // What the patterns that end here tolerate: their ceiling.
                row.fill(node.own_len - node.own_over_weight * similarity_threshold);
                for c in children {
                    let letter = plan.nodes[c].letter as usize;
                    #[cfg(test)]
                    assert!(
                        reached.is_none() || wanted[letter],
                        "the letter into a child of a node filled has its costs worked out"
                    );
                    let cost = &taken[letter * columns..(letter + 1) * columns];
                    let child = &below[row_at!(c)..][..columns];
                    for (((best, &here), &next), &cost) in
                        row.iter_mut().zip(child).zip(&child[1..]).zip(cost)
                    {
                        *best = best.max(here - deletion).max(next - cost);
                    }
                    row[len] = row[len].max(child[len] - if cut_short { 0.0 } else { deletion });
                    let grandchildren =
                        plan.nodes[c].first_child as usize..plan.nodes[c + 1].first_child as usize;
                    if grandchildren.is_empty() {
                        continue;
                    }
                    let next_is_child =
                        &found[found_from[letter] as usize..found_from[letter + 1] as usize];
                    for j in next_is_child.iter().filter_map(|&at| at.checked_sub(1)) {
                        let j = j as usize;
                        for g in grandchildren.clone() {
                            if letters[plan.nodes[g].letter as usize] == text_chars[j] {
                                row[j] = row[j].max(below[row_at!(g) + j + 2] - swap);
                            }
                        }
                    }
                }
                // An insertion: what the node affords a position on, less one. Each position waits
                // for the one after it, so they are taken four at a time: the wait is then for one
                // subtraction and one maximum in four positions, not in each.
                let mut after = row[len];
                let mut fours = row[..len].rchunks_exact_mut(4);
                for four in &mut fours {
                    let [a, b, c, d] = *four else { unreachable!() };
                    let after_d = d.max(after - insertion);
                    let after_c = c.max(d - insertion).max(after - insertions[0]);
                    let after_b = b
                        .max(c - insertion)
                        .max(d - insertions[0])
                        .max(after - insertions[1]);
                    let after_a = a
                        .max(b - insertion)
                        .max(c - insertions[0])
                        .max(d - insertions[1])
                        .max(after - insertions[2]);
                    four.copy_from_slice(&[after_a, after_b, after_c, after_d]);
                    after = after_a;
                }
                for best in fours.into_remainder().iter_mut().rev() {
                    after = best.max(after - insertion);
                    *best = after;
                }
            }};
        }
        // A child comes after its parent, so one pass from the last node settles every row
        // before its parent reads it.
        match &reached {
            Some(reached) => {
                for &i in reached.iter().rev() {
                    fill!(i as usize);
                }
            }
            None => {
                for i in (0..self.nodes.len()).rev() {
                    fill!(i);
                }
            }
        }
        // (Not what a text of a hundred thousand letters took: that is handed back.)
        if scratch.taken.capacity() <= FILL_SCRATCH_KEPT
            && scratch.kind_at.capacity() <= FILL_SCRATCH_KEPT
        {
            let _ = FILL_SCRATCH.try_with(|kept| kept.set(scratch));
        }
        Some(CompletionBound {
            slack,
            row_of,
            top,
            columns,
            from,
            until: if cut_short {
                to.saturating_sub(margin).max(from + 1)
            } else {
                usize::MAX
            },
        })
    }
}

/// What a fill of the bound's table works in and keeps nothing of: where the text has each
/// letter, what each letter costs at each position, the letters wanted. A fill of a small
/// automaton is a microsecond, and to ask the allocator for each of these and hand it back
/// was a fifth of that; so a thread keeps them, as long as the longest it has filled -- up to
/// [`FILL_SCRATCH_KEPT`].
#[derive(Default)]
struct FillScratch {
    found: Vec<u32>,
    found_from: Vec<u32>,
    taken: Vec<f32>,
    wanted: Vec<bool>,
    /// The distinct graphemes of the text; which of them each position has; where each is
    /// looked up by its code (see `kind_slot`); which letter of the automaton each is; and
    /// what the letter in hand costs taken for each.
    kinds: Vec<char>,
    kind_at: Vec<u32>,
    kind_slots: Vec<u32>,
    letter_of_kind: Vec<u32>,
    of_kind: Vec<f32>,
}

/// Where a grapheme is looked for first among `slots` of them, a power of two: by the top bits
/// of its code multiplied, which mixes upwards.
fn kind_slot(ch: char, slots: usize) -> usize {
    ((ch as u32).wrapping_mul(0x9E37_79B1) >> (u32::BITS - slots.trailing_zeros())) as usize
}

/// The longest text whose letters a fill of a table with a row for every node works out the
/// plain way, a letter at a time over the text. By its kinds of grapheme a text of nine was a
/// third dearer to lay out for a small automaton, and one of twenty-seven still a few
/// instructions in a hundred of the whole search; one of fifty-six as many cheaper.
const FILL_DIRECT_GRAPHEMES: usize = 32;

/// The longest a list of [`FillScratch`] is kept at, in what it holds: a quarter of a megabyte
/// of costs, some thirty letters of an automaton at two thousand positions of a text.
const FILL_SCRATCH_KEPT: usize = 1 << 16;

thread_local! {
    static FILL_SCRATCH: std::cell::Cell<FillScratch> = const {
        std::cell::Cell::new(FillScratch {
            found: Vec::new(),
            found_from: Vec::new(),
            taken: Vec::new(),
            wanted: Vec::new(),
            kinds: Vec::new(),
            kind_at: Vec::new(),
            kind_slots: Vec::new(),
            letter_of_kind: Vec::new(),
            of_kind: Vec::new(),
        })
    };
}

/// The nodes of an automaton small enough that what [`reachable`] costs whatever it finds --
/// its lists, a few hundred nanoseconds -- shows beside the table: it is then for an automaton a
/// third of which, not half, is within reach by deletions alone.
const REACH_SMALL_NODES: usize = 512;

/// The nodes of an automaton from which the nodes within reach whatever the text are counted
/// by the limits of the patterns through each, and not by the most any pattern allows. Under
/// the limits of a dictionary of surnames -- three edits for most, more for the long, any of
/// three kinds of them for the few of four letters -- that is a quarter of 2,000 nodes and a
/// seventh of 20,000 by the one, two thirds and a half by the other; and with the table of
/// what is left such a dictionary is searched 1.3-1.6x faster. A smaller automaton, which the
/// passes cost as much as they save, is told as before.
pub(crate) const REACH_OWN_LIMITS_NODES: usize = 1024;

/// The most edits [`reachable`] follows a state for.
const REACH_MOST_EDITS: usize = crate::structs::FillPlan::DEPTHS - 1;

/// The nodes a state can be at having made no more edits than the patterns through the node
/// allow, in the order of their numbers -- or `None` where that is not worked out: a text of more
/// positions than a word has bits, or limits that allow more edits than
/// [`REACH_MOST_EDITS`].
///
/// A state at any other node is on its way to no match: every pattern it could complete
/// allows fewer edits than it has made. Most nodes of an automaton of long patterns are such
/// for most texts, and each is a row of the table not to be filled.
///
/// Worked out a parent before its children, as the search goes, by the edits made alone: per
/// node and number of edits, the positions of the text a state can be at there having made no
/// more, one bit each. A state gets to a child by matching the text's grapheme where it is the
/// child's, or by an edit: taking another for it, deleting it, having inserted a grapheme of the
/// text, or two graphemes swapped. An edit the limits allow to no pattern is left out; how many
/// of each kind a pattern allows is not counted, only how many in all, which keeps this on the
/// side of taking a node that no state gets to.
fn reachable(
    plan: &crate::structs::FillPlan,
    found: &[u32],
    found_from: &[u32],
    len: usize,
    profile: &LimitProfile,
) -> Option<Vec<u32>> {
    let most = shallow(plan, profile)?;
    // A word of positions per number of edits, a node: four where they will do, as they do
    // for most limits, and are half as much to carry from a node to its children; and a word
    // no longer than the text needs.
    let of_use = match (len, most) {
        (0..32, 0..4) => reachable_in::<u32, 4>(plan, found, found_from, len, profile),
        (0..32, 4..=REACH_MOST_EDITS) => {
            reachable_in::<u32, { REACH_MOST_EDITS + 1 }>(plan, found, found_from, len, profile)
        }
        (0..64, 0..4) => reachable_in::<u64, 4>(plan, found, found_from, len, profile),
        (0..64, 4..=REACH_MOST_EDITS) => {
            reachable_in::<u64, { REACH_MOST_EDITS + 1 }>(plan, found, found_from, len, profile)
        }
        (64..128, 0..4) => reachable_in::<u128, 4>(plan, found, found_from, len, profile),
        (64..128, 4..=REACH_MOST_EDITS) => {
            reachable_in::<u128, { REACH_MOST_EDITS + 1 }>(plan, found, found_from, len, profile)
        }
        _ => None,
    };
    #[cfg(test)]
    if of_use.is_some() {
        assert_eq!(
            of_use,
            reachable_in_step_by_step::<u128, { REACH_MOST_EDITS + 1 }>(
                plan, found, found_from, len, profile
            ),
            "the nodes of use, by the steps masked and by the steps taken one by one"
        );
    }
    of_use
}

/// Whether [`reachable`] is worth its passes over an automaton under a profile's limits, and
/// then the most edits a pattern may make.
///
/// A state gets to any node no deeper than the edits it may make, by deleting its way there.
/// Where those are most of the automaton -- short patterns, loose limits -- there is little to
/// leave out, and the passes cost more than the rows they save.
fn shallow(plan: &crate::structs::FillPlan, profile: &LimitProfile) -> Option<usize> {
    // The root's bounds are the most any pattern allows.
    let most = profile.gate_bounds(profile.get_node_limits(0)).in_all();
    let nodes = plan.nodes.len() - 1;
    let (within_reach, few) = if nodes >= REACH_OWN_LIMITS_NODES && profile.has_pattern_limits {
        // By the limits of the patterns through each node, where they differ in them: a few
        // short patterns that allow many edits put most of an automaton within the most any
        // allows, and next to none of it within its own.
        (profile.within_limit, nodes / 2)
    } else if nodes < REACH_SMALL_NODES {
        (*plan.within.get(most)?, nodes / 3)
    } else {
        (*plan.within.get(most)?, nodes / 2)
    };
    (most <= REACH_MOST_EDITS && within_reach as usize <= few).then_some(most)
}

/// The positions of a text, a bit each: a word, or two for a text too long for one.
trait Positions:
    Copy
    + PartialEq
    + std::ops::BitAnd<Output = Self>
    + std::ops::BitOr<Output = Self>
    + std::ops::BitOrAssign
    + std::ops::Shl<u32, Output = Self>
    + std::ops::Shr<u32, Output = Self>
{
    const NONE: Self;
    const ALL: Self;
    /// The positions `0..=last`.
    fn up_to(last: usize) -> Self;
    fn only(position: u32) -> Self;
}

macro_rules! positions {
    ($word:ty) => {
        impl Positions for $word {
            const NONE: Self = 0;
            const ALL: Self = <$word>::MAX;
            fn up_to(last: usize) -> Self {
                <$word>::MAX >> (<$word>::BITS as usize - 1 - last)
            }
            fn only(position: u32) -> Self {
                1 << position
            }
        }
    };
}
positions!(u32);
positions!(u64);
positions!(u128);

/// A node [`reachable`] has a state get to: where its parent and those of its children that are
/// reached too stand in the list of them, and per number of edits the positions of the text a
/// state can be at there having made no more.
#[derive(Clone, Copy)]
struct Reached<P, const WORDS: usize> {
    node: u32,
    parent: u32,
    children: (u32, u32),
    /// Where the text has the letter of the edge into the node.
    has: P,
    /// The most edits the patterns through the node allow in all.
    limit: u8,
    /// Whether a pattern ends at the node.
    ends: bool,
    at: [P; WORDS],
}

/// [`reachable`], for a text of fewer positions than `P` has bits and limits of fewer edits than
/// `WORDS`.
fn reachable_in<P: Positions, const WORDS: usize>(
    plan: &crate::structs::FillPlan,
    found: &[u32],
    found_from: &[u32],
    len: usize,
    profile: &LimitProfile,
) -> Option<Vec<u32>> {
    debug_assert!(WORDS.is_power_of_two());
    let everywhere = profile.gate_bounds(None);
    let bounds_at = |i: usize| *profile.node_limits.get(i).unwrap_or(&everywhere);
    let edits_at = |i: usize| bounds_at(i).in_all();
    // The root's bounds are the most any pattern allows.
    let any = bounds_at(0);
    let most = edits_at(0);
    if most >= WORDS {
        return None;
    }
    // What is read of a node, a word each and side by side: its letter and where its children
    // are from the plan, its limit from the profile.
    let nodes = profile.reach_nodes.get_or_init(|| {
        plan.nodes
            .iter()
            .enumerate()
            .map(|(i, node)| crate::structs::ReachNode {
                first_child: node.first_child,
                letter: u16::try_from(node.letter).unwrap_or(u16::MAX),
                limit: edits_at(i).min(usize::from(u8::MAX)) as u8,
                ends: node.own_len != f32::NEG_INFINITY,
            })
            .collect()
    });
    // A bit per position of the text, its length included.
    let all = P::up_to(len);
    // Where the text has each letter.
    let has: Vec<P> = found_from
        .windows(2)
        .map(|at| {
            found[at[0] as usize..at[1] as usize]
                .iter()
                .fold(P::NONE, |has, &j| has | P::only(j))
        })
        .collect();
    if has.len() >= usize::from(u16::MAX) {
        return None;
    }
    // The steps below are taken for every number of edits a word is kept for, whatever the
    // limits, and what the limits do not allow is masked out of them: a step that is taken or
    // not by the node, and a loop as long as its limit, are branches the processor guesses
    // wrong at every other node, and those were most of what the passes cost.
    //
    // An edit of a kind no pattern may make takes a state nowhere.
    let allowed = |edits: NumEdits| if edits > 0 { P::ALL } else { P::NONE };
    let (substituted, deleted, inserted, swapped) = (
        allowed(any.substitutions),
        allowed(any.deletions),
        allowed(any.insertions),
        allowed(any.swaps),
    );
    // Per limit, the positions kept for each number of edits: all of the text's for those
    // within the limit, none for the rest.
    let within: [[P; WORDS]; WORDS] = std::array::from_fn(|limit| {
        std::array::from_fn(|edits| if edits <= limit { all } else { P::NONE })
    });
    // The root is where a state starts, at any position.
    let mut reached: Vec<Reached<P, WORDS>> = Vec::with_capacity(64);
    reached.push(Reached {
        node: 0,
        parent: 0,
        children: (0, 0),
        has: P::NONE,
        limit: most as u8,
        ends: nodes[0].ends,
        at: within[most],
    });
    // The list is kept longer than what is listed (`last`), by places for the children of the
    // node gone over: a child is written where the next one is to go, and stays there or is
    // written over. (Whether one is reached is a toss of a coin to the processor, which a
    // branch on it would pay for.)
    let mut last = 1;
    let mut next = 0;
    while next < last {
        let Reached {
            node,
            parent,
            has: has_own,
            at,
            ..
        } = reached[next];
        let above = reached[parent as usize].at;
        let node = node as usize;
        let own_next = has_own >> 1;
        // Two graphemes swapped are the node's letter and the child's: the root has none.
        let over = if node == 0 { P::NONE } else { swapped };
        let first = last;
        let children = nodes[node].first_child..nodes[node + 1].first_child;
        if reached.len() < last + children.len() {
            let longer = (last + children.len()).max(reached.len() * 2);
            reached.resize(longer, reached[0]);
        }
        for child in children {
            let of_child = nodes[child as usize];
            let has_child = has[usize::from(of_child.letter)];
            let limit = usize::from(of_child.limit).min(most);
            let keep = &within[limit];
            // The steps that take a state to the child: its letter matched, and by one edit
            // more another letter taken for it, it deleted, or it and the node's swapped.
            let swap_at = has_child & own_next;
            let mut to = [P::NONE; WORDS];
            for edits in 0..WORDS {
                to[edits] = (at[edits] & has_child) << 1;
            }
            for edits in 1..WORDS {
                let before = at[edits - 1];
                to[edits] |= before << 1 & substituted
                    | before & deleted
                    | (above[edits - 1] & swap_at) << 2 & over;
            }
            // And graphemes of the text inserted once there, one more edit each: `k` of them
            // from `k` edits fewer, taken by doubling.
            if inserted != P::NONE {
                let mut by = 1;
                while by < WORDS {
                    for edits in (by..WORDS).rev() {
                        to[edits] |= to[edits - by] << by as u32;
                    }
                    by *= 2;
                }
            }
            for edits in 0..WORDS {
                to[edits] = to[edits] & keep[edits];
            }
            // A swap goes over a child to its own children, and can where no state gets to
            // the child itself: it is listed then, with no positions, for what is below it.
            // (Told without a branch, as is whether the child is listed: see above the loop.)
            #[allow(clippy::needless_bitwise_bool)]
            let swapped_over = (swapped != P::NONE)
                & (limit > 0)
                & (at[limit.saturating_sub(1)] & has_child >> 1 != P::NONE)
                & (of_child.first_child != nodes[child as usize + 1].first_child);
            reached[last] = Reached {
                node: child,
                parent: next as u32,
                children: (0, 0),
                has: has_child,
                limit: limit as u8,
                ends: of_child.ends,
                at: to,
            };
            // (The positions of fewer edits are among those of more.)
            last += usize::from((to[limit] != P::NONE) | swapped_over);
        }
        reached[next].children = (first as u32, last as u32);
        next += 1;
    }
    reached.truncate(last);
    // The same backwards, a child before its parent: per node reached and number of edits, the
    // positions a state there can complete a pattern from by making no more. A pattern that
    // ends at the node is complete; the rest is the steps above, each taken from its end.
    // A state is of use where it can get to and complete a pattern from within the edits the
    // node's patterns allow in all, and a node where there is such a position.
    //
    // What it reads of a node is what the way down left in the list: the automaton's own
    // arrays, gone over once already, are not gone over again.
    let mut from: Vec<[P; WORDS]> = vec![[P::NONE; WORDS]; reached.len()];
    // Listed from the end, as the nodes are gone over from the last: in order of their numbers.
    let mut of_use: Vec<u32> = vec![0; reached.len()];
    let mut first_of_use = reached.len();
    for this in (0..reached.len()).rev() {
        let Reached {
            node,
            children,
            limit,
            ends,
            at,
            ..
        } = reached[this];
        let limit = limit as usize;
        let mut own = [P::NONE; WORDS];
        if ends {
            // A pattern ends here: complete, wherever in the text.
            own = [all; WORDS];
        } else {
            for child in children.0..children.1 {
                let child = child as usize;
                let below = from[child];
                let letter = reached[child].has;
                own[0] |= below[0] >> 1 & letter;
                for edits in 1..WORDS {
                    let before = below[edits - 1];
                    own[edits] |=
                        below[edits] >> 1 & letter | before >> 1 & substituted | before & deleted;
                }
                if swapped != P::NONE {
                    let grandchildren = reached[child].children;
                    for grandchild in grandchildren.0..grandchildren.1 {
                        let grandchild = grandchild as usize;
                        let over = reached[grandchild].has & letter >> 1;
                        let beyond = from[grandchild];
                        for edits in 1..WORDS {
                            own[edits] |= beyond[edits - 1] >> 2 & over;
                        }
                    }
                }
            }
            if inserted != P::NONE {
                let mut by = 1;
                while by < WORDS {
                    for edits in (by..WORDS).rev() {
                        own[edits] |= own[edits - by] >> by as u32;
                    }
                    by *= 2;
                }
            }
            for (positions, keep) in own.iter_mut().zip(&within[limit]) {
                *positions = *positions & *keep;
            }
        }
        from[this] = own;
        // A state that has made `edits` gets there and has `limit - edits` left to complete a
        // pattern by. (Past the limit no state gets there: nothing meets.)
        let mut meet = P::NONE;
        for (edits, &positions) in at.iter().enumerate() {
            meet |= positions & own[limit.wrapping_sub(edits) & (WORDS - 1)];
        }
        of_use[first_of_use - 1] = node;
        first_of_use -= usize::from(meet != P::NONE);
    }
    of_use.drain(..first_of_use);
    Some(of_use)
}

/// [`reachable_in`] as it was first written, a step at a time and each under its condition:
/// what the tests hold it to.
#[cfg(test)]
fn reachable_in_step_by_step<P: Positions, const WORDS: usize>(
    plan: &crate::structs::FillPlan,
    found: &[u32],
    found_from: &[u32],
    len: usize,
    profile: &LimitProfile,
) -> Option<Vec<u32>> {
    let everywhere = profile.gate_bounds(None);
    let bounds_at = |i: usize| *profile.node_limits.get(i).unwrap_or(&everywhere);
    let edits_at = |i: usize| bounds_at(i).in_all();
    // The root's bounds are the most any pattern allows.
    let any = bounds_at(0);
    let most = edits_at(0);
    if most >= WORDS {
        return None;
    }
    // A bit per position of the text, its length included.
    let all = P::up_to(len);
    // Where the text has each letter.
    let has: Vec<P> = found_from
        .windows(2)
        .map(|at| {
            found[at[0] as usize..at[1] as usize]
                .iter()
                .fold(P::NONE, |has, &j| has | P::only(j))
        })
        .collect();
    // The root is where a state starts, at any position.
    let mut reached: Vec<Reached<P, WORDS>> = Vec::with_capacity(64);
    reached.push(Reached {
        node: 0,
        parent: 0,
        children: (0, 0),
        has: P::NONE,
        limit: 0,
        ends: false,
        at: [all; WORDS],
    });
    let letter_of = |node: usize| plan.nodes[node].letter as usize;
    let mut next = 0;
    while next < reached.len() {
        let Reached {
            node, parent, at, ..
        } = reached[next];
        let above = reached[parent as usize].at;
        let node = node as usize;
        let own_next = has.get(letter_of(node)).copied().unwrap_or(P::NONE) >> 1;
        let first = reached.len() as u32;
        for child in plan.nodes[node].first_child..plan.nodes[node + 1].first_child {
            let has_child = has[letter_of(child as usize)];
            let limit = edits_at(child as usize).min(most);
            let mut to = [P::NONE; WORDS];
            to[0] = (at[0] & has_child) << 1 & all;
            for edits in 1..=limit {
                let mut positions = (at[edits] & has_child) << 1;
                if any.substitutions > 0 {
                    positions |= at[edits - 1] << 1;
                }
                if any.deletions > 0 {
                    positions |= at[edits - 1];
                }
                if any.swaps > 0 && node != 0 {
                    positions |= (above[edits - 1] & has_child & own_next) << 2;
                }
                if any.insertions > 0 {
                    positions |= to[edits - 1] << 1;
                }
                to[edits] = positions & all;
            }
            // A swap goes over a child to its own children, and can where no state gets to
            // the child itself: it is listed then, with no positions, for what is below it.
            let swapped_over = any.swaps > 0
                && limit > 0
                && at[limit - 1] & has_child >> 1 != P::NONE
                && plan.nodes[child as usize].first_child
                    != plan.nodes[child as usize + 1].first_child;
            if to[limit] != P::NONE || swapped_over {
                reached.push(Reached {
                    node: child,
                    parent: next as u32,
                    children: (0, 0),
                    has: P::NONE,
                    limit: 0,
                    ends: false,
                    at: to,
                });
            }
        }
        reached[next].children = (first, reached.len() as u32);
        next += 1;
    }
    // The same backwards, a child before its parent: per node reached and number of edits, the
    // positions a state there can complete a pattern from by making no more. A pattern that
    // ends at the node is complete; the rest is the steps above, each taken from its end.
    // A state is of use where it can get to and complete a pattern from within the edits the
    // node's patterns allow in all, and a node where there is such a position.
    let mut from: Vec<[P; WORDS]> = vec![[P::NONE; WORDS]; reached.len()];
    let mut of_use: Vec<u32> = Vec::with_capacity(reached.len());
    for this in (0..reached.len()).rev() {
        let Reached {
            node, children, at, ..
        } = reached[this];
        let node = node as usize;
        let limit = edits_at(node).min(most);
        let mut own = [P::NONE; WORDS];
        if plan.nodes[node].own_len == f32::NEG_INFINITY {
            for child in children.0..children.1 {
                let child = child as usize;
                let below = from[child];
                let letter = has[letter_of(reached[child].node as usize)];
                own[0] |= below[0] >> 1 & letter;
                for edits in 1..=limit {
                    let mut positions = below[edits] >> 1 & letter;
                    if any.substitutions > 0 {
                        positions |= below[edits - 1] >> 1;
                    }
                    if any.deletions > 0 {
                        positions |= below[edits - 1];
                    }
                    own[edits] |= positions;
                }
                if any.swaps > 0 {
                    let grandchildren = reached[child].children;
                    for grandchild in grandchildren.0..grandchildren.1 {
                        let grandchild = grandchild as usize;
                        let swapped =
                            has[letter_of(reached[grandchild].node as usize)] & letter >> 1;
                        for edits in 1..=limit {
                            own[edits] |= from[grandchild][edits - 1] >> 2 & swapped;
                        }
                    }
                }
            }
            if any.insertions > 0 {
                for edits in 1..=limit {
                    own[edits] |= own[edits - 1] >> 1;
                }
            }
        } else {
            // A pattern ends here: complete, wherever in the text.
            own = [all; WORDS];
        }
        from[this] = own;
        if (0..=limit).any(|edits| at[edits] & own[limit - edits] != P::NONE) {
            of_use.push(node as u32);
        }
    }
    of_use.reverse();
    Some(of_use)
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
        let slots = Self::slots_for(expected);
        Self {
            slots: Self::empty_slots(slots),
            mask: slots - 1,
            epoch: 1,
            len: 0,
        }
    }

    /// The slots of a table made for `expected` states per window.
    fn slots_for(expected: usize) -> usize {
        expected
            .max(8)
            .checked_next_power_of_two()
            .unwrap_or(1 << 20)
    }

    /// Discard every entry, in constant time, by advancing the window generation.
    fn next_window(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            // Wrapped past `u32::MAX`: the stamps can no longer distinguish old slots from
            // empty ones, so wipe them. A thread keeps its table from one search to the next
            // (see `SearchScratch`), so this does come, to a thread that has searched four
            // billion windows: once in some minutes of nothing but small searches, and a
            // table of no more than `SEARCH_SCRATCH_KEPT` slots to wipe.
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
            let mut scratch = SearchScratch::kept();
            scratch.text_chars.clear();
            scratch
                .text_chars
                .extend((0..g.gs_len()).map(|i| g.gs_first_char(i)));
            let found = self.search_unsorted(
                haystack,
                similarity_threshold,
                &g,
                &scratch.text_chars,
                profile,
                (&mut scratch.queue, &mut scratch.visited),
            );
            scratch.keep();
            found
        } else {
            let g = self.build_unicode_graphemes(haystack);
            if u32::try_from(g.gs_len()).is_err() {
                return Err(SearchError::HaystackTooLarge {
                    graphemes: g.gs_len(),
                });
            }
            let mut scratch = SearchScratch::kept();
            scratch.text_chars.clear();
            scratch
                .text_chars
                .extend((0..g.gs_len()).map(|i| g.gs_first_char(i)));
            let found = self.search_unsorted(
                haystack,
                similarity_threshold,
                &g,
                &scratch.text_chars,
                profile,
                (&mut scratch.queue, &mut scratch.visited),
            );
            scratch.keep();
            found
        })
    }

    /// The fuzzy search of a text laid out, by the code made for it: for mappings or none, for
    /// the edits the profile allows in all where it allows no more than six and limits no kind
    /// of them, and for whether the search can have the bound's table (see [`BoundPlan`]). A
    /// search that cannot is made by code that knows of no table: what has been added to the
    /// table's since is no weight on the search of a few patterns at a high threshold, a third
    /// of a microsecond of which is how its loop happens to be laid out.
    // (Inlined where it is called, twice: left to itself it was a call more, and the search of
    // one edit, half a microsecond of it, took 1% more instructions for that.)
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn search_unsorted<'a, G: GraphemeStorage>(
        &'a self,
        haystack: &'a str,
        similarity_threshold: f32,
        graphemes: &G,
        text_chars: &[char],
        profile: &'a LimitProfile,
        kept: (&mut Vec<State>, &mut Option<DedupTable>),
    ) -> FuzzyMatches<'a> {
        let (queue, visited) = kept;
        // The whole text under the beam that is set, or under none; and with an automatic beam,
        // under none for as long as its budget lasts (see `Part`).
        let mut part = Part {
            from: 0,
            beam: self.beam_width,
            budget: match (self.beam_width, self.auto_beam) {
                (None, Some((budget, _))) => Some(budget),
                _ => None,
            },
        };
        let mut found: Option<FuzzyMatches<'a>> = None;
        // (A loop, and not the search written out once for each part: it is inlined where it
        // is called, and is twenty calls.)
        loop {
            macro_rules! search {
                ($mappings:literal, $skip:literal, $edits:literal, $bound:literal, $plan:expr) => {
                    self.search_unsorted_impl::<$mappings, $skip, $edits, $bound, G>(
                        haystack,
                        similarity_threshold,
                        graphemes,
                        text_chars,
                        profile,
                        $plan,
                        &mut part,
                        (&mut *queue, &mut *visited),
                    )
                };
            }
            let edits = profile.max_edits_fast;
            let of_part = if !self.mappings.is_empty() {
                match edits {
                    1 => search!(true, true, 1, false, None),
                    2 => search!(true, false, 2, false, None),
                    3 => search!(true, false, 3, false, None),
                    4 => search!(true, false, 4, false, None),
                    5 => search!(true, false, 5, false, None),
                    6 => search!(true, false, 6, false, None),
                    _ => search!(true, false, 255, false, None),
                }
            } else if edits == 1 {
                search!(false, true, 1, false, None)
            } else {
                let plan = self.bound_plan(
                    text_chars.len(),
                    similarity_threshold,
                    profile,
                    !(2..=6).contains(&edits),
                    part.beam,
                );
                match (edits, plan.is_some()) {
                    (2, false) => search!(false, false, 2, false, None),
                    (2, true) => search!(false, false, 2, true, plan),
                    (3, false) => search!(false, false, 3, false, None),
                    (3, true) => search!(false, false, 3, true, plan),
                    (4, false) => search!(false, false, 4, false, None),
                    (4, true) => search!(false, false, 4, true, plan),
                    (5, false) => search!(false, false, 5, false, None),
                    (5, true) => search!(false, false, 5, true, plan),
                    (6, false) => search!(false, false, 6, false, None),
                    (6, true) => search!(false, false, 6, true, plan),
                    (_, false) => search!(false, false, 255, false, None),
                    (_, true) => search!(false, false, 255, true, plan),
                }
            };
            let all = match found.take() {
                None => of_part,
                // What the windows under the beam found, after what those before them did: a
                // match starts where its window does, so none is in both.
                Some(mut all) => {
                    all.inner.extend(of_part.inner);
                    all
                }
            };
            match self.auto_beam {
                // The budget is spent with windows left: those are searched under the beam.
                Some((_, width)) if part.budget.is_some() && part.from < text_chars.len() => {
                    part.beam = Some(width);
                    part.budget = None;
                    found = Some(all);
                }
                _ => return all,
            }
        }
    }

    /// Whether a search of a text of `text_len` graphemes at `similarity_threshold` under
    /// `profile` can have the completion bound's table (see [`Self::completion_bound`]), and
    /// then how: `None` for a search that never fills it. For a search with no mappings and of
    /// two edits or more; `limits_path` for one under limits of the kinds of edit or of more
    /// than six in all (`MAX_EDITS_FAST == 255` in `search_unsorted_impl`).
    ///
    /// The table costs a pass over the whole automaton per position of the text, so it is for
    /// the searches it pays for: those whose longest pattern tolerates two missing letters.
    /// Not under a beam (`beam`: that of the part of the text searched, see [`Part`]), as the
    /// ceiling is not.
    ///
    /// When the automaton is small beside the text it is filled up front. Otherwise whether it
    /// pays depends on how many states the search expands, which only the search tells. So the
    /// first windows are searched without it, and it is filled once the states they took,
    /// carried over the windows left, outweigh its cells -- the way `auto_beam` caps a search
    /// by what it has spent. Bounding a search part-way is sound: the bound only drops states
    /// that cannot reach a match.
    fn bound_plan(
        &self,
        text_len: usize,
        similarity_threshold: f32,
        profile: &LimitProfile,
        limits_path: bool,
        beam: Option<usize>,
    ) -> Option<BoundPlan> {
        let root = &self.nodes[0];
        let pen = &self.penalties;
        let max_penalties = root.prune_len - root.prune_len_over_weight * similarity_threshold;
        let prune_at_push = beam.is_none();
        if !(prune_at_push && max_penalties >= 2.0 * pen.deletion.min(pen.substitution)) {
            return None;
        }
        let nodes = self.nodes.len();
        let cells = nodes.saturating_mul(text_len + 1);
        // Under limits of an edit or two with no deletion among them, it is the limits that stop
        // a state, not what it has spent: the table then drops next to nothing, and with a row
        // for every node costs as much as the search (strict limits on a few hundred patterns
        // measured 1.5-2x slower with it; see `few_rows` below for when its rows are few). A
        // deletion is what multiplies the states: one for every child of every node.
        let worth = !limits_path || {
            let most = profile.gate_bounds(profile.get_node_limits(0));
            let each = usize::from(most.insertions)
                + usize::from(most.deletions)
                + usize::from(most.substitutions)
                + usize::from(most.swaps);
            let edits = each.min(usize::from(most.edits));
            edits >= 3 || (edits >= 2 && most.deletions >= 1)
        };
        // The positions a table may cover, and how far short of its end it stops serving: by
        // the longest pattern and the insertions a match can pay for, past which no state of a
        // window goes.
        let span = (BOUND_MAX_CELLS / nodes.max(1)).saturating_sub(1);
        // A float cast saturates: a negative or an infinite quotient is no stretch or no bound.
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let margin = if pen.insertion > 0.0 {
            root.prune_len as usize + (max_penalties / pen.insertion) as usize + 2
        } else {
            usize::MAX
        };
        #[cfg(test)]
        let (span, margin) = BOUND_STRETCH.with(|stretch| stretch.get().unwrap_or((span, margin)));
        if !(text_len <= span || span / 2 >= margin) {
            return None;
        }
        // Whether the rows no state can be at are left out of the table (`reachable`): it is
        // then a small part of the automaton's, filled in a small part of the time, and is
        // not waited with. Under limits the table drops little under, that goes for an
        // automaton small beside the text only: the passes take time by the nodes, such a
        // search by the text, and little of it (`BOUND_STRICT_NODES_PER_GRAPHEME`).
        let few_rows = (worth
            || cells <= BOUND_SMALL_CELLS
            || nodes <= BOUND_STRICT_NODES_PER_GRAPHEME * text_len)
            && self
                .fill_plan()
                .is_some_and(|plan| shallow(plan, profile).is_some());
        if !(worth || cells <= BOUND_SMALL_CELLS || few_rows) {
            return None;
        }
        // Not waited with -- but for the limits path under limits loose enough for a state to
        // queue several. There a window that is heavy has the table within its first states
        // (`BOUND_NODES_PER_QUEUED`), and a text of a letter or two, whose windows are not, is
        // spared the passes over an automaton it hardly enters: 20,000 surnames took a third
        // of a millisecond to search a single letter in, for the three hundred states that is.
        let rows_at_once = few_rows && !(limits_path && worth);
        Some(BoundPlan {
            cells,
            span,
            margin,
            worth,
            few_rows,
            at_once: rows_at_once || nodes <= BOUND_NODES_PER_GRAPHEME * text_len,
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
                if let Some(next) = graphemes.gs_find_transition(node, &self.edges, i, ch) {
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
            for &pattern_index in node.output.of(&self.outputs) {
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

    // (Two arguments over what is asked for: the part of the text to search, and the thread's
    // queue and table, which come with the search and are no part of anything it is given.)
    //
    // Never inlined: each of the forty forms of it is a function of its own, with its own
    // registers. Left to the compiler, which form is inlined where it is called from goes by
    // the shape of the caller, and with the call in a loop (`search_unsorted`) it inlined
    // twenty-eight of them into one function: the search of one edit took 5% more
    // instructions for it, the others up to 1.4%.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn search_unsorted_impl<
        'a,
        const MAPPINGS: bool,
        const WINDOW_SKIP: bool,
        const MAX_EDITS_FAST: u8,
        const BOUND: bool,
        G: GraphemeStorage,
    >(
        &'a self,
        haystack: &'a str,
        similarity_threshold: f32,
        graphemes: &G,
        text_chars: &[char],
        profile: &'a LimitProfile,
        plan: Option<BoundPlan>,
        part: &mut Part,
        (queue_kept, visited_kept): (&mut Vec<State>, &mut Option<DedupTable>),
    ) -> FuzzyMatches<'a> {
        // The windows to search and the beam they are searched under: see `Part`. (The budget
        // of states, read once a window, stays where it is: the loop below is short of
        // registers as it is.)
        let (first_window, beam) = (part.from, part.beam);
        #[cfg(test)]
        SEARCH_PARTS.with(|parts| parts.set(parts.get() + 1));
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
        //
        // The queue is the thread's, kept from the search before (see `SearchScratch`), and its
        // own here for as long as the search runs: a local the loop keeps in registers. (Every
        // window empties it as it starts.)
        let mut queue: Vec<State> = std::mem::take(queue_kept);
        queue.reserve(
            beam.unwrap_or(128)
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
        let expected = if dedup {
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
        };
        // The thread's, where it is as large: what the search before left in it is of windows
        // gone by, which the first window here puts behind it as it does its own.
        let mut visited = match visited_kept.take() {
            Some(table) if table.slots.len() >= DedupTable::slots_for(expected) => table,
            _ => DedupTable::new(expected),
        };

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
        let all_edges = &*self.edges;
        let all_outputs = &*self.outputs;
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
                    $node.find_transition_char_no_mappings(all_edges, text_chars[idx])
                } else {
                    graphemes.gs_find_transition($node, all_edges, idx, text_chars[idx])
                }
            }};
        }
        macro_rules! has_edge {
            ($node:expr, $idx:expr) => {{
                let idx: usize = $idx;
                if char_edges {
                    $node.has_edge_char(all_edges, text_chars[idx])
                } else {
                    $node.has_matching_edge_grapheme(all_edges, graphemes.gs_text(idx))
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
                for edge in root.edges.of(all_edges) {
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
        //   the walk can change which of several equal-penalty candidates survives. Under a beam
        //   -- the one set, or the automatic one once its budget is spent -- this stays off and
        //   the traversal order is exactly what it was.
        let inline_saturated = MAX_EDITS_FAST == 1 && !MAPPINGS && beam.is_none();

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
                        n.output.of(all_outputs),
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
        // half of all states. Not under a beam, which selects among the queued states, so that
        // what it keeps is unchanged.
        let prune_at_push = beam.is_none();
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

        // The completion bound (see `completion_bound`): `slack[node * columns + j]` is the most
        // a state at the node, with the text consumed up to `j`, can have spent and still
        // complete a match -- exactly so but for the edit limits, which it takes no more of
        // than the nodes they put out of reach.
        //
        // For the searches that can have it (`bound_plan`, which says how), and they are made
        // by this code with `BOUND`: a constant, so that without it nothing below is.
        let boundable = BOUND && !MAPPINGS && MAX_EDITS_FAST >= 2;
        // The limits path (`MAX_EDITS_FAST == 255`: edit limits per pattern or profile), whose
        // states cost the most and are the most numerous, also tests the bound on a state before
        // it is queued, as the ceiling is, and not only once it is dequeued (7-20% there), and
        // fills it in the middle of a window that turns out heavy (below). On the fixed-budget
        // paths, whose searches are typically a few microseconds, either measured 2-10% slower,
        // so they leave the test to the dequeue and fill the bound between windows only.
        let limits_path = MAX_EDITS_FAST == 255;
        let plan = if boundable { plan } else { None };
        let BoundPlan {
            cells: bound_cells,
            span: bound_span,
            margin: bound_margin,
            worth,
            few_rows,
            at_once,
        } = plan.unwrap_or(BoundPlan::NONE);
        let mut bound: Option<CompletionBound> = None;
        macro_rules! fill_bound {
            ($from:expr) => {
                self.completion_bound(
                    text_chars,
                    similarity_threshold,
                    $from,
                    bound_span,
                    bound_margin,
                    profile,
                )
            };
        }
        // Whether filling the table is still to be decided.
        let mut bound_pending = plan.is_some();
        if bound_pending && at_once {
            bound = fill_bound!(0);
            bound_pending = false;
        }
        // The windows searched so far without the table, and the states they queued.
        let mut unbounded_windows = 0usize;
        let mut unbounded_states = 0usize;

        // The states the windows have expanded between them, for a part with a budget of
        // them; and the first window the part leaves unsearched, which is none unless the
        // budget is spent.
        let mut states_expanded = 0usize;
        part.from = text_chars.len();
        trace!(
            "=== fuzzy_search on {haystack:?} (similarity_threshold {similarity_threshold:.2}) ===",
        );
        // (Written so, and not as a range from the part's first window: of the ways to say it
        // this one is the fewest instructions for the searches of a whole text, on an M5 and
        // on Zen 4 alike, which each way lays out in its own.)
        for start in (0..text_chars.len()).skip(first_window) {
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
                if projected.saturating_mul(BOUND_STATES_PER_CELL) >= bound_cells {
                    bound = fill_bound!(start);
                    bound_pending = false;
                }
            }
            if bound.as_ref().is_some_and(|bound| start >= bound.until) {
                bound = fill_bound!(start);
            }
            // A window no match can start in is not entered: the table tells it of the root as
            // of any state, and the root would be queued, taken and dropped by it -- which under
            // a few edits is all there is to most windows.
            if boundable
                && bound
                    .as_ref()
                    .is_some_and(|table| !table.affords(0, 0.0, start))
            {
                #[cfg(test)]
                BOUND_WINDOWS_SKIPPED.with(|skipped| skipped.set(skipped.get() + 1));
                continue;
            }
            // On the limits path, a window that turns out to queue enough states to pay for the
            // table on its own is not left to finish without it: the table is filled where the
            // search is, and the search goes on with it. What the table drops could not have
            // matched, so the states expanded so far stand, and those still queued are held to
            // it there and then.
            let mut fill_at = if bound_pending {
                let queued = if few_rows {
                    trie.len() / BOUND_NODES_PER_QUEUED
                } else {
                    bound_cells.min(BOUND_MAX_CELLS) / BOUND_QUEUED_PER_CELL
                };
                queued.saturating_sub(unbounded_states)
            } else {
                usize::MAX
            };
            let mut resume = false;
            let mut q_idx = 0;
            'attempt: loop {
                let (slack, row_of, top, columns, bound_from) = match &bound {
                    Some(b) => (
                        b.slack.as_slice(),
                        b.row_of.as_slice(),
                        b.top,
                        b.columns,
                        b.from,
                    ),
                    None => (&[][..], &[][..], 0, 0, 0),
                };
                // A compile-time `false` where the bound can never be filled.
                let bounded = boundable && bound.is_some();
                // Macros rather than closures: as closures, the one capturing the other and
                // both the bound's slices, they stopped being inlined into the push sites, and
                // the searches that never fill the bound measured 5-15% slower for it.
                macro_rules! affordable {
                    ($node:expr, $penalties:expr, $j:expr) => {
                        !bounded || {
                            // Past the table's last position nothing is known, and all goes.
                            let column = ($j as usize).wrapping_sub(bound_from);
                            column >= columns || {
                                let node = $node as usize;
                                let row = if row_of.is_empty() {
                                    top - node * columns
                                } else {
                                    row_of[node] as usize
                                };
                                $penalties <= slack[row + column] + BOUND_SLACK
                            }
                        }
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
                if resume && bounded {
                    // The table has just been filled in the middle of this window. The states
                    // queued without it are held to it here, in one pass, and those it drops
                    // go no further: taken one at a time, each was first looked up among the
                    // states seen -- and put among them -- only to be dropped. (None of them
                    // is missed there: a state of the same key that is no better is dropped by
                    // the table as they are.)
                    let mut kept = q_idx;
                    for at in q_idx..queue.len() {
                        let state = &queue[at];
                        if affordable!(state.node, state.penalties, state.j) {
                            queue.swap(kept, at);
                            kept += 1;
                        }
                    }
                    #[cfg(test)]
                    BOUND_SIFTED.with(|sifted| {
                        sifted.set(sifted.get() + (queue.len() - kept) as u64);
                    });
                    queue.truncate(kept);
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
                    if limits_path && (if worth { queue.len() } else { q_idx }) >= fill_at {
                        bound = fill_bound!(start as usize);
                        bound_pending = false;
                        fill_at = usize::MAX;
                        resume = true;
                        continue 'attempt;
                    }
                    // Beam pruning: if queue grows too large, keep only best candidates
                    if let Some(bw) = beam {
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

                    // (Under a beam every state is looked up: see `DEDUP_FROM_QUEUED`. Asked
                    // of `prune_at_push` here, of the few states of a window that come to it,
                    // and not folded into a threshold held through the loop: held so, it cost
                    // a search of four edits 4-8% on Zen 4, for no more instructions.)
                    if dedup
                        && (queue.len() > DEDUP_FROM_QUEUED || !prune_at_push)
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
                        #[cfg(test)]
                        STATES_SEEN_BEFORE.with(|seen| seen.set(seen.get() + 1));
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

                    let edges = node_ref.edges.of(all_edges);
                    let output = node_ref.output.of(all_outputs);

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
                                                child.output.of(all_outputs),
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
                                    .find_transition_char_no_mappings(all_edges, next_ch)
                                    .and_then(|x| {
                                        trie[x as usize]
                                            .find_transition_char_no_mappings(all_edges, current_ch)
                                    })
                            } else {
                                graphemes
                                    .gs_find_transition(
                                        node_ref,
                                        all_edges,
                                        (j + 1) as usize,
                                        next_ch,
                                    )
                                    .and_then(|x| {
                                        graphemes.gs_find_transition(
                                            &self.nodes[x as usize],
                                            all_edges,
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
                                            child.output.of(all_outputs),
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
            // Automatic beam: accumulate the states this window expanded and, once the running
            // total crosses the budget, leave the windows that remain to be searched under the
            // beam (see `Part`). Checked per window (not per state) so the exact default path
            // carries no hot-loop cost. `queue.len()` is the number of states expanded this
            // window (the frontier is drained to the end).
            if let Some(budget) = part.budget {
                states_expanded += queue.len();
                if states_expanded > budget {
                    part.from = start + 1;
                    break;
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
        *queue_kept = queue;
        *visited_kept = Some(visited);
        FuzzyMatches { haystack, inner }
    }
}

#[cfg(test)]
mod search_scratch_tests {
    use super::{BOUND_FILLS, DedupTable, SEARCH_SCRATCH, SEARCH_SCRATCH_KEPT, SearchScratch};
    use crate::{FuzzyAhoCorasick, FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};

    fn engine(edits: u8, patterns: &[&str]) -> FuzzyAhoCorasick {
        FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(edits))
            .case_insensitive(true)
            .build(patterns.iter().copied())
    }

    fn found(engine: &FuzzyAhoCorasick, text: &str) -> Vec<(String, usize, usize, u8)> {
        let mut found: Vec<_> = engine
            .search(text, &SearchOptions::new().threshold(0.6))
            .unwrap()
            .iter()
            .map(|m| (m.pattern.pattern.clone(), m.start, m.end, m.edits))
            .collect();
        found.sort();
        found
    }

    /// The queue, the table of states seen and the text's `char`s of one search are those of
    /// the next, where they were: not asked for again.
    #[test]
    fn a_thread_keeps_what_a_search_worked_in() {
        let engine = engine(2, &["saddam", "hussein"]);
        drop(SearchScratch::kept());
        let both = found(&engine, "a line with sadam and husein in it");
        for pattern in ["saddam", "hussein"] {
            assert!(
                both.iter().any(|m| m.0 == pattern),
                "no {pattern}: {both:?}"
            );
        }
        let first = SearchScratch::kept();
        assert!(first.queue.capacity() > 0, "no queue kept");
        assert!(first.text_chars.capacity() >= 34, "no text kept");
        let queue = first.queue.as_ptr();
        let text = first.text_chars.as_ptr();
        let seen = first
            .visited
            .as_ref()
            .expect("no table kept")
            .slots
            .as_ptr();
        SEARCH_SCRATCH.with(|kept| kept.set(first));
        assert_ne!(found(&engine, "sadam again"), []);
        let second = SearchScratch::kept();
        assert_eq!(second.queue.as_ptr(), queue, "another queue");
        assert_eq!(second.text_chars.as_ptr(), text, "another text");
        assert_eq!(
            second.visited.as_ref().map(|table| table.slots.as_ptr()),
            Some(seen),
            "another table"
        );
    }

    /// What a long text or a heavy window made large goes back to the allocator, and what is
    /// of the size kept does not.
    #[test]
    fn what_a_search_made_large_is_not_kept() {
        SearchScratch {
            queue: Vec::with_capacity(SEARCH_SCRATCH_KEPT),
            visited: Some(DedupTable::new(SEARCH_SCRATCH_KEPT)),
            text_chars: Vec::with_capacity(4 * SEARCH_SCRATCH_KEPT),
        }
        .keep();
        let kept = SearchScratch::kept();
        assert!(kept.queue.capacity() >= SEARCH_SCRATCH_KEPT);
        assert!(kept.visited.is_some());
        assert!(kept.text_chars.capacity() >= 4 * SEARCH_SCRATCH_KEPT);

        SearchScratch {
            queue: Vec::with_capacity(SEARCH_SCRATCH_KEPT + 1),
            visited: Some(DedupTable::new(2 * SEARCH_SCRATCH_KEPT)),
            text_chars: Vec::with_capacity(4 * SEARCH_SCRATCH_KEPT + 1),
        }
        .keep();
        let kept = SearchScratch::kept();
        assert_eq!(kept.queue.capacity(), 0, "a queue too large, kept");
        assert!(kept.visited.is_none(), "a table too large, kept");
        assert_eq!(kept.text_chars.capacity(), 0, "a text too long, kept");

        // And by a search itself: a text of 20,000 letters.
        let engine = engine(1, &["needle"]);
        assert_eq!(found(&engine, &"hay nedle ".repeat(2000)).len(), 2000);
        assert_eq!(SearchScratch::kept().text_chars.capacity(), 0);
    }

    /// Searches one after another on a thread -- of a window of thousands of states, of a line,
    /// of a long text, of a text not ASCII, by automata of one edit and of four -- find what
    /// each finds on a thread that has searched nothing.
    #[test]
    fn searches_in_a_row_find_what_each_finds_alone() {
        let heavy = engine(4, &["aaaaaaaaaa"]);
        let names = engine(2, &["saddam", "hussein", "ddamhu"]);
        let words = engine(1, &["lorem", "ipsum", "porta"]);
        let long = "Lorem ipsum dolor sit amet, vestibulum prta orci nec ".repeat(40);
        let many = "a".repeat(60);
        let searches: [(&FuzzyAhoCorasick, &str); 10] = [
            (&heavy, &many),
            (&names, "sadam"),
            (&words, &long),
            (
                &names,
                "this is a saddamhu example with sadam and ddamhu too",
            ),
            (&names, "über sáddam, hüssein -- и ещё husein"),
            (&heavy, "aaaaabaaaa"),
            (&words, "lorm"),
            (&heavy, &many),
            (&names, "hussein"),
            (&words, "ipsum porta"),
        ];
        for round in 0..2 {
            for (at, &(engine, text)) in searches.iter().enumerate() {
                let alone =
                    std::thread::scope(|scope| scope.spawn(|| found(engine, text)).join().unwrap());
                assert_ne!(alone, [], "search {at} finds nothing");
                assert_eq!(found(engine, text), alone, "search {at} of round {round}");
            }
        }
    }

    /// A search made as its thread ends -- from the destructor of something else the thread
    /// kept, when what it kept for its searches is gone already -- is made like any other.
    #[test]
    fn a_search_as_its_thread_ends_is_made() {
        use std::cell::RefCell;
        use std::sync::mpsc::{Sender, channel};

        struct AtTheEnd(Sender<(usize, u64)>);
        impl Drop for AtTheEnd {
            fn drop(&mut self) {
                let engine = engine(3, &["hello", "world", "help"]);
                BOUND_FILLS.with(|fills| fills.set(0));
                let found = found(&engine, "helo wxrld").len();
                let _ = self.0.send((found, BOUND_FILLS.with(std::cell::Cell::get)));
            }
        }
        thread_local! {
            static LAST: RefCell<Option<AtTheEnd>> = const { RefCell::new(None) };
        }

        let (send, receive) = channel();
        std::thread::spawn(move || {
            // Kept before the thread has searched anything, so let go of after what its
            // searches keep.
            LAST.with(|last| *last.borrow_mut() = Some(AtTheEnd(send)));
            let engine = engine(3, &["hello", "world", "help"]);
            assert_ne!(found(&engine, "helo wxrld"), []);
        })
        .join()
        .unwrap();
        let (found, fills) = receive.recv().expect("no search as the thread ended");
        assert!(found >= 2, "{found} found as the thread ended");
        assert!(fills > 0, "no table filled as the thread ended");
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
