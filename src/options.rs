//! Options controlling a [`search`](crate::FuzzyAhoCorasick::search) / related call: the similarity
//! threshold, how matches are ranked, how overlaps are resolved, and the edit-limit profile.

use crate::ProfileId;

/// Default similarity threshold used when [`SearchOptions`] doesn't set one. `0.0` keeps every match
/// the configured edit limits allow — the limits are the real quality gate, so an unset threshold
/// adds no *extra* similarity filter. Set [`SearchOptions::threshold`] to filter more aggressively.
pub const DEFAULT_THRESHOLD: f32 = 0.0;

/// How the raw matches are ranked before they're returned (and before overlap resolution).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    /// No ranking — the raw best-per-span matches in no particular order (fastest).
    #[default]
    Unsorted,
    /// Higher similarity first, then longer pattern (in grapheme clusters), then longer matched text,
    /// then earlier span.
    Default,
    /// Longer pattern first (in grapheme clusters), then higher similarity — favors covering more
    /// text with larger patterns.
    Greedy,
    /// By `similarity² × pattern length` in grapheme clusters — a longer good match can beat a short
    /// perfect one.
    CoverageWeighted,
}

/// How overlapping matches are resolved after ranking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Overlap {
    /// Keep every match, including ones whose spans overlap.
    #[default]
    Keep,
    /// Greedily keep matches in ranked order, dropping any that overlap one already kept.
    NonOverlapping,
    /// Like [`NonOverlapping`](Overlap::NonOverlapping), and additionally at most one match per
    /// pattern identity (its `custom_unique_id`, else its index).
    NonOverlappingUnique,
}

/// Configuration for a search: the similarity `threshold`, the ranking `order`, and the `overlap`
/// resolution. Construct with [`SearchOptions::new`] (all defaults) and refine with the chainable
/// setters; or build one literally.
///
/// ```
/// use fuzzy_aho_corasick::SearchOptions;
/// let opts = SearchOptions::new().threshold(0.8).greedy().non_overlapping_unique();
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchOptions {
    /// Minimum similarity a match must reach to be kept (`0.0..=1.0`). Defaults to
    /// [`DEFAULT_THRESHOLD`].
    pub threshold: f32,
    /// How matches are ranked.
    pub order: Order,
    /// How overlaps are resolved.
    pub overlap: Overlap,
    /// The edit-limit profile to search under. Defaults to [`ProfileId::DEFAULT`].
    pub profile: ProfileId,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            threshold: DEFAULT_THRESHOLD,
            order: Order::Unsorted,
            overlap: Overlap::Keep,
            profile: ProfileId::DEFAULT,
        }
    }
}

impl SearchOptions {
    /// All defaults: [`DEFAULT_THRESHOLD`], [`Order::Unsorted`], [`Overlap::Keep`].
    ///
    /// `const`, so options can be built once as a `const`/`static`:
    /// ```
    /// use fuzzy_aho_corasick::SearchOptions;
    /// const OPTS: SearchOptions = SearchOptions::new().threshold(0.8).non_overlapping();
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            threshold: DEFAULT_THRESHOLD,
            order: Order::Unsorted,
            overlap: Overlap::Keep,
            profile: ProfileId::DEFAULT,
        }
    }

    /// Search under the edit-limit `profile` (one returned by
    /// [`FuzzyAhoCorasickBuilder::profile`](crate::FuzzyAhoCorasickBuilder::profile)) instead of
    /// [`ProfileId::DEFAULT`].
    #[must_use]
    pub const fn profile(mut self, profile: ProfileId) -> Self {
        self.profile = profile;
        self
    }

    /// Set the similarity threshold (`0.0..=1.0`).
    #[must_use]
    pub const fn threshold(mut self, threshold: f32) -> Self {
        self.threshold = threshold;
        self
    }

    /// Set the ranking order explicitly.
    #[must_use]
    pub const fn order(mut self, order: Order) -> Self {
        self.order = order;
        self
    }

    /// Set the overlap-resolution mode explicitly.
    #[must_use]
    pub const fn overlap(mut self, overlap: Overlap) -> Self {
        self.overlap = overlap;
        self
    }

    /// Shortcut for [`Order::Default`].
    #[must_use]
    pub const fn sorted(self) -> Self {
        self.order(Order::Default)
    }

    /// Shortcut for [`Order::Greedy`].
    #[must_use]
    pub const fn greedy(self) -> Self {
        self.order(Order::Greedy)
    }

    /// Shortcut for [`Order::CoverageWeighted`].
    #[must_use]
    pub const fn coverage_weighted(self) -> Self {
        self.order(Order::CoverageWeighted)
    }

    /// Shortcut for [`Overlap::NonOverlapping`].
    #[must_use]
    pub const fn non_overlapping(self) -> Self {
        self.overlap(Overlap::NonOverlapping)
    }

    /// Shortcut for [`Overlap::NonOverlappingUnique`].
    #[must_use]
    pub const fn non_overlapping_unique(self) -> Self {
        self.overlap(Overlap::NonOverlappingUnique)
    }
}
