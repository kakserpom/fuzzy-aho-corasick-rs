//! One search of a haystack shared by many automata: [`SharedSearch`].

use crate::structs::FxHashMap;
use crate::{
    FuzzyAhoCorasick, FuzzyAhoCorasickBuilder, FuzzyLimits, FuzzyMatch, FuzzyMatches,
    FuzzyPenalties, NumEdits, Order, Overlap, Pattern, ProfileId, SearchError, SearchOptions,
    Similarity,
};

/// What tells one pattern's matches from another's: its text, its weight and the edit limits it
/// has under the profile searched. Two patterns equal in these match the same spans with the same
/// similarities, whichever automaton holds them.
///
/// Borrowed from the automaton that holds the pattern, so that telling patterns apart copies
/// none of them.
///
/// The limits are packed into a word ([`packed_limits`]): a key is hashed for every pattern of
/// every automaton, and five options in an option are a dozen words to a hasher.
type Key<'a> = (&'a str, u32, u64);

/// A pattern's limits as one word: nine bits a limit, the ninth for one that is not set, and all
/// ones for a pattern with no limits at all.
fn packed_limits(limits: Option<&FuzzyLimits>) -> u64 {
    let Some(l) = limits else {
        return u64::MAX;
    };
    [l.insertions, l.deletions, l.substitutions, l.swaps, l.edits]
        .into_iter()
        .fold(0, |packed, limit| {
            packed << 9 | limit.map_or(1 << 8, u64::from)
        })
}

/// The matches of the patterns of one text that have one weight and limits.
struct Variant {
    weight: u32,
    limits: u64,
    found: Vec<Found>,
}

/// The matches of every pattern searched, by its [`Key`]: by text, then by the rest, so that a
/// key looks them up without being made owned.
#[derive(Default)]
struct FoundByKey(FxHashMap<String, Vec<Variant>>);

impl FoundByKey {
    fn insert(&mut self, (text, weight, limits): Key<'_>, found: Vec<Found>) {
        let variant = Variant {
            weight,
            limits,
            found,
        };
        if let Some(variants) = self.0.get_mut(text) {
            variants.push(variant);
        } else {
            self.0.insert(text.to_owned(), vec![variant]);
        }
    }

    fn get(&self, (text, weight, limits): Key<'_>) -> Option<&[Found]> {
        self.0
            .get(text)?
            .iter()
            .find(|variant| variant.weight == weight && variant.limits == limits)
            .map(|variant| variant.found.as_slice())
    }
}

/// A [`FuzzyMatch`] less its pattern and its text.
#[derive(Clone, Copy)]
struct Found {
    start: usize,
    end: usize,
    similarity: f32,
    insertions: NumEdits,
    deletions: NumEdits,
    substitutions: NumEdits,
    swaps: NumEdits,
    edits: NumEdits,
}

/// The settings of an automaton that every match depends on, beside its patterns.
#[derive(Clone)]
struct Settings {
    similarity: &'static Similarity,
    penalties: FuzzyPenalties,
    case_insensitive: bool,
    fold_diacritics: bool,
    min_symbol_similarity: f32,
}

impl Settings {
    fn of(engine: &FuzzyAhoCorasick) -> Self {
        Self {
            similarity: engine.similarity,
            penalties: engine.penalties.clone(),
            case_insensitive: engine.case_insensitive,
            fold_diacritics: engine.fold_diacritics,
            min_symbol_similarity: engine.min_symbol_similarity,
        }
    }

    fn same_as(&self, other: &Self) -> bool {
        std::ptr::eq(self.similarity, other.similarity)
            && self.penalties.insertion.to_bits() == other.penalties.insertion.to_bits()
            && self.penalties.deletion.to_bits() == other.penalties.deletion.to_bits()
            && self.penalties.substitution.to_bits() == other.penalties.substitution.to_bits()
            && self.penalties.swap.to_bits() == other.penalties.swap.to_bits()
            && self.case_insensitive == other.case_insensitive
            && self.fold_diacritics == other.fold_diacritics
            && self.min_symbol_similarity.to_bits() == other.min_symbol_similarity.to_bits()
    }
}

/// Why an automaton cannot take part in a [`SharedSearch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unshareable {
    /// It has a beam ([`beam_width`](crate::FuzzyAhoCorasickBuilder::beam_width) or
    /// [`auto_beam`](crate::FuzzyAhoCorasickBuilder::auto_beam)): a beam keeps the best states of
    /// the whole frontier, so what a pattern matches depends on the other patterns.
    Beam,
    /// It has multi-character [mappings](crate::FuzzyAhoCorasickBuilder::mapping), which the
    /// automaton does not keep in a form another can be built from.
    Mappings,
    /// Its similarity data, penalties, folding or symbol-similarity floor are not those of the
    /// automata before it.
    SettingsDiffer,
}

impl core::fmt::Display for Unshareable {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Unshareable::Beam => "it has a beam",
            Unshareable::Mappings => "it has multi-character mappings",
            Unshareable::SettingsDiffer => "its settings differ from the other automata's",
        })
    }
}

/// The letters of a haystack: what tells, before any search, that a pattern cannot match in it.
/// ASCII haystacks only; any other rules nothing out.
struct HaystackLetters {
    /// The haystack's bytes, folded as the search folds them; `None` when it is not ASCII.
    bytes: Option<Vec<u8>>,
    /// Per letter, the least a pattern's letter costs when the text it is matched in has none
    /// left to match it exactly: deleted, or substituted for the haystack's letter most like it.
    missing: [f32; 128],
}

impl HaystackLetters {
    fn new(haystack: &str, settings: &Settings) -> Self {
        let mut missing = [0.0f32; 128];
        if !haystack.is_ascii() {
            return Self {
                bytes: None,
                missing,
            };
        }
        let fold = |byte: u8| {
            if settings.case_insensitive {
                byte.to_ascii_lowercase()
            } else {
                byte
            }
        };
        let bytes: Vec<u8> = haystack.bytes().map(fold).collect();
        let mut present = [false; 128];
        for &byte in &bytes {
            present[usize::from(byte)] = true;
        }
        let present: Vec<u8> = (0..128u8)
            .filter(|&byte| present[usize::from(byte)])
            .collect();
        for (letter, cost) in (0..128u8).zip(missing.iter_mut()) {
            let mut least = settings.penalties.deletion;
            for &other in &present {
                if other == letter {
                    continue;
                }
                let sim = settings.similarity.get(letter as char, other as char);
                if sim >= settings.min_symbol_similarity {
                    least = least.min(settings.penalties.substitution * (1.0 - sim));
                }
            }
            *cost = least.max(0.0);
        }
        Self {
            bytes: Some(bytes),
            missing,
        }
    }

    /// Whether `pattern` certainly has no match above `threshold`.
    ///
    /// Each grapheme of a pattern is matched to a haystack grapheme of its own, substituted for
    /// one, or deleted (a swap matches two to two), and a match spans no more of the haystack
    /// than the pattern's length and the insertions it may make. So wherever the match lies,
    /// it lies in a stretch of that length, and the letters the pattern has more of than the
    /// stretch each cost an edit, and at least the cheapest one. A pattern that every stretch
    /// costs too much is ruled out.
    fn rules_out(&self, pattern: &Pattern, threshold: f32, settings: &Settings) -> bool {
        let Some(haystack) = self.bytes.as_deref() else {
            return false;
        };
        let text = pattern.pattern.as_bytes();
        if !pattern.pattern.is_ascii() || text.len() != pattern.grapheme_len || text.is_empty() {
            return false;
        }
        #[allow(clippy::cast_precision_loss)]
        let total = text.len() as f32;
        // What a match may cost: `(total - penalties) / total * weight >= threshold`, with a
        // margin for the order the search adds its penalties in.
        if pattern.weight <= 0.0 {
            return false;
        }
        let budget = (total - (threshold - 1e-4) * total / pattern.weight) * 1.001;
        let bounds = pattern.limits.as_ref().map(FuzzyLimits::effective_bounds);
        // The edits a match may make of each kind the count is of.
        let (max_edits, max_missing, max_insertions) =
            bounds.map_or((u32::MAX, u32::MAX, u32::MAX), |b| {
                (
                    u32::from(b.edits),
                    u32::from(b.deletions) + u32::from(b.substitutions),
                    u32::from(b.insertions).min(u32::from(b.edits)),
                )
            });
        let affordable = if settings.penalties.insertion > 0.0 && budget >= 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                (budget / settings.penalties.insertion) as u32
            }
        } else {
            u32::MAX
        };
        let window = text
            .len()
            .saturating_add(max_insertions.min(affordable) as usize)
            .min(haystack.len());
        let fold = |byte: u8| {
            if settings.case_insensitive {
                byte.to_ascii_lowercase()
            } else {
                byte
            }
        };
        // Per letter: how many more of it the pattern has than the stretch.
        let mut short = [0i16; 128];
        let mut edits = 0u32;
        let mut penalties = 0.0f32;
        for &byte in text {
            let byte = usize::from(fold(byte));
            short[byte] += 1;
            edits += 1;
            penalties += self.missing[byte];
        }
        let fits = |edits: u32, penalties: f32| {
            edits <= max_edits && edits <= max_missing && penalties <= budget
        };
        for (at, &byte) in haystack.iter().enumerate() {
            let entering = usize::from(byte);
            if short[entering] > 0 {
                edits -= 1;
                penalties -= self.missing[entering];
            }
            short[entering] -= 1;
            if at >= window {
                let leaving = usize::from(haystack[at - window]);
                short[leaving] += 1;
                if short[leaving] > 0 {
                    edits += 1;
                    penalties += self.missing[leaving];
                }
            }
            // (The sum is kept by adding and taking away: a little slack for what that loses.)
            if at + 1 >= window && fits(edits, penalties - 1e-3) {
                return false;
            }
        }
        haystack.len() >= window && window > 0 || !fits(edits, penalties - 1e-3)
    }
}

/// One haystack searched once for the patterns of many automata.
///
/// What a pattern matches in a haystack — every span above the threshold, with its best
/// similarity — does not depend on the other patterns of its automaton. So when one haystack has
/// to be searched by many automata that hold some of the same patterns (one small automaton per
/// record, say), an automaton over their distinct patterns is searched once, and each automaton
/// takes the matches of its own patterns from it: [`matches_for`](Self::matches_for) returns
/// the matches that automaton's own [`search`](FuzzyAhoCorasick::search) with the same options
/// does — in the same order when the options rank them, and by position when they are left
/// [unsorted](Order::Unsorted) (an unsorted search of one automaton promises no order).
///
/// The automata must share their settings — similarity data, penalties, case and diacritics
/// folding, the symbol-similarity floor — and have neither a beam nor multi-character mappings
/// (see [`Unshareable`]). Their patterns may differ in everything: two patterns are searched as
/// one when their text, weight and edit limits under the profile agree.
///
/// ```rust
/// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions, SharedSearch};
///
/// let build = |patterns: &[&str]| {
///     FuzzyAhoCorasickBuilder::new()
///         .fuzzy(FuzzyLimits::new().edits(1))
///         .case_insensitive(true)
///         .build(patterns.iter().copied())
/// };
/// let records = [build(&["ivanov", "ivan"]), build(&["petrov", "ivan"])];
///
/// let haystack = "Ivan Ivanof and Piotr Petrov";
/// let opts = SearchOptions::new().threshold(0.7).sorted();
/// let shared = SharedSearch::new(&records, haystack, &opts).unwrap();
/// for record in &records {
///     let own = record.search(haystack, &opts).unwrap();
///     let taken = shared.matches_for(record).unwrap();
///     assert_eq!(own.iter().collect::<Vec<_>>(), taken.iter().collect::<Vec<_>>());
/// }
/// ```
pub struct SharedSearch<'h> {
    haystack: &'h str,
    order: Order,
    overlap: Overlap,
    profile: ProfileId,
    settings: Option<Settings>,
    /// The matches of every pattern searched; an entry with none for a pattern that matched
    /// nothing, so that a pattern never searched can be told from it.
    found: FoundByKey,
}

impl<'h> SharedSearch<'h> {
    /// Search `haystack` once for the patterns of the `automata`, under `opts`: its threshold
    /// and profile for the search, its order and overlap resolution for what each automaton
    /// takes from it.
    ///
    /// The profile is taken by its position in each automaton: the automata are meant to come
    /// from builders that added the same profiles in the same order.
    ///
    /// # Errors
    /// [`SearchError::Unshareable`] when an automaton cannot take part,
    /// [`SearchError::UnknownProfile`] when one lacks the profile, and
    /// [`SearchError::HaystackTooLarge`] as [`search`](FuzzyAhoCorasick::search) does.
    #[allow(clippy::trivially_copy_pass_by_ref)] // uniform with the `&SearchOptions` public API
    pub fn new<'e>(
        automata: impl IntoIterator<Item = &'e FuzzyAhoCorasick>,
        haystack: &'h str,
        opts: &SearchOptions,
    ) -> Result<Self, SearchError> {
        let mut settings: Option<Settings> = None;
        let mut keys: FxHashMap<Key<'e>, usize> = FxHashMap::default();
        let mut patterns: Vec<Pattern> = Vec::new();
        let mut first: Option<&FuzzyAhoCorasick> = None;
        for engine in automata {
            if engine.beam_width.is_some() || engine.auto_beam.is_some() {
                return Err(SearchError::Unshareable(Unshareable::Beam));
            }
            if !engine.mappings.is_empty() {
                return Err(SearchError::Unshareable(Unshareable::Mappings));
            }
            let own = Settings::of(engine);
            match &settings {
                Some(settings) if !settings.same_as(&own) => {
                    return Err(SearchError::Unshareable(Unshareable::SettingsDiffer));
                }
                Some(_) => {}
                None => settings = Some(own),
            }
            first.get_or_insert(engine);
            for index in 0..engine.patterns.len() {
                let (key, limits) = pattern_key(engine, index, opts.profile)?;
                keys.entry(key).or_insert_with(|| {
                    let pattern = &engine.patterns[index];
                    patterns.push(Pattern {
                        grapheme_len: pattern.grapheme_len,
                        pattern: pattern.pattern.clone(),
                        custom_unique_id: None,
                        weight: pattern.weight,
                        limits,
                    });
                    patterns.len() - 1
                });
            }
        }
        let mut found = FoundByKey::default();
        // A pattern whose letters every stretch of the haystack lacks too many of matches
        // nowhere in it: it is left out of the search, and has no matches. A haystack is
        // usually like few of the patterns, so this is much of them.
        if let Some(settings) = settings.as_ref() {
            let letters = HaystackLetters::new(haystack, settings);
            let mut kept: Vec<Pattern> = Vec::with_capacity(patterns.len());
            let mut new_index: Vec<Option<usize>> = Vec::with_capacity(patterns.len());
            for pattern in patterns {
                if letters.rules_out(&pattern, opts.threshold, settings) {
                    new_index.push(None);
                } else {
                    new_index.push(Some(kept.len()));
                    kept.push(pattern);
                }
            }
            patterns = kept;
            keys.retain(|key, index| {
                if let Some(new) = new_index[*index] {
                    *index = new;
                    true
                } else {
                    found.insert(*key, Vec::new());
                    false
                }
            });
        }
        if let Some(first) = first {
            // Every pattern carries the limits it has under the profile as its own, so the one
            // automaton over them is searched under its default profile.
            let mut by_index: Vec<Vec<Found>> = vec![Vec::new(); patterns.len()];
            let union = FuzzyAhoCorasickBuilder::with_settings_of(first).build(patterns);
            for m in union
                .search_raw(haystack, opts.threshold, ProfileId::DEFAULT)?
                .iter()
            {
                by_index[m.pattern_index].push(Found {
                    start: m.start,
                    end: m.end,
                    similarity: m.similarity,
                    insertions: m.insertions,
                    deletions: m.deletions,
                    substitutions: m.substitutions,
                    swaps: m.swaps,
                    edits: m.edits,
                });
            }
            found.0.reserve(keys.len());
            for (key, index) in keys {
                // By position, once for every automaton that takes them (see `matches_for`).
                let mut matches = std::mem::take(&mut by_index[index]);
                matches.sort_unstable_by_key(|m| (m.start, m.end));
                found.insert(key, matches);
            }
        }
        Ok(Self {
            haystack,
            order: opts.order,
            overlap: opts.overlap,
            profile: opts.profile,
            settings,
            found,
        })
    }

    /// What `automaton`'s own search of the haystack would return, taken from the shared one —
    /// ranked and with overlaps resolved as the options of [`new`](Self::new) ask.
    ///
    /// `None` when the automaton was not among those searched for: a pattern of it was not, or
    /// its settings are not theirs.
    #[must_use]
    pub fn matches_for<'a>(&self, automaton: &'a FuzzyAhoCorasick) -> Option<FuzzyMatches<'a>>
    where
        'h: 'a,
    {
        if !self.settings.as_ref()?.same_as(&Settings::of(automaton)) {
            return None;
        }
        let haystack: &'a str = self.haystack;
        let mut matches = Vec::new();
        // The patterns that matched at all: each a run of `matches`, in order of position.
        let mut runs = 0usize;
        for (pattern_index, pattern) in automaton.patterns.iter().enumerate() {
            let (key, _) = pattern_key(automaton, pattern_index, self.profile).ok()?;
            let found = self.found.get(key)?;
            runs += usize::from(!found.is_empty());
            matches.extend(found.iter().map(|m| FuzzyMatch {
                insertions: m.insertions,
                deletions: m.deletions,
                substitutions: m.substitutions,
                swaps: m.swaps,
                edits: m.edits,
                pattern_index,
                pattern,
                start: m.start,
                end: m.end,
                similarity: m.similarity,
                text: &haystack[m.start..m.end],
            }));
        }
        // Gathered pattern by pattern; left unranked they come by position, so that the result
        // does not depend on the order of the automaton's patterns. Each pattern's are by
        // position already, so they are merged rather than sorted: this is done for every
        // automaton, and sorting them anew each time was most of it. (A ranking orders them
        // whatever order they come in: its comparison leaves no two matches equal.)
        if runs > 1 && self.order == Order::Unsorted {
            matches.sort_by_key(|m| (m.start, m.end, m.pattern_index));
        }
        let mut matches = FuzzyMatches::from_matches(haystack, matches);
        matches.apply(self.order, self.overlap);
        Some(matches)
    }
}

/// A pattern's [`Key`] under `profile`, and the limits it has there.
fn pattern_key(
    engine: &FuzzyAhoCorasick,
    index: usize,
    profile: ProfileId,
) -> Result<(Key<'_>, Option<FuzzyLimits>), SearchError> {
    let limits_of = engine.limit_profile(profile)?;
    let limits = limits_of.pattern_limits[index]
        .clone()
        .or_else(|| limits_of.limits.clone());
    let pattern = &engine.patterns[index];
    let key = (
        pattern.pattern.as_str(),
        pattern.weight.to_bits(),
        packed_limits(limits.as_ref()),
    );
    Ok((key, limits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FuzzyAhoCorasickBuilder as Builder;

    fn fuzzy() -> Builder {
        Builder::new()
            .fuzzy(FuzzyLimits::new().edits(1))
            .case_insensitive(true)
    }

    #[test]
    fn an_automaton_that_cannot_share_is_refused() {
        let plain = fuzzy().build(["ivan"]);
        let opts = SearchOptions::new().threshold(0.7);
        let refused =
            |other: &FuzzyAhoCorasick| match SharedSearch::new([&plain, other], "ivan", &opts) {
                Err(SearchError::Unshareable(why)) => Some(why),
                _ => None,
            };
        assert_eq!(
            refused(&fuzzy().beam_width(8).build(["ivan"])),
            Some(Unshareable::Beam)
        );
        assert_eq!(
            refused(&fuzzy().auto_beam(1000, 8).build(["ivan"])),
            Some(Unshareable::Beam)
        );
        assert_eq!(
            refused(&fuzzy().mapping("ae", "x").build(["maeve"])),
            Some(Unshareable::Mappings)
        );
        assert_eq!(
            refused(&fuzzy().case_insensitive(false).build(["ivan"])),
            Some(Unshareable::SettingsDiffer)
        );
        assert_eq!(
            refused(&fuzzy().min_symbol_similarity(0.5).build(["ivan"])),
            Some(Unshareable::SettingsDiffer)
        );
        assert_eq!(refused(&fuzzy().build(["petr"])), None);
        let lacking = SharedSearch::new([&plain], "ivan", &opts.profile(ProfileId(3)));
        assert!(matches!(lacking, Err(SearchError::UnknownProfile { .. })));
    }

    #[test]
    fn an_automaton_not_searched_for_gets_nothing() {
        let (ivan, petr) = (fuzzy().build(["ivan"]), fuzzy().build(["petr", "ivan"]));
        let opts = SearchOptions::new().threshold(0.7);
        let shared = SharedSearch::new([&ivan], "ivan petr", &opts).unwrap();
        assert!(!shared.matches_for(&ivan).unwrap().is_empty());
        // A pattern of it was not searched for, though another was.
        assert!(shared.matches_for(&petr).is_none());
        // Nor one of other settings, nor any when nothing was searched.
        assert!(
            shared
                .matches_for(&Builder::new().build(["ivan"]))
                .is_none()
        );
        let none =
            SharedSearch::new(std::iter::empty::<&FuzzyAhoCorasick>(), "ivan", &opts).unwrap();
        assert!(none.matches_for(&ivan).is_none());
    }

    /// One text under two limits, or with two weights, is two patterns.
    #[test]
    fn a_pattern_is_its_text_its_limits_and_its_weight() {
        let opts = SearchOptions::new().threshold(0.5).sorted();
        let strict = Builder::new().build(["ivanov"]);
        let loose = Builder::new()
            .fuzzy(FuzzyLimits::new().edits(2))
            .build(["ivanov"]);
        let heavy = Builder::new().build([Pattern::from("ivanov").weight(1.5)]);
        let haystack = "ivanof ivanov";
        let shared = SharedSearch::new([&strict, &loose, &heavy], haystack, &opts).unwrap();
        for engine in [&strict, &loose, &heavy] {
            let own = engine.search(haystack, &opts).unwrap();
            let taken = shared.matches_for(engine).unwrap();
            assert_eq!(
                own.iter().collect::<Vec<_>>(),
                taken.iter().collect::<Vec<_>>()
            );
        }
        assert_eq!(shared.matches_for(&strict).unwrap().len(), 1);
        assert!(shared.matches_for(&loose).unwrap().len() > 1);
    }

    /// A pattern the letters of the haystack rule out has no match in it by its own search —
    /// under every kind of limits, with similar letters, at thresholds low and high.
    #[test]
    fn a_pattern_ruled_out_by_its_letters_matches_nowhere() {
        // A small deterministic generator: the test must not depend on a crate for it.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % below as u64).unwrap()
        };
        let alphabet = b"abcdeinorst ";
        let word = |next: &mut dyn FnMut(usize) -> usize, len: usize| -> String {
            (0..len)
                .map(|_| alphabet[next(alphabet.len() - 1)] as char)
                .collect()
        };
        let limits = [
            FuzzyLimits::new().edits(1),
            FuzzyLimits::new().edits(3),
            FuzzyLimits::new().insertions(3).deletions(1),
            FuzzyLimits::new()
                .insertions(2)
                .substitutions(1)
                .swaps(1)
                .deletions(1),
            FuzzyLimits::new().substitutions(2),
        ];
        let (mut ruled_out, mut kept, mut matched) = (0, 0, 0);
        for round in 0..4000 {
            let limit = limits[round % limits.len()].clone();
            let threshold = [0.4, 0.6, 0.8][round % 3];
            let len = 2 + next(7);
            let pattern = word(&mut next, len);
            let haystack: String = (0..=next(3))
                .map(|_| {
                    let len = 1 + next(8);
                    word(&mut next, len)
                })
                .collect::<Vec<_>>()
                .join(" ");
            let builder = || {
                let builder = Builder::new().case_insensitive(round % 2 == 0);
                if round % 5 == 0 {
                    builder.min_symbol_similarity(0.5)
                } else {
                    builder
                }
            };
            let engine = builder().build([Pattern::from(pattern.as_str()).fuzzy(limit)]);
            let settings = Settings::of(&engine);
            let letters = HaystackLetters::new(&haystack, &settings);
            let opts = SearchOptions::new().threshold(threshold);
            let own = engine.search(&haystack, &opts).unwrap();
            // The pattern as the shared search holds it: with its limits under the profile.
            let (_, limits_under_profile) = pattern_key(&engine, 0, opts.profile).unwrap();
            let held = Pattern {
                limits: limits_under_profile,
                ..engine.patterns[0].clone()
            };
            if letters.rules_out(&held, threshold, &settings) {
                ruled_out += 1;
                assert_eq!(
                    own.iter().count(),
                    0,
                    "{pattern:?} in {haystack:?} at {threshold}: {:?}",
                    own.iter().collect::<Vec<_>>()
                );
            } else {
                kept += 1;
                matched += usize::from(own.iter().count() > 0);
            }
            // And the shared search gives what the pattern's own search does.
            let shared = SharedSearch::new([&engine], &haystack, &opts).unwrap();
            assert_eq!(
                shared.matches_for(&engine).unwrap().iter().count(),
                own.iter().count(),
                "{pattern:?} in {haystack:?}"
            );
        }
        // The test is of something: patterns of each kind.
        assert!(
            ruled_out > 500 && kept > 500 && matched > 200,
            "{ruled_out} {kept} {matched}"
        );
    }
}
