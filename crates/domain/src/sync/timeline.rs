use super::interval::{Interval, total_length};
use crate::subtitle::{SubtitleTrack, TimeSpan, Timestamp};

/// When speech occurs in a video, as far as it is known.
///
/// The *coverage* is the part of the video that was looked at. Silence outside
/// it means "not known", which matters when only samples of a file were read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechTimeline {
    speech: Vec<TimeSpan>,
    coverage: Vec<TimeSpan>,
}

impl SpeechTimeline {
    /// All speech of the video is known.
    pub fn complete(speech: Vec<TimeSpan>) -> Self {
        let speech = TimeSpan::merge(speech);
        let coverage = speech
            .last()
            .and_then(|last| TimeSpan::new(Timestamp::ZERO, last.end()).ok())
            .into_iter()
            .collect();
        Self { speech, coverage }
    }

    /// Only the speech inside `coverage` is known.
    pub fn sampled(speech: Vec<TimeSpan>, coverage: Vec<TimeSpan>) -> Self {
        let coverage = TimeSpan::merge(coverage);
        let clipped = speech
            .into_iter()
            .flat_map(|span| {
                coverage.iter().filter_map(move |window| {
                    let start = span.start().max(window.start());
                    TimeSpan::new(start, span.end().min(window.end())).ok()
                })
            })
            .collect();
        Self {
            speech: TimeSpan::merge(clipped),
            coverage,
        }
    }

    pub fn speech(&self) -> &[TimeSpan] {
        &self.speech
    }

    pub fn coverage(&self) -> &[TimeSpan] {
        &self.coverage
    }

    pub(super) fn speech_intervals(&self) -> Vec<Interval> {
        self.speech.iter().copied().map(Interval::from).collect()
    }

    pub(super) fn coverage_intervals(&self) -> Vec<Interval> {
        self.coverage.iter().copied().map(Interval::from).collect()
    }

    /// The share of the covered time that has speech.
    pub(super) fn density(&self) -> f64 {
        ratio(
            total_length(&self.speech_intervals()),
            total_length(&self.coverage_intervals()),
        )
    }
}

impl From<&SubtitleTrack> for SpeechTimeline {
    fn from(track: &SubtitleTrack) -> Self {
        Self::complete(track.activity())
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a video is far shorter than 2^52 ms"
)]
pub(super) fn ratio(part: i64, whole: i64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: u64, end: u64) -> TimeSpan {
        TimeSpan::from_millis(start, end).unwrap()
    }

    #[test]
    fn speech_outside_the_samples_is_unknown() {
        let timeline = SpeechTimeline::sampled(
            vec![span(5, 15), span(50, 60), span(95, 130)],
            vec![span(10, 40), span(90, 100), span(110, 120)],
        );
        assert_eq!(
            timeline.speech(),
            [span(10, 15), span(95, 100), span(110, 120)]
        );
    }

    #[test]
    fn a_complete_timeline_covers_the_video_from_its_start() {
        let timeline = SpeechTimeline::complete(vec![span(10, 20), span(30, 50)]);
        assert_eq!(timeline.coverage(), [span(0, 50)]);
        assert!((timeline.density() - 0.6).abs() < 1e-9);
    }
}
