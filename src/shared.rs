//! One search of a haystack shared by many automata: [`SharedSearch`].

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

/// A pattern searched: its [`Key`], and what it matched.
struct Entry {
    hash: u64,
    /// Its text, a stretch of [`Searched::texts`].
    text: std::ops::Range<usize>,
    weight: u32,
    limits: u64,
    /// Its matches, a stretch of [`Searched::all`].
    found: std::ops::Range<usize>,
}

/// The patterns searched, each once, by their [`Key`]s, and the matches of each.
///
/// A table of its own, not a map of the standard library: a key is looked up for every pattern
/// of every automaton, twice -- when the patterns are gathered and when an automaton takes its
/// matches -- and a map that outlives the automata has to own its keys, a `String` each. Here
/// the texts are end to end in one, a key is hashed a word of its text at a time, and the
/// table gathering fills is the one the matches are taken from.
#[derive(Default)]
struct Searched {
    /// Per slot, one more than the place of an entry in `entries`, or `0` for none. An entry
    /// is at the slot the top bits of its hash name, or the first free one after it.
    slots: Vec<u32>,
    entries: Vec<Entry>,
    /// The patterns' texts, end to end.
    texts: Vec<u8>,
    /// The matches side by side, a pattern's together and in order of position.
    all: Vec<Found>,
}

impl Searched {
    fn hash((text, weight, limits): Key<'_>) -> u64 {
        const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
        let mix = |hash: u64, word: u64| (hash.rotate_left(5) ^ word).wrapping_mul(MIX);
        let bytes = text.as_bytes();
        let len = bytes.len();
        // Eight bytes of `bytes` from `at`, and four, as numbers.
        let eight = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let four = |at: usize| u64::from(u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()));
        // The length is in the hash, so a text is told by its words however they overlap: a
        // word at a time, the last one from the text's end.
        let mut hash = (limits ^ u64::from(weight) << 32 ^ len as u64).wrapping_mul(MIX);
        if len >= 8 {
            let mut at = 0;
            while at + 8 < len {
                hash = mix(hash, eight(at));
                at += 8;
            }
            hash = mix(hash, eight(len - 8));
        } else if len >= 4 {
            hash = mix(hash, four(0) << 32 | four(len - 4));
        } else if len > 0 {
            let (first, middle, last) = (bytes[0], bytes[len / 2], bytes[len - 1]);
            hash = mix(
                hash,
                u64::from(first) << 16 | u64::from(middle) << 8 | u64::from(last),
            );
        }
        hash
    }

    /// Where `key` is among the entries, or else the slot it would be put at. The table has a
    /// free slot always, and at least one slot.
    fn place(&self, key: Key<'_>, hash: u64) -> Result<usize, usize> {
        let (text, weight, limits) = key;
        let mask = self.slots.len() - 1;
        // The top bits: the multiplication mixes upwards.
        let mut slot = (hash >> (u64::BITS - self.slots.len().trailing_zeros())) as usize & mask;
        loop {
            let Some(at) = (self.slots[slot] as usize).checked_sub(1) else {
                return Err(slot);
            };
            let entry = &self.entries[at];
            if entry.hash == hash
                && entry.weight == weight
                && entry.limits == limits
                && self.texts[entry.text.clone()] == *text.as_bytes()
            {
                return Ok(at);
            }
            slot = (slot + 1) & mask;
        }
    }

    /// The place of `key`, of the given hash, among the entries, and whether it was put there
    /// just now.
    fn entry(&mut self, key: Key<'_>, hash: u64) -> (usize, bool) {
        // Half full at most.
        if self.entries.len() * 2 >= self.slots.len() {
            self.grow();
        }
        match self.place(key, hash) {
            Ok(at) => (at, false),
            Err(slot) => {
                let from = self.texts.len();
                self.texts.extend_from_slice(key.0.as_bytes());
                self.entries.push(Entry {
                    hash,
                    text: from..self.texts.len(),
                    weight: key.1,
                    limits: key.2,
                    found: 0..0,
                });
                // (An automaton's patterns are numbered in `u32`: so are those of many.)
                self.slots[slot] = self.entries.len() as u32;
                (self.entries.len() - 1, true)
            }
        }
    }

    /// How many slots keep a table of `entries` half full at most.
    fn slots_for(entries: usize) -> usize {
        (entries * 2 + 1).next_power_of_two().max(64)
    }

    fn grow(&mut self) {
        let slots = (self.slots.len() * 2).max(64);
        self.slots = vec![0; slots];
        let mask = slots - 1;
        for (at, entry) in self.entries.iter().enumerate() {
            let mut slot = (entry.hash >> (u64::BITS - slots.trailing_zeros())) as usize & mask;
            while self.slots[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            self.slots[slot] = at as u32 + 1;
        }
    }

    /// What the pattern of `key`, of the given hash, matched; `None` if it was not searched.
    fn get(&self, key: Key<'_>, hash: u64) -> Option<&[Found]> {
        if self.slots.is_empty() {
            return None;
        }
        let at = self.place(key, hash).ok()?;
        Some(&self.all[self.entries[at].found.clone()])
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

impl Found {
    fn of(m: &FuzzyMatch<'_>) -> Self {
        Self {
            start: m.start,
            end: m.end,
            similarity: m.similarity,
            insertions: m.insertions,
            deletions: m.deletions,
            substitutions: m.substitutions,
            swaps: m.swaps,
            edits: m.edits,
        }
    }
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
    fn rules_out(
        &self,
        pattern: &Pattern,
        limits: Option<&FuzzyLimits>,
        threshold: f32,
        settings: &Settings,
    ) -> bool {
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
        let bounds = limits.map(FuzzyLimits::effective_bounds);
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
    searched: Searched,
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
        let mut searched = Searched::default();
        // Each pattern as it was first met, in the order of the entries, with its limits under
        // the profile.
        let mut met: Vec<(&'e Pattern, Option<FuzzyLimits>)> = Vec::new();
        let mut first: Option<&FuzzyAhoCorasick> = None;
        // The table is made for as many patterns as the automata have between them, which is
        // the most it can come to hold: growing as it filled, it was made and filled anew some
        // five times a search.
        let automata: Vec<&'e FuzzyAhoCorasick> = automata.into_iter().collect();
        let most: usize = automata.iter().map(|engine| engine.patterns.len()).sum();
        searched.slots = vec![0; Searched::slots_for(most)];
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
            let limits_of = engine.limit_profile(opts.profile)?;
            let keys = shared_keys(engine, limits_of);
            for (index, (pattern, &(hash, limits))) in engine.patterns.iter().zip(keys).enumerate()
            {
                if searched.entry(key_of(pattern, limits), hash).1 {
                    met.push((pattern, limits_under(limits_of, index).cloned()));
                }
            }
        }
        if let (Some(first), Some(settings)) = (first, settings.as_ref()) {
            // A pattern whose letters every stretch of the haystack lacks too many of matches
            // nowhere in it: it is left out of the search, and has no matches. A haystack is
            // usually like few of the patterns, so this is much of them.
            let letters = HaystackLetters::new(haystack, settings);
            // Per entry, the place of its pattern among those searched for.
            let mut place: Vec<Option<usize>> = Vec::with_capacity(met.len());
            let mut patterns: Vec<Pattern> = Vec::with_capacity(met.len());
            for (pattern, limits) in met {
                if letters.rules_out(pattern, limits.as_ref(), opts.threshold, settings) {
                    place.push(None);
                } else {
                    place.push(Some(patterns.len()));
                    // Every pattern carries the limits it has under the profile as its own, so
                    // the one automaton over them is searched under its default profile.
                    patterns.push(Pattern {
                        grapheme_len: pattern.grapheme_len,
                        pattern: pattern.pattern.clone(),
                        custom_unique_id: None,
                        weight: pattern.weight,
                        limits,
                    });
                }
            }
            let count = patterns.len();
            let union = FuzzyAhoCorasickBuilder::with_settings_of(first).build(patterns);
            let found = union.search_raw(haystack, opts.threshold, ProfileId::DEFAULT)?;
            // A pattern's together, and by position, once for every automaton that takes them
            // (see `matches_for`). The matches are put where their pattern's go -- its are
            // counted first -- and what is brought into order is one pattern's few, when they
            // are not in it: sorting them all by pattern and position was a tenth of the
            // search for a text a few words long.
            let mut from = vec![0usize; count + 1];
            for m in &found {
                from[m.pattern_index + 1] += 1;
            }
            for pattern in 0..count {
                from[pattern + 1] += from[pattern];
            }
            let mut next = from.clone();
            let mut all: Vec<Found> = match found.first() {
                Some(any) => vec![Found::of(any); found.len()],
                None => Vec::new(),
            };
            for m in &found {
                all[next[m.pattern_index]] = Found::of(m);
                next[m.pattern_index] += 1;
            }
            for pattern in 0..count {
                let own = &mut all[from[pattern]..from[pattern + 1]];
                if !own.is_sorted_by_key(|m| (m.start, m.end)) {
                    own.sort_unstable_by_key(|m| (m.start, m.end));
                }
            }
            searched.all = all;
            for (entry, place) in searched.entries.iter_mut().zip(place) {
                if let Some(place) = place {
                    entry.found = from[place]..from[place + 1];
                }
            }
        }
        Ok(Self {
            haystack,
            order: opts.order,
            overlap: opts.overlap,
            profile: opts.profile,
            settings,
            searched,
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
        self.taken_for(automaton, true)
    }

    /// [`matches_for`](Self::matches_for) without the order it gives matches left
    /// [unsorted](Order::Unsorted): they come pattern by pattern, in the order of the
    /// automaton's patterns, each pattern's by position.
    ///
    /// For a caller that orders the matches itself: bringing them into order of position is
    /// work done for every automaton. The matches are the same; under options that rank them
    /// so is their order, and the two calls do not differ. (Options that leave the matches
    /// unsorted and resolve overlaps keep of two overlapping matches the one that comes first,
    /// which here is the earlier pattern's and not the earlier in the text.)
    #[must_use]
    pub fn matches_for_unordered<'a>(
        &self,
        automaton: &'a FuzzyAhoCorasick,
    ) -> Option<FuzzyMatches<'a>>
    where
        'h: 'a,
    {
        self.taken_for(automaton, false)
    }

    fn taken_for<'a>(
        &self,
        automaton: &'a FuzzyAhoCorasick,
        by_position: bool,
    ) -> Option<FuzzyMatches<'a>>
    where
        'h: 'a,
    {
        if !self.settings.as_ref()?.same_as(&Settings::of(automaton)) {
            return None;
        }
        let haystack: &'a str = self.haystack;
        // What each pattern matched, gathered pattern by pattern; each pattern's is a run in
        // order of position.
        let mut gathered: Vec<(&Found, usize)> = Vec::with_capacity(64);
        let mut runs = 0usize;
        let limits_of = automaton.limit_profile(self.profile).ok()?;
        let keys = shared_keys(automaton, limits_of);
        for (pattern_index, (pattern, &(hash, limits))) in
            automaton.patterns.iter().zip(keys).enumerate()
        {
            let found = self.searched.get(key_of(pattern, limits), hash)?;
            runs += usize::from(!found.is_empty());
            gathered.extend(found.iter().map(|m| (m, pattern_index)));
        }
        let whole = |&(m, pattern_index): &(&Found, usize)| FuzzyMatch {
            insertions: m.insertions,
            deletions: m.deletions,
            substitutions: m.substitutions,
            swaps: m.swaps,
            edits: m.edits,
            pattern_index,
            pattern: &automaton.patterns[pattern_index],
            start: m.start,
            end: m.end,
            similarity: m.similarity,
            text: &haystack[m.start..m.end],
        };
        // Left unranked they come by position, so that the result does not depend on the order
        // of the automaton's patterns. (A ranking orders them whatever order they come in: its
        // comparison leaves no two matches equal.) This is done for every automaton, and sorting
        // the matches themselves was most of it, so what is sorted is a word a match: where it
        // starts, where it ends, and its place among those gathered, which is by pattern.
        let matches: Vec<FuzzyMatch<'a>> = if !by_position
            || runs <= 1
            || self.order != Order::Unsorted
        {
            gathered.iter().map(whole).collect()
        } else if haystack.len() < 1 << 16 && u32::try_from(gathered.len()).is_ok() {
            let mut order: Vec<u64> = gathered
                .iter()
                .enumerate()
                .map(|(place, (m, _))| (m.start as u64) << 48 | (m.end as u64) << 32 | place as u64)
                .collect();
            order.sort_unstable();
            order
                .iter()
                .map(|&word| whole(&gathered[word as u32 as usize]))
                .collect()
        } else {
            let mut matches: Vec<FuzzyMatch<'a>> = gathered.iter().map(whole).collect();
            matches.sort_by_key(|m| (m.start, m.end, m.pattern_index));
            matches
        };
        let mut matches = FuzzyMatches::from_matches(haystack, matches);
        matches.apply(self.order, self.overlap);
        Some(matches)
    }
}

/// The limits the pattern at `index` has under a profile: its own there, or else the profile's.
fn limits_under(profile: &crate::structs::LimitProfile, index: usize) -> Option<&FuzzyLimits> {
    profile.pattern_limits[index]
        .as_ref()
        .or(profile.limits.as_ref())
}

/// A pattern's [`Key`], with the limits it has under the profile searched, packed.
fn key_of(pattern: &Pattern, limits: u64) -> Key<'_> {
    (pattern.pattern.as_str(), pattern.weight.to_bits(), limits)
}

/// Per pattern of `engine`, the hash of its [`Key`] under `profile` and the limits in it. A key
/// is looked up for every pattern of every automaton of every shared search, and the automata
/// are the same from one search to the next: what does not depend on the haystack is worked out
/// the first time and kept with the profile.
fn shared_keys<'e>(
    engine: &'e FuzzyAhoCorasick,
    profile: &'e crate::structs::LimitProfile,
) -> &'e [(u64, u64)] {
    profile.shared_keys.get_or_init(|| {
        engine
            .patterns
            .iter()
            .enumerate()
            .map(|(index, pattern)| {
                let limits = packed_limits(limits_under(profile, index));
                (Searched::hash(key_of(pattern, limits)), limits)
            })
            .collect()
    })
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

    /// The table of the patterns searched tells every key from every other, whatever the
    /// length of its text, and a key it does not hold from all of them -- through its growing.
    #[test]
    fn every_key_searched_is_told_apart() {
        let texts: Vec<String> = (0..700usize)
            .map(|i| format!("{}{i}", "xy".repeat(i % 11)))
            .collect();
        let keys: Vec<Key<'_>> = texts
            .iter()
            .flat_map(|text| {
                [(1.0f32, u64::MAX), (2.0, u64::MAX), (1.0, 7)]
                    .map(|(weight, limits)| (text.as_str(), weight.to_bits(), limits))
            })
            .collect();
        let mut searched = Searched::default();
        assert!(searched.get(keys[0], Searched::hash(keys[0])).is_none());
        for (nth, &key) in keys.iter().enumerate() {
            assert_eq!(
                searched.entry(key, Searched::hash(key)),
                (nth, true),
                "{key:?}"
            );
            assert_eq!(
                searched.entry(key, Searched::hash(key)),
                (nth, false),
                "{key:?}"
            );
            // One match each, that says whose it is.
            searched.all.push(Found {
                start: nth,
                end: nth,
                similarity: 1.0,
                insertions: 0,
                deletions: 0,
                substitutions: 0,
                swaps: 0,
                edits: 0,
            });
            searched.entries[nth].found = nth..nth + 1;
        }
        for (nth, &key) in keys.iter().enumerate() {
            let found = searched.get(key, Searched::hash(key)).unwrap();
            assert_eq!((found.len(), found[0].start), (1, nth), "{key:?}");
            assert_eq!(
                searched.entry(key, Searched::hash(key)),
                (nth, false),
                "{key:?}"
            );
        }
        for (text, weight, limits) in [
            ("", 1.0f32, u64::MAX),
            ("xy", 1.0, u64::MAX),
            ("xy1", 3.0, u64::MAX),
            ("xy1", 1.0, 8),
            ("xyxyxyxyxyxyxyxyxyxy9", 1.0, u64::MAX),
        ] {
            let key = (text, weight.to_bits(), limits);
            assert!(searched.get(key, Searched::hash(key)).is_none(), "{text:?}");
        }
    }

    /// Left unranked, an automaton's matches come by position -- where they start, where they
    /// end, then by pattern -- whatever the order of its patterns.
    #[test]
    fn unranked_matches_come_by_position() {
        let names = "petrov ivan ivanov petr ivanova";
        // A text past the length whose positions pack into a word with a match's place takes
        // another way to the same order.
        let long = format!("{}{names}", "- ".repeat(40_000));
        let opts = SearchOptions::new().threshold(0.6);
        for (haystack, patterns) in [
            (names, ["ivanov", "petr", "ivan", "petrov"]),
            (names, ["petrov", "ivan", "petr", "ivanov"]),
            (long.as_str(), ["ivanov", "petr", "ivan", "petrov"]),
        ] {
            let engine = fuzzy().build(patterns);
            let other = fuzzy().build(["sidorov", "ivan"]);
            let shared = SharedSearch::new([&engine, &other], haystack, &opts).unwrap();
            let taken = shared.matches_for(&engine).unwrap();
            let places: Vec<_> = taken
                .iter()
                .map(|m| (m.start, m.end, m.pattern_index))
                .collect();
            let mut by_position = places.clone();
            by_position.sort_unstable();
            assert_eq!(places, by_position);
            // Several patterns matched, at places that interleave: there was an order to make.
            let patterns_met: Vec<usize> = places.iter().map(|place| place.2).collect();
            assert!(
                patterns_met
                    .windows(2)
                    .filter(|pair| pair[0] > pair[1])
                    .count()
                    > 1
            );
            let mut own: Vec<_> = engine
                .search(haystack, &opts)
                .unwrap()
                .iter()
                .map(|m| (m.start, m.end, m.pattern_index))
                .collect();
            own.sort_unstable();
            assert_eq!(places, own);
        }
    }

    /// Taken unordered, the matches are those taken by position, pattern by pattern; under a
    /// ranking the two are one list.
    #[test]
    fn unordered_matches_are_the_same_matches() {
        let haystack = "petrov ivan ivanov petr ivanova";
        let engine = fuzzy().build(["ivanov", "petr", "ivan", "petrov"]);
        let other = fuzzy().build(["sidorov", "ivan"]);
        let place = |m: &FuzzyMatch| (m.pattern_index, m.start, m.end);
        let unranked = SearchOptions::new().threshold(0.6);
        let shared = SharedSearch::new([&engine, &other], haystack, &unranked).unwrap();
        let by_position = shared.matches_for(&engine).unwrap();
        let unordered = shared.matches_for_unordered(&engine).unwrap();
        // By pattern, a pattern's by position; and that is another order.
        let places: Vec<_> = unordered.iter().map(place).collect();
        assert!(places.is_sorted());
        assert_ne!(places, by_position.iter().map(place).collect::<Vec<_>>());
        let mut sorted = by_position.inner.clone();
        sorted.sort_by_key(place);
        assert_eq!(unordered.inner, sorted);
        let ranked = unranked.sorted();
        let shared = SharedSearch::new([&engine, &other], haystack, &ranked).unwrap();
        assert_eq!(
            shared.matches_for(&engine).unwrap().inner,
            shared.matches_for_unordered(&engine).unwrap().inner
        );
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

    /// An automaton's keys are kept from one shared search to the next, a profile's apart from
    /// another's. Two automata have a text between them, under the same limits in one profile
    /// and not in the other: searched under the one, the other, and the first again, each
    /// takes what its own search finds -- one pattern where the limits are the same, two where
    /// they are not.
    #[test]
    fn the_keys_kept_are_a_profiles_own() {
        let build = |texts: &[&str], second: Option<FuzzyLimits>| {
            let mut builder = Builder::new();
            let profile = builder.profile(move |_| second.clone());
            (builder.build(texts.iter().copied()), profile)
        };
        let (loose, profile) = build(&["ivanov", "petr"], Some(FuzzyLimits::new().edits(2)));
        let (exact, _) = build(&["ivanov"], None);
        let haystack = "ivanof pter ivanov";
        let mut found = Vec::new();
        for profile in [ProfileId::DEFAULT, profile, ProfileId::DEFAULT, profile] {
            let opts = SearchOptions::new()
                .threshold(0.5)
                .sorted()
                .profile(profile);
            let shared = SharedSearch::new([&loose, &exact], haystack, &opts).unwrap();
            for engine in [&loose, &exact] {
                let own = engine.search(haystack, &opts).unwrap();
                let taken = shared.matches_for(engine).unwrap();
                assert_eq!(
                    own.iter().collect::<Vec<_>>(),
                    taken.iter().collect::<Vec<_>>(),
                    "{profile:?}"
                );
                found.push(own.len());
            }
        }
        // Alike under the default profile, apart under the other, or this proved nothing.
        assert_eq!(found[0], found[1], "{found:?}");
        assert!(found[2] > found[3], "{found:?}");
        assert_eq!(found[..4], found[4..]);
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
            // The pattern as the shared search takes it: with its limits under the profile.
            let limits = limits_under(engine.limit_profile(opts.profile).unwrap(), 0);
            if letters.rules_out(&engine.patterns[0], limits, threshold, &settings) {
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
