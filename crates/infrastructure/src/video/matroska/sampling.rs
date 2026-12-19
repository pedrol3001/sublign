use std::collections::HashMap;

use futures::{StreamExt, TryStreamExt, stream};
use sublign_application::ports::ReaderError;
use sublign_domain::{subtitle::TimeSpan, sync::SpeechTimeline};

use super::{
    block::{Block, pgs_shows_something},
    ebml::{Element, children},
    file::{MatroskaFile, spans_of_pictures, spans_with_durations},
    ids,
    track::Codec,
};
use crate::video::range::RangeSource;

/// At 8 Mbit/s a window holds 16 seconds, so together about two minutes.
const WINDOWS: u64 = 8;
const WINDOW: u64 = 16 * 1024 * 1024;
const PARALLEL: usize = 3;

/// What one window shows: the time it covers, and what happens on each track.
#[derive(Debug, Default)]
struct Sample {
    coverage: Vec<TimeSpan>,
    events: HashMap<u64, Vec<Event>>,
}

#[derive(Debug, Clone, Copy)]
struct Event {
    start: u64,
    duration: Option<u64>,
    shows_picture: bool,
}

impl<S: RangeSource> MatroskaFile<S> {
    /// For files whose index does not list the subtitles: reads a few windows
    /// spread over the file. That is enough to find an offset. It is never
    /// enough to translate, since most of the text stays unread.
    pub(super) async fn sample_speech(&self) -> Result<SpeechTimeline, ReaderError> {
        let length = self.source.len();
        let starts = (0..WINDOWS).map(|index| {
            // From 4% to 96%, which skips opening logos and end credits.
            let span = length / 100 * 92;
            length / 100 * 4 + span.saturating_sub(WINDOW) / (WINDOWS - 1) * index
        });
        let samples: Vec<Sample> = stream::iter(starts)
            .map(|start| async move {
                let bytes = self
                    .source
                    .read(start..start.saturating_add(WINDOW))
                    .await?;
                Ok::<_, ReaderError>(self.scan(&bytes))
            })
            .buffered(PARALLEL)
            .try_collect()
            .await?;

        let count = |number: u64| -> usize {
            samples
                .iter()
                .filter_map(|sample| sample.events.get(&number))
                .map(Vec::len)
                .sum()
        };
        let track = self
            .tracks
            .iter()
            .filter(|track| !track.partial && count(track.number) > 0)
            .max_by_key(|track| (track.has_text(), count(track.number)))
            .ok_or(ReaderError::NoSubtitleTrack)?;
        let spans = samples
            .iter()
            .filter_map(|sample| sample.events.get(&track.number))
            .flat_map(|events| {
                if track.codec == Codec::Pgs {
                    spans_of_pictures(events.iter().map(|e| (e.start, e.shows_picture)))
                } else {
                    spans_with_durations(events.iter().map(|e| (e.start, e.duration)))
                }
            })
            .collect();
        let coverage = samples
            .iter()
            .flat_map(|sample| sample.coverage.clone())
            .collect();
        Ok(SpeechTimeline::sampled(spans, coverage))
    }

    /// Finds the clusters in a piece from the middle of the file.
    fn scan(&self, bytes: &[u8]) -> Sample {
        let mut sample = Sample::default();
        // The time covered by clusters that follow each other without a gap.
        let mut stretch: Option<(u64, u64)> = None;
        let mut position = 0;
        while let Some(skipped) = find_cluster(&bytes[position..]) {
            position += skipped;
            let Some(cluster) = Element::parse(&bytes[position..]) else {
                break;
            };
            let Some(start) = cluster_time(&cluster) else {
                position += 4;
                continue;
            };
            position += cluster.header_len + cluster.data.len();
            let last = self.scan_cluster(&cluster, start, &mut sample.events);
            stretch = match stretch {
                Some((first, _)) if skipped == 0 => Some((first, last)),
                finished => {
                    sample.coverage.extend(self.covered(finished));
                    Some((start, last))
                }
            };
        }
        sample.coverage.extend(self.covered(stretch));
        sample
    }

    fn covered(&self, stretch: Option<(u64, u64)>) -> Option<TimeSpan> {
        let (first, last) = stretch?;
        TimeSpan::from_millis(self.millis(first), self.millis(last)).ok()
    }

    /// Returns the time of the last block of any track.
    fn scan_cluster(
        &self,
        cluster: &Element<'_>,
        start: u64,
        events: &mut HashMap<u64, Vec<Event>>,
    ) -> u64 {
        let mut last = start;
        for block in cluster.children().filter_map(|child| Block::parse(&child)) {
            let time = start.saturating_add_signed(i64::from(block.time));
            last = last.max(time);
            let Some(track) = self.tracks.iter().find(|track| track.number == block.track) else {
                continue;
            };
            // Only the first bytes matter, and unpacking a picture is slow.
            let head = &block.payload[..block.payload.len().min(1024)];
            events.entry(track.number).or_default().push(Event {
                start: self.millis(time),
                duration: block.duration.map(|duration| self.millis(duration)),
                shows_picture: track.codec == Codec::Pgs
                    && pgs_shows_something(&track.unpack(head)),
            });
        }
        last
    }
}

fn find_cluster(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|window| window == ids::CLUSTER.to_be_bytes())
}

/// Also tells real clusters from the same four bytes inside video data.
fn cluster_time(cluster: &Element<'_>) -> Option<u64> {
    children(cluster.data)
        .take(3)
        .find(|child| child.id == ids::TIMESTAMP)?
        .unsigned()
}
