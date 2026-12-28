# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/), and the project follows
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.8.7] - 2026-12-28

Searches find the same matches, but for one under `auto_beam` that spends its budget: it may
find more.

Against 0.8.6, on an Apple M5 and on a Zen 4 server. A search under `auto_beam` that does not
spend its budget takes what a search with no beam does: in the crate's benchmark of six patterns
under four edits it is 4.2x faster on the M5 and 4.3-4.7x on Zen 4. The searches an application
makes through `SharedSearch`, recorded and replayed, are 1.02x faster on both, and 1.07x with
the matches taken by `matches_for_unordered`. The rest of the name-screening workload of 0.8.4
to 0.8.6 is as it was, 0.98-1.04x on either machine -- by instructions from 3.1% fewer to 0.4%
more on the M5, from 1.3% fewer to 0.1% more on Zen 4 -- and what each of its searches finds is
the same, match for match.

### Added

- **`SharedSearch::matches_for_unordered`.** `matches_for` brings an automaton's matches into
  order of position when the options leave them unsorted, so that the result does not hang on
  the order of the automaton's patterns. A caller that ranks the matches itself has no use for
  that order and pays for it at every automaton: `matches_for_unordered` returns the same
  matches as they are gathered -- pattern by pattern, each pattern's by position. Under options
  that rank the matches the two calls return the same list. In the searches an application
  makes through `SharedSearch`, recorded and replayed, where taking the matches is about an eighth
  of the time, a search with every automaton's matches taken takes 4.7% less on an Apple M5 and
  3.3% less on Zen 4.

### Changed

- **`SharedSearch::new` puts the matches by pattern without sorting them all.** What the one
  search finds was sorted by pattern and position; the matches of each pattern are now counted
  and put where that pattern's go, and one pattern's few are brought into order of position
  when they are not in it. The searches an application makes through `SharedSearch`, recorded
  and replayed, take 1.7% less in `new` on an Apple M5 and 1.3% less on Zen 4; what an
  automaton takes is the same.

- **An automatic beam costs nothing until it is spent.** With `auto_beam` set a search was made
  as under a beam from its first state -- no completion bound, a state held to its ceiling only
  when it was expanded, no state walked in place -- for a beam that as a rule never came. It
  is now the search an automaton with no beam makes, state for state, until `budget` of its
  states are expanded; the windows left are then searched under the beam as they were, in a
  second pass over the rest of the text. The crate's benchmark of six patterns under four
  edits, which never spends a budget of 200,000 states, takes 53 us and not 230 on an Apple M5,
  140 and not 600 on Zen 4. Searches with no beam and under a set one take what they took:
  at most 0.4% more instructions on either machine, and as a rule a little fewer.

  The budget is of the states the search expands, and that search expands several times fewer
  than the one it took the place of. A budget is spent later than it was, or not at all: a
  search that was cut short is cut later and may find more, and takes up to as long as its
  budget allows.

### Documentation

- The book and the README, which since 0.8.6 said what an automatic beam cost a search that
  never spent it, say that it costs nothing.
- The book says what order the matches an automaton takes from a shared search come in, with
  `matches_for` and with `matches_for_unordered`, where the two differ in more than order, and
  what the second saves on both machines; the tips point to `SharedSearch`, and the page on the
  internals says how a shared search is made.

## [0.8.6] - 2026-12-27

Searches find the same matches. An unranked search of an automaton whose patterns all carry the
same limits returns them in another order.

On the name-screening workload of 0.8.4 and 0.8.5, against 0.8.5, on an Apple M5 and on a Zen 4
server: an automaton of 300 to 3,000 surnames is searched 1.75-2.5x faster, of 20,000 2.5-2.7x;
under a fixed budget of two edits 2.7-3.4x, of three 2.1-2.4x; under strict limits 1.8-2.5x, of
20,000 1.1x. One automaton per record 1.06-1.16x, under two edits 1.9-2.0x, under strict limits
1.4-1.5x; `SharedSearch` 1.18x. A few patterns in a line 1.01-1.12x. A 70k-grapheme document
against 300 surnames as before, against one record's automaton 1.1-1.2x. Building as before,
within 1%. One case is slower: a budget of four edits with no beam, by 2-3% on Zen 4, with 2%
fewer instructions; on the M5 it is as before.

The searches the application that workload is modelled on makes of this crate, recorded and
replayed: 4.0x faster on the M5 and 4.8x on Zen 4 -- 1.25-1.37x those through `SharedSearch`,
4.8-5.7x those of an automaton searched directly. In the application a query is 1.1x faster.

### Changed

- **The bound's table leaves out the rows no state can be at.** Under edit limits that are tight
  beside the patterns, most nodes of an automaton are out of reach of a given text: no state gets
  to them, or none completes a pattern from them, within the edits the patterns allow. Two passes
  of bit operations tell which before the table is filled -- the positions a state can be at at a
  node by the edits made, from the root, and those a pattern can be completed from by the edits
  left, from the patterns' ends -- and a node where the two do not meet is not filled, and drops
  the state that comes to it. A vocabulary of 226 phrases of up to 59 letters under three edits,
  searched in names of some 22 letters, had 57 of its 2,457 rows left to fill, and the search is
  3.6x faster; 300 surnames under two edits 2.25x and under three 1.7x, 20,000 surnames 1.9x.
  For texts of up to 127 graphemes and limits of up to seven edits, and where the nodes within
  reach of any text are few of the automaton -- otherwise the table is filled as before, in the
  same time.
- **A search is gated on a cap that is set beside a total.** With both -- `edits(3)` and
  `substitutions(1)` -- a match was always held to both, but the search went on with states the
  total alone allowed, and dropped their matches at the end. It now stops them where they pass
  the cap.

- **Limits that every pattern carries alike are the engine's.** `Pattern::fuzzy` with the same
  limits on each pattern took the search to the path for limits that differ by pattern: a
  bound looked up at every node, and none of what is made for a total alone -- the windows a
  one-edit search skips, the states it walks in place. Such limits are now taken as if given to
  the builder, alike in what they allow however they are written, and a total with caps no
  less than itself (`edits(1).insertions(1).deletions(1)`) as the total it is. Dictionaries of
  9,000 to 21,000 short words built that way are searched 2.5x faster, and keep no bounds a
  node. An unranked search of such an automaton returns the same matches in another order.
- **A table of few rows costs no more than its rows.** With the rows no state can be at left
  out, a table still had a row's place for every node, cleared before each search. The rows
  filled are now side by side, found through a list of where each node's is; a table with a row
  for every node is addressed as before. The vocabulary search above is a further 1.1x faster.
- **Strict limits fill the table too, where the automaton is small beside the text.** Under an
  edit or two with no deletion among them the table drops little, and was not filled past a few
  nodes: with a row for every node it cost as much as the search. With the rows no state can be
  at left out it pays again -- up to a size, as the passes that tell those rows take time by the
  nodes and such a search by the text. It is now filled where the automaton has no more than 512
  nodes for each letter of the text. Surnames under an insertion and a substitution, searched in
  names of 15 to 30 letters: 2.3x faster for 300 of them (2,300 nodes), 1.2-1.7x for 1,000
  (7,000 nodes), as before for 3,000 and more.
- **A table filled in the middle of a window is filled sooner, and holds the queue to itself.**
  Under loose per-type limits an automaton too large beside the text to have its table filled
  up front has it filled in the first heavy window. That was decided by the states expanded;
  a state of such a search queues several, and by then five times as many stood in the queue,
  each to be taken, looked up among the states seen and dropped. It is now decided by the
  states queued, and those the new table drops are taken out of the queue in one pass.
  Dictionaries of 300 to 3,000 surnames under an insertion or three, a deletion, a substitution
  and a swap are searched 1.3-1.4x faster. A text too short to queue that many states is
  searched without the table, as before.
- **The passes that tell the rows to fill take two thirds of the time.** They were most of
  what a search of a large dictionary cost: 20,000 surnames, 109,000 nodes, a fifth of them
  gone over for the twentieth whose rows are filled. A step was taken or not by the node and
  its limits, and whether a child is reached at all is a toss of a coin: the processor guessed
  wrong at every other node. The steps are now taken for every number of edits a word is kept
  for, with what the limits do not allow masked out, a child is written to the list and stays
  there or is written over, and the way back reads what the way down left in the list and not
  the automaton again; a text of under 32 graphemes has its positions in half a word. That
  dictionary is searched 1.26x faster, a vocabulary of 226 phrases 1.06x.
- **The nodes within reach are counted by their own patterns' limits.** Whether the passes are
  worth making was told by the nodes within the most edits any pattern allows, and a few
  short patterns that allow many put most of an automaton there: of surnames under three
  edits, more for the long, with the few of four letters under six, two thirds of 2,000 nodes
  and a half of 20,000 -- but a quarter and a seventh of them within the edits of the
  patterns through each. An automaton of 1,024 nodes or more is now told by those, counted
  when it is built. Dictionaries of 300 to 3,000 such surnames are searched a further
  1.3-1.6x faster; one of words of three or four letters, which are within reach whole, as
  before.
- **What a letter costs at each position is worked out for the letters wanted, by the kinds of
  grapheme the text has.** Before any row of the table, every letter of the automaton had its
  cost worked out at every position of the text, and where the text has it found by going
  over the text for each: as much as all the rows of a small automaton, and for a table of
  few rows several times them. The positions of the letters are now found in one pass over
  the text; the costs are worked out for the letters into the children of the rows filled,
  once for each distinct grapheme of the text -- a name has a dozen, a page a few dozen --
  and laid out by position; and what a fill works in is kept by the thread from one fill to
  the next. A table with a row for every node, of a text of up to 32 graphemes -- which has
  about as many kinds of them as graphemes -- has its letters worked out as before, a letter
  at a time over the text. Four patterns under two edits are searched 1.3x faster, a small
  automaton under strict limits 1.1x, a text of a thousand letters 1.1x.
- **A search that cannot have the bound's table is made by code that knows of none.** Whether
  a search can have the table -- no beam, a longest pattern that tolerates two missing
  letters, limits that leave it something to drop -- is now told before the search is
  entered, and one that cannot is made by its own copy of the search, compiled without the
  table. What the table's side has grown by since 0.8.5 was weighing on the searches that
  never fill one: a twentieth more instructions for two patterns at a high threshold, and a
  loop laid out the worse for it. That search now takes 8% fewer instructions than in 0.8.5.
- **A window no match can start in is not entered.** The table tells it of the root as of any
  state; the root was queued, taken, looked up among the states seen and dropped by it, which
  under a few edits is all there is to most windows -- 24 of the 26 of a name searched for
  four patterns.
- **The states of a small window are not looked up among those seen.** A window that has
  queued no more than 16 states has next to none that repeat -- ten of the 450 a search of
  two patterns in seventy letters takes -- and the lookup was a sixth of such a search. A
  state taken before that and met again is expanded again, once. Not under a beam, set or
  automatic, which chooses among the states queued and counts them: there every state is
  looked up as before.
- **What a search works in is kept by the thread.** Its queue, the table of the states it
  has seen and the text laid out a `char` a grapheme were asked of the allocator for every
  search and handed back, the table cleared each time: a tenth of a search of a few patterns
  in a line. A thread now keeps them from one search to the next, up to a tenth of a megabyte
  each. One automaton a record, searched in a name, takes 1.1-1.15x less time for it, and in
  a word of it 1.1-1.2x less. (A search made as its thread ends, from the destructor of
  something else the thread kept, has nothing kept for it and is made all the same.)
- **The search is compiled once, in this crate.** The function every search goes through was
  marked `#[inline]`, so each crate that calls `search` compiled the whole search again for
  itself -- some forty copies of its loop, one for each kind of limits -- beside the copy
  here. It no longer is: a program that searches is 400 KiB smaller for it -- smaller than
  with 0.8.5, for all the copies of the search added since -- and runs the same code
  whoever calls.
- **A table of few rows waits for a window that is heavy.** Under loose per-type limits it was
  filled before the first state whatever the text, by passes over the nodes within reach:
  20,000 surnames took a third of a millisecond to search one letter in, for the three hundred
  states that is. It is now filled once a window has queued a state for every 64 nodes, as a
  heavy window does at once and a window of a short text never. In those surnames a text of
  one letter is searched 1,100x faster, of two 85x, of three 6x; of four 6% slower, where the
  table is filled after all; longer texts as before.
- **Failure links are made only for an automaton that can be searched exactly.** Only the
  exact scan reads them, and a search takes it under a profile that allows no edit: an
  automaton with no such profile was given them all the same, a sixth of what building a few
  hundred patterns costs. A `SharedSearch`, which builds one automaton a search, takes 1.03x
  less time.
- **`SharedSearch` keeps the patterns it searches in a table of its own.** A pattern is looked up
  for every automaton that holds it, twice: when the patterns are gathered and when an automaton
  takes its matches. Those were two maps of the standard library, the second owning a `String` a
  pattern; it is now one table, the texts end to end in one buffer and a key hashed a word of its
  text at a time. The matches are side by side in one array, a pattern's a stretch of it, and a
  pattern that the haystack's letters rule out is no longer copied first.
- **An automaton keeps the keys a `SharedSearch` knows its patterns by.** A key was hashed, and
  its limits packed, for every pattern of every automaton of every shared search, and again when
  an automaton took its matches, though the automata are the same from one search to the next.
  Both are now worked out the first time an automaton takes part under a profile and kept with
  it (16 bytes a pattern), and the table is made for the patterns the automata have between
  them at once and not grown as it fills. The shared searches above take a further 1.03x less
  time.
- **`SharedSearch::matches_for` orders unranked matches by sorting a word a match** -- where it
  starts, where it ends, its place -- and builds each match once, in its place, where it built
  them all and merged them. With the table, the shared searches an application made and the
  matches its automata took from them (1,500 searches of some 53 automata each, 40 matches an
  automaton) take 1.15x less time.

### Documentation

- `FuzzyLimits::edits` says that a per-type cap set beside it holds too, which it always did.
- The book's page on the internals describes the completion bound that took the place of the
  letters bound in 0.8.5, and what has changed in it and around it since.
- The book's page on bounding says what a beam costs. With `beam_width` or `auto_beam` set the
  completion bound is not used and a state is held to its ceiling only when it is expanded --
  under `auto_beam` from the first state, not once its budget is spent -- so a search that never
  needed a cap takes longer with one: four times as long in the crate's benchmark of six
  patterns under four edits. The page said such searches were unaffected, and so did the
  README, which now says the same as the page.
- The book says that a thread keeps the buffers of its searches, that limits alike on every
  pattern are the builder's, and that the order of an unordered result is not specified.

## [0.8.5] - 2026-12-26

Search results are unchanged.

### Changed

- **A fuzzy search drops every state that cannot complete a match.** The letters bound of 0.8.3
  and its windowed form of 0.8.4 took what a pattern's remaining letters cost at least from which
  of them the text lacks. The bound is now exact: what a state at a node and a position of the
  text can have spent and still complete a match -- the most, over the patterns below the node,
  of what the pattern tolerates less the least its remaining graphemes cost to match from there.
  It is the search's own recurrence (delete, substitute, swap, insert) run backwards over the
  trie, a row per node and a column per position: a third of the windowed table's work, and
  nothing left for a tighter one to drop but what the edit limits stop, which it leaves out.
  It takes the place of both.
- **A long text has the bound too.** The table is capped at 16 MiB, which a document times an
  automaton of any size exceeds; the search then went without. It is now filled for a stretch
  of the text at a time, and again as the windows near its end.
- **The table is not filled under limits that leave it nothing to drop**: an edit or two with no
  deletion among them, where it is the limits that stop a state. Those searches paid for the
  letters bound's table and now do not.
- **Building folds each distinct grapheme once**, not each occurrence, and splits an ASCII
  pattern by bytes.
- **A node is one cache line: 64 bytes, down from 96.** Its edges and the patterns that end at
  it were a heap block each; they are now stretches of two arrays the automaton shares, which
  spares a build two allocations a node (and the drop two frees), and puts the edges of
  neighbouring nodes side by side. The prefix weight a node carried, which the builder worked out
  and no search read, is gone. Building is 1.1-1.25x faster for it and `SharedSearch` 1.07x; a
  search of an automaton already built is within 1.5% either way, but for a budget of one edit,
  which is 3% slower: reaching a node's edges takes an addition it did not.
- **The bound's table fills faster.** A position's entry waits for the next one's where an
  insertion is taken; the positions are now taken four at a time, so that the wait is once in
  four. An automaton of 300 surnames 1.13x, a long text 1.29x. And `SharedSearch` hashes a
  pattern's limits as one word, not as five options.
- **`SharedSearch::matches_for` merges what it once sorted.** A pattern's matches are put in
  order of position once, when the search is made, rather than for every automaton that takes
  them; and not at all under a ranking, which orders them whatever order they come in.

  On the name-screening workload of 0.8.4 (Russian names, Cyrillic and transliterated,
  per-pattern limits of three edits and more at threshold 0.6), against 0.8.4: `SharedSearch`
  2.0x, one automaton per record 2.4x, an automaton of 300 to 1000 surnames 4.0-4.4x, of 20k
  2.0x; a 70k-grapheme document against 300 surnames 18x. A fixed budget of three edits 3.0x,
  of two 1.5x. Strict limits on small automata 1.1-1.2x. Building 1.3-1.55x. Three cases are
  1.5-3% slower: a budget of one edit, the crate's `basic` benchmark, and strict limits on the
  20k automaton.

  In the application that workload is modelled on, where this crate was a third of a query, a
  query is 1.2x faster and the process takes 40% less memory once loaded.

## [0.8.4] - 2026-12-26

Search results are unchanged.

### Changed

- **The letters bound of 0.8.3 is no longer ASCII only.** A letter is a grapheme's `char`, so the
  bound now also prunes the searches of Cyrillic, Greek, accented or CJK text, and of automata
  with graphemes of several `char`s (those edges are taken to cost nothing, which keeps it a
  bound). It is also tested on a state before the state is queued, on the edit-limits path
  (per-pattern limits and profiles).
- **Large automata get the bound once the search shows it to pay.** It was only computed for
  automata of at most 256 nodes per grapheme of the text, as its table takes a pass over the whole
  automaton. Beyond that, the first windows are now searched without it, and the table is filled
  once their states, projected over the windows left, outweigh its cells — or, on the edit-limits
  path, as soon as a window alone has spent enough, the window then being searched again with it.
  A search that stays cheap (strict limits) never fills it; the table is capped at 16 MiB.

  On a name-screening workload (Russian names, Cyrillic and transliterated, per-pattern limits
  of three edits and more at threshold 0.6): one automaton of 20k surnames 3.2x faster, one
  automaton per record (each candidate searched) 1.9x, `SharedSearch` over the candidates 1.8x.
  Strict limits on the large automaton, and the crate's benchmarks, are within a few percent.
- **Text outside ASCII no longer pays a hash lookup per edge.** An edge was looked up by its
  `char` only on ASCII text; on any other, each transition and each dead-end test hashed the
  grapheme's `&str`. They now go by the `char` whenever every edge of the automaton is a single
  one. And a `Similarity` with no pairs outside ASCII (the default) answers such a pair without
  hashing it.
- **The bound's table is filled in one pass**, a node's row written in place: the trie is a
  tree, so the change-tracking loop over it had nothing to converge. Nodes are also numbered
  breadth first, a node's children side by side, which the edge loops visit in order.

  On the same workload: 1.26x on the 20k-surname automaton, 1.24x per record, 1.07x with
  `SharedSearch`, 1.13x under strict limits; the crate's benchmarks 2-7% faster.
- **Building is about 1.5x faster**, which `SharedSearch::new` does for every haystack. The
  trie is built without a hash map and an owned `String` per edge: graphemes are interned once,
  and the children found through one map for the whole trie. The edges keep their order exactly,
  and with it which of several equally good alignments a search reports. A finished node keeps a
  map only for the graphemes a `char` does not tell apart (of several `char`s); the rest,
  Cyrillic included, are looked up among its edges, and an automaton of Russian names now carries
  no map at all.
- **The bound's table is filled from a compact copy of the trie**, made the first time one is
  filled: per node its first child, the letter into it and its patterns' ceiling, side by side,
  instead of the nodes and their scattered edge lists. 1.12x on the 20k-surname automaton.

  `SharedSearch` 1.14x on the workload above. The crate's benchmarks move by up to 3% either way
  between builds of the same search code: that is code placement, not work (forcing 64-byte
  alignment on both sides evens them out).
- **Building a large automaton is about 13x faster** (20k surnames and their transliterations,
  33k nodes: 345 ms, now 26 ms), and a small one 1.16x. The map of the trie's children was keyed
  with the grapheme in the low half, and `FxHasher`'s low bits come from the key's low bits alone,
  so the trie's nodes went into as many chains as it has letters. The node is in the low half
  now; once the nodes are numbered, a child is found among its parent's, which are side by side,
  rather than through a second copy of the map. `SharedSearch` 1.05x on the workload above,
  which also no longer copies each pattern's text to tell patterns apart.
- **The letters bound no longer counts letters a pattern cannot reach.** A letter cost only if
  the whole rest of the text lacked it, so in a text of several words searched for words -- a
  full name against names -- the letters of the other words stood in for a pattern's own. The
  rest of a pattern, `m` graphemes of it, is matched within the next `m` of the text and one
  more for each insertion, so the bound is now also worked out for stretches of the text of a
  ladder of lengths, a wider one at the price of the insertions that reach it. That table has a
  column per position and a row per node and length, so it is filled only on the edit-limits
  path, where some pattern may take three edits or more, the text is longer than the longest
  pattern, and the search has gone on long enough to pay for it; the search then carries on
  with it from where it is.

  On the workload above: `SharedSearch` 1.27x, one automaton per record 1.10x, an automaton of
  300 surnames 1.16x; forty names in one text against a record's automaton 2.5x. Strict limits,
  one-word texts, the 20k-surname automaton and the crate's benchmarks are within 2%.

### Fixed

- **`cargo test` no longer holds gigabytes of output.** The search printed a line per expanded
  state, and overlap resolution one per match, under `cfg(test)`; libtest keeps a test's captured
  output until it ends, so the property sweeps grew to several GB (and the suite took 15 s, now
  3 s). That trace is now behind `--cfg fuzzy_trace`.

## [0.8.3] - 2026-12-20

Search results are unchanged.

### Changed

- **A fuzzy search drops the states whose patterns need letters the rest of the text lacks.** A
  letter of a pattern that the text has none left of is deleted or substituted, whichever way the
  match goes on; so a state can afford no more than the most a pattern completed from its node
  tolerates, less what that pattern's remaining letters absent from the rest of the text cost at
  least. The amounts are worked out per node before the search — for the searches that may make
  two edits or more over an automaton small beside the text, with single-`char` edges, an ASCII
  text and no beam. The `fuzzy_levels/edits/3` benchmark is 18% faster; a search of a
  short name in an automaton of a few hundred name tokens, three edits allowed, about a third.

## [0.8.2] - 2026-12-20

### Fixed

- **A match exactly at the threshold no longer depends on the other patterns.** A node's pruning
  ceiling and a match's similarity test are one inequality computed two ways, and for a match
  whose similarity equals the threshold rounding could make them disagree: the pattern searched
  alone lost the match to the ceiling, and found it among longer patterns, whose ceiling is
  higher. The ceiling now carries a margin for rounding, and the similarity test alone decides.
  A search may so report matches at the threshold that it used to miss; nothing it reported is
  lost.

## [0.8.1] - 2026-12-20

Search results are unchanged.

### Changed

- **`SharedSearch` leaves out the patterns the haystack's letters rule out.** A letter of a pattern
  that a stretch of the haystack lacks costs at least one edit there: a deletion or the cheapest
  substitution. A pattern that would cost more than its edit limits or the similarity threshold
  allow in every stretch it could match is not put in the shared automaton; `matches_for` reports
  no match for it, as its own search would. On searches shared by automata that have little in
  common with the haystack a quarter to a third of the patterns go, and with them their states.
  ASCII haystacks only; any other haystack is searched as before.

## [0.8.0] - 2026-12-16

Additive: code that compiled against 0.7 compiles against 0.8, and search results are unchanged.

### Added

- **`SharedSearch`**: one search of a haystack shared by many automata, as a type. 0.7.0 gave the
  pieces (`FuzzyMatches::from_matches`, `FuzzyMatches::apply`) and left the caller to build the
  automaton over the distinct patterns, tell the patterns apart and assemble each result.
  `SharedSearch::new(automata, haystack, &opts)` builds that automaton from the automata
  themselves and searches it once; `matches_for(&automaton)` returns what that automaton's own
  `search` with the same options does. Two patterns are searched as one when their text, weight
  and edit limits under the profile agree — not their text alone. The automata must share their
  settings and have neither a beam nor multi-character mappings: `new` fails with the new
  `SearchError::Unshareable(Unshareable)` otherwise, and `matches_for` returns `None` for an
  automaton that was not searched for. The independence sweep now runs through it too.

## [0.7.0] - 2026-12-13

Search results change for text containing a grapheme of several code points (a letter followed by
a combining accent); see `MIGRATING.md`. No API is removed or changed.

### Fixed

- **A grapheme of several code points is no longer taken for its first.** Without mappings the
  fuzzy search found an exact transition by comparing first `char`s, so an edge for `a` + U+0301
  could be taken for the exact transition on `a` (depending on edge order), and the plain `a`'s own
  edge then became a zero-penalty substitution. A pattern with a combining accent thereby changed
  what the other patterns of its automaton matched, costing them an edit and, at the limit, the
  match. The same held for a decomposed accented letter in the haystack.
- **The one-edit window pre-skip and the exact search** consulted the ASCII edge bitmap with the
  first `char` of a haystack grapheme: a window starting with a letter plus a combining accent was
  skipped, and an exact pattern containing one was not found unless another pattern had an edge for
  the plain letter.
- **Substituting such a grapheme is no longer free.** It compared equal to anything sharing its
  first `char` — similarity `1.0`, an edit without a penalty. A grapheme of several code points is
  now represented by a reserved `char` and is similar to nothing, like a precomposed letter absent
  from the similarity table.
- **The node-size test** is release-only; a debug build's nodes carry extra fields.

### Added

- **`fold_diacritics`** (feature `diacritics`, off by default): a letter and its accented variants
  — precomposed or with combining marks — are one symbol, matched exactly at no penalty and without
  spending an edit, the way case is under `case_insensitive`. Latin, Greek and Cyrillic letters;
  spans stay on the haystack as given. Depends on `unicode-normalization`.
- **Sharing one search between automata: `FuzzyMatches::from_matches`** and a public
  **`FuzzyMatches::apply`**. What a pattern matches in a haystack does not depend on the other
  patterns of its automaton, so when the same haystack has to be searched by many automata that hold
  some of the same patterns (one small automaton per record, say), one automaton over their distinct
  patterns can be searched once instead:

  1. search the shared automaton with the default `Order::Unsorted` / `Overlap::Keep` — every match
     above the threshold;
  2. for each automaton, collect the matches of its own patterns (with its own `pattern` and
     `pattern_index`) into `FuzzyMatches::from_matches`;
  3. rank and resolve them with `FuzzyMatches::apply` — the result is exactly what that automaton's
     own `search` with those options returns.

  This holds for every setting except a beam (`beam_width`, or `auto_beam` past its budget), which
  keeps the best states of the whole frontier and so makes a pattern's matches depend on its
  neighbours. A sweep test checks the independence over the engine's configurations. Worked example:
  [Sharing one search between automata](https://kakserpom.github.io/fuzzy-aho-corasick-rs/searching/search.html#sharing-one-search-between-automata).

### Performance

- **A state over its node's ceiling is dropped before it is queued.** It used to be queued and
  entered in the dedup table first; on an automaton of many patterns, whose root ceiling (all the
  push-time guards knew) is far looser than most nodes', that was close to half of all states.
- **The ceiling accounts for the text left.** A pattern longer than the node's depth plus the
  remaining haystack needs deletions that cost more than the tolerance its length adds, so near the
  end of the haystack the ceiling is that of a shorter pattern. Not with mappings.

  Together, on real name-screening searches: 28% less time against automata of some 160 patterns,
  9% against ones of some 15. Results are unchanged; neither applies with a beam.

### Tests

- The brute-force reference aligns graphemes rather than `char`s, and a sweep holds the search to
  it over graphemes of several code points.
- A sweep checks that a pattern's matches do not depend on the automaton's other patterns — the
  property a shared search rests on — over the engine's configurations, and that a beam breaks it.
- Consistency sweeps over non-ASCII text: spans are ranges of whole graphemes; the pre-filter and
  the stream agree with the plain search; segments spell out the haystack; a case-insensitive
  search is a search of the folded; length-changing case folds keep spans on the haystack; a limit
  profile is per-pattern limits.

## [0.6.3] - 2026-12-13

### Performance

- **Smaller trie nodes.** A node is 96 bytes instead of 128: the grapheme-keyed transition map,
  which the finished automaton keeps only for multi-byte edges (so almost never), sits behind a
  pointer instead of inline, and a field that was written at build time but never read is gone.
  The fields read on every expanded state keep their layout. A wide automaton is mostly nodes:
  one of 273k short patterns (1.2M nodes) drops from 153 to 115 MB. Search speed is unchanged.
- **Exact pattern storage.** The automaton's pattern list no longer keeps the spare capacity it
  grew with (up to half as much again).

## [0.6.2] - 2026-12-13

### Fixed

- **Dedup table sizing.** The initial size of the per-window state-dedup table was chosen by an
  inverted condition: the exact and one-edit searches, which never probe it, got the sized table,
  while the multi-edit searches that rely on it started at the 8-slot minimum and grew by rehashing.
  Results are unchanged (the table only deduplicates).

## [0.6.1] - 2026-12-12

### Performance

- **Dead-end filters on the per-pattern-limits path.** A child state that one more edit leaves
  unable to edit again can only report or follow exact transitions, so when it has no output and no
  edge for the next haystack grapheme it is skipped instead of queued. This filter only ran when every
  pattern shared one total edit budget (the fast path); with per-pattern or per-type limits it was
  off, though those searches are the widest. It now decides saturation from the node's edit bounds —
  the union over every pattern still reachable, so at least the child's — per edit type
  (substitution, insertion, deletion). Results are unchanged (the brute-force reference tests pass,
  also with 100x their random cases). In a downstream name-screening index, whose automata carry
  per-pattern limits, batch screening got 14-23% faster.

## [0.6.0] - 2026-12-10

### Added

- **Edit-limit profiles: one automaton for several limit settings.** The trie does not depend on edit
  limits, so a caller that needs the same patterns searched under different limits (strict vs loose,
  say) used to build one automaton per setting and pay for the same trie each time.
  `FuzzyAhoCorasickBuilder::profile(|pattern| limits)` now adds a profile — a rule giving each
  pattern's limits — and returns a `ProfileId`; `SearchOptions::profile(id)` selects it per search.
  A profile costs its per-pattern limits and a few bytes of per-node edit budget, against the full
  trie per extra automaton before. Searching under a profile returns exactly what an automaton built
  with those per-pattern limits returns: a differential test compares them match for match (span,
  pattern, similarity bits, edit counts) over random pattern sets, haystacks and mixed limits, through
  both the plain and the pre-filtered search. In a downstream name-screening index, replacing four
  automata per name with one carrying three profiles cut automaton memory by 70%.

  `ProfileId::DEFAULT` is the existing behavior — the builder's `fuzzy` limits plus each pattern's
  own `Pattern::fuzzy` — and is what a search uses when no profile is set. The pre-filter
  (`with_prefilter`) honors profiles. The streaming API, which takes a threshold rather than
  `SearchOptions`, searches under the default profile.
- `FuzzyAhoCorasick::profile_count`.

### Changed

- **Breaking:** `SearchOptions` has a new public field, `profile`, so building it with a struct
  literal no longer compiles; use the setters. `SearchError` has a new variant, `UnknownProfile`,
  returned when a search names a profile the automaton does not have. See `MIGRATING.md`.

### Performance

- **A finished automaton no longer keeps its build-time transition map for ASCII edges.** Every node
  carried a `HashMap<String, u32>` of its outgoing edges — a hash table plus a heap-allocated `String`
  key per edge — although the search only consults it for a multi-byte grapheme: single-byte edges are
  answered from the flat edge list and the edge bitmap. The map now keeps only multi-byte edges, so
  an ASCII-only node carries an empty one, which allocates nothing; spare `Vec` capacity left over
  from the build is returned too. In the same downstream index this cut automaton memory by 39-40%.
  Search speed is unchanged to slightly better (criterion, against 0.5.2: -10% to +1.7% across the
  benchmark suite; per-pattern-limit search ~10% faster). Building an automaton is ~14% slower, for
  the compaction pass and the per-profile limit data.

## [0.5.2] - 2026-10-04

### Fixed

- **Matches whose next grapheme is multi-byte were silently dropped.** The push-time dead-end filter
  asks a node whether it has an edge for the next grapheme; it asked with that grapheme's first
  `char` and required the edge to be single-byte. A non-ASCII grapheme's edge never is, so the filter
  answered "no edge" for `ï` or `日` and discarded chains that would have matched — `naïve` lost its
  delete-the-first-grapheme match (deleting the *last* grapheme was still found, and that asymmetry is
  what pointed at the filter rather than at the automaton), and a three-grapheme CJK pattern lost
  matches outright because every one of its edges is multi-byte. The predicate now takes the whole
  grapheme: the bitmap for a single byte, and the same `transitions` lookup the walk itself uses
  otherwise. `first_char == ch` cannot substitute, because it is not injective — `ﬁ` starts with `f`.

  This costs about **19% on a Unicode fuzzy corpus**, and that is the price of the answers being
  right: the old code was fast on Unicode precisely because it was wrongly pruning chains that could
  match. Answering "possibly" rather than consulting `transitions` is equally correct and costs the
  same, so the exact answer is free once it is taken at all.

  Nothing covered it because every other sweep builds patterns and text from ASCII, where a grapheme
  is a byte and the distinction cannot arise. Two tests are added, both of which fail without the
  fix.

### Performance

Cumulative for this release against 0.5.1, median of 9 paired rounds: 500 patterns **0.54** (1.9x),
500 pre-filtered **0.56** (1.8x), 200 sorted **0.77** (1.3x), narrow corpora **0.93**, exact
unchanged. The one workload that goes backwards is **Unicode at a one-edit budget, 1.20x slower**,
and that is the multi-byte fix above paying for itself — see there for why it is not avoidable.

- **A chain's second step is now tested before it is walked, worth ~1.2x on a many-pattern corpus.**
  Instrumenting the walk found that chains run 2.04 steps and the transition succeeds 50.9% of the
  time — which is 28.5 first steps that all hit, because the dead-end filter guarantees it, plus 1.1
  later ones. So the second step is nearly always a dead end, and it was paying full price to find
  that out: loading the grandchild, pruning it, report-checking it, and only then finding no edge.
  The substitution and deletion loops now take the child's one guaranteed step themselves and test the
  grandchild for liveness first, which is one load and one compare instead of a node's worth of work.
  Median of 11 paired rounds: 500 patterns **0.83**, 500 pre-filtered **0.82**, 200 sorted **0.93**,
  narrow corpora ~1.04.
- **A state that cannot report anything no longer sets up a call to find that out.** `report`
  already began with `if output.is_empty() { return; }`, but both call sites built the argument list
  and made the call regardless. Removing the call from the saturated walk entirely — which changes
  results, purely to price it — showed it cost **16.8%** of the walk, and none of that was the
  scoring body: with a long-pattern set a node only carries `output` when some pattern is exactly as
  long as its depth, so nearly every step of nearly every chain reports nothing. Both call sites now
  test emptiness themselves, so the hot path is a plain branch. Median of 11 paired rounds: 500
  patterns **0.91**, 200 sorted **0.96**, 4 patterns 0.99, exact unchanged.
- **Wide pattern sets get an O(1) exact-transition lookup, worth 1.3x on top of everything else
  here.** Finding an edge meant scanning the node's flat edge list. A u128 bitmap already rejected
  misses in constant time, but a *hit* still walked the list with an unpredictable exit, and on a
  500-pattern automaton 43% of states sit on a degree-9-to-18 node: 27 nodes take 43% of all state
  visits and carry roughly 78% of the scan's work. Those nodes now carry a 128-entry
  `ascii_byte -> target` table (13 KiB for 27 nodes), and the search is 1.3x faster than it was
  before this change.

  Two things about it are worth stating because both went the other way first. It is deliberately
  **additive rather than a reordering** of `edges`: sorting the list by `first_char` would give the
  same answer from a popcount rank with no allocation at all, but the edge order *is* the
  `transitions` map's, chosen precisely so tie-breaking among equal-similarity matches is unchanged.
  And the bitmap test runs **before** the table, not after — a node with no table should never have
  its `dense` field read, and on a narrow automaton that lookup misses 25 times in 26, so consulting
  the table first measured 20% on a wide corpus while costing 2.8% everywhere else.

  Getting the table in also meant fixing `Node`'s field order, which turned out to matter more than
  its size. `Node` spans two cache lines, and leaving the layout to the compiler shuffled the five
  fields read on every state across both of them: 3.6% on a 4-pattern corpus over 15 paired rounds,
  0/15 in favour, with the struct's size *unchanged* at 128 bytes. It is now `#[repr(C)]` with those
  five — edge list, edge bitmap, output list and the two pruning floats — in the first 64 bytes, so
  they share one line. `edges` became a `Box<[Edge]>` to pay for the new field; a `Box<[T]>` is 16
  bytes against a `Vec<T>`'s 24, which is exactly the budget. If a field joins the hot group, check
  the arithmetic still fits.

  `structs::dense_tests::dense_table_agrees_with_the_scan_on_every_node` checks the table against an
  independently computed scan answer for every node and every ASCII character, because only one of
  the two lookup paths is ever taken on a given corpus and neither implementation can otherwise be
  held against the other. Corrupting a table entry by one fails it at node 0.

  Cumulative for the search changes below, against 0.5.1: 500 patterns **0.58**
  (1.7x), 500 pre-filtered **0.59**, 200 sorted **0.80**, 4 patterns **0.89**, sparse **0.90**,
  exact and Unicode unchanged.
- **The fuzzy search is 1.1-1.4x faster at a one-edit budget, by walking budget-exhausted states
  instead of queueing them.** A state that has spent its whole edit budget can only report and
  follow exact transitions, yet each one was still built into a 24-byte `State`, appended to the
  queue, and read back out — for the bulk of the states, since at `edits(1)` the substitution,
  deletion, insertion and swap children of the unsaturated chain are *all* saturated and each then
  runs a short exact chain of its own. Those chains are now followed in place, which takes the queue
  from roughly sixty entries per start position down to the handful of unsaturated states. Median of
  9 paired rounds against 0.5.1:
  - 500 patterns: **0.73** (1.37x)
  - 500 patterns, pre-filtered: **0.72** (1.39x)
  - 200 patterns, sorted + non-overlapping: **0.80** (1.26x)
  - 4 patterns: **0.89**, sparse corpus: **0.90**
  - exact search: **0.97**, Unicode path: unchanged

  **Results are identical.** The only order-sensitive part of this search is the beam, which keeps
  the lowest-penalty states in the frontier and breaks ties by position, so the walk is enabled only
  when neither beam is configured (both are opt-in and default to `None`) and the traversal order is
  then exactly what it was. It is also restricted to a budget of one, which is the only budget where
  these states are the bulk of the work — and the one budget at which the dedup table is already
  folded away, so there is no interaction with it. Multi-grapheme mappings are excluded, since a
  mapping lands a state somewhere a plain exact chain does not model.

  Each of the four call sites was checked by deliberately breaking it and confirming the suite
  notices: the substitution and insertion sites fail 8 and 5 tests respectively, and a transposition
  site — the one transition that consumes *two* text graphemes and so resumes at `j + 2` rather than
  `j + 1` — is not reliably reached by the general sweep, whose patterns and text are built
  independently at random and may never produce one. It now has a dedicated test that builds
  transposed text on purpose and additionally asserts a swap was actually reported, since otherwise
  it could pass by finding nothing.
- **The fuzzy search is ~2-3% faster everywhere, by taking the scoring code out of the state loop.**
  Reporting a match is a 74-line block — per-pattern limit check, similarity, hash-map update — that
  was written inline in the middle of the BFS's per-state body. It is also, for a long-pattern set,
  *never executed*: a node carries `output` only if some pattern is exactly as long as its depth, so
  with patterns of length 11 every node above depth 10 reports nothing and the block is dead weight
  sitting in the hottest loop in the crate. It now lives in a `ReportCtx` whose `report` inlines just
  the emptiness test and leaves the scoring in an out-of-line `report_slow`. Median of 13 paired
  rounds: 500 patterns **0.97**, 200 sorted **0.97**, 4 patterns **0.98**, exact search **0.98**.

  Getting there took two failures worth recording, because both were *refactors that should have
  been free* and both were slower:

  - Hoisting the block into a closure capturing `&mut best` cost **9.3%**. The capture stopped the
    caller's local being promotable and the map's internals spilled.
  - Moving it into an `#[inline]` method on a context struct was worse still, **12.0%**: the body is
    far too large for LLVM's inliner, so `report` stopped being inlined *at all* and every state paid
    a real call. Only splitting the cold part out made the wrapper small enough to inline.

  And clippy's own suggestion for the resulting eight-argument method cost another **4.4%** (13
  paired rounds, 0/13 in favour). Bundling the per-state arguments into a `ReportState` struct is
  exactly what `too_many_arguments` asks for, and it is slower: the struct is built and immediately
  destructured at the call site, where the flat form stays in registers. The arguments stay flat and
  the lint is silenced with that reason rather than obeyed.

## [0.5.1] - 2026-09-29

### Changed

- **Three behaviour changes worth knowing about when upgrading.** Everything else below is either a
  fix for something that was outright wrong or a pure speedup; these three can change what a program
  *observes*, so they are called out here rather than left for the reader to assemble:
  - *Ranking counts pattern length in grapheme clusters, not bytes.* A multi-byte pattern can now
    rank differently against an otherwise equal candidate. ASCII is unaffected. See **Fixed**.
  - *A pattern that sets no limits of its own is now exact*, even in a set where other patterns do
    set limits. Previously it inherited a permissive set derived from its neighbours and could match
    with unbounded edits. Engines that relied on that inheritance should set limits explicitly. See
    **Fixed**.
  - *The pre-filter now declines to run* when it cannot pay for itself, transparently falling back to
    the plain search. Results are identical either way, so this is only observable as a difference in
    timing. See **Performance**.
- **Documented what the streaming search entry points actually return.** `search_stream`,
  `stream_matches` and `search_stream_parallel` resolve overlapping matches per window, as
  `sorted().non_overlapping()` does, and offer no option to ask for anything else — a match set is
  handed to the caller in pieces, and resolving overlaps is what makes those pieces disjoint. That
  was not written down anywhere, so comparing their output against `search` under the default
  `Unsorted + Keep` options — which returns every overlapping match — looks like a dropped-match bug
  when it is in fact the intended selection. All three doc comments now say so.

### Fixed

- **Match ranking counts pattern length in grapheme clusters, not bytes.** Ranking used
  `Pattern::len()`, which is documented as a *byte* count, while scoring uses `grapheme_len` — the
  crate's stated unit throughout ("Pattern length N, which drives scoring, is measured in grapheme
  clusters"). For ASCII the two agree, so the inconsistency was invisible; for anything else the
  ranking depended on how a pattern happened to be encoded rather than on what it contains. It was
  most consequential in `Order::CoverageWeighted`, whose score is `similarity² × pattern length`:
  similarity is a per-grapheme fraction, so multiplying by bytes scores a 4-grapheme Cyrillic
  pattern as twice the length of a 4-grapheme Latin one and hands it every comparison at equal
  similarity. `Order::Default`, `Order::Greedy` and the tiebreakers are now consistent, and the
  relevant doc comments say which unit is meant. **This changes ranking order for multi-byte
  patterns**; ASCII result sets are unaffected. (Note that `Overlap::NonOverlapping` re-sorts the kept
  matches by `start`, so the ranking decides *which* matches survive, not their output order.)
- **The unstartable-haystack skip no longer misreads non-ASCII bytes.** It probes a 128-bit bitmap of
  candidate bytes by shifting it by the haystack byte, but a byte at or above 128 shifts past the
  width of a `u128`: debug builds panic, and release builds mask the shift to 7 bits and read bit
  `b & 127` instead. The candidate set only ever covers ASCII, so any byte ≥ 128 is simply not a
  candidate — a UTF-8 lead or continuation byte could therefore be mistaken for one and the skip
  would stop early. That costs a wasted search window per false positive rather than a wrong answer,
  which is why it went unnoticed in release; running the suite without `--release` is what surfaced
  it. The test meant to catch it had the same shift in its own reference, so the two agreed and it
  could not fail.
- **A pattern's own limits no longer gate longer patterns that share its prefix.** The search gates
  each step of a walk on the limits of *the pattern ending at the current automaton node*. A walk
  there may instead be on its way to a longer pattern whose trie path runs through that node, and
  that pattern may have a far larger budget. With `["ab"` capped at 0 substitutions, `"abc"` allowed
  1], the substitution that leaves the `"ab"` node was refused, so **`"abc"` did not match `"abx"` at
  all**. Each node now carries the element-wise maximum of the budgets of every pattern whose path
  includes it, which is sound — if any one pattern admits a walk, the maximum admits it too. The
  per-pattern check when a match is reported is unchanged and stays authoritative. This also fixes
  duplicate patterns that carry different limits, where only the first one's applied.
- **A pattern with no limits of its own is exact again, even in a set where others have limits.**
  When no engine-wide limits were set, the builder derived a permissive set from the patterns that did
  have limits, and a pattern carrying none fell back to it. That derived set was never `finalize`d,
  so its unset fields read as *unconstrained* rather than `0`: mixing one limited pattern with a
  plain one made the plain one match with **unbounded** edits. `FuzzyLimits::default` is documented as
  "no fuzziness", so a pattern that sets no limits now stays exact. The reason the derivation existed
  — walks being blocked at a node no pattern ends — is now handled by the per-node budgets above.
- **Equally-cheap alignments of one pattern at different spans are no longer conflated.** The search
  deduplicates equivalent states per window, and the dedup key briefly omitted the matched span's
  end, on the reasoning that it is recoverable from the text position and the insertion count. That
  is false: the span end sits just past the *last pattern grapheme that was aligned*, so it is the
  text position minus the insertions taken *after* that alignment. Two alignments can therefore
  reach the same automaton node, text position, span start, edit counts **and penalty** at different
  span ends — for pattern `"yx"` on `"ybyyya"`, an exact-then-insert-then-substitute run ends at 6
  while exact-then-substitute-then-insert ends at 5 — and the dedup merged them, dropping one match.
  Caught by a new property test that checks the search against a brute-force reference.
- **Matches are reported at the span of the pattern that matched, in fuzzy searches too.** A
  pattern that is a *suffix* of the text a match consumed was reported a second time, at the
  consuming walk's whole span rather than the pattern's own. For the patterns `["abcd", "cd"]` on
  `"abcd"`, `"cd"` came back as `[0,4)` with `text` `"abcd"` in addition to the correct `[2,4)`.
  Such a match was self-contradictory: it reported `edits == 0` while its span was longer than the
  pattern it matched. With insertions a span legitimately *is* longer, so the invariant is
  "zero edits ⇒ span length == pattern grapheme length". Visible in `search`'s output; the
  segmentation helpers were unaffected because overlap resolution happened to discard the extra
  match. A node's `output` now holds only the patterns that end at it, and the exact scan reaches
  suffix patterns by walking the failure chain. The same change also fixed a related scoring bug: a
  suffix pattern used to be scored with the penalties of the longer walk that reached its node, so
  its `similarity` could be understated. Since a reported match's node is now always the node where
  its own pattern ends, the walk that reaches it *is* that pattern's alignment, and every match is
  scored on the edit sequence that actually produced it.

### Performance

- **The pre-filter's scan was ~6x slower than it should have been, which made the whole feature a net
  loss; it is now a large win.** The q-gram table indexed on the *raw low bits* of the packed block
  key. Symbol ids are small and densely numbered from 1, so a 3-gram key
  (`id0 | id1 << 8 | id2 << 16`) against a 256-slot table was indexed by `id0` alone, and every block
  starting with the same symbol shared one probe chain. Real text is exactly the case that breaks it:
  on a corpus with a handful of distinct leading graphemes, around a hundred blocks collapsed into a
  few chains, and since almost every lookup is a *miss* — and a miss must walk its chain to an empty
  slot — the scan spent its time on dependent loads. Isolated at 24 patterns, the scan cost **~60 ns
  per grapheme against ~40 ns for the entire plain fuzzy search it exists to accelerate**. Mixing the
  key with a golden-ratio multiply first drops it to **~9.6 ns**, a 6x improvement.

  This is why the pre-filter has been reading as a loss. Paired against a plain search on identical
  data, both lanes timed back to back in one process, median of 21 reps — it was a *net loss almost
  everywhere*, including the 4-pattern case its own documentation cites as the win:

  | shape | before | after |
  |---|---|---|
  | 8 patterns / sparse 96K | 1.63 | **0.18** |
  | 12 patterns / sparse 96K | 1.54 | **0.17** |
  | 4 patterns / prose 96K | 1.50 | **0.34** |
  | 30 patterns / long patterns | 1.18 | **0.066** |
  | 500 patterns / sparse 96K | 1.12 | **1.00** |
  | 30 patterns / short patterns | 1.39 | 1.03 |

  (ratio of pre-filtered to plain search; below 1.0 is the pre-filter winning. Results were identical
  to a plain search throughout — this was never a correctness problem, only a cost one.) Cumulative
  against the tree before the dedup work, median of 9 paired A/B rounds: 4 patterns on a sparse
  250 KiB corpus **0.38**, 500 patterns **0.57**.

  Answers are unaffected — a badly distributed slot still finds every key. What was untested was the
  distribution itself, and it is now
  `prefilter::tests::qgram_slots_depend_on_the_whole_block`, which fails on the old hash with "only 1
  of 100 blocks got distinct slots".

- **The fuzzy search is ~1.7x faster on a many-pattern corpus, and no slower anywhere.** The
  per-window state-dedup table is the hottest structure in the search — one hash probe per expanded
  state, ~36% of the fuzzy path on 500 patterns — and at a one-edit budget it is not needed, so it is
  now folded away at compile time the way it already was for an exact search. Median of 9 paired A/B
  rounds, instrument self-consistency median 1.00 / IQR 0.006:
  - 500 patterns, one edit: **0.56** (1.8x)
  - 200 patterns, sorted + non-overlapping: **0.66** (1.5x)
  - 4 patterns, one edit: **0.91** (1.1x)
  - exact search, and the Unicode path: unchanged

  The same invariant, applied to `State` rather than to the dedup key, removes a field: the matched
  span's *start* is always the current window's start, so it is the same for every state in a window
  and now lives in the search loop instead of being written and read on every BFS transition. That
  takes `State` from 28 to 24 bytes, and hoists the span's start byte offset out of the per-state
  report path entirely. Worth about a further 7% on the many-pattern cases.

  Two things make this safe, and they are different things. Collapsing duplicate states is a *pure
  optimisation* — two states agreeing on node, span and per-type edit counts have identical futures,
  so expanding both gives the same answers; the table changes work, never results. And the one-edit
  state space is *bounded*: at most `O(m)` ways to place a single edit along a pattern of `m` graphemes
  and then follow an exact chain, so a window's state count depends on the pattern and not on the
  haystack, and the total stays linear in the input. At a budget of two it is `O(m^2)` and at six
  `O(m^7)`, which is where the table earns its keep — measured, it collapses 0% / 0.8% / 3.4% / 3.6% /
  3.7% / 3.2% of expansions at budgets 1–6, and a ~5-cycle probe against a ~60-cycle expansion needs
  more than ~8% to pay. A single-grapheme mapping is excluded from the gate, because there a free
  mapping really does collapse a costlier substitution and picks the better alignment.
- **The pre-filter is no longer slower than a plain search on a large pattern set.** It ran one Bitap
  scan *per pattern*, so its cost was `O(text x patterns)`: with 500 patterns on a 24 KiB corpus it
  took **95 ms against 26 ms for the plain search it was supposed to accelerate** -- the documented
  ~13x was only ever true for a handful of patterns, where the per-pattern scans are cheap. The scan
  is now a single Wu-Manber pass: every pattern's blocks go into one lookup table, so the cost is
  `O(text)`. Measured on identical input, median of 11 paired rounds, instrument self-consistency
  under 1%:
  - 4 patterns, sparse corpus: **7.9 ms -> 3.4 ms**, i.e. 5.0x faster than a plain search
  - 500 patterns, sparse corpus: **95.0 ms -> 26.2 ms**, i.e. back to parity with a plain search
- The block keys are exact rather than hashed. Pattern symbol ids start at 1, so a block of up to 8
  of them packs into a `u64` with no collisions, making a lookup a load, a mask and a compare.
- The pre-filter now **declines** when it cannot pay for itself, instead of approximating: if the
  block length would be 1, or if the candidate regions end up covering as much text as a plain search
  would, it transparently runs the plain search. Results are identical either way -- a filter that
  cannot pay for itself is removed, not approximated. The 500-pattern case above is exactly this:
  `edits(1)` bounds the block at `m / 3`, and a few hundred patterns saturate the 3-gram space of a
  26-letter alphabet, so there is nothing left to reject.
- **Exact search is ~6x faster** (15.8 → 2.6 ns/byte on 250 KiB with 4 patterns; −85% end-to-end on
  the full `search` call). A search with no edit budget no longer restarts a BFS at every start
  position — it makes a single left-to-right Aho–Corasick pass, using the failure links the builder
  already computed. That closes most of the gap to the `aho-corasick` crate (1.6 ns/byte) and puts
  it far ahead of the `eregex` engine (318 ns/byte). Fuzzy searches are unchanged.
- **A SIMD scan replaces the byte-at-a-time skip** over haystack that cannot start a match, and the
  set of match-starting bytes is precomputed once per automaton rather than per search. A pattern
  set whose first graphemes are rare (`z`/`q`/`x`…) skips long runs, which is where SIMD pays:
  ~22% faster on such a corpus. Dense first-grapheme sets are unaffected — the skip stays scalar
  there anyway, because `memchr` has a fixed per-call setup that only pays beyond a ~30-byte run.
- **New dependency:** `memchr`, for that scan.

## [0.5.0] - 2026-08-09

A breaking release. See [`MIGRATING.md`](MIGRATING.md) for a step-by-step upgrade guide from 0.4.x.

### Changed

- **Unified search API.** The seven `search_*` methods collapse into a single
  `search(haystack, &SearchOptions)`. A [`SearchOptions`] bundles the similarity threshold with an
  [`Order`] (ranking) and an [`Overlap`] (overlap resolution); its builders are `const fn`, so a
  configuration can be defined once as a `const`.
- **Fallible searching.** `search` — and the helpers built on it (`split`, `strip_prefix`,
  `strip_suffix`, `segment_iter`, `segment_text`, `replace`) — now return `Result<_, SearchError>`
  instead of panicking on a haystack larger than `u32::MAX` grapheme clusters (~4 GiB of ASCII).
- **`replace` argument order** is now `(text, &SearchOptions, callback)` (callback last).
  `replace_stream` / `replace_stream_parallel` take the threshold before the callback.
- **Renamed `strip_postfix` to `strip_suffix`** to match the standard library.
- **`Similarity::from_map`** now accepts any `IntoIterator<Item = ((char, char), f32)>`; the internal
  `FxHashMap` / `FxHasher` are no longer public.

### Added

- [`SearchOptions`], [`Order`], [`Overlap`], `DEFAULT_THRESHOLD`, and the [`SearchError`]
  (`#[non_exhaustive]`) error type.
- Complete public-API documentation (enforced with `#![warn(missing_docs)]`) and an mdBook guide.

### Removed

- The debug-only `FuzzyMatch::notes` field.

---

Releases before 0.5.0 are not itemized here; see the
[GitHub releases](https://github.com/kakserpom/fuzzy-aho-corasick-rs/releases) and commit history.

[`SearchOptions`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/struct.SearchOptions.html
[`Order`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/enum.Order.html
[`Overlap`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/enum.Overlap.html
[`SearchError`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/enum.SearchError.html
[0.5.2]: https://github.com/kakserpom/fuzzy-aho-corasick-rs/releases/tag/v0.5.2
[0.5.1]: https://github.com/kakserpom/fuzzy-aho-corasick-rs/releases/tag/v0.5.1
[0.5.0]: https://github.com/kakserpom/fuzzy-aho-corasick-rs/releases/tag/v0.5.0
