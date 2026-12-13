/* -------------------------------------------------------------------------
 *  Property tests: the engine's entry points agree with each other
 *
 *  The differential sweeps in `property.rs` hold the plain search to a brute-force reference.
 *  These hold everything built on top of it to the plain search, over text and patterns that
 *  are not ASCII — multi-byte letters, letters with combining accents, a flag — which is where a
 *  byte, a `char` and a grapheme stop being the same thing and a shortcut that conflates two of
 *  them shows.
 * ---------------------------------------------------------------------- */
use crate::{
    FuzzyAhoCorasick, FuzzyAhoCorasickBuilder, FuzzyLimits, FuzzyMatches, Pattern, SearchOptions,
    Segment,
};
use unicode_segmentation::UnicodeSegmentation;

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

/// Graphemes of one byte, of one multi-byte `char`, and of several `char`s; upper and lower case
/// of the same byte length, so that folding case leaves every offset where it was.
const ALPHABET: &[&str] = &[
    "a", "A", "e", "n", "x", "é", "É", "e\u{301}", "E\u{301}", "a\u{308}", "я", "Я", "日", "🇺🇸",
    " ",
];

struct Case {
    patterns: Vec<String>,
    text: String,
    limits: FuzzyLimits,
    threshold: f32,
    insensitive: bool,
    diacritics: bool,
    mapping: Option<(String, String)>,
}

impl Case {
    fn random(rng: &mut Rng) -> Self {
        let pick = |rng: &mut Rng, len: usize| -> String {
            (0..len)
                .map(|_| ALPHABET[rng.below(ALPHABET.len())])
                .collect()
        };
        let mut patterns: Vec<String> = Vec::new();
        for _ in 0..=rng.below(5) {
            let len = 1 + rng.below(5);
            let pattern = pick(rng, len);
            if !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
        let mut text = String::new();
        for _ in 0..=rng.below(4) {
            let len = rng.below(6);
            text += &pick(rng, len);
            text += patterns[rng.below(patterns.len())].as_str();
        }
        let tail = rng.below(4);
        text += &pick(rng, tail);
        let limits = if rng.below(3) == 0 {
            FuzzyLimits::new()
                .insertions(rng.below(3) as u8)
                .deletions(rng.below(2) as u8)
                .substitutions(rng.below(3) as u8)
                .swaps(rng.below(2) as u8)
        } else {
            FuzzyLimits::new().edits(rng.below(4) as u8)
        };
        Self {
            patterns,
            text,
            limits,
            threshold: [0.3f32, 0.5, 0.7, 0.9][rng.below(4)],
            insensitive: rng.below(2) == 0,
            // Drawn either way, so that the cases are the same with and without the feature.
            diacritics: rng.below(2) == 0 && cfg!(feature = "diacritics"),
            mapping: (rng.below(4) == 0).then(|| {
                let (a, b) = (1 + rng.below(2), 1 + rng.below(2));
                (pick(rng, a), pick(rng, b))
            }),
        }
    }

    fn engine(&self) -> FuzzyAhoCorasick {
        let mut builder = FuzzyAhoCorasickBuilder::new()
            .case_insensitive(self.insensitive)
            .fuzzy(self.limits.clone());
        #[cfg(feature = "diacritics")]
        {
            builder = builder.fold_diacritics(self.diacritics);
        }
        if let Some((a, b)) = &self.mapping {
            builder = builder.mapping_scored(a.as_str(), b.as_str(), 0.7);
        }
        builder.build(self.patterns.iter().map(|p| Pattern::from(p.as_str())))
    }

    fn describe(&self) -> String {
        format!(
            "patterns={:?} text={:?} limits={:?} threshold={} case_insensitive={} \
             fold_diacritics={} mapping={:?}",
            self.patterns,
            self.text,
            self.limits,
            self.threshold,
            self.insensitive,
            self.diacritics,
            self.mapping
        )
    }
}

type Canonical = Vec<(usize, usize, usize, u32, [u8; 4])>;

fn canonical(matches: &FuzzyMatches, sort: bool) -> Canonical {
    let mut out: Canonical = matches
        .iter()
        .map(|m| {
            (
                m.start,
                m.end,
                m.pattern_index,
                m.similarity.to_bits(),
                [m.insertions, m.deletions, m.substitutions, m.swaps],
            )
        })
        .collect();
    if sort {
        out.sort_unstable();
    }
    out
}

const CASES: u32 = 2000;

/// A match is a range of whole graphemes of the haystack, and its `text` is that range.
#[test]
fn matches_span_whole_graphemes() {
    let mut rng = Rng(0xC0A5_1517_0000_0001);
    let mut seen = 0usize;
    for case in 0..CASES {
        let c = Case::random(&mut rng);
        let boundaries: Vec<usize> = c
            .text
            .grapheme_indices(true)
            .map(|(at, _)| at)
            .chain([c.text.len()])
            .collect();
        let engine = c.engine();
        let found = engine
            .search(&c.text, &SearchOptions::new().threshold(c.threshold))
            .unwrap();
        for m in &found {
            seen += 1;
            assert!(
                m.start <= m.end && boundaries.contains(&m.start) && boundaries.contains(&m.end),
                "case {case}: {}..{} is not a range of graphemes. {}",
                m.start,
                m.end,
                c.describe()
            );
            assert_eq!(
                m.text,
                &c.text[m.start..m.end],
                "case {case}: {}",
                c.describe()
            );
        }
    }
    assert!(seen > 2000, "only {seen} matches seen");
}

/// The pre-filtered search returns what the plain one does.
#[test]
fn prefilter_agrees_with_plain_search_beyond_ascii() {
    let mut rng = Rng(0xC0A5_1517_0000_0002);
    let mut active = 0usize;
    for case in 0..CASES {
        let c = Case::random(&mut rng);
        let engine = c.engine();
        let filtered = engine.with_prefilter();
        active += usize::from(filtered.is_active());
        let raw = SearchOptions::new().threshold(c.threshold);
        for (opts, sort) in [(raw, true), (raw.sorted().non_overlapping(), false)] {
            assert_eq!(
                canonical(&filtered.search(&c.text, &opts).unwrap(), sort),
                canonical(&engine.search(&c.text, &opts).unwrap(), sort),
                "case {case}: {}",
                c.describe()
            );
        }
    }
    assert!(
        active > 20,
        "the pre-filter was active in only {active} cases"
    );
}

/// The segments of a haystack are the haystack: in order they spell it out, a matched one is its
/// match's text, and replacing every match with its own text changes nothing.
#[test]
fn segments_spell_out_the_haystack() {
    let mut rng = Rng(0xC0A5_1517_0000_0003);
    for case in 0..CASES {
        let c = Case::random(&mut rng);
        let engine = c.engine();
        let opts = SearchOptions::new()
            .threshold(c.threshold)
            .sorted()
            .non_overlapping();
        let mut spelled = String::new();
        for segment in engine.segment_iter(&c.text, &opts).unwrap() {
            match segment {
                Segment::Matched(m) => {
                    assert_eq!(
                        m.text,
                        &c.text[m.start..m.end],
                        "case {case}: {}",
                        c.describe()
                    );
                    spelled += m.text;
                }
                Segment::Unmatched(u) => spelled += u.text,
            }
        }
        assert_eq!(spelled, c.text, "case {case}: {}", c.describe());
        let replaced = engine.replace(&c.text, &opts, |m| Some(m.text)).unwrap();
        assert_eq!(replaced, c.text, "case {case}: {}", c.describe());
        let parts: Vec<&str> = engine.split(&c.text, &opts).unwrap().collect();
        let matched: usize = engine
            .search(&c.text, &opts)
            .unwrap()
            .iter()
            .map(|m| m.text.len())
            .sum();
        assert_eq!(
            parts.iter().map(|p| p.len()).sum::<usize>() + matched,
            c.text.len(),
            "case {case}: {}",
            c.describe()
        );
    }
}

/// A case-insensitive search is a case-sensitive one over the lower-cased patterns and text (the
/// alphabet's cases have equal byte lengths, so offsets carry over).
#[test]
fn case_insensitive_search_is_search_of_the_folded() {
    let mut rng = Rng(0xC0A5_1517_0000_0004);
    for case in 0..CASES {
        let mut c = Case::random(&mut rng);
        c.insensitive = true;
        let folding = c.engine();
        let folded = Case {
            patterns: {
                let mut patterns: Vec<String> = Vec::new();
                for p in &c.patterns {
                    patterns.push(p.to_lowercase());
                }
                patterns
            },
            text: c.text.to_lowercase(),
            limits: c.limits.clone(),
            threshold: c.threshold,
            insensitive: false,
            diacritics: c.diacritics,
            mapping: c
                .mapping
                .as_ref()
                .map(|(a, b)| (a.to_lowercase(), b.to_lowercase())),
        };
        assert_eq!(folded.text.len(), c.text.len());
        let opts = SearchOptions::new().threshold(c.threshold);
        assert_eq!(
            canonical(&folding.search(&c.text, &opts).unwrap(), true),
            canonical(&folded.engine().search(&folded.text, &opts).unwrap(), true),
            "case {case}: {}",
            c.describe()
        );
    }
}

/// The streaming search returns what a whole-input search with its options does.
#[test]
fn stream_agrees_with_whole_input_search_beyond_ascii() {
    let mut rng = Rng(0xC0A5_1517_0000_0005);
    for case in 0..CASES {
        let c = Case::random(&mut rng);
        let engine = c.engine();
        let opts = SearchOptions::new()
            .threshold(c.threshold)
            .sorted()
            .non_overlapping();
        let whole: Vec<(u64, u64, usize, u32)> = engine
            .search(&c.text, &opts)
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m.start as u64,
                    m.end as u64,
                    m.pattern_index,
                    m.similarity.to_bits(),
                )
            })
            .collect();
        let mut streamed = Vec::new();
        engine
            .search_stream(c.text.as_bytes(), c.threshold, |m| {
                streamed.push((m.start, m.end, m.pattern_index, m.similarity.to_bits()));
            })
            .unwrap();
        assert_eq!(streamed, whole, "case {case}: {}", c.describe());
    }
}

/// Case folding that changes a grapheme's length — `İ` lower-cases to `i` and a combining dot,
/// the Kelvin sign to a one-byte `k` — must not shift what a match reports: its span is still a
/// range of whole graphemes of the haystack as given, and a pattern occurring verbatim is found
/// there, exactly.
#[test]
fn length_changing_case_folds_keep_spans_on_the_haystack() {
    const FOLDING: &[&str] = &[
        "a", "A", "İ", "i", "I", "ı", "\u{212A}", "k", "ẞ", "ß", "Σ", "σ", "ς", "ǅ", "ﬁ", "é", " ",
    ];
    let mut rng = Rng(0xC0A5_1517_0000_0006);
    let mut verbatim = 0usize;
    for case in 0..CASES {
        let pick = |rng: &mut Rng, len: usize| -> String {
            (0..len)
                .map(|_| FOLDING[rng.below(FOLDING.len())])
                .collect()
        };
        let mut patterns: Vec<String> = Vec::new();
        for _ in 0..=rng.below(3) {
            let len = 1 + rng.below(4);
            let pattern = pick(&mut rng, len);
            if !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
        let lead = rng.below(5);
        let mut text = pick(&mut rng, lead);
        let at = text.len();
        let embedded = patterns[rng.below(patterns.len())].clone();
        text += &embedded;
        let tail = rng.below(5);
        text += &pick(&mut rng, tail);
        let edits = rng.below(3) as u8;
        let engine = FuzzyAhoCorasickBuilder::new()
            .case_insensitive(true)
            .fuzzy(FuzzyLimits::new().edits(edits))
            .build(patterns.iter().map(|p| Pattern::from(p.as_str())));
        let describe = || format!("case {case}: patterns={patterns:?} text={text:?} edits={edits}");
        let boundaries: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(at, _)| at)
            .chain([text.len()])
            .collect();
        let found = engine
            .search(&text, &SearchOptions::new().threshold(0.5))
            .unwrap();
        for m in &found {
            assert!(
                m.start <= m.end && boundaries.contains(&m.start) && boundaries.contains(&m.end),
                "{}: {}..{} is not a range of graphemes",
                describe(),
                m.start,
                m.end
            );
            assert_eq!(m.text, &text[m.start..m.end], "{}", describe());
        }
        // Graphemes of the text may differ from the pattern's where the two meet their
        // neighbours (a combining mark joins what precedes it), so only an embedding that is a
        // range of graphemes is one the engine can be asked to find.
        if boundaries.contains(&at) && boundaries.contains(&(at + embedded.len())) {
            verbatim += 1;
            assert!(
                found.iter().any(|m| m.start == at
                    && m.end == at + embedded.len()
                    && m.pattern.pattern == embedded
                    && m.edits == 0),
                "{}: {embedded:?} at {at} not found exactly; found {:?}",
                describe(),
                canonical(&found, true)
            );
        }
    }
    assert!(verbatim > CASES as usize / 2);
}

/// A limit profile is the automaton each pattern of which carries the profile's limits for it
/// (and is exact where the profile gives none): searching under the profile returns what that
/// automaton does, whatever other profiles and engine-wide limits the first one has, and the
/// default profile is untouched by the others.
#[test]
fn a_profile_is_per_pattern_limits() {
    fn by_length(len: usize, generous: bool) -> Option<FuzzyLimits> {
        match (len, generous) {
            (5.., true) => Some(FuzzyLimits::new().edits(3)),
            (5.., false) => Some(FuzzyLimits::new().insertions(1).substitutions(1)),
            (3.., true) => Some(FuzzyLimits::new().insertions(2).deletions(1).swaps(1)),
            (3.., false) => Some(FuzzyLimits::new().edits(1)),
            // Exact only, whatever the engine-wide limits.
            (_, true) => None,
            (_, false) => Some(FuzzyLimits::new().insertions(1)),
        }
    }
    let mut rng = Rng(0xC0A5_1517_0000_0007);
    let mut compared = 0usize;
    for case in 0..CASES {
        let c = Case::random(&mut rng);
        let configure = || {
            let mut builder = FuzzyAhoCorasickBuilder::new().case_insensitive(c.insensitive);
            #[cfg(feature = "diacritics")]
            {
                builder = builder.fold_diacritics(c.diacritics);
            }
            if let Some((a, b)) = &c.mapping {
                builder = builder.mapping_scored(a.as_str(), b.as_str(), 0.7);
            }
            builder
        };
        let mut builder = configure().fuzzy(c.limits.clone());
        let generous = builder.profile(|p| by_length(p.grapheme_len, true));
        let strict = builder.profile(|p| by_length(p.grapheme_len, false));
        let profiled = builder.build(c.patterns.iter().map(|p| Pattern::from(p.as_str())));
        let opts = SearchOptions::new().threshold(c.threshold);
        for (profile, is_generous) in [(generous, true), (strict, false)] {
            let direct = configure().build(c.patterns.iter().map(|p| {
                let pattern = Pattern::from(p.as_str());
                match by_length(p.graphemes(true).count(), is_generous) {
                    Some(limits) => pattern.fuzzy(limits),
                    None => pattern,
                }
            }));
            let got = canonical(
                &profiled.search(&c.text, &opts.profile(profile)).unwrap(),
                true,
            );
            compared += got.len();
            assert_eq!(
                got,
                canonical(&direct.search(&c.text, &opts).unwrap(), true),
                "case {case}: generous={is_generous} {}",
                c.describe()
            );
        }
        assert_eq!(
            canonical(&profiled.search(&c.text, &opts).unwrap(), true),
            canonical(&c.engine().search(&c.text, &opts).unwrap(), true),
            "case {case}: default profile. {}",
            c.describe()
        );
    }
    assert!(compared > 2000, "only {compared} matches compared");
}

/// What folding diacritics does to a grapheme, and what it leaves alone.
#[test]
#[cfg(feature = "diacritics")]
fn diacritics_fold_to_the_base_letter() {
    let fold = |g: &str| {
        crate::grapheme::Folding {
            case: false,
            diacritics: true,
        }
        .fold(g)
        .into_owned()
    };
    for (grapheme, folded) in [
        // Precomposed and decomposed alike, one mark or several.
        ("é", "e"),
        ("e\u{301}", "e"),
        ("ë", "e"),
        ("ę", "e"),
        ("ệ", "e"),
        ("e\u{323}\u{302}", "e"),
        ("É", "E"),
        ("ñ", "n"),
        ("ç", "c"),
        ("Å", "A"),
        // Greek and Cyrillic.
        ("ά", "α"),
        ("ё", "е"),
        ("й", "и"),
        ("ї", "і"),
        // Nothing to fold.
        ("e", "e"),
        ("я", "я"),
        ("日", "日"),
        // Letters that are not a base and a mark.
        ("ø", "ø"),
        ("ł", "ł"),
        ("ß", "ß"),
        ("æ", "æ"),
        ("ﬁ", "ﬁ"),
        // Other scripts, where a mark is part of the syllable: Devanagari, Hangul, Arabic.
        ("कि", "कि"),
        ("한", "한"),
        ("بَ", "بَ"),
        ("🇺🇸", "🇺🇸"),
    ] {
        assert_eq!(fold(grapheme), folded, "{grapheme:?}");
    }
    // Off, nothing changes.
    assert_eq!(crate::grapheme::Folding::default().fold("é"), "é");
}

/// With diacritics folded, every spelling of a letter's accents matches every other exactly: no
/// edit, full similarity, and a span on the haystack as given — however many bytes each spelling
/// takes.
#[test]
#[cfg(feature = "diacritics")]
fn accent_variants_match_exactly() {
    const VARIANTS: &[&[&str]] = &[
        &[
            "e", "é", "e\u{301}", "ë", "e\u{308}", "ê", "ę", "E", "É", "E\u{301}",
        ],
        &["a", "ä", "a\u{308}", "á", "å", "A", "Ä"],
        &["n", "ñ", "n\u{303}", "N", "Ñ"],
        &["о", "о\u{301}", "О"],
        &["е", "ё", "е\u{308}", "Ё"],
        &["x", "X"],
    ];
    let mut rng = Rng(0xC0A5_1517_0000_0008);
    for case in 0..CASES {
        // A word as a sequence of letters, spelled twice with independently chosen variants.
        let letters: Vec<usize> = (0..=rng.below(5))
            .map(|_| rng.below(VARIANTS.len()))
            .collect();
        let spell = |rng: &mut Rng| -> String {
            letters
                .iter()
                .map(|&l| VARIANTS[l][rng.below(VARIANTS[l].len())])
                .collect()
        };
        let pattern = spell(&mut rng);
        let occurrence = spell(&mut rng);
        let lead = ["", "日 ", "x\u{301}я ", "é"][rng.below(4)];
        let text = format!("{lead}{occurrence}日");
        // No edits at all: only folding can make the two spellings meet.
        let engine = FuzzyAhoCorasickBuilder::new()
            .case_insensitive(true)
            .fold_diacritics(true)
            .build([pattern.as_str()]);
        let found = engine.search(&text, &SearchOptions::new()).unwrap();
        assert!(
            found.iter().any(|m| m.start == lead.len()
                && m.text == occurrence
                && m.edits == 0
                && m.similarity.to_bits() == 1.0f32.to_bits()),
            "case {case}: {pattern:?} in {text:?}: {:?}",
            canonical(&found, true)
        );
        // And without folding they do not, unless they happen to be spelled alike.
        let strict = FuzzyAhoCorasickBuilder::new().build([pattern.as_str()]);
        let found = strict.search(&text, &SearchOptions::new()).unwrap();
        assert_eq!(
            found
                .iter()
                .any(|m| m.start == lead.len() && m.text == occurrence),
            pattern == occurrence,
            "case {case}: {pattern:?} in {text:?}"
        );
    }
}

/// Folding diacritics in the engine is searching the folded text for the folded patterns: the
/// same matches over the same graphemes (byte offsets differ, the folded text being shorter).
#[test]
#[cfg(feature = "diacritics")]
fn folding_diacritics_is_search_of_the_folded() {
    let mut rng = Rng(0xC0A5_1517_0000_0009);
    let mut compared = 0usize;
    for case in 0..CASES {
        let mut c = Case::random(&mut rng);
        c.diacritics = true;
        let folding = crate::grapheme::Folding {
            case: false,
            diacritics: true,
        };
        let fold = |s: &str| -> String { s.graphemes(true).map(|g| folding.fold(g)).collect() };
        let folded = Case {
            patterns: c.patterns.iter().map(|p| fold(p)).collect(),
            text: fold(&c.text),
            limits: c.limits.clone(),
            threshold: c.threshold,
            insensitive: c.insensitive,
            diacritics: false,
            mapping: c.mapping.as_ref().map(|(a, b)| (fold(a), fold(b))),
        };
        // Two patterns may fold to one; the engine keeps both, so the folded case must too.
        let in_graphemes = |case: &Case| {
            let engine = case.engine();
            let offsets: Vec<usize> = case
                .text
                .grapheme_indices(true)
                .map(|(at, _)| at)
                .chain([case.text.len()])
                .collect();
            let at = |byte: usize| {
                offsets
                    .iter()
                    .position(|&o| o == byte)
                    .expect("on a grapheme")
            };
            let found = engine
                .search(&case.text, &SearchOptions::new().threshold(case.threshold))
                .unwrap();
            let mut out: Vec<_> = found
                .iter()
                .map(|m| {
                    (
                        at(m.start),
                        at(m.end),
                        m.pattern_index,
                        m.similarity.to_bits(),
                        m.edits,
                    )
                })
                .collect();
            out.sort_unstable();
            out
        };
        let got = in_graphemes(&c);
        compared += got.len();
        assert_eq!(got, in_graphemes(&folded), "case {case}: {}", c.describe());
    }
    assert!(compared > 2000, "only {compared} matches compared");
}
