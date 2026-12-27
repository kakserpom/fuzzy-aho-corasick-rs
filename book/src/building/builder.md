# Builder & Edit Limits

You configure everything through [`FuzzyAhoCorasickBuilder`], then call `build(patterns)` to get an
immutable [`FuzzyAhoCorasick`].

```rust
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, FuzzyPenalties};

let engine = FuzzyAhoCorasickBuilder::new()
    .fuzzy(FuzzyLimits::new().edits(2))          // global edit limits
    .penalties(FuzzyPenalties::default().substitution(0.7))
    .case_insensitive(true)
    .build(["pattern1", "pattern2"]);
```

## Builder options

| Method | Purpose |
| --- | --- |
| `fuzzy(FuzzyLimits)` | Global default edit limits for every pattern. |
| `penalties(FuzzyPenalties)` | Cost of each edit type. See [Penalties](penalties.md). |
| `case_insensitive(bool)` | Unicode-aware case folding. See [Folding](#folding-case-and-diacritics). |
| `fold_diacritics(bool)` | A letter and its accented variants match exactly (`diacritics` feature). See [Folding](#folding-case-and-diacritics). |
| `similarity(&'static Similarity)` | Custom symbol similarity table. See [Custom Similarity](../similarity/custom.md). |
| `min_symbol_similarity(f32)` | Reject substitutions below a per-symbol floor. See [Weakest-Link Floor](../similarity/floor.md). |
| `mapping(a, b)` / `mapping_scored(a, b, s)` | Multi-character equivalences. See [Mappings](../similarity/mappings.md). |
| `beam_width(usize)` | Cap the active frontier (approximate; bounds the worst case). See [Bounding](../performance/bounding.md). |
| `auto_beam(budget, width)` | Stay exact until a state budget, then beam. See [Bounding](../performance/bounding.md). |
| `build(patterns)` | Build the immutable engine. |
| `build_replacer(pairs)` | Build a [`FuzzyReplacer`] from `(pattern, replacement)` pairs. |

`build` accepts anything convertible into a [`Pattern`] — `&str`, `String`, `(&str, weight)`,
`(&str, weight, max_edits)`, or a fully built `Pattern`. See [Patterns & Weights](patterns.md).

## Edit limits with `FuzzyLimits`

[`FuzzyLimits`] caps how many edits a match may contain. You can cap the total and/or each type
individually:

```rust
use fuzzy_aho_corasick::FuzzyLimits;

FuzzyLimits::new().edits(2);                       // at most 2 edits, any mix
FuzzyLimits::new().substitutions(1).deletions(1);  // 1 substitution AND 1 deletion, no others
FuzzyLimits::new().edits(3).swaps(1);              // up to 3 edits total, at most 1 of them a swap
```

The semantics:

- **`edits(n)`** caps the *total* number of edits. When set alone, each individual edit type is left
  unbounded (bounded only by the total).
- **`insertions(n)` / `deletions(n)` / `substitutions(n)` / `swaps(n)`** cap that specific type.
- If you set *only* per-type limits (no `edits`), the unset types default to `0` — i.e. they are
  forbidden. This lets you say "substitutions only" with `FuzzyLimits::new().substitutions(2)`.
- With **no `fuzzy(..)` at all**, the engine is exact: zero edits of every kind.

Limits are a hard filter applied before the threshold, and they bound the worst-case search space —
tighter limits explore fewer states. A candidate that would exceed any applicable limit is never
produced.

## Folding: case and diacritics

Two settings make graphemes that differ only in form the *same* symbol. Folded graphemes take the
exact transition, so the difference costs no penalty and no edit — it works even with no `fuzzy(..)`
limits at all — and it is applied identically to the patterns at build time and to the haystack at
search time. Spans are always reported on the haystack as given.

- **`case_insensitive(true)`** lower-cases each grapheme (`str::to_lowercase`).
- **`fold_diacritics(true)`** drops a letter's combining marks, whether the letter came precomposed
  (`é`) or as a base and a mark (`e` + U+0301): `e`, `é`, `ë`, `ę` and every decomposed spelling of
  them are one symbol. It needs the `diacritics` [feature](../getting-started/installation.md#optional-features).

```rust
# #[cfg(feature = "diacritics")]
# {
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, SearchOptions};

let engine = FuzzyAhoCorasickBuilder::new()
    .fold_diacritics(true)
    .build(["José", "Zoë"]);
// No edits are allowed, yet every spelling of the accents matches.
let found = engine.search("Jose, Jose\u{301} and Zoe", &SearchOptions::new()).unwrap();
assert_eq!(found.len(), 3);
assert!(found.iter().all(|m| m.edits == 0 && m.similarity == 1.0));
# }
```

What diacritic folding covers:

- **Latin, Greek and Cyrillic letters.** In other scripts a combining mark is part of how a syllable
  is written (an Indic vowel sign, an Arabic vowel point) rather than an accent on a letter, and is
  left alone.
- **Letters Unicode composes from a base and a mark** — including ones an alphabet counts as letters
  of their own: `ñ` matches `n`, `ё` matches `е`, `й` matches `и`.
- **Not letters without a canonical decomposition:** `ø`, `ł`, `ß`, `æ` stay as they are. Give those
  a [mapping](../similarity/mappings.md) or a [similarity](../similarity/custom.md).

Without folding, `é` and `e` + U+0301 are two different symbols, and neither is `e`: matching one
for another is a substitution like any other (see [the matching model](../concepts/model.md)).

## Global vs. per-pattern limits

`fuzzy(..)` on the builder sets the **global** default. Individual patterns can override it with
their own limits (see [Patterns & Weights](patterns.md)); a pattern's own limits take precedence over
the global default for that pattern.

Limits that every pattern carries alike are the automaton's: giving each pattern the same
`Pattern::fuzzy(..)` is searched exactly as if those limits had been given to the builder, and a
total with caps no lower than itself (`edits(1).insertions(1).deletions(1)`) as the total it is.
Limits that differ from pattern to pattern are read at every node along the way. The matches are
right either way, but one budget for all patterns is the faster search (see
[How It Works](../reference/internals.md#why-it-stays-fast)).

## Several limit settings over one automaton: profiles

The trie does not depend on edit limits, so when the same patterns must be searched under different
limits — strict and loose, say — build one automaton and give it a **profile** per setting instead of
building one automaton per setting. `profile(..)` takes a rule giving each pattern's limits and
returns a [`ProfileId`]; select it per search with `SearchOptions::profile`:

```rust
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};

let mut builder = FuzzyAhoCorasickBuilder::new().case_insensitive(true);
let strict = builder.profile(|_| Some(FuzzyLimits::new().substitutions(1)));
let loose = builder.profile(|p| {
    Some(FuzzyLimits::new().edits(if p.grapheme_len >= 6 { 2 } else { 1 }))
});
let engine = builder.build(["ivanov", "petrov"]);

let hay = "ivonav";
assert!(engine.search(hay, &SearchOptions::new().profile(strict)).unwrap().is_empty());
let found = engine.search(hay, &SearchOptions::new().profile(loose)).unwrap();
assert_eq!(found.iter().next().unwrap().pattern.as_str(), "ivanov");
```

A search under a profile returns exactly what an automaton built with those per-pattern limits would.
Each profile is self-contained: the builder's `fuzzy(..)` and `Pattern::fuzzy` make up
`ProfileId::DEFAULT` (what a search uses when no profile is set), and a profile's rule alone decides
its limits — `None` leaves a pattern exact. A search with a `ProfileId` from another automaton returns
`SearchError::UnknownProfile`.

[`FuzzyAhoCorasickBuilder`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/struct.FuzzyAhoCorasickBuilder.html
[`FuzzyAhoCorasick`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/struct.FuzzyAhoCorasick.html
[`FuzzyLimits`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/struct.FuzzyLimits.html
[`FuzzyReplacer`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/struct.FuzzyReplacer.html
[`Pattern`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/struct.Pattern.html
[`ProfileId`]: https://docs.rs/fuzzy-aho-corasick/latest/fuzzy_aho_corasick/structs/struct.ProfileId.html
