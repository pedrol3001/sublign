use std::fmt;

/// A position in a video, in milliseconds from its start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(u64);

impl Timestamp {
    pub const ZERO: Self = Self(0);

    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    pub const fn as_millis(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(ms) = self;
        let (h, m, s) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1_000 % 60);
        write!(f, "{h:02}:{m:02}:{s:02}.{:03}", ms % 1_000)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a time span must end after it starts ({start} to {end})")]
pub struct InvalidTimeSpan {
    start: Timestamp,
    end: Timestamp,
}

/// A stretch of time that always ends after it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeSpan {
    start: Timestamp,
    end: Timestamp,
}

impl TimeSpan {
    pub fn new(start: Timestamp, end: Timestamp) -> Result<Self, InvalidTimeSpan> {
        if end > start {
            Ok(Self { start, end })
        } else {
            Err(InvalidTimeSpan { start, end })
        }
    }

    pub fn from_millis(start: u64, end: u64) -> Result<Self, InvalidTimeSpan> {
        Self::new(Timestamp::from_millis(start), Timestamp::from_millis(end))
    }

    pub const fn start(self) -> Timestamp {
        self.start
    }

    pub const fn end(self) -> Timestamp {
        self.end
    }

    pub const fn duration_millis(self) -> u64 {
        self.end.0 - self.start.0
    }

    /// Joins overlapping or touching spans, returning them in order.
    pub fn merge(mut spans: Vec<Self>) -> Vec<Self> {
        spans.sort_unstable();
        let mut merged: Vec<Self> = Vec::with_capacity(spans.len());
        for span in spans {
            match merged.last_mut() {
                Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
                _ => merged.push(span),
            }
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_cannot_end_before_or_when_it_starts() {
        assert!(TimeSpan::from_millis(10, 9).is_err());
        assert!(TimeSpan::from_millis(10, 10).is_err());
        assert!(TimeSpan::from_millis(10, 11).is_ok());
    }

    #[test]
    fn merging_joins_overlapping_and_touching_spans() {
        let span = |a, b| TimeSpan::from_millis(a, b).unwrap();
        let merged = TimeSpan::merge(vec![span(50, 60), span(0, 10), span(10, 20), span(5, 8)]);
        assert_eq!(merged, vec![span(0, 20), span(50, 60)]);
    }

    #[test]
    fn timestamps_are_shown_as_clock_time() {
        assert_eq!(
            Timestamp::from_millis(3_723_004).to_string(),
            "01:02:03.004"
        );
    }
}
