use std::{collections::HashMap, ops::Range};

use futures::{StreamExt, TryStreamExt, stream};
use sublign_application::ports::ReaderError;
use sublign_domain::{
    subtitle::{Cue, Language, SubtitleTrack, TimeSpan},
    sync::SpeechTimeline,
};

use super::{
    block::{Block, pgs_shows_something},
    ebml::{Element, children},
    ids,
    index::{CueEntry, parse_cues, parse_seek_head},
    track::{Codec, SubtitleTrackInfo},
};
use crate::{
    parsing::{ass, clean_srt_text},
    video::range::{Metered, RangeSource},
};

const KIB: u64 = 1024;
/// Holds the headers of nearly every file, so one request is enough.
const HEAD: u64 = 64 * KIB;
/// The index of a long film with many tracks is a few hundred KiB.
const MAX_ELEMENT: u64 = 32 * KIB * KIB;
/// Text blocks are far smaller. A longer one costs one more request.
const TEXT_BLOCK: u64 = 2 * KIB;
/// Enough for the first segment of a picture block, also when compressed.
const PICTURE_BLOCK_HEAD: u64 = KIB;
/// A new request costs about as much time as reading this much more.
const MERGE_GAP: u64 = 128 * KIB;
const PARALLEL: usize = 6;
/// For blocks that do not say how long they are shown.
const ASSUMED_DURATION_MS: u64 = 3_000;

/// An opened file: its subtitle tracks, and the index of their blocks.
#[derive(Debug)]
pub(crate) struct MatroskaFile<S> {
    pub(super) source: Metered<S>,
    /// Where the payload of the segment starts. All positions are relative to it.
    segment: u64,
    /// Nanoseconds per tick of the file's clock.
    nanos_per_tick: u64,
    pub(super) tracks: Vec<SubtitleTrackInfo>,
    /// The index entries of each subtitle track, in order of time.
    cues: HashMap<u64, Vec<CueEntry>>,
}

/// An index entry, and the start of its block in the file as if the cluster had
/// no header. See [`find_block`].
type PlacedCue = (u64, CueEntry);

struct FoundBlock {
    cue: CueEntry,
    duration: Option<u64>,
    payload: Vec<u8>,
}

impl<S: RangeSource> MatroskaFile<S> {
    pub async fn open(source: S, limit: u64) -> Result<Self, ReaderError> {
        let source = Metered::new(source, limit);
        let head = source.read(0..HEAD).await?;
        let header = Element::parse(&head).filter(|header| header.id == ids::EBML);
        let header = header.ok_or(ReaderError::UnsupportedContainer)?;
        let after_header = header.header_len + header.data.len();
        let segment = Element::parse(&head[after_header..])
            .filter(|segment| segment.id == ids::SEGMENT)
            .ok_or_else(|| malformed("no segment after the header"))?;

        let mut file = Self {
            source,
            segment: (after_header + segment.header_len) as u64,
            nanos_per_tick: 1_000_000,
            tracks: Vec::new(),
            cues: HashMap::new(),
        };
        let mut payloads: HashMap<u32, Vec<u8>> = HashMap::new();
        let mut positions: HashMap<u32, u64> = HashMap::new();
        for element in segment
            .children()
            .take_while(|element| element.id != ids::CLUSTER)
        {
            if element.id == ids::SEEK_HEAD {
                for (id, position) in parse_seek_head(&element) {
                    positions.entry(id).or_insert(position);
                }
            } else if element.is_complete() {
                payloads
                    .entry(element.id)
                    .or_insert_with(|| element.data.to_vec());
            }
        }
        // Some programs put a second list at the end of the file.
        if let Some(position) = positions.get(&ids::SEEK_HEAD).copied() {
            let payload = file.read_element(position, ids::SEEK_HEAD).await?;
            let more = Element {
                id: 0,
                header_len: 0,
                size: None,
                data: &payload,
            };
            for (id, position) in parse_seek_head(&more) {
                positions.entry(id).or_insert(position);
            }
        }
        for id in [ids::INFO, ids::TRACKS, ids::CUES] {
            if let (false, Some(position)) = (payloads.contains_key(&id), positions.get(&id)) {
                payloads.insert(id, file.read_element(*position, id).await?);
            }
        }

        if let Some(scale) = payloads
            .get(&ids::INFO)
            .and_then(|info| children(info).find(|child| child.id == ids::TIMESTAMP_SCALE))
            .and_then(|scale| scale.unsigned())
            .filter(|scale| *scale > 0)
        {
            file.nanos_per_tick = scale;
        }
        let tracks = payloads
            .get(&ids::TRACKS)
            .ok_or_else(|| malformed("no track list"))?;
        file.tracks = children(tracks)
            .filter(|child| child.id == ids::TRACK_ENTRY)
            .filter_map(|entry| SubtitleTrackInfo::parse(&entry))
            .collect();
        for cue in payloads
            .get(&ids::CUES)
            .map_or_default(|cues| parse_cues(cues))
        {
            if file.tracks.iter().any(|track| track.number == cue.track) {
                file.cues.entry(cue.track).or_default().push(cue);
            }
        }
        for cues in file.cues.values_mut() {
            cues.sort_by_key(|cue| (cue.time, cue.cluster, cue.in_cluster));
            cues.dedup();
        }
        Ok(file)
    }

    pub const fn source(&self) -> &Metered<S> {
        &self.source
    }

    /// When people speak. With a good index this needs no more reading at all.
    pub async fn speech(&self) -> Result<SpeechTimeline, ReaderError> {
        let tracks = self.dialogue_tracks();
        let Some(track) = tracks
            .iter()
            .find(|track| track.has_text())
            .or_else(|| tracks.first())
        else {
            if self.tracks.iter().all(|track| track.partial) {
                return Err(ReaderError::NoSubtitleTrack);
            }
            return self.sample_speech().await;
        };
        let cues = self.cues_of(track);
        let with_duration = cues.iter().filter(|cue| cue.duration.is_some()).count();
        let spans = if with_duration * 10 < cues.len() * 8
            && track.codec == Codec::Pgs
            && cues.iter().all(|cue| cue.in_cluster.is_some())
        {
            let blocks = self.read_blocks(track, PICTURE_BLOCK_HEAD, false).await?;
            let events = blocks.iter().map(|block| {
                let payload = track.unpack(&block.payload);
                (self.millis(block.cue.time), pgs_shows_something(&payload))
            });
            spans_of_pictures(events)
        } else {
            let events = cues.iter().map(|cue| {
                (
                    self.millis(cue.time),
                    cue.duration.map(|duration| self.millis(duration)),
                )
            });
            spans_with_durations(events)
        };
        if spans.is_empty() {
            return Err(ReaderError::NoSubtitleTrack);
        }
        Ok(SpeechTimeline::complete(spans))
    }

    /// The whole text of the best track, by order of `languages`.
    pub async fn text(&self, languages: &[Language]) -> Result<SubtitleTrack, ReaderError> {
        let rank = |language: Language| {
            languages
                .iter()
                .position(|wanted| *wanted == language)
                .unwrap_or(usize::MAX)
        };
        if !self
            .tracks
            .iter()
            .any(|track| track.has_text() && !track.partial)
        {
            return Err(ReaderError::NoSubtitleTrack);
        }
        let (track, language) = self
            .dialogue_tracks()
            .into_iter()
            .filter(|track| track.has_text())
            .filter_map(|track| Some((track, track.language?)))
            .min_by_key(|(_, language)| rank(*language))
            .ok_or(ReaderError::TextOutOfReach(
                "its index does not list the subtitles",
            ))?;
        if self
            .cues_of(track)
            .iter()
            .any(|cue| cue.in_cluster.is_none())
        {
            return Err(ReaderError::TextOutOfReach(
                "its index is not precise enough",
            ));
        }

        let blocks = self.read_blocks(track, TEXT_BLOCK, true).await?;
        let events = blocks.iter().map(|block| {
            let duration = block.duration.or(block.cue.duration);
            (
                self.millis(block.cue.time),
                duration.map(|duration| self.millis(duration)),
            )
        });
        let cues = spans_with_durations_for_each(events)
            .zip(&blocks)
            .filter_map(|(span, block)| {
                let bytes = track.unpack(&block.payload);
                let text = String::from_utf8_lossy(&bytes);
                let text = match track.codec {
                    Codec::Ass => ass::block_text(&text)?,
                    _ => clean_srt_text(&text),
                };
                Cue::new(span?, text).ok()
            })
            .collect();
        SubtitleTrack::new(language, cues)
            .map(SubtitleTrack::without_repeats)
            .map_err(|_| ReaderError::NoSubtitleTrack)
    }

    /// Indexed tracks that cover all dialogue, the fullest first.
    fn dialogue_tracks(&self) -> Vec<&SubtitleTrackInfo> {
        // Pictures need two blocks for each text: one to show it, one to clear it.
        let texts = |track: &SubtitleTrackInfo| {
            let blocks = self.cues_of(track).len();
            if track.codec == Codec::Pgs {
                blocks / 2
            } else {
                blocks
            }
        };
        let mut tracks: Vec<&SubtitleTrackInfo> = self
            .tracks
            .iter()
            .filter(|track| !track.partial && texts(track) > 0)
            .collect();
        // Tracks for foreign parts are not always marked, but they are short.
        let most = tracks.iter().map(|track| texts(track)).max().unwrap_or(0);
        tracks.retain(|track| texts(track) * 2 >= most);
        tracks.sort_by_key(|track| std::cmp::Reverse(texts(track)));
        tracks
    }

    fn cues_of(&self, track: &SubtitleTrackInfo) -> &[CueEntry] {
        self.cues.get(&track.number).map_or(&[], Vec::as_slice)
    }

    pub(super) const fn millis(&self, ticks: u64) -> u64 {
        ticks.saturating_mul(self.nanos_per_tick) / 1_000_000
    }

    /// Reads the payload of a top-level element.
    async fn read_element(&self, position: u64, id: u32) -> Result<Vec<u8>, ReaderError> {
        const FIRST_READ: u64 = 4 * KIB;
        let start = self.segment.saturating_add(position);
        let first = self
            .source
            .read(start..start.saturating_add(FIRST_READ))
            .await?;
        let element = Element::parse(&first)
            .filter(|element| element.id == id)
            .ok_or_else(|| malformed("the list of contents points to the wrong place"))?;
        let size = element
            .size
            .filter(|size| *size <= MAX_ELEMENT)
            .ok_or_else(|| malformed("a header element is too large"))?;
        let mut payload = element.data.to_vec();
        let missing = size - payload.len() as u64;
        if missing > 0 {
            let from = start + element.header_len as u64 + payload.len() as u64;
            payload.extend(self.source.read(from..from + missing).await?);
        }
        Ok(payload)
    }

    /// Fetches every indexed block of a track, in order of time.
    async fn read_blocks(
        &self,
        track: &SubtitleTrackInfo,
        expected_size: u64,
        whole: bool,
    ) -> Result<Vec<FoundBlock>, ReaderError> {
        let mut places: Vec<PlacedCue> = self
            .cues_of(track)
            .iter()
            .filter_map(|cue| {
                let place = self
                    .segment
                    .checked_add(cue.cluster)?
                    .checked_add(cue.in_cluster?)?;
                // Also keeps the sums below far from overflowing.
                (place < self.source.len()).then_some((place, *cue))
            })
            .collect();
        places.sort_by_key(|(place, _)| *place);
        let wanted = places.len();

        let mut groups: Vec<(Range<u64>, Vec<PlacedCue>)> = Vec::new();
        for (place, cue) in places {
            let range = place + MIN_CLUSTER_HEADER..place + MAX_CLUSTER_HEADER + expected_size;
            match groups.last_mut() {
                Some((group, members)) if range.start <= group.end + MERGE_GAP => {
                    group.end = group.end.max(range.end);
                    members.push((place, cue));
                }
                _ => groups.push((range, vec![(place, cue)])),
            }
        }
        let mut blocks: Vec<FoundBlock> = stream::iter(groups)
            .map(|(range, members)| self.read_group(track, range, members, whole))
            .buffer_unordered(PARALLEL)
            .try_concat()
            .await?;
        // A few misses are tolerable. More would leave holes in a translation.
        if blocks.len() * 50 < wanted * 49 {
            return Err(malformed("the index points to the wrong places"));
        }
        blocks.sort_by_key(|block| (block.cue.time, block.cue.cluster, block.cue.in_cluster));
        Ok(blocks)
    }

    async fn read_group(
        &self,
        track: &SubtitleTrackInfo,
        range: Range<u64>,
        members: Vec<PlacedCue>,
        whole: bool,
    ) -> Result<Vec<FoundBlock>, ReaderError> {
        let buffer = self.source.read(range.clone()).await?;
        let mut blocks = Vec::with_capacity(members.len());
        for (place, cue) in members {
            let Some((position, element)) = find_block(&buffer, range.start, place, track.number)
            else {
                continue;
            };
            let size = element.size.unwrap_or(u64::MAX);
            if whole && !element.is_complete() {
                if size > MAX_ELEMENT {
                    continue;
                }
                let start = range.start + position as u64;
                let bytes = self
                    .source
                    .read(start..start + element.header_len as u64 + size)
                    .await?;
                blocks.extend(Element::parse(&bytes).and_then(|e| found(&e, cue)));
            } else {
                blocks.extend(found(&element, cue));
            }
        }
        Ok(blocks)
    }
}

/// A cluster starts with four bytes of ID and one to eight bytes of size.
const MIN_CLUSTER_HEADER: u64 = 5;
const MAX_CLUSTER_HEADER: u64 = 12;

/// The index counts from the cluster's payload, and how long the cluster's
/// header is can only be seen by reading it. Trying the eight possibilities
/// saves that request: only the right one gives a block of the right track.
fn find_block(
    buffer: &[u8],
    buffer_start: u64,
    place: u64,
    track: u64,
) -> Option<(usize, Element<'_>)> {
    (MIN_CLUSTER_HEADER..=MAX_CLUSTER_HEADER).find_map(|header| {
        let position = usize::try_from((place + header).checked_sub(buffer_start)?).ok()?;
        let element = Element::parse(buffer.get(position..)?)?;
        let block = Block::parse(&element)?;
        (block.track == track && !block.payload.is_empty()).then_some((position, element))
    })
}

fn found(element: &Element<'_>, cue: CueEntry) -> Option<FoundBlock> {
    let block = Block::parse(element)?;
    Some(FoundBlock {
        cue,
        duration: block.duration,
        payload: block.payload.to_vec(),
    })
}

/// Shown until the next event, for events that either show or clear a picture.
pub(super) fn spans_of_pictures(events: impl Iterator<Item = (u64, bool)>) -> Vec<TimeSpan> {
    let events: Vec<(u64, bool)> = events.collect();
    events
        .iter()
        .enumerate()
        .filter(|(_, (_, shows))| *shows)
        .filter_map(|(index, (start, _))| {
            let end = events
                .get(index + 1)
                .map_or(start + ASSUMED_DURATION_MS, |next| next.0);
            TimeSpan::from_millis(*start, end).ok()
        })
        .collect()
}

pub(super) fn spans_with_durations(
    events: impl Iterator<Item = (u64, Option<u64>)>,
) -> Vec<TimeSpan> {
    spans_with_durations_for_each(events).flatten().collect()
}

/// One result per event. Without a duration, an event lasts until the next one,
/// but not longer than people usually need to read a line.
fn spans_with_durations_for_each(
    events: impl Iterator<Item = (u64, Option<u64>)>,
) -> impl Iterator<Item = Option<TimeSpan>> {
    let events: Vec<(u64, Option<u64>)> = events.collect();
    // From the back, because a hostile index can hold a million equal times.
    let mut next_starts = vec![None; events.len()];
    for index in (1..events.len()).rev() {
        let (start, next) = (events[index - 1].0, events[index].0);
        next_starts[index - 1] = if next > start {
            Some(next)
        } else {
            next_starts[index]
        };
    }
    events
        .into_iter()
        .zip(next_starts)
        .map(|((start, duration), next)| {
            let assumed = start + ASSUMED_DURATION_MS;
            let end = duration.map_or_else(
                || next.map_or(assumed, |next| next.min(assumed)),
                |duration| start.saturating_add(duration),
            );
            TimeSpan::from_millis(start, end).ok()
        })
}

pub(super) fn malformed(reason: &str) -> ReaderError {
    ReaderError::Malformed(reason.to_owned())
}
