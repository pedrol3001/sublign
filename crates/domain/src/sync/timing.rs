use std::fmt;

use super::interval::{Interval, signed};
use crate::subtitle::{SubtitleTrack, TimeSpan, Timestamp};

/// How much longer or shorter a subtitle has to become, as an exact fraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Speed {
    numerator: u32,
    denominator: u32,
}

impl Speed {
    pub const UNCHANGED: Self = Self {
        numerator: 1,
        denominator: 1,
    };

    /// The conversions seen in practice: film at 23.976 or 24 frames per second
    /// is played at 25 on European television and discs, and the other way round.
    pub(super) const COMMON: [Self; 7] = [
        Self::UNCHANGED,
        Self {
            numerator: 25_025,
            denominator: 24_000,
        },
        Self {
            numerator: 24_000,
            denominator: 25_025,
        },
        Self {
            numerator: 25,
            denominator: 24,
        },
        Self {
            numerator: 24,
            denominator: 25,
        },
        Self {
            numerator: 1_001,
            denominator: 1_000,
        },
        Self {
            numerator: 1_000,
            denominator: 1_001,
        },
    ];

    pub const fn new(numerator: u32, denominator: u32) -> Option<Self> {
        if numerator == 0 || denominator == 0 {
            None
        } else {
            Some(Self {
                numerator,
                denominator,
            })
        }
    }

    pub fn is_unchanged(self) -> bool {
        self.numerator == self.denominator
    }

    pub(super) fn scale(self, millis: i64) -> i64 {
        let denominator = i64::from(self.denominator);
        (millis * i64::from(self.numerator) + denominator / 2).div_euclid(denominator)
    }

    pub(super) fn scale_interval(self, interval: Interval) -> Interval {
        Interval {
            start: self.scale(interval.start),
            end: self.scale(interval.end),
        }
    }
}

impl fmt::Display for Speed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:.5}x",
            f64::from(self.numerator) / f64::from(self.denominator)
        )
    }
}

/// From `from` on (in the time of the original subtitle), shift by `offset_millis`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingSegment {
    pub from: Timestamp,
    pub offset_millis: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a timing map needs segments in order, starting at zero")]
pub struct InvalidTimingMap;

/// How to move the cues of a subtitle so that they fit a video: one speed, and
/// an offset that can change where one cut has scenes that the other has not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimingMap {
    speed: Speed,
    segments: Vec<TimingSegment>,
}

impl TimingMap {
    pub fn linear(speed: Speed, offset_millis: i64) -> Self {
        Self {
            speed,
            segments: vec![TimingSegment {
                from: Timestamp::ZERO,
                offset_millis,
            }],
        }
    }

    pub fn piecewise(speed: Speed, segments: Vec<TimingSegment>) -> Result<Self, InvalidTimingMap> {
        let starts_at_zero = segments
            .first()
            .is_some_and(|first| first.from == Timestamp::ZERO);
        let ordered = segments.windows(2).all(|pair| pair[0].from < pair[1].from);
        if starts_at_zero && ordered {
            Ok(Self { speed, segments })
        } else {
            Err(InvalidTimingMap)
        }
    }

    pub const fn speed(&self) -> Speed {
        self.speed
    }

    pub fn segments(&self) -> &[TimingSegment] {
        &self.segments
    }

    /// Moves every cue. Cues without a place in the video are left out: those
    /// before its start, and those from a scene that the video does not have.
    /// `None` means that nothing is left.
    pub fn apply(&self, track: &SubtitleTrack) -> Option<SubtitleTrack> {
        let segment_starts: Vec<i64> = self
            .segments
            .iter()
            .map(|segment| {
                let first = track
                    .cues()
                    .partition_point(|cue| cue.start() < segment.from);
                track.cues().get(first).map_or(i64::MAX, |cue| {
                    self.speed.scale(signed(cue.start().as_millis())) + segment.offset_millis
                })
            })
            .collect();
        let cues = track
            .cues()
            .iter()
            .filter_map(|cue| {
                let index = self.segment_at(cue.start());
                let moved = self
                    .speed
                    .scale_interval(Interval::from(cue.span()))
                    .shifted(self.segments[index].offset_millis);
                let next = segment_starts.get(index + 1).copied().unwrap_or(i64::MAX);
                if moved.start >= next {
                    return None;
                }
                let start = u64::try_from(moved.start.max(0)).ok()?;
                let end = u64::try_from(moved.end.min(next)).ok()?;
                Some(cue.with_span(TimeSpan::from_millis(start, end).ok()?))
            })
            .collect();
        SubtitleTrack::new(track.language(), cues).ok()
    }

    /// The segment in force at an original time. The first one starts at zero,
    /// so there always is one.
    fn segment_at(&self, time: Timestamp) -> usize {
        self.segments
            .partition_point(|segment| segment.from <= time)
            .saturating_sub(1)
    }
}

impl fmt::Display for TimingMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.speed)?;
        for segment in &self.segments {
            write!(f, ", {:+} ms from {}", segment.offset_millis, segment.from)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subtitle::{Cue, Language};

    fn track(spans: &[(u64, u64)]) -> SubtitleTrack {
        let cues = spans
            .iter()
            .map(|(a, b)| Cue::new(TimeSpan::from_millis(*a, *b).unwrap(), "x").unwrap())
            .collect();
        SubtitleTrack::new(Language::ENGLISH, cues).unwrap()
    }

    fn spans(track: &SubtitleTrack) -> Vec<(u64, u64)> {
        track
            .cues()
            .iter()
            .map(|c| (c.start().as_millis(), c.end().as_millis()))
            .collect()
    }

    #[test]
    fn cues_before_the_video_are_dropped_or_clipped() {
        let moved = TimingMap::linear(Speed::UNCHANGED, -1_000)
            .apply(&track(&[(100, 900), (500, 1_500), (2_000, 3_000)]))
            .unwrap();
        assert_eq!(spans(&moved), [(0, 500), (1_000, 2_000)]);
        assert!(
            TimingMap::linear(Speed::UNCHANGED, -9_000)
                .apply(&track(&[(0, 10)]))
                .is_none()
        );
    }

    #[test]
    fn speed_stretches_before_the_offset_moves() {
        let map = TimingMap::linear(Speed::new(25, 24).unwrap(), 500);
        assert_eq!(
            spans(&map.apply(&track(&[(24_000, 48_000)])).unwrap()),
            [(25_500, 50_500)]
        );
    }

    #[test]
    fn a_scene_that_the_video_lacks_is_left_out() {
        // The subtitle has ten extra seconds from 10 000 to 20 000.
        let map = TimingMap::piecewise(
            Speed::UNCHANGED,
            vec![
                TimingSegment {
                    from: Timestamp::ZERO,
                    offset_millis: 0,
                },
                TimingSegment {
                    from: Timestamp::from_millis(20_000),
                    offset_millis: -10_000,
                },
            ],
        )
        .unwrap();
        let moved = map
            .apply(&track(&[
                (1_000, 2_000),
                (9_500, 12_000),
                (14_000, 15_000),
                (20_000, 21_000),
            ]))
            .unwrap();
        assert_eq!(
            spans(&moved),
            [(1_000, 2_000), (9_500, 10_000), (10_000, 11_000)]
        );
    }

    #[test]
    fn segments_must_start_at_zero_and_be_ordered() {
        let at = |from| TimingSegment {
            from: Timestamp::from_millis(from),
            offset_millis: 0,
        };
        for segments in [vec![], vec![at(1)], vec![at(0), at(5), at(5)]] {
            assert!(TimingMap::piecewise(Speed::UNCHANGED, segments).is_err());
        }
    }
}
