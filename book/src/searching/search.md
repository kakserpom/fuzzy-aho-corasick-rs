# Search & Selection

A search returns `Result<`[`FuzzyMatches`]`, `[`SearchError`]`>` — the matches found at or above the
threshold, or an error if the haystack is too large to index (see [Fallibility](#fallibility)). A
single entry point, `search`, covers every case; how the results are **ordered** and whether
**overlaps** are resolved is chosen through [`SearchOptions`].

## `search(haystack, &SearchOptions)`

There is one search method. [`SearchOptions`] bundles the similarity threshold with an **order** and
an **overlap resolver**, built with chainable setters:

```rust
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};

let engine = FuzzyAhoCorasickBuilder::new()
    .fuzzy(FuzzyLimits::new().edits(1))
    .case_insensitive(true)
    .build(["hello", "world"]);

let opts = SearchOptions::new()
    .threshold(0.8)      // minimum similarity (default 0.0 — keep everything)
    .sorted()            // Order::Default: similarity, then longer patterns, then position
    .non_overlapping();  // Overlap::NonOverlapping: greedily drop overlaps in the chosen order
let matches = engine.search("helllo wolrd", &opts).unwrap();
```

`SearchOptions::default()` (or `SearchOptions::new()`) is the primitive: it returns the single
best-scoring match for each distinct `(start, end, pattern)` span, unordered and with overlaps kept —
the fastest result to build. Everything else is that primitive plus an order and/or an overlap
resolver, which **compose** independently.

The order of an unordered result is not specified: it is the order the search came by its matches,
and it can change from one version of the crate to the next. Pick an order wherever the order
matters.

### Order (`SearchOptions::order`, an [`Order`])

| Setter | `Order` | Ranking |
| --- | --- | --- |
| *(none)* | `Unsorted` (default) | raw best-per-span, no ordering (fastest) |
| `.sorted()` | `Default` | higher similarity, then longer patterns, then earlier position |
| `.greedy()` | `Greedy` | longer patterns first, then similarity |
| `.coverage_weighted()` | `CoverageWeighted` | by `similarity × covered length` |

### Overlap (`SearchOptions::overlap`, an [`Overlap`])

| Setter | `Overlap` | Effect |
| --- | --- | --- |
| *(none)* | `Keep` (default) | keep every match, including overlapping spans |
| `.non_overlapping()` | `NonOverlapping` | greedily drop overlapping matches in the current order |
| `.non_overlapping_unique()` | `NonOverlappingUnique` | as above, and use each pattern id at most once |

Overlap resolution is greedy in the current order, so **choose an order whenever you resolve
overlaps** — e.g. `.sorted().non_overlapping()` yields a default-ranked non-overlapping set, and
`.coverage_weighted().non_overlapping_unique()` yields a coverage-ranked set with at most one match
per pattern id.

## Fallibility

Every entry point returns `Result<_, `[`SearchError`]`>`. The only failure is a haystack with more
than `u32::MAX` grapheme clusters (~4 GiB ASCII): the engine indexes positions with `u32`, so a
larger haystack returns `Err(SearchError::HaystackTooLarge { graphemes })` instead of silently
truncating to wrong offsets. Reach for the [streaming API](../streaming/search.md) for inputs that
large. The examples here `.unwrap()` for brevity; in real code propagate with `?` or handle the
error.

## Ordering strategies

The orderings are methods on the returned [`FuzzyMatches`]; the convenience entry points above just
call them for you:

- **`default_sort()`** — higher similarity first, then longer patterns, then earlier position. A good
  general default.
- **`greedy_sort()`** — longer patterns first, then similarity. Prefers covering more text with
  larger patterns.
- **`coverage_weighted_sort()`** — ranks by `similarity × covered_length`, so a slightly-lower-scoring
  long match can beat a short perfect one. Useful when short high-similarity fragments would otherwise
  win over the longer pattern you actually care about.

## Non-overlapping selection

Raw results can overlap (several patterns, or several spellings, matching the same region).
`non_overlapping()` greedily keeps matches in the current sort order, dropping any that overlap one
already kept — so **sort first, then resolve**. `non_overlapping_unique()` additionally enforces one
match per pattern identity (see [unique ids](../building/patterns.md)).

```rust
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};

let engine = FuzzyAhoCorasickBuilder::new()
    .fuzzy(FuzzyLimits::new().edits(1))
    .case_insensitive(true)
    .build(["hello", "world"]);

let matches = engine
    .search("helllo wolrd", &SearchOptions::new().threshold(0.8).sorted().non_overlapping())
    .unwrap();
let found: Vec<&str> = matches.iter().map(|m| m.pattern.as_str()).collect();
assert!(found.contains(&"hello") && found.contains(&"world"));
```

## Sharing one search between automata

What a pattern matches in a haystack — every span above the threshold, with its best similarity —
does not depend on which other patterns are in the automaton. So when the same haystack has to be
searched by many automata that hold some of the same patterns (one small automaton per record, say,
with the records sharing most of their tokens), it is cheaper to search **one** automaton over all
their distinct patterns and hand each automaton the matches of its own.

[`SharedSearch`] does this: it searches the haystack once for the distinct patterns of the automata
it is given, and `matches_for` gives each automaton what its own `search` with the same options
returns. Two patterns are searched as one when their text, weight and edit limits (under the profile
searched) agree.

```rust
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions, SharedSearch};

let build = |patterns: &[&str]| {
    FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .build(patterns.iter().copied())
};
let records = [build(&["ivanov", "ivan"]), build(&["petrov", "ivan"])];

let hay = "ivan ivanof and petrov";
let opts = SearchOptions::new().threshold(0.7).sorted().non_overlapping();
let shared = SharedSearch::new(&records, hay, &opts).unwrap();
for record in &records {
    let taken = shared.matches_for(record).unwrap();
    let direct = record.search(hay, &opts).unwrap();
    assert_eq!(taken.inner, direct.inner);
}
```

The automata must have the same settings — similarity data, penalties, case and diacritics folding,
the symbol-similarity floor — which `SharedSearch::new` checks, failing with
`SearchError::Unshareable` otherwise. `matches_for` returns `None` for an automaton that was not among
those searched for. Underneath is [`FuzzyMatches::from_matches`], which assembles a result from
matches found elsewhere, should a search have to be shared some other way.

This holds for every setting except a **beam**: [`beam_width`](../performance/bounding.md) (and
`auto_beam` once its budget is spent) keeps the best states of the whole frontier, whichever patterns
they belong to, so with a beam a pattern's matches do depend on its neighbours and a search must not
be shared: `SharedSearch::new` refuses an automaton with a beam, and one with multi-character
mappings, which it cannot rebuild.

### The order of what an automaton takes

Under options that rank the matches — `.sorted()`, `.greedy()`, `.coverage_weighted()` —
`matches_for` returns the automaton's own result, match for match. Left `Order::Unsorted`, an
automaton's own search promises no order, and `matches_for` gives one: the matches come **by
position** — by where they start, then where they end, then by pattern — so that the result does
not hang on the order of the automaton's patterns.

That order is work done for every automaton, and a caller that ranks the matches itself — by a
score of its own, say — pays for it and throws it away. `matches_for_unordered` returns the same
matches as the shared search keeps them: **pattern by pattern**, in the order of the automaton's
patterns, each pattern's by position.

```rust
use fuzzy_aho_corasick::{
    FuzzyAhoCorasickBuilder, FuzzyLimits, FuzzyMatches, SearchOptions, SharedSearch,
};

let build = |patterns: &[&str]| {
    FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .build(patterns.iter().copied())
};
let records = [build(&["petrov", "ivan"]), build(&["ivanov", "ivan"])];

let hay = "ivan ivanov and petrov";
let opts = SearchOptions::new().threshold(0.9); // unsorted, overlaps kept
let shared = SharedSearch::new(&records, hay, &opts).unwrap();
let found = |matches: FuzzyMatches| -> Vec<(usize, String)> {
    matches.iter().map(|m| (m.start, m.text.to_owned())).collect()
};
let at = |start: usize, text: &str| (start, text.to_owned());

// The first record's patterns are "petrov", then "ivan".
assert_eq!(
    found(shared.matches_for(&records[0]).unwrap()),
    [at(0, "ivan"), at(5, "ivan"), at(16, "petrov")]
);
assert_eq!(
    found(shared.matches_for_unordered(&records[0]).unwrap()),
    [at(16, "petrov"), at(0, "ivan"), at(5, "ivan")]
);
```

Under an order the two calls return the same list, and there is nothing to choose. They differ in
more than order in one case, options that resolve overlaps and set no order (`.non_overlapping()`
alone): of two overlapping matches the one that comes first is kept, which is the earlier in the text
for `matches_for` and the earlier pattern's for `matches_for_unordered` — one more reason to
[choose an order whenever you resolve overlaps](#overlap-searchoptionsoverlap-an-overlap).

What it saves is what the order weighs in the taking, and the taking in the search. In the searches
one application makes, recorded and replayed — 1,500 of them, each of some fifty automata of a
dozen patterns over a haystack of three words or so, with some forty matches to an automaton —
taking the matches is about an eighth of the time, and about a third of that is the order:

| The 1,500 searches | `SharedSearch::new` | every `matches_for` | every `matches_for_unordered` |
| --- | ---: | ---: | ---: |
| Apple M5 | 284 ms | 42 ms | 27 ms |
| AMD Zen 4 (EPYC 9554) | 543 ms | 68 ms | 48 ms |

The whole takes 4.7% less on the M5 and 3.3% less on Zen 4. Where an automaton has a few matches to
take there is next to nothing to order, and the two calls take the same.

## Working with the results

[`FuzzyMatches`] derefs to `&[FuzzyMatch]` and supports `iter()`, `iter_mut()`, `len()`,
`is_empty()`, and `IntoIterator`. It also offers post-processing helpers:

- `filter(pred)` / `retain(pred)` — keep matches satisfying a predicate.
- `matched_spans()` / `matched_strings()` — the `(start, end)` byte ranges / matched substrings.
- `replace(callback)` — see [Replacement](replacement.md).
- `segment_iter()`, `split()`, `strip_prefix()`, `strip_suffix()` — see
  [Segmentation & Splitting](segmentation.md).

Each [`FuzzyMatch`] carries `pattern_index`, `pattern`, `start`/`end` (byte offsets), `text`,
`similarity`, and the per-type edit counts (`insertions`, `deletions`, `substitutions`, `swaps`,
`edits`).

[`FuzzyMatches`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/struct.FuzzyMatches.html
[`SharedSearch`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/struct.SharedSearch.html
[`FuzzyMatches::from_matches`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/struct.FuzzyMatches.html#method.from_matches
[`FuzzyMatches::apply`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/struct.FuzzyMatches.html#method.apply
[`FuzzyMatch`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/struct.FuzzyMatch.html
[`SearchError`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/enum.SearchError.html
[`SearchOptions`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/struct.SearchOptions.html
[`Order`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/enum.Order.html
[`Overlap`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/enum.Overlap.html
