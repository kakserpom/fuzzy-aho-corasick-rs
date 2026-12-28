# Bounding Worst-Case Work

The core search is **exact**: it explores every viable edit path and returns the best match for each
span. Built-in pruning (edit limits, the threshold, per-node ceilings and the
[completion bound](../reference/internals.md#why-it-stays-fast)) keeps this fast for typical
inputs. But combining a **high edit budget** with a **low threshold** can explode the state space — a
lot of insertion/deletion paths become viable while yielding few if any extra matches. Two knobs bound
that.

## Beam search — `beam_width(K)`

Whenever a search window's active frontier exceeds `2·K` states, it is sorted by penalty and truncated
to the `K` lowest-penalty candidates. This trades exactness for bounded time and memory; a larger `K`
is more accurate but slower.

```rust
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits};

let engine = FuzzyAhoCorasickBuilder::new()
    .fuzzy(FuzzyLimits::new().edits(4))
    .case_insensitive(true)
    .beam_width(100) // keep the 100 best candidates when the frontier grows
    .build(["saddam", "hussein", "vestibulum"]);
```

## Automatic beam — `auto_beam(budget, width)`

`auto_beam` is a safety valve rather than an always-on approximation. The search runs the **exact**
unlimited exploration until it has expanded more than `budget` states (counted across all start
positions); only then does it beam the frontier to `width` for the start positions that are left.
Until then it is the very search an automaton with no beam makes, with all of its pruning and at its
speed. Ordinary searches never approach `budget`, so they stay **exact and unaffected** — only
genuine blow-ups get capped.

The budget is of the states the exact search expands, after its pruning. (Up to 0.8.6 it was of the
states of a search made without the completion bound, several times as many: a budget tuned then is
spent later now, or not at all.)

```rust
use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits};

let engine = FuzzyAhoCorasickBuilder::new()
    .fuzzy(FuzzyLimits::new().edits(6))
    .case_insensitive(true)
    .auto_beam(200_000, 100) // exact under 200k states, then beam to width 100
    .build(["saddam", "hussein", "vestibulum"]);
```

An explicit `beam_width` always takes precedence over `auto_beam`.

## What a beam costs

A beam chooses among the states of the frontier, so the exact search's two strongest prunings stand
aside for it: the completion bound is not used at all, and a state is held to its node's ceiling
when it is expanded rather than before it is queued (see
[How It Works](../reference/internals.md#why-it-stays-fast)). That is so under `beam_width` from the
first state of a search; under `auto_beam` only for the start positions left once its budget is
spent. It weighs most on searches of two edits or more, which are the ones the completion bound is
for.

For a search that would never have needed a cap, a `beam_width` is a plain loss. In the crate's own
benchmark — six patterns under four edits at a threshold of 0.5, in a haystack of 160 letters —
neither `beam_width(500)` nor `auto_beam(200_000, 100)` ever cuts the frontier, so all three settings
find the same matches. Under `beam_width` they take more than four times as long; under `auto_beam`,
whose budget is not spent, as long as with no beam:

| One search | no beam | `beam_width(500)` | `auto_beam(200_000, 100)` |
| --- | ---: | ---: | ---: |
| Apple M5 | 53 µs | 230 µs | 53 µs |
| AMD Zen 4 (EPYC 9554) | 140 µs | 600 µs | 140 µs |

So a beam is a bound on the worst case, not a way to make ordinary searches faster. Measure with
your own patterns and text before setting a `beam_width`.

## Which to choose

- **Neither** — the default. Correct, and the fastest for reasonable limits/thresholds. Start here.
- **`auto_beam`** — the recommended safety net for untrusted or highly variable input: the exact
  search, at its speed, in the common case, and bounded work in the pathological one. Set `budget`
  generously (hundreds of thousands) so real searches never trip it.
- **`beam_width`** — when you *always* run with aggressive limits and want a hard, predictable bound
  every time, accepting that some low-ranked fuzzy matches may be missed, and
  [the price above](#what-a-beam-costs) on every search.

If a search is unexpectedly slow, you are almost always combining a high edit budget with a low
threshold. Raising the threshold or tightening [limits](../building/builder.md) is the first fix;
`auto_beam` is the belt-and-braces one.

## A beam and shared searches

A beam keeps the best states of the whole frontier, so which of a pattern's matches survive depends
on the other patterns in the automaton. Without a beam they do not, which is what lets several
automata [share one search](../searching/search.md#sharing-one-search-between-automata); with a beam
that sharing is not valid.
