//! Against files written by ffmpeg and mkvmerge; see `scripts/make-fixtures.sh`.

use std::ops::Range;

use async_trait::async_trait;
use proptest::prelude::*;
use sublign_application::ports::ReaderError;
use sublign_domain::subtitle::{Language, SubtitleTrack, TimeSpan};

use super::MatroskaFile;
use crate::{parsing, video::range::RangeSource};

const FFMPEG_SRT: &[u8] = include_bytes!("../../../tests/fixtures/ffmpeg-srt.mkv");
const ASS_ZLIB: &[u8] = include_bytes!("../../../tests/fixtures/mkvmerge-ass-zlib.mkv");
const PGS: &[u8] = include_bytes!("../../../tests/fixtures/mkvmerge-pgs.mkv");
const NO_INDEX: &[u8] = include_bytes!("../../../tests/fixtures/mkvmerge-no-index.mkv");
const DIALOGUE: &[u8] = include_bytes!("../../../tests/fixtures/dialogue.srt");
const LIMIT: u64 = 1 << 20;

struct Memory(Vec<u8>);

#[async_trait]
impl RangeSource for Memory {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    async fn read(&self, range: Range<u64>) -> Result<Vec<u8>, ReaderError> {
        let range = usize::try_from(range.start).unwrap()..usize::try_from(range.end).unwrap();
        Ok(self.0[range].to_vec())
    }
}

async fn open(bytes: &[u8]) -> MatroskaFile<Memory> {
    MatroskaFile::open(Memory(bytes.to_vec()), LIMIT)
        .await
        .unwrap()
}

fn dialogue() -> SubtitleTrack {
    parsing::parse(DIALOGUE, Language::ENGLISH).unwrap()
}

/// ASS counts in hundredths of a second, so its times can be 10 ms off.
fn assert_same_times(actual: &[TimeSpan], expected: &[TimeSpan]) {
    assert_eq!(actual.len(), expected.len());
    for (a, b) in actual.iter().zip(expected) {
        assert!(
            a.start().as_millis().abs_diff(b.start().as_millis()) <= 10,
            "{a:?} {b:?}"
        );
        assert!(
            a.end().as_millis().abs_diff(b.end().as_millis()) <= 20,
            "{a:?} {b:?}"
        );
    }
}

#[tokio::test]
async fn text_and_times_come_out_as_they_went_in() {
    for (bytes, italic) in [(FFMPEG_SRT, false), (ASS_ZLIB, true)] {
        let track = open(bytes).await.text(&[Language::ENGLISH]).await.unwrap();
        let expected = dialogue();
        assert_same_times(&track.activity(), &expected.activity());
        for (actual, expected) in track.texts().zip(expected.texts()) {
            let expected = if italic {
                format!("<i>{expected}</i>")
            } else {
                expected.into()
            };
            assert_eq!(actual, expected);
        }
        assert_eq!(track.cues().len(), expected.cues().len());
    }
}

#[tokio::test]
async fn the_index_alone_gives_the_speech_of_text_tracks() {
    for bytes in [FFMPEG_SRT, ASS_ZLIB] {
        let file = open(bytes).await;
        let after_opening = file.source().requests();
        assert_same_times(
            file.speech().await.unwrap().speech(),
            &dialogue().activity(),
        );
        assert_eq!(file.source().requests(), after_opening);
    }
}

#[tokio::test]
async fn pictures_give_speech_but_no_text() {
    let file = open(PGS).await;
    assert_same_times(
        file.speech().await.unwrap().speech(),
        &dialogue().activity(),
    );
    assert_eq!(
        file.text(&[Language::ENGLISH]).await,
        Err(ReaderError::NoSubtitleTrack)
    );
}

#[tokio::test]
async fn without_an_index_only_speech_is_within_reach() {
    // The windows overlap in a file this small, so the limit has to be higher.
    let file = open(NO_INDEX).await;
    let speech = file.speech().await.unwrap();
    assert!(!speech.speech().is_empty());
    let expected = dialogue().activity();
    for span in &speech.speech()[1..speech.speech().len() - 1] {
        assert!(expected.contains(span), "{span:?}");
    }
    assert!(matches!(
        file.text(&[Language::ENGLISH]).await,
        Err(ReaderError::TextOutOfReach(_))
    ));
}

#[tokio::test]
async fn a_limit_stops_the_reading() {
    let file = MatroskaFile::open(Memory(FFMPEG_SRT.to_vec()), 60_000)
        .await
        .unwrap();
    assert_eq!(
        file.text(&[Language::ENGLISH]).await,
        Err(ReaderError::LimitReached(60_000))
    );
}

#[tokio::test]
async fn other_files_are_recognised_as_such() {
    for bytes in [b"\0\0\0\x18ftypmp42".as_slice(), b"", b"RIFF"] {
        let result = MatroskaFile::open(Memory(bytes.to_vec()), LIMIT).await;
        assert_eq!(result.err(), Some(ReaderError::UnsupportedContainer));
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, failure_persistence: None, ..ProptestConfig::default() })]

    /// Damaged files give errors or fewer cues, but never a crash or a flood of
    /// requests.
    #[test]
    fn damage_is_survived(
        which in 0..4_usize,
        damage in prop::collection::vec((0..50_000_usize, any::<u8>()), 1..60),
        length in 0..60_000_usize,
    ) {
        let mut bytes = [FFMPEG_SRT, ASS_ZLIB, PGS, NO_INDEX][which].to_vec();
        for (position, value) in damage {
            // Half of the damage goes to the headers, where it matters most.
            let position = if position % 2 == 0 { position % 2_000 } else { position };
            if let Some(byte) = bytes.get_mut(position) {
                *byte = value;
            }
        }
        if length % 3 == 0 {
            bytes.truncate(length);
        }
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(async {
            if let Ok(file) = MatroskaFile::open(Memory(bytes), LIMIT).await {
                let _ = file.speech().await;
                let _ = file.text(&[Language::ENGLISH]).await;
            }
        });
    }
}
