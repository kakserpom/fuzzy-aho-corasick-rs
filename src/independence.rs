/* -------------------------------------------------------------------------
 *  Property test: a pattern's matches do not depend on its neighbours
 *
 *  What a pattern matches in a haystack — every span above the threshold, with its best
 *  similarity and that alignment's edit counts — is a property of the pattern, the haystack and
 *  the engine's settings, not of the other patterns in the automaton. That is what lets one
 *  search be shared: an automaton over the distinct patterns of several is searched once and each
 *  takes its own patterns' matches (`FuzzyMatches::from_matches`).
 *
 *  Nothing in the search states this. It follows from every pruning rule being a bound over the
 *  patterns still reachable (more patterns only loosen it), from a reported match being checked
 *  against its own pattern's limits and threshold, and from the order in which one pattern's
 *  states are visited depending on its own path alone — so it is one wrong bound or one shortcut
 *  away from failing silently. These sweeps compare a random subset of patterns searched alone
 *  with the same patterns searched among the rest, over the engine's configurations.
 *
 *  A beam is the exception: it keeps the best states of the whole frontier.
 * ---------------------------------------------------------------------- */
use crate::{
    FuzzyAhoCorasick, FuzzyAhoCorasickBuilder, FuzzyLimits, FuzzyMatch, FuzzyMatches, Order,
    Overlap, Pattern, ProfileId, SearchError, SearchOptions, SharedSearch, Similarity,
};
use std::collections::{BTreeMap, BTreeSet};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// One match, less the pattern's index (which differs between two automata).
type Found = (usize, usize, u32, [u8; 5]);

struct Setup<'a> {
    name: &'a str,
    /// The graphemes patterns and haystacks are drawn from.
    alphabet: &'a [&'a str],
    configure: &'a dyn Fn(FuzzyAhoCorasickBuilder) -> (FuzzyAhoCorasickBuilder, ProfileId),
    /// A pattern's own settings, a function of its text alone.
    pattern: &'a dyn Fn(&str) -> Pattern,
}

fn graphemes(text: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    text.graphemes(true).count()
}

fn engine(setup: &Setup, patterns: &[&String]) -> (FuzzyAhoCorasick, ProfileId) {
    let (builder, profile) = (setup.configure)(FuzzyAhoCorasickBuilder::new());
    // Every third pattern shares a unique id with its neighbour, for the pattern-unique overlap
    // resolution to have something to resolve.
    let engine = builder.build(
        patterns
            .iter()
            .enumerate()
            .map(|(i, p)| (setup.pattern)(p).custom_unique_id(i - usize::from(i % 3 == 2))),
    );
    (engine, profile)
}

fn found(m: &FuzzyMatch) -> Found {
    (
        m.start,
        m.end,
        m.similarity.to_bits(),
        [m.insertions, m.deletions, m.substitutions, m.swaps, m.edits],
    )
}

/// Per pattern text, everything `engine` finds in `haystack`.
fn by_pattern(matches: &FuzzyMatches) -> BTreeMap<String, BTreeSet<Found>> {
    let mut by_pattern: BTreeMap<String, BTreeSet<Found>> = BTreeMap::new();
    for m in matches {
        by_pattern
            .entry(m.pattern.pattern.clone())
            .or_default()
            .insert(found(m));
    }
    by_pattern
}

/// Runs `cases` random cases: some patterns searched alone and among others. Returns how many
/// cases found something, and a description of each case where the two disagree — on the raw
/// matches, or on any ranked and overlap-resolved result assembled from the shared search.
fn sweep(setup: &Setup, seed: u64, cases: u32) -> (usize, Vec<String>) {
    use unicode_segmentation::UnicodeSegmentation;
    let mut rng = Rng(seed);
    let mut mismatches = Vec::new();
    let mut non_empty = 0;
    for case in 0..cases {
        let pick = |rng: &mut Rng, len: usize| -> String {
            (0..len)
                .map(|_| setup.alphabet[rng.below(setup.alphabet.len())])
                .collect()
        };
        let mut all: Vec<String> = Vec::new();
        for _ in 0..(4 + rng.below(10)) {
            // Half the patterns extend or vary an earlier one, so the trie has shared prefixes.
            let pattern = if !all.is_empty() && rng.below(2) == 0 {
                let base = all[rng.below(all.len())].clone();
                let tail_len = rng.below(3);
                let tail = pick(&mut rng, tail_len);
                if rng.below(2) == 0 {
                    base + &tail
                } else {
                    let mut gs: Vec<&str> = base.graphemes(true).collect();
                    let at = rng.below(gs.len());
                    gs[at] = setup.alphabet[rng.below(setup.alphabet.len())];
                    gs.concat() + &tail
                }
            } else {
                let len = 1 + rng.below(7);
                pick(&mut rng, len)
            };
            if !all.contains(&pattern) {
                all.push(pattern);
            }
        }
        let own: Vec<&String> = all.iter().filter(|_| rng.below(2) == 0).collect();
        let own = if own.is_empty() { vec![&all[0]] } else { own };
        let mut haystack = {
            let len = 2 + rng.below(8);
            pick(&mut rng, len)
        };
        for _ in 0..=rng.below(2) {
            haystack += all[rng.below(all.len())].as_str();
            let len = rng.below(4);
            haystack += &pick(&mut rng, len);
        }
        let threshold = [0.3f32, 0.5, 0.65, 0.8][rng.below(4)];
        let describe = || {
            format!(
                "{} case {case}: patterns={all:?} own={own:?} haystack={haystack:?} \
                 threshold={threshold}",
                setup.name
            )
        };

        let (together, profile) = engine(setup, &all.iter().collect::<Vec<_>>());
        let (alone, alone_profile) = engine(setup, &own);
        let raw = SearchOptions::new().threshold(threshold);
        let shared = together.search(&haystack, &raw.profile(profile)).unwrap();
        let alone_raw = alone
            .search(&haystack, &raw.profile(alone_profile))
            .unwrap();

        let mut shared_by_pattern = by_pattern(&shared);
        shared_by_pattern.retain(|pattern, _| own.contains(&pattern));
        let alone_by_pattern = by_pattern(&alone_raw);
        non_empty += usize::from(!alone_by_pattern.is_empty());
        if alone_by_pattern != shared_by_pattern {
            mismatches.push(format!(
                "{}\n alone={alone_by_pattern:?}\n among others={shared_by_pattern:?}",
                describe()
            ));
            continue;
        }

        // The whole of a shared search: the automaton's result assembled from the other's
        // matches, then ranked and resolved, against its own search with those options.
        for order in [
            Order::Unsorted,
            Order::Default,
            Order::Greedy,
            Order::CoverageWeighted,
        ] {
            for overlap in [
                Overlap::Keep,
                Overlap::NonOverlapping,
                Overlap::NonOverlappingUnique,
            ] {
                // Resolving overlaps takes the matches in rank order; unsorted, they come in no
                // particular order and the outcome is not defined.
                if order == Order::Unsorted && overlap != Overlap::Keep {
                    continue;
                }
                let own_result = alone
                    .search(
                        &haystack,
                        &raw.profile(alone_profile).order(order).overlap(overlap),
                    )
                    .unwrap();
                let mut assembled = FuzzyMatches::from_matches(
                    &haystack,
                    alone
                        .patterns()
                        .iter()
                        .enumerate()
                        .flat_map(|(pattern_index, pattern)| {
                            shared
                                .iter()
                                .filter(move |m| m.pattern.pattern == pattern.pattern)
                                .map(move |m| FuzzyMatch {
                                    pattern_index,
                                    pattern,
                                    ..m.clone()
                                })
                        })
                        .collect(),
                );
                assembled.apply(order, overlap);
                // An unsorted result comes in no particular order.
                let canonical = |matches: &FuzzyMatches| {
                    let mut v: Vec<_> = matches
                        .iter()
                        .map(|m| (m.pattern_index, found(m), m.text.to_owned()))
                        .collect();
                    if order == Order::Unsorted {
                        v.sort();
                    }
                    v
                };
                if canonical(&own_result) != canonical(&assembled) {
                    mismatches.push(format!(
                        "{} {order:?} {overlap:?}\n own={:?}\n assembled={:?}",
                        describe(),
                        canonical(&own_result),
                        canonical(&assembled)
                    ));
                }
                // And `SharedSearch`, which does the same for any automata of one configuration:
                // each takes from one search what its own search returns. (Automata with a beam
                // or mappings are refused, whatever the beam's width.)
                let opts = raw.profile(alone_profile).order(order).overlap(overlap);
                match SharedSearch::new([&alone, &together], &haystack, &opts) {
                    Ok(shared_search) => {
                        for (name, engine) in [("alone", &alone), ("together", &together)] {
                            let own_result = engine.search(&haystack, &opts).unwrap();
                            let taken = shared_search.matches_for(engine);
                            if taken.as_ref().map(&canonical) != Some(canonical(&own_result)) {
                                mismatches.push(format!(
                                    "{} SharedSearch {name} {order:?} {overlap:?}\n own={:?}\n taken={:?}",
                                    describe(),
                                    canonical(&own_result),
                                    taken.as_ref().map(&canonical)
                                ));
                            }
                        }
                    }
                    Err(SearchError::Unshareable(_)) => {}
                    Err(error) => mismatches.push(format!("{} SharedSearch: {error}", describe())),
                }
            }
        }
    }
    (non_empty, mismatches)
}

const ASCII: &[&str] = &["a", "b", "c", "d", "e", "x", "y"];
const MIXED_CASE: &[&str] = &["a", "A", "b", "B", "c", "x", "X"];
const UNICODE: &[&str] = &[
    "a", "e", "é", "e\u{301}", "я", "і", "i", "日", "a\u{308}", "n",
];

fn by_length(text: &str) -> FuzzyLimits {
    match graphemes(text) {
        5.. => FuzzyLimits::new().edits(3),
        4 => FuzzyLimits::new()
            .insertions(3)
            .substitutions(1)
            .swaps(1)
            .deletions(1),
        _ => FuzzyLimits::new().insertions(3).deletions(1),
    }
}

type Configure<'a> = &'a dyn Fn(FuzzyAhoCorasickBuilder) -> (FuzzyAhoCorasickBuilder, ProfileId);

fn similarity() -> &'static Similarity {
    Box::leak(Box::new(Similarity::from_map([
        (('a', 'e'), 0.5),
        (('e', 'a'), 0.5),
        (('x', 'y'), 0.75),
        (('y', 'x'), 0.75),
        (('c', 'd'), 0.3),
        (('d', 'c'), 0.3),
    ])))
}

const CASES: u32 = 250;
const SEEDS: [u64; 2] = [0x5EED_0000_0000_0001, 0x0DDB_A115_EED0_0002];

/// Without a beam — or with one too wide to engage — a pattern matches the same alone and among
/// other patterns, and a result assembled from a shared search is the automaton's own, under
/// every ranking and overlap resolution.
#[test]
fn a_patterns_matches_do_not_depend_on_its_neighbours() {
    let similarity = similarity();
    let default = ProfileId::DEFAULT;
    let plain = |p: &str| Pattern::from(p);
    let own_limits = |p: &str| Pattern::from(p).fuzzy(by_length(p));
    let weighted = |p: &str| Pattern::from(p).weight(0.8 + (p.len() % 6) as f32 * 0.1);
    let edits =
        |n: u8| move |b: FuzzyAhoCorasickBuilder| (b.fuzzy(FuzzyLimits::new().edits(n)), default);
    let (exact, edits1, edits2, edits3) = (edits(0), edits(1), edits(2), edits(3));
    let caps: Configure = &|b| {
        let limits = FuzzyLimits::new()
            .insertions(2)
            .deletions(1)
            .substitutions(1)
            .swaps(1);
        (b.fuzzy(limits), default)
    };
    let no_limits: Configure = &|b| (b, default);
    let case_insensitive: Configure = &|b| {
        (
            b.case_insensitive(true).fuzzy(FuzzyLimits::new().edits(2)),
            default,
        )
    };
    let similar: Configure = &|b| {
        let b = b.similarity(similarity).min_symbol_similarity(0.4);
        (b.fuzzy(FuzzyLimits::new().edits(2)), default)
    };
    let profile: Configure = &|b| {
        let mut b = b.case_insensitive(true);
        let profile = b.profile(|p| Some(by_length(&p.pattern)));
        (b, profile)
    };
    let mappings: Configure = &|b| {
        let b = b.mapping("ae", "x").mapping_scored("b", "dd", 0.6);
        (b.fuzzy(FuzzyLimits::new().edits(2)), default)
    };
    let wide_beam: Configure = &|b| {
        (
            b.beam_width(100_000).fuzzy(FuzzyLimits::new().edits(2)),
            default,
        )
    };
    let wide_auto_beam: Configure = &|b| {
        let b = b.auto_beam(usize::MAX / 2, 4);
        (b.fuzzy(FuzzyLimits::new().edits(2)), default)
    };
    let setup = |name, alphabet, configure, pattern| Setup {
        name,
        alphabet,
        configure,
        pattern,
    };
    let setups = [
        setup("exact", ASCII, &exact, &plain),
        setup("one edit", ASCII, &edits1, &plain),
        setup("two edits", ASCII, &edits2, &plain),
        setup("three edits", ASCII, &edits3, &plain),
        setup("per-type caps", ASCII, caps, &plain),
        setup("per-pattern limits", ASCII, no_limits, &own_limits),
        setup("limit profile", ASCII, profile, &plain),
        setup("case-insensitive", MIXED_CASE, case_insensitive, &plain),
        setup("similarity table and floor", ASCII, similar, &plain),
        setup("weights", ASCII, &edits2, &weighted),
        setup("mappings", ASCII, mappings, &plain),
        setup("unicode, exact", UNICODE, &exact, &plain),
        setup("unicode, one edit", UNICODE, &edits1, &plain),
        setup("unicode, two edits", UNICODE, &edits2, &plain),
        setup(
            "unicode, per-pattern limits",
            UNICODE,
            no_limits,
            &own_limits,
        ),
        setup("unicode, limit profile", UNICODE, profile, &plain),
        setup(
            "unicode, case-insensitive",
            UNICODE,
            case_insensitive,
            &plain,
        ),
        setup("unicode, mappings", UNICODE, mappings, &plain),
        setup("beam too wide to engage", ASCII, wide_beam, &plain),
        setup(
            "automatic beam with budget to spare",
            ASCII,
            wide_auto_beam,
            &plain,
        ),
    ];
    for setup in &setups {
        for seed in SEEDS {
            let (non_empty, mismatches) = sweep(setup, seed, CASES);
            assert!(
                mismatches.is_empty(),
                "{} of {CASES} cases differ; the first:\n{}",
                mismatches.len(),
                mismatches[0]
            );
            // Guard against a sweep that passes because nothing ever matches.
            assert!(
                non_empty > CASES as usize / 2,
                "{}: only {non_empty} of {CASES} cases matched anything",
                setup.name
            );
        }
    }
}

/// A beam that engages keeps the best states of the whole frontier, whichever patterns they
/// belong to, so what a pattern matches then does depend on its neighbours — and a search must
/// not be shared. This pins that down, so that the documented caveat stays true: if a beam ever
/// becomes independent of the other patterns, this fails and the caveat can go.
#[test]
fn a_beam_makes_a_patterns_matches_depend_on_its_neighbours() {
    let default = ProfileId::DEFAULT;
    let plain = |p: &str| Pattern::from(p);
    let beam: Configure = &|b| (b.beam_width(3).fuzzy(FuzzyLimits::new().edits(2)), default);
    let auto_beam: Configure = &|b| {
        (
            b.auto_beam(40, 3).fuzzy(FuzzyLimits::new().edits(2)),
            default,
        )
    };
    for (name, configure) in [("beam", beam), ("automatic beam", auto_beam)] {
        let setup = Setup {
            name,
            alphabet: ASCII,
            configure,
            pattern: &plain,
        };
        let (_, mismatches) = sweep(&setup, SEEDS[0], CASES);
        assert!(
            mismatches.len() > CASES as usize / 10,
            "{name}: only {} of {CASES} cases differ",
            mismatches.len()
        );
    }
}

/// A match exactly at the threshold is found alone and among longer patterns alike.
#[test]
fn a_match_at_the_threshold_does_not_depend_on_the_neighbours() {
    let mut rng = Rng(0xB0DE_0000_0000_0003);
    let alphabet = ["A", "B", "D", "H", "L", "M", "N", "R", "-"];
    let mut mismatches = Vec::new();
    let mut at_threshold = 0;
    for case in 0..4000 {
        let len = 5 + rng.below(12);
        let pattern: Vec<&str> = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        let mut text = pattern.clone();
        for _ in 0..=rng.below(6) {
            let at = rng.below(text.len().max(1));
            match rng.below(3) {
                0 if text.len() > 2 => {
                    text.remove(at);
                }
                1 => text.insert(at, "X"),
                _ => text[at] = "Y",
            }
        }
        let (pattern, haystack) = (pattern.concat(), text.concat());
        let threshold = [0.5f32, 0.6, 0.65, 0.7, 0.75, 0.8][rng.below(6)];
        let limits = |p: &str| FuzzyLimits::new().edits((p.len().div_ceil(3)).max(3) as u8);
        let build = |patterns: &[String]| {
            FuzzyAhoCorasickBuilder::new().build(
                patterns
                    .iter()
                    .map(|p| Pattern::from(p.as_str()).fuzzy(limits(p))),
            )
        };
        let longer = format!("{pattern}{}", "LMNRBDH-A".repeat(1 + rng.below(3)));
        let heavier = format!("{}Q", &pattern[..pattern.len() - 1]);
        let alone = build(std::slice::from_ref(&pattern));
        let together = build(&[pattern.clone(), longer, heavier]);
        let opts = SearchOptions::new().threshold(threshold);
        let mine = |engine: &FuzzyAhoCorasick| {
            by_pattern(&engine.search(&haystack, &opts).unwrap())
                .remove(&pattern)
                .unwrap_or_default()
        };
        let (a, b) = (mine(&alone), mine(&together));
        at_threshold += usize::from(
            a.iter()
                .chain(&b)
                .any(|m| (f32::from_bits(m.2) - threshold).abs() < 1e-5),
        );
        if a != b {
            mismatches.push(format!(
                "case {case}: {pattern:?} in {haystack:?} at {threshold}\n alone={a:?}\n together={b:?}"
            ));
        }
    }
    assert!(
        at_threshold > 20,
        "only {at_threshold} cases at the threshold"
    );
    assert!(
        mismatches.is_empty(),
        "{} mismatches, first:\n{}",
        mismatches.len(),
        mismatches[0]
    );
}
