use crate::subtitle::TimeSpan;

/// A stretch of time that may lie before the start of the video, which happens
/// while trying out offsets. Never leaves this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Interval {
    pub start: i64,
    pub end: i64,
}

impl Interval {
    pub fn shifted(self, offset: i64) -> Self {
        Self {
            start: self.start + offset,
            end: self.end + offset,
        }
    }

    pub fn length(self) -> i64 {
        self.end - self.start
    }
}

impl From<TimeSpan> for Interval {
    fn from(span: TimeSpan) -> Self {
        Self {
            start: signed(span.start().as_millis()),
            end: signed(span.end().as_millis()),
        }
    }
}

pub(super) fn signed(millis: u64) -> i64 {
    i64::try_from(millis).unwrap_or(i64::MAX / 4)
}

pub(super) fn total_length(intervals: &[Interval]) -> i64 {
    intervals.iter().map(|interval| interval.length()).sum()
}

/// How much of `interval` is covered by `others`, which must be ordered and
/// must not overlap each other.
pub(super) fn overlap_with(interval: Interval, others: &[Interval]) -> i64 {
    let first = others.partition_point(|other| other.end <= interval.start);
    others[first..]
        .iter()
        .take_while(|other| other.start < interval.end)
        .map(|other| other.end.min(interval.end) - other.start.max(interval.start))
        .sum()
}
