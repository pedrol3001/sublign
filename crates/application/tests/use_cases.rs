//! The use cases against in-memory ports.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use sublign_application::{
    DeliverError, DeliverSubtitle, DeliveryKind, DeliveryRequest, ListSubtitles, Listing, Timing,
    TrackTranslator, Unsynced, VideoAccess,
    ports::{
        AnimeCatalog, CacheError, CacheLifetime, CandidateRef, EmbeddedTrackReader, LibraryError,
        NumberedText, ReaderError, SearchQuery, SourceError, SubtitleCache, SubtitleCandidate,
        SubtitleSource, TranslationBatch, TranslationBudget, Translator, TranslatorError,
        VideoLibrary, VideoLocation,
    },
};
use sublign_domain::{
    subtitle::{Cue, Language, SubtitleTrack, TimeSpan},
    sync::SpeechTimeline,
    video::{ContentId, Episode, ImdbId, ReleaseName, VideoIdentity},
};

const PT: Language = Language::PORTUGUESE_BRAZIL;
const EN: Language = Language::ENGLISH;
const PLAYING: &str = "Show.S01E02.1080p.WEB.H264-CAKES.mkv";

/// Irregular cues, so that only one offset fits.
fn track(language: Language, offset: u64) -> SubtitleTrack {
    let mut start = 10_000 + offset;
    let cues = (0..200_u64)
        .map(|i| {
            start += 2_500 + (i * 7_919) % 6_100;
            let span = TimeSpan::from_millis(start, start + 900 + (i * 4_441) % 1_500).unwrap();
            Cue::new(span, format!("line {i}")).unwrap()
        })
        .collect();
    SubtitleTrack::new(language, cues).unwrap()
}

fn playing() -> VideoIdentity {
    VideoIdentity::new("tt0903747:1:2".parse().unwrap())
        .with_release(ReleaseName::new(PLAYING).ok())
        .with_size(Some(1_000))
}

fn candidate(id: &str, language: Language, release: &str) -> SubtitleCandidate {
    SubtitleCandidate {
        reference: CandidateRef {
            source: "fake".into(),
            id: id.into(),
            language,
            episode: Some(Episode::new(1, 2)),
        },
        release: ReleaseName::new(release).unwrap(),
        hash_match: false,
        hearing_impaired: false,
        forced: false,
        machine_translated: false,
        downloads: 0,
    }
}

#[derive(Default)]
struct FakeSource {
    found: Vec<SubtitleCandidate>,
    search_takes: Duration,
    search_error: Option<SourceError>,
    fetches: AtomicUsize,
    searches: Mutex<Vec<SearchQuery>>,
}

#[async_trait]
impl SubtitleSource for FakeSource {
    fn name(&self) -> &'static str {
        "fake"
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<SubtitleCandidate>, SourceError> {
        self.searches.lock().unwrap().push(query.clone());
        tokio::time::sleep(self.search_takes).await;
        self.search_error
            .clone()
            .map_or_else(|| Ok(self.found.clone()), Err)
    }

    async fn fetch(&self, candidate: &CandidateRef) -> Result<SubtitleTrack, SourceError> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(5)).await;
        match candidate.id.as_str() {
            "gone" => Err(SourceError::NotFound),
            _ => Ok(track(candidate.language, 12_000)),
        }
    }
}

#[derive(Default)]
struct MemoryCache(Mutex<HashMap<String, (SubtitleTrack, CacheLifetime)>>);

impl MemoryCache {
    fn lifetimes(&self, part: &str) -> Vec<CacheLifetime> {
        let entries = self.0.lock().unwrap();
        entries
            .iter()
            .filter(|(key, _)| key.contains(part))
            .map(|(_, (_, l))| *l)
            .collect()
    }
}

#[async_trait]
impl SubtitleCache for MemoryCache {
    async fn get(&self, key: &str, _: Language) -> Result<Option<SubtitleTrack>, CacheError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(key)
            .map(|(track, _)| track.clone()))
    }

    async fn put(
        &self,
        key: &str,
        track: &SubtitleTrack,
        lifetime: CacheLifetime,
    ) -> Result<(), CacheError> {
        self.0
            .lock()
            .unwrap()
            .insert(key.to_owned(), (track.clone(), lifetime));
        Ok(())
    }
}

struct FakeVideo {
    located: Result<Option<VideoLocation>, LibraryError>,
    text: Result<SubtitleTrack, ReaderError>,
}

impl FakeVideo {
    fn with_english_text() -> Self {
        Self {
            located: Ok(Some(VideoLocation::new("https://video".into(), 1_000))),
            text: Ok(track(EN, 0)),
        }
    }
}

#[async_trait]
impl VideoLibrary for FakeVideo {
    async fn locate(&self, _: &VideoIdentity) -> Result<Option<VideoLocation>, LibraryError> {
        self.located.clone()
    }
}

#[async_trait]
impl EmbeddedTrackReader for FakeVideo {
    async fn speech(&self, _: &VideoLocation) -> Result<SpeechTimeline, ReaderError> {
        Ok(SpeechTimeline::from(&track(EN, 0)))
    }

    async fn text(&self, _: &VideoLocation, _: &[Language]) -> Result<SubtitleTrack, ReaderError> {
        self.text.clone()
    }
}

#[derive(Default)]
struct FakeTranslator(AtomicUsize);

#[async_trait]
impl Translator for FakeTranslator {
    async fn translate(
        &self,
        batch: &TranslationBatch,
    ) -> Result<Vec<NumberedText>, TranslatorError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let translate = |t: &NumberedText| NumberedText {
            number: t.number,
            text: format!("pt {}", t.text),
        };
        Ok(batch.texts.iter().map(translate).collect())
    }
}

struct Unlimited;

#[async_trait]
impl TranslationBudget for Unlimited {
    async fn try_spend(&self, _: u64) -> bool {
        true
    }
}

struct Setup {
    source: Arc<FakeSource>,
    cache: Arc<MemoryCache>,
    translator: Arc<FakeTranslator>,
    deliver: DeliverSubtitle,
}

fn setup(video: Option<FakeVideo>) -> Setup {
    let source = Arc::new(FakeSource::default());
    let cache = Arc::new(MemoryCache::default());
    let translator = Arc::new(FakeTranslator::default());
    let video = video
        .map(Arc::new)
        .map(|video| VideoAccess::new(video.clone(), video));
    let deliver = DeliverSubtitle::new(
        vec![source.clone()],
        cache.clone(),
        video,
        Some(TrackTranslator::new(
            translator.clone(),
            Arc::new(Unlimited),
        )),
        vec![PT, EN],
        Duration::from_secs(30),
    );
    Setup {
        source,
        cache,
        translator,
        deliver,
    }
}

fn request(kind: DeliveryKind) -> DeliveryRequest {
    DeliveryRequest {
        video: playing(),
        kind,
    }
}

fn reference(id: &str, language: Language) -> CandidateRef {
    candidate(id, language, "x").reference
}

async fn list(source: FakeSource, video: &VideoIdentity, sync: bool, translate: bool) -> Listing {
    ListSubtitles::new(
        vec![Arc::new(source)],
        None,
        vec![PT, EN],
        Duration::from_secs(5),
    )
    .with_abilities(sync, translate)
    .execute(video)
    .await
}

fn labels(listing: &Listing) -> Vec<&str> {
    listing
        .offers
        .iter()
        .map(|offer| offer.label.as_str())
        .collect()
}

fn a_few_uploads() -> FakeSource {
    let forced = SubtitleCandidate {
        forced: true,
        ..candidate("f", PT, "Show.S01E02.1080p.WEB.H264-CAKES")
    };
    let sdh = SubtitleCandidate {
        hearing_impaired: true,
        ..candidate("e1", EN, "Show.S01E02.720p.WEB.H264-CAKES")
    };
    FakeSource {
        found: vec![
            candidate("p1", PT, "Show.S01E02.720p.HDTV.x264-AAA"),
            candidate("p2", PT, "Show.S01E02.1080p.WEB.H264-CAKES"),
            candidate("p3", PT, "Show.S01E02.1080p.WEB.h264-BBB"),
            candidate("p4", PT, "Show.S01E03.1080p.WEB.H264-CAKES"),
            candidate("p5", PT, "show.s01e02.1080p.web.h264-cakes"),
            forced,
            sdh,
        ],
        ..FakeSource::default()
    }
}

#[tokio::test]
async fn the_list_is_short_ranked_and_honest() {
    let listing = list(a_few_uploads(), &playing(), true, true).await;
    assert!(listing.complete);
    assert_eq!(
        labels(&listing),
        [
            "Auto-sync · Show.S01E02.1080p.WEB.H264-CAKES",
            "Auto-sync · Show.S01E02.1080p.WEB.h264-BBB",
            "As uploaded · Show.S01E02.1080p.WEB.H264-CAKES",
            "AI translation",
            "Auto-sync · Show.S01E02.720p.WEB.H264-CAKES [SDH]",
            "As uploaded · Show.S01E02.720p.WEB.H264-CAKES [SDH]",
        ]
    );
}

#[tokio::test]
async fn syncing_is_only_offered_when_the_file_is_known() {
    let unnamed = VideoIdentity::new("tt0903747:1:2".parse().unwrap());
    let listing = list(a_few_uploads(), &unnamed, true, false).await;
    assert!(
        labels(&listing)
            .iter()
            .all(|label| label.starts_with("As uploaded"))
    );
    assert_eq!(
        listing
            .offers
            .iter()
            .filter(|o| o.request.language() == PT)
            .count(),
        3
    );
}

#[tokio::test]
async fn translation_is_offered_when_nothing_else_exists() {
    let listing = list(FakeSource::default(), &playing(), true, true).await;
    assert_eq!(labels(&listing), ["AI translation"]);
    let listing = list(FakeSource::default(), &playing(), false, true).await;
    assert!(listing.offers.is_empty(), "there is no text to translate");
}

#[tokio::test(start_paused = true)]
async fn slow_and_failing_sources_do_not_fail_the_list() {
    let slow: Arc<dyn SubtitleSource> = Arc::new(FakeSource {
        search_takes: Duration::from_mins(1),
        ..a_few_uploads()
    });
    let broken: Arc<dyn SubtitleSource> = Arc::new(FakeSource {
        search_error: Some(SourceError::RateLimited),
        ..a_few_uploads()
    });
    let good: Arc<dyn SubtitleSource> = Arc::new(a_few_uploads());
    let started = tokio::time::Instant::now();
    let listing = ListSubtitles::new(
        vec![slow, broken, good],
        None,
        vec![PT],
        Duration::from_secs(5),
    )
    .execute(&playing())
    .await;
    assert_eq!(listing.offers.len(), 3);
    assert!(!listing.complete);
    assert_eq!(started.elapsed().as_secs(), 5);
}

#[tokio::test]
async fn a_kitsu_id_is_searched_only_when_its_title_is_known() {
    struct OneAnime;
    impl AnimeCatalog for OneAnime {
        fn to_imdb(&self, content: ContentId) -> Option<(ImdbId, Option<Episode>)> {
            (content.to_string() == "kitsu:1:2")
                .then(|| ("tt0903747".parse().unwrap(), Some(Episode::new(1, 2))))
        }
    }
    let source = Arc::new(a_few_uploads());
    let use_case = ListSubtitles::new(
        vec![source.clone()],
        Some(Arc::new(OneAnime)),
        vec![PT],
        Duration::from_secs(5),
    );
    let video = |id: &str| VideoIdentity::new(id.parse().unwrap());
    assert!(
        use_case
            .execute(&video("kitsu:9:2"))
            .await
            .offers
            .is_empty()
    );
    assert!(source.searches.lock().unwrap().is_empty());
    assert!(
        !use_case
            .execute(&video("kitsu:1:2"))
            .await
            .offers
            .is_empty()
    );
    assert_eq!(
        source.searches.lock().unwrap()[0].episode,
        Some(Episode::new(1, 2))
    );
}

#[tokio::test]
async fn a_shifted_subtitle_is_fitted_to_the_video_and_remembered() {
    let setup = setup(Some(FakeVideo::with_english_text()));
    let wanted = request(DeliveryKind::Synced(reference("1", PT)));
    let delivery = setup.deliver.execute(wanted.clone()).await.unwrap();
    assert!(
        matches!(delivery.timing, Timing::Synced(_)),
        "{:?}",
        delivery.timing
    );
    assert!(delivery.is_final());
    assert_eq!(delivery.track, track(PT, 0));

    let again = setup.deliver.execute(wanted).await.unwrap();
    assert_eq!(again.track, delivery.track);
    assert_eq!(setup.source.fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn simultaneous_requests_download_once() {
    let setup = setup(Some(FakeVideo::with_english_text()));
    let wanted = request(DeliveryKind::Synced(reference("1", PT)));
    let calls = (0..5).map(|_| setup.deliver.execute(wanted.clone()));
    let results = futures::future::join_all(calls).await;
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(setup.source.fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn without_a_reference_the_upload_is_delivered_unchanged() {
    let cases = [
        (None, false),
        (Some(Ok(None)), true),
        (Some(Err(LibraryError::RateLimited)), true),
    ];
    for (located, temporary) in cases {
        let video = located.map(|located| FakeVideo {
            located,
            ..FakeVideo::with_english_text()
        });
        let setup = setup(video);
        let wanted = request(DeliveryKind::Synced(reference("1", PT)));
        let delivery = setup.deliver.execute(wanted).await.unwrap();
        assert_eq!(
            delivery.timing,
            Timing::Unsynced(Unsynced::NoReference { temporary })
        );
        assert_eq!(delivery.track, track(PT, 12_000));
        let expected = if temporary {
            CacheLifetime::Short
        } else {
            CacheLifetime::Long
        };
        assert_eq!(setup.cache.lifetimes("|synced|"), [expected]);
    }
}

#[tokio::test]
async fn the_videos_own_text_is_translated() {
    let setup = setup(Some(FakeVideo::with_english_text()));
    let wanted = request(DeliveryKind::Translated {
        to: PT,
        fallback: None,
    });
    let delivery = setup.deliver.execute(wanted).await.unwrap();
    assert_eq!(delivery.timing, Timing::FromVideo);
    assert_eq!(delivery.track.cues()[7].text(), "pt line 7");
    assert_eq!(
        delivery.track.cues()[7].span(),
        track(EN, 0).cues()[7].span()
    );
}

#[tokio::test]
async fn text_already_in_the_wanted_language_is_not_paid_for() {
    let video = FakeVideo {
        text: Ok(track(PT, 0)),
        ..FakeVideo::with_english_text()
    };
    let setup = setup(Some(video));
    let wanted = request(DeliveryKind::Translated {
        to: PT,
        fallback: None,
    });
    assert_eq!(
        setup.deliver.execute(wanted).await.unwrap().track,
        track(PT, 0)
    );
    assert_eq!(setup.translator.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_download_is_translated_and_synced_when_the_video_has_no_text() {
    let video = FakeVideo {
        text: Err(ReaderError::NoSubtitleTrack),
        ..FakeVideo::with_english_text()
    };
    let setup = setup(Some(video));
    let fallback = Some(reference("1", EN));
    let wanted = request(DeliveryKind::Translated { to: PT, fallback });
    let delivery = setup.deliver.execute(wanted).await.unwrap();
    assert!(matches!(delivery.timing, Timing::Synced(_)));
    assert_eq!(delivery.track.cues()[3].text(), "pt line 3");
    assert_eq!(
        delivery.track.cues()[3].span(),
        track(EN, 0).cues()[3].span()
    );

    let nothing = request(DeliveryKind::Translated {
        to: EN,
        fallback: None,
    });
    assert!(matches!(
        setup.deliver.execute(nothing).await,
        Err(DeliverError::NothingToTranslate(_))
    ));
}

#[tokio::test]
async fn failures_are_reported_and_not_remembered() {
    let setup = setup(None);
    let gone = request(DeliveryKind::AsUploaded(reference("gone", PT)));
    let result = setup.deliver.execute(gone).await;
    assert_eq!(
        result.unwrap_err(),
        DeliverError::Source(SourceError::NotFound)
    );
    let elsewhere = CandidateRef {
        source: "other".into(),
        ..reference("1", PT)
    };
    let result = setup
        .deliver
        .execute(request(DeliveryKind::AsUploaded(elsewhere)))
        .await;
    assert_eq!(
        result.unwrap_err(),
        DeliverError::UnknownSource("other".into())
    );
    assert!(setup.cache.0.lock().unwrap().is_empty());
}
