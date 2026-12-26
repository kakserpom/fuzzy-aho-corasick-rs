# How It Works

A high-level tour of the engine's internals, for the curious and for anyone tuning or contributing.

## The automaton

At build time the patterns are compiled into a trie (an Aho–Corasick automaton) over grapheme
clusters: each node is a pattern prefix, edges are grapheme transitions, and terminal nodes carry the
indices of the patterns that end there. Failure links and per-node metadata are precomputed so the
search never needs to mutate the automaton.

The engine is fully **immutable** after `build`, which is why it is cheap to share across threads
(`&FuzzyAhoCorasick`) and why every search allocates only transient per-call state — and that state is
bounded by the haystack and match density, not by the pattern count (the best-match-per-span map is
reserved conservatively), so per-query memory stays flat on very large automata.

## The fuzzy search

Fuzzy matching is a breadth-first exploration. Conceptually, a *state* is "we are at automaton node
`n`, having consumed up to haystack position `j`, with these accumulated edit counts and penalty". From
each state the search branches:

- **exact transition** — consume the matching grapheme, no penalty (an O(1) map lookup),
- **substitution** — consume a different grapheme, penalty scaled by [similarity](../similarity/custom.md),
- **insertion** — skip a haystack grapheme,
- **deletion** — advance in the pattern without consuming input,
- **transposition** — consume two adjacent graphemes swapped.

The search restarts from every grapheme position, which is what makes it a *multi-pattern, match-
anywhere* fuzzy search rather than a single alignment.

## Why it stays fast

Several mechanisms keep the exponential-looking exploration in check:

- **State deduplication.** Insertions and deletions can reach the same automaton position by
  exponentially many paths; a visited-set collapses states that agree on position, span, and per-type
  edit counts down to the lowest-penalty representative.
- **Pruning ceilings.** Each node stores coefficients for the best score still reachable through it,
  so a state whose penalty already exceeds what any reachable pattern could tolerate — at the current
  threshold — is dropped along with its entire subtree. The ceiling also knows how much text is
  left: a pattern longer than the node's depth plus the remaining haystack cannot be completed
  without deletions, which cost more than the tolerance its extra length adds, so near the end of
  the haystack the ceiling is that of a shorter pattern. (Not with mappings, which let several
  pattern graphemes take one of the haystack's.)
- **The completion bound.** Before a search that may make two edits or more, the most a state
  can have spent and still complete a match is worked out for every node and position of the
  haystack: what a pattern below the node tolerates, less the least its remaining graphemes cost
  to match from there. It is the search's own recurrence — delete, substitute, swap, insert — run
  backwards over the trie, a row per node and a column per position, so a state over that amount
  reaches no match whatever it does, and is dropped. The table costs a pass over the automaton,
  so it is filled up front when the automaton is small beside the haystack, and otherwise once
  the search has shown that it expands enough states to pay for it; a long haystack has it a
  stretch at a time. Not with mappings, and not with a beam.
- **Rows no state can be at.** Under edit limits that are tight beside the patterns — three edits
  on a phrase of thirty letters — most of the automaton is out of reach of any given haystack.
  Two passes of bit operations tell which: one from the root, of the positions a state can be at
  at each node by the number of edits made, and one back from the ends of the patterns, of the
  positions a pattern can be completed from by the edits left. A node where the two do not meet
  within the limits is on the way of no match: its row of the table is not filled, and a state
  that comes to it is dropped. For haystacks of up to 127 graphemes and limits of up to seven
  edits.
- **Push-time guards.** A child state is tested against its own node's ceiling before it is
  enqueued, so a state that could only be dropped never reaches the queue or the visited-set. At
  the last edit level, a *dead-end filter* additionally skips pushes whose child node can neither
  emit a match nor advance — a linear scan of that node's (few) edges, chosen over a stored bitmap
  to keep each node small. (With a beam the ceiling is tested when a state is expanded instead, so
  that the beam selects among the states it always had.)
- **Edit-limit specialization.** Common whole-edit budgets (1–6, and unlimited) are compiled to
  specialized code paths at build time, so limit checks fold into comparisons the branch predictor
  learns immediately. A 1-edit search further skips most start windows outright via a two-character
  reachability test.
- **Zero-allocation ASCII fast path.** All-ASCII haystacks and patterns are matched byte-by-byte
  without grapheme segmentation or case-folded copies, and exact transitions resolve to a linear scan
  of a compact per-node edge array rather than a hash lookup. An edge is looked up by a single
  `char` only when that `char` is the whole grapheme on both sides; a grapheme of several is looked
  up whole.
- **Compact state.** Node indices and grapheme positions are `u32` and the four edit counts pack into
  a single word, keeping the per-state footprint small and cache-dense. A haystack with more than
  `u32::MAX` graphemes can't be indexed this way, so [`search`](../searching/search.md) rejects it
  with `Err(SearchError::HaystackTooLarge)` (rather than truncating to wrong offsets); such inputs
  belong on the [streaming path](../streaming/search.md).
- **Compact automaton.** Each `Edge` is 8 bytes — the grapheme as a `char` (a reserved one for a
  grapheme of several) plus a target node index whose spare high bit doubles as the
  single-ASCII-byte marker (a separate `u8` would cost 4 bytes of padding under `char`'s alignment)
  — and each `Node` is 64 bytes, one cache line, its edges and the patterns that end at it being
  stretches of two arrays the whole automaton shares; so large automata (tens of millions of nodes)
  stay in the hundreds of MB rather than gigabytes.
- **[Beam / auto-beam](../performance/bounding.md).** Optional caps bound the frontier for
  pathological inputs.

## Independent patterns

Every pruning rule above is a bound over the patterns still reachable from a node, so adding
patterns to an automaton only loosens it; a reported match is checked against its own pattern's
limits and the threshold; and the order in which one pattern's states are visited depends on its own
path alone. Together these make a pattern's matches independent of its neighbours, which is what
[sharing a search](../searching/search.md#sharing-one-search-between-automata) rests on. A beam is
the exception. The test suite holds the engine to this over its configurations.

## Scoring

When the search reaches a terminal node within the [edit limits](../building/builder.md), it computes
`similarity = (N − penalties) / N × weight` and keeps the candidate if it clears the
[threshold](../concepts/scoring.md), retaining the best score per `(start, end, pattern)` span. The
various [search entry points](../searching/search.md) then sort and resolve overlaps.

## Streaming and the pre-filter

- **[Streaming](../streaming/search.md)** cuts the input into bounded, overlapping windows. The
  overlap equals the longest possible match (`max_match_graphemes()`), so no match is split, and each
  window owns the matches starting in its non-overlap prefix — giving exactly-once emission with no
  cross-window deduplication.
- **[The pre-filter](../performance/prefilter.md)** is a separate bit-parallel automaton (one machine
  word of NFA states advanced per input symbol) used only to locate candidate regions; the real
  engine described above still produces the results.

The [API documentation](https://docs.rs/fuzzy-aho-corasick) covers the concrete types; the source is
extensively commented if you want the exact recurrences.
