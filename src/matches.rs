use crate::{FuzzyMatch, FuzzyMatches, Order, Overlap, Segment, UniqueId, UnmatchedSegment};
use std::borrow::Cow;
use std::collections::{BTreeSet, VecDeque};
impl<'a> FuzzyMatches<'a> {
    /// The matches of `haystack` as assembled by the caller, in the given order — to be ranked and
    /// resolved with [`apply`](Self::apply) like a search's own.
    ///
    /// This is for sharing one search between automata that hold some of the same patterns. What
    /// a pattern matches in a haystack does not depend on the automaton's other patterns (unless a
    /// beam is set, see [`beam_width`](crate::FuzzyAhoCorasickBuilder::beam_width)): an automaton
    /// over the distinct patterns of several can be searched once, unsorted and with overlaps
    /// kept, and each automaton's result assembled from the matches of its own patterns — with
    /// [`FuzzyMatch::pattern`] and [`FuzzyMatch::pattern_index`] set to its own.
    ///
    /// Every match's `start..end` must be a range of `haystack` on `char` boundaries.
    #[must_use]
    pub fn from_matches(haystack: &'a str, matches: Vec<FuzzyMatch<'a>>) -> Self {
        Self {
            haystack,
            inner: matches,
        }
    }

    /// Apply a ranking `order` then an overlap `resolution` in place, as the options-driven
    /// [`FuzzyAhoCorasick::search`](crate::FuzzyAhoCorasick::search) does with what it finds.
    pub fn apply(&mut self, order: Order, overlap: Overlap) {
        match order {
            Order::Unsorted => {}
            Order::Default => self.default_sort(),
            Order::Greedy => self.greedy_sort(),
            Order::CoverageWeighted => self.coverage_weighted_sort(),
        }
        match overlap {
            Overlap::Keep => {}
            Overlap::NonOverlapping => self.non_overlapping(),
            Overlap::NonOverlappingUnique => self.non_overlapping_unique(),
        }
    }

    /// Default ranking: prefers higher similarity, then longer pattern, then
    /// longer matched text, then earlier occurrence.
    #[inline]
    pub fn default_sort(&mut self) {
        self.inner.sort_unstable_by(|left, right| {
            right
                .similarity
                .total_cmp(&left.similarity)
                .then_with(|| right.pattern.grapheme_len.cmp(&left.pattern.grapheme_len))
                .then_with(|| right.text.len().cmp(&left.text.len()))
                .then_with(|| left.start.cmp(&right.start))
                // Total-order tiebreakers: `(start, end, pattern_index)` uniquely identifies a
                // match, so equal-rank matches sort deterministically instead of in the incoming
                // (hash-iteration) order. Keeps ranking independent of internal table capacity.
                .then_with(|| left.end.cmp(&right.end))
                .then_with(|| left.pattern_index.cmp(&right.pattern_index))
        });
    }

    /// Greedy ranking: prefers longer pattern first (in grapheme clusters), then higher similarity,
    /// then earlier position. Used when one wants to favor breadth of match over
    /// score tie-breaking.
    #[inline]
    pub fn greedy_sort(&mut self) {
        self.inner.sort_unstable_by(|left, right| {
            right
                .pattern
                .grapheme_len
                .cmp(&left.pattern.grapheme_len)
                .then_with(|| right.similarity.total_cmp(&left.similarity))
                .then_with(|| left.start.cmp(&right.start))
                // Total-order tiebreakers: `(start, end, pattern_index)` uniquely identifies a
                // match, so equal-rank matches sort deterministically instead of in the incoming
                // (hash-iteration) order. Keeps ranking independent of internal table capacity.
                .then_with(|| left.end.cmp(&right.end))
                .then_with(|| left.pattern_index.cmp(&right.pattern_index))
        });
    }

    /// Coverage-weighted ranking: uses `similarity² * pattern.grapheme_len()` as primary criterion.
    /// This prefers matches where longer patterns match well, but heavily penalizes
    /// lower-similarity matches to avoid greedy over-matching.
    /// Useful when short high-similarity matches should not beat longer good matches.
    ///
    /// The length is counted in **grapheme clusters**, like the rest of the engine. Similarity is a
    /// per-grapheme fraction, so the two have to share a unit: multiplying it by a byte count would
    /// score a 4-grapheme Cyrillic pattern as twice the length of a 4-grapheme Latin one and hand it
    /// every comparison at equal similarity.
    #[inline]
    pub fn coverage_weighted_sort(&mut self) {
        self.inner.sort_unstable_by(|left, right| {
            // Use similarity squared to heavily penalize lower-similarity matches
            // Use pattern length (not text length) to avoid preferring over-matched text
            let left_score = left.similarity * left.similarity * left.pattern.grapheme_len as f32;
            let right_score =
                right.similarity * right.similarity * right.pattern.grapheme_len as f32;
            right_score
                .total_cmp(&left_score)
                .then_with(|| right.similarity.total_cmp(&left.similarity))
                .then_with(|| left.start.cmp(&right.start))
                // Total-order tiebreakers: `(start, end, pattern_index)` uniquely identifies a
                // match, so equal-rank matches sort deterministically instead of in the incoming
                // (hash-iteration) order. Keeps ranking independent of internal table capacity.
                .then_with(|| left.end.cmp(&right.end))
                .then_with(|| left.pattern_index.cmp(&right.pattern_index))
        });
    }

    /// Retain a set of non-overlapping matches in place. Traverses in current
    /// order and keeps a match only if its span does not intersect any already
    /// accepted span. The kept matches are finally re-sorted by `start`.
    pub fn non_overlapping(&mut self) {
        // Track accepted intervals in a sorted Vec for better cache locality than BTreeMap.
        // Typical match counts are small (<100), so binary search + insert is faster than
        // the BTreeMap's per-node pointer chasing.
        let mut occupied: Vec<(usize, usize)> = Vec::with_capacity(self.inner.len());
        self.inner.retain(|m| {
            // Binary search for the insertion point (first interval with start > m.start).
            let pos = occupied
                .binary_search_by(|(s, _)| s.cmp(&m.start))
                .unwrap_or_else(|p| p);
            // Check the interval before `pos` doesn't extend past m.start.
            let prev_ok = pos == 0 || occupied[pos - 1].1 <= m.start;
            // Check the interval at `pos` doesn't start before m.end.
            let next_ok = pos == occupied.len() || occupied[pos].0 >= m.end;
            if prev_ok && next_ok {
                occupied.insert(pos, (m.start, m.end));
                #[cfg(fuzzy_trace)]
                println!("ACCEPTING: \t{m:?}");
                true
            } else {
                #[cfg(fuzzy_trace)]
                println!("DISCARDING OVERLAPPING: {m:?}");
                false
            }
        });
        self.inner.sort_unstable_by_key(|m| m.start);
    }

    /// Like `non_overlapping`, but also enforces that each pattern (by its
    /// `custom_unique_id` if present, otherwise by index) is used at most once.
    pub fn non_overlapping_unique(&mut self) {
        let mut used_patterns = BTreeSet::new();
        let mut occupied: Vec<(usize, usize)> = Vec::with_capacity(self.inner.len());
        self.inner.retain(|m| {
            let unique_id = if let Some(custom_unique_id) = m.pattern.custom_unique_id {
                UniqueId::Custom(custom_unique_id)
            } else {
                UniqueId::Automatic(m.pattern_index)
            };
            if used_patterns.contains(&unique_id) {
                #[cfg(fuzzy_trace)]
                println!("DISCARDING OVERLAPPING: {m:?}");
                false
            } else {
                let pos = occupied
                    .binary_search_by(|(s, _)| s.cmp(&m.start))
                    .unwrap_or_else(|p| p);
                let prev_ok = pos == 0 || occupied[pos - 1].1 <= m.start;
                let next_ok = pos == occupied.len() || occupied[pos].0 >= m.end;
                if prev_ok && next_ok {
                    used_patterns.insert(unique_id);
                    occupied.insert(pos, (m.start, m.end));
                    #[cfg(fuzzy_trace)]
                    println!("ACCEPTING: \t{m:?}");
                    true
                } else {
                    #[cfg(fuzzy_trace)]
                    println!("DISCARDING OVERLAPPING: {m:?}");
                    false
                }
            }
        });
        self.inner.sort_unstable_by_key(|m| m.start);
    }

    /// Performs a **fuzzy** find-and-replace using the current match list.
    /// You may return either a borrowed `&str` or an owned `String` from your callback.
    ///
    /// # Parameters
    ///
    /// - `callback`: `Fn(&FuzzyMatch<'a>) -> Option<Cow<'a, str>>`.
    ///    - Return `Some(Cow::Borrowed("foo"))` to substitute with a `&'static` or haystack slice.
    ///    - Return `Some(Cow::Owned(my_string))` to substitute with a freshly-allocated `String`.
    ///    - Return `None` to keep the original matched text.
    ///
    /// # Returns
    ///
    /// A new `String` with each fuzzy match replaced according to your callback.
    #[must_use]
    pub fn replace<F, S>(&self, callback: F) -> String
    where
        F: Fn(&FuzzyMatch<'a>) -> Option<S>,
        S: Into<Cow<'a, str>>,
    {
        let mut result = String::new();
        let mut last = 0;

        for matched in &self.inner {
            if matched.start >= last {
                // append the slice between the end of the last match and the start of this one
                result.push_str(&self.haystack[last..matched.start]);
                last = matched.end;

                // callback may return either borrowed or owned string
                match callback(matched) {
                    Some(cow) => result.push_str(&cow.into()),
                    None => result.push_str(matched.text),
                }
            }
        }
        result.push_str(&self.haystack[last..]);
        result
    }

    /// Strip any leading fuzzy‐matched prefix from the sequence of segments,
    /// returning the concatenated remainder.
    ///
    /// # Behavior
    /// - Skips all initial `Segment::Matched` segments.
    /// - Skips any `Segment::Unmatched` segments containing only whitespace.
    /// - On the first `Unmatched` with non‐whitespace text:
    ///   - Trims its leading whitespace (`trim_start`) before appending.
    ///   - Disables skipping so that all subsequent segments are included.
    /// - Appends all remaining segments (both `Matched` and `Unmatched`) in full.
    ///
    /// # Returns
    /// A `String` made of the text from segments after removing the leading
    /// matched portion and trimming leading whitespace from the first kept segment.
    ///
    /// # Examples
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};
    ///
    /// let f = FuzzyAhoCorasickBuilder::new()
    ///     .fuzzy(FuzzyLimits::new().edits(1))
    ///     .case_insensitive(true)
    ///     .build(["LOREM", "IPSUM"]);
    ///
    /// let matches = f.search("LrEM ISuM Lorm ZZZ", &SearchOptions::new().threshold(0.8).sorted().non_overlapping()).unwrap();
    /// assert_eq!(matches.strip_prefix(), "ZZZ");
    /// ```
    #[must_use]
    pub fn strip_prefix(self) -> String {
        let mut result = String::new();
        let mut skipping = true;

        for segment in self.segment_iter() {
            match segment {
                Segment::Matched(m) => {
                    if skipping {
                        continue;
                    }
                    result.push_str(m.text);
                }
                Segment::Unmatched(u) => {
                    if skipping {
                        if u.text.trim().is_empty() {
                            continue;
                        }
                        skipping = false;
                        result.push_str(u.text.trim_start());
                    } else {
                        result.push_str(u.text);
                    }
                }
            }
        }

        result
    }

    /// Strip any trailing fuzzy‐matched suffix from the sequence of segments,
    /// returning the concatenated leading portion.
    ///
    /// # Behavior
    /// - Buffers all segments, tracking the position of the last
    ///   non‐whitespace `Unmatched` segment.
    /// - Skips all trailing `Segment::Matched` segments.
    /// - Skips any trailing `Segment::Unmatched` segments consisting only of whitespace.
    /// - Builds the result from the first segment up to that cutoff:
    ///   - Trims trailing whitespace (`trim_end`) on the last kept `Unmatched`.
    ///   - Includes all other segments in full.
    ///
    /// # Returns
    /// A `String` made of the text from segments before removing the trailing
    /// matched portion and trimming trailing whitespace from the last kept segment.
    ///
    /// # Examples
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};
    ///
    /// let f = FuzzyAhoCorasickBuilder::new()
    ///     .fuzzy(FuzzyLimits::new().edits(1))
    ///     .case_insensitive(true)
    ///     .build(["LOREM", "IPSUM"]);
    ///
    /// let matches = f.search("ZZZ LrEM ISuM Lorm", &SearchOptions::new().threshold(0.8).sorted().non_overlapping()).unwrap();
    /// assert_eq!(matches.strip_suffix(), "ZZZ");
    /// ```
    #[must_use]
    pub fn strip_suffix(self) -> String {
        let mut buf: VecDeque<Segment<'a>> = VecDeque::new();
        let mut keep = 0;

        for seg in self.segment_iter() {
            buf.push_back(seg);
            if let Some(Segment::Unmatched(u)) = buf.back()
                && !u.text.trim().is_empty()
            {
                keep = buf.len();
            }
        }

        let mut result = String::new();
        for (i, seg) in buf.into_iter().take(keep).enumerate() {
            let is_last = i + 1 == keep;
            match seg {
                Segment::Matched(m) => {
                    result.push_str(m.text);
                }
                Segment::Unmatched(u) => {
                    if is_last {
                        result.push_str(u.text.trim_end());
                    } else {
                        result.push_str(u.text);
                    }
                }
            }
        }

        result
    }

    /// Splits the sequence of segments into a vector of unmatched substrings,
    /// using each fuzzy‐matched segment as a delimiter.
    ///
    /// # Behavior
    ///
    /// - Iterates through `segment_iter()`, which yields `Segment::Matched` and `Segment::Unmatched`.
    /// - On each `Segment::Matched`, pushes the current buffer into the result `Vec<String>` and resets it.
    /// - On each `Segment::Unmatched(u)`, appends `u.text` to the current buffer.
    /// - After processing all segments, pushes any remaining buffer (which may be empty).
    ///
    /// # Returns
    ///
    /// A `Vec<String>` containing all the unmatched pieces of the original text,
    /// in order, split at each fuzzy match.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};
    /// let engine = FuzzyAhoCorasickBuilder::new()
    ///     .fuzzy(FuzzyLimits::new().edits(1))
    ///     .case_insensitive(true)
    ///     .build(["FOO", "BAR"]);
    ///
    /// let parts: Vec<&str> = engine
    ///     .search("xxFoOyyBAARzz", &SearchOptions::new().threshold(0.8).sorted().non_overlapping()).unwrap()
    ///     .split()
    ///     .collect();
    ///
    /// assert_eq!(parts, vec![
    ///     "xx",
    ///     "yy",
    ///     "zz"
    /// ]);
    /// ```
    pub fn split(self) -> impl Iterator<Item = &'a str> + 'a {
        let mut segments = self.segment_iter();
        std::iter::from_fn(move || {
            for segment in segments.by_ref() {
                if let Segment::Unmatched(u) = segment {
                    return Some(u.text);
                }
            }
            None
        })
    }

    /// Returns an iterator over immutable references to the contained [`FuzzyMatch`] items.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &FuzzyMatch<'a>> {
        self.inner.iter()
    }

    /// Returns an iterator over mutable references to the contained [`FuzzyMatch`] items.
    #[inline]
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut FuzzyMatch<'a>> {
        self.inner.iter_mut()
    }

    /// Returns a mutable reference to the underlying vector of [`FuzzyMatch`] items.
    ///
    /// This can be used to manipulate the contents directly (e.g. push or remove elements), which
    /// is useful before calling `segment_iter()`
    #[inline]
    pub fn inner_mut(&mut self) -> &mut Vec<FuzzyMatch<'a>> {
        &mut self.inner
    }

    /// Returns the number of matches stored in this collection.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns `true` if the collection contains no matches.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Retains only the fuzzy matches for which the predicate returns `true`,
    /// removing all others in place.
    ///
    /// # Parameters
    ///
    /// - `pred`: A closure `Fn(&FuzzyMatch<'a>) -> bool` that tests each match.
    ///   Only matches where `pred` returns `true` will be kept.
    ///
    /// # Returns
    ///
    /// A mutable reference to `self`, allowing method chaining.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};
    ///
    /// let engine = FuzzyAhoCorasickBuilder::new()
    ///     .build(["rust", "rustacean"]);
    ///
    /// let mut matches = engine.search("rustacean and rust", &SearchOptions::new().threshold(0.8).sorted().non_overlapping()).unwrap();
    /// // Keep only matches of the exact word "rust"
    /// matches.retain(|m| m.pattern_index == 0);
    ///
    /// assert!(matches.iter().all(|m| m.pattern_index == 0));
    /// ```
    pub fn retain<F>(&mut self, pred: F) -> &mut Self
    where
        F: Fn(&FuzzyMatch<'a>) -> bool,
    {
        self.inner.retain(pred);
        self
    }

    /// Filters the fuzzy matches by a predicate, returning a new `FuzzyMatches`
    /// containing only those matches for which the predicate returns `true`.
    ///
    /// # Parameters
    /// - `pred`: A closure `Fn(&FuzzyMatch<'a>) -> bool` applied to each match.
    ///
    /// # Returns
    /// A `FuzzyMatches<'a>` with only the matches that satisfy `pred`.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, FuzzyMatch, SearchOptions};
    ///
    /// let engine = FuzzyAhoCorasickBuilder::new()
    ///     .fuzzy(FuzzyLimits::new().edits(1))
    ///     .case_insensitive(true)
    ///     .build(["ipsum", "lorem"]);
    ///
    /// assert_eq!(engine.search("ipsum and l0rem", &SearchOptions::new().threshold(0.5).sorted().non_overlapping()).unwrap()
    ///     .filter(|m| m.text.contains("0"))
    ///     .replace(|m| Some(format!("**{}**", m.text))), "ipsum and **l0rem**");
    /// ```
    #[must_use]
    pub fn filter<F>(&self, pred: F) -> FuzzyMatches<'a>
    where
        F: Fn(&FuzzyMatch<'a>) -> bool,
    {
        let inner = self.inner.iter().filter(|m| pred(m)).cloned().collect();

        Self {
            haystack: self.haystack,
            inner,
        }
    }

    /// Returns the byte offsets of every fuzzy match in the original haystack.
    ///
    /// # Behavior
    /// - Iterates over all matches in `self.inner`.
    /// - For each `FuzzyMatch`, collects its `(start, end)` byte indices.
    ///
    /// # Returns
    /// A `Vec<(usize, usize)>` where each tuple is the `(start, end)` range in
    /// the original input string corresponding to a match.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};
    ///
    /// let engine = FuzzyAhoCorasickBuilder::new()
    ///     .fuzzy(FuzzyLimits::new().edits(1))
    ///     .case_insensitive(true)
    ///     .build(["HELLO", "WORLD"]);
    ///
    /// let matches = engine.search("helllo wolrd", &SearchOptions::new().threshold(0.8).sorted().non_overlapping()).unwrap();
    /// // "helllo" spans bytes 0..6 and "wolrd" spans 7..12
    /// assert_eq!(matches.matched_spans(), vec![(0, 6), (7, 12)]);
    /// ```
    #[must_use]
    pub fn matched_spans(&self) -> Vec<(usize, usize)> {
        self.inner.iter().map(|m| (m.start, m.end)).collect()
    }

    /// Returns the actual substrings of each fuzzy match, in order.
    ///
    /// # Behavior
    /// - Iterates over all matches in `self.inner`.
    /// - For each `FuzzyMatch`, extracts its `.text` slice.
    ///
    /// # Returns
    /// A `Vec<&'a str>` containing the matched substrings from the haystack.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use fuzzy_aho_corasick::{FuzzyAhoCorasickBuilder, FuzzyLimits, SearchOptions};
    ///
    /// let engine = FuzzyAhoCorasickBuilder::new()
    ///     .fuzzy(FuzzyLimits::new().edits(1))
    ///     .case_insensitive(true)
    ///     .build(["HELLO", "WORLD"]);
    ///
    /// let matches = engine.search("helllo wolrd", &SearchOptions::new().threshold(0.8).sorted().non_overlapping()).unwrap();
    /// assert_eq!(matches.matched_strings(), vec!["helllo", "wolrd"]);
    /// ```
    #[must_use]
    pub fn matched_strings(&self) -> Vec<&'a str> {
        self.inner.iter().map(|m| m.text).collect()
    }

    /// Returns an iterator over the haystack split into interleaved segments:
    /// `Segment::Unmatched` for the gaps and `Segment::Matched` for accepted
    /// fuzzy matches. Matches are first sorted by their `start` so the output is
    /// left-to-right and non-overlapping in the order they appear.
    ///
    /// # Behavior
    /// - Skips overlaps by virtue of assuming `self.inner` already contains the
    ///   desired non-overlapping set (it does not dedupe here).
    /// - Emits unmatched prefix/suffix pieces as `Unmatched`.
    pub fn segment_iter(self) -> impl Iterator<Item = Segment<'a>> {
        #[cfg(fuzzy_trace)]
        println!("matches: {:?}", self.inner);
        let mut segments = Vec::new();
        let mut last = 0;
        for m in self.inner {
            if m.start >= last {
                if m.start > last {
                    segments.push(Segment::Unmatched(UnmatchedSegment {
                        start: last,
                        end: m.start,
                        text: &self.haystack[last..m.start],
                    }));
                }
                last = m.end;
                segments.push(Segment::Matched(m));
            }
        }
        let len = self.haystack.len();
        if last < len {
            segments.push(Segment::Unmatched(UnmatchedSegment {
                start: last,
                end: len,
                text: &self.haystack[last..],
            }));
        }
        segments.into_iter()
    }

    /// Reconstructs a cleaned-up version of the haystack by concatenating
    /// segments from `segment_iter`, inserting spaces intelligently to avoid
    /// unwanted joins or extra whitespace around punctuation.
    ///
    /// Rules:
    /// - Inserts a space before a matched segment if the previous was also
    ///   matched or if the accumulated result doesn’t already end with a space.
    /// - Inserts a space before an unmatched segment only if the previous segment
    ///   was matched and the unmatched text does not start with a punctuation
    ///   character that should not have a leading space.
    #[must_use]
    pub fn segment_text(self) -> String {
        const SPACE: [char; 2] = ['\x20', '\t'];
        const NO_LEADING_SPACE_PUNCTUATION: [char; 9] =
            [',', '.', '?', '!', ';', ':', '—', '-', '…'];

        let mut result = String::new();
        let mut prev_matched = false;
        for segment in self.segment_iter() {
            #[cfg(fuzzy_trace)]
            println!("segment: {segment:?}");
            match segment {
                Segment::Matched(m) => {
                    if prev_matched || (!result.is_empty() && !result.ends_with(SPACE)) {
                        result.push(' ');
                    }
                    prev_matched = true;
                    result.push_str(m.text);
                }
                Segment::Unmatched(u) => {
                    if prev_matched && !u.text.starts_with(NO_LEADING_SPACE_PUNCTUATION) {
                        result.push(' ');
                    }
                    prev_matched = false;
                    result.push_str(u.text);
                }
            }
        }
        result
    }
}
