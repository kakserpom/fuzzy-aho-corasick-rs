# Tuning & Tips

The engine is built once and cheap to query repeatedly. A few habits keep searches fast and results
clean.

## Filter early

- **Raise the threshold.** A higher [similarity threshold](../concepts/scoring.md) prunes weak
  partial matches before they expand — it improves both quality and speed. It is the single most
  effective knob.
- **Tighten edit limits.** [`FuzzyLimits`](../building/builder.md) per pattern, when you know the
  expected error characteristics, cuts the explored state space directly.

## Shape the cost model to your domain

- Use the [similarity table](../similarity/custom.md) for look-alike single characters (OCR glyphs,
  homoglyphs) so those substitutions are cheap and everything else stays expensive.
- Use [`FuzzyPenalties`](../building/penalties.md) to make whole edit *types* cheaper or pricier.
- Use the [weakest-link floor](../similarity/floor.md) when a single bad character should disqualify
  a match regardless of length.

## Pick the right entry point

- Prefer a `.non_overlapping()` / `.non_overlapping_unique()` [`SearchOptions`](../searching/search.md)
  over resolving overlaps yourself.
- Use `SearchOptions::default()` (unordered, overlaps kept) as the fastest primitive when you want to
  build a custom ranking/selection pipeline.
- When one haystack is searched by many automata that hold some of the same patterns — an automaton
  a record, say — search it once for all of them with
  [`SharedSearch`](../searching/search.md#sharing-one-search-between-automata) instead of once an
  automaton. If you rank what each automaton takes yourself, take it with
  [`matches_for_unordered`](../searching/search.md#the-order-of-what-an-automaton-takes): the same
  matches without the order `matches_for` puts unsorted ones in, which no one then reads.

## Guard against pathological input

Combining a high edit budget with a low threshold is the classic slow case. Add
[`auto_beam`](bounding.md) when limits are high and thresholds low, especially for untrusted input:
it costs an ordinary search nothing, which is the exact search until the budget is spent. An explicit
`beam_width` bounds every search, and [costs every search](bounding.md#what-a-beam-costs) the
completion bound: set one only where the pathological case is the usual one.

## Reach for the specialized paths when they fit

- **[Streaming](../streaming/search.md)** for large or incremental inputs (constant memory), and its
  **parallel** forms to use all cores on CPU-bound scans.
- **[The pre-filter](prefilter.md)** for large, sparse inputs where most of the text can't match — a
  big speedup with identical results, and a safe fallback when it doesn't apply.

## Memory footprint

The compiled automaton is immutable and shared by reference (`&FuzzyAhoCorasick`) — build it once and
query it from as many threads as you like without copying it. Each search works in bounded,
transient state of its own (the BFS frontier, a visited-set for state dedup, and a best-match-per-span
map). That state scales with the **haystack length and match density**, not with the automaton's
pattern count, so per-query memory stays flat even for automata with millions of patterns. This makes
the engine cheap to fan out across many concurrent queries: the resident footprint is the one shared
automaton plus a small, bounded slice per in-flight search.

A thread keeps the buffers of its last search for its next one — the frontier queue, the visited-set,
the haystack laid out by grapheme, and what filling the completion bound's table works in — instead
of asking the allocator for them every time, which for a search of a few patterns in a line was a
tenth of its time. Buffers that a long haystack or a heavy search made large are given back at once;
what stays is at most about a megabyte per thread that has searched, until the thread ends.

## Size expectations

A single [`search`](../searching/search.md) call keeps grapheme positions as `u32`, so one haystack
must contain at most `u32::MAX` grapheme clusters (roughly a 4 GiB ASCII input). A larger haystack
returns `Err(SearchError::HaystackTooLarge)` rather than silently truncating positions to wrong
offsets — for inputs that big (or unbounded streams), use the [streaming API](../streaming/search.md),
which windows the input and reports absolute `u64` offsets.

## Measuring

Benchmark with your real patterns and representative text — throughput depends heavily on pattern
count/length, edit budget, threshold, and match density. The repository ships
[Criterion benchmarks](https://github.com/kakserpom/fuzzy-aho-corasick-rs) (`cargo bench`) and the
`bitap_prototype` / `replace_bench` examples as starting points.
