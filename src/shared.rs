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
type Key = (String, u32, Option<[Option<NumEdits>; 5]>);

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
    found: FxHashMap<Key, Vec<Found>>,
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
        let mut keys: FxHashMap<Key, usize> = FxHashMap::default();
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
        let mut found: FxHashMap<Key, Vec<Found>> = FxHashMap::default();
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
            found.reserve(keys.len());
            for (key, index) in keys {
                found.insert(key, std::mem::take(&mut by_index[index]));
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
        for (pattern_index, pattern) in automaton.patterns.iter().enumerate() {
            let (key, _) = pattern_key(automaton, pattern_index, self.profile).ok()?;
            matches.extend(self.found.get(&key)?.iter().map(|m| FuzzyMatch {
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
        // does not depend on the order of the automaton's patterns.
        matches.sort_unstable_by_key(|m| (m.start, m.end, m.pattern_index));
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
) -> Result<(Key, Option<FuzzyLimits>), SearchError> {
    let limits_of = engine.limit_profile(profile)?;
    let limits = limits_of.pattern_limits[index]
        .clone()
        .or_else(|| limits_of.limits.clone());
    let pattern = &engine.patterns[index];
    let key = (
        pattern.pattern.clone(),
        pattern.weight.to_bits(),
        limits
            .as_ref()
            .map(|l| [l.insertions, l.deletions, l.substitutions, l.swaps, l.edits]),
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
}
