use std::{fmt, sync::Arc, time::Duration};

use sublign_domain::{
    subtitle::{Language, SubtitleTrack},
    sync::{Aligner, Alignment, Confidence, SpeechTimeline},
    video::VideoIdentity,
};
use tokio::sync::Semaphore;

use crate::{
    DeliveryKind, DeliveryRequest, TrackTranslator, TranslationError, VideoAccess,
    ports::{CacheLifetime, CandidateRef, SourceError, SubtitleCache, SubtitleSource},
    single_flight::SingleFlight,
    translate_track::Translated,
    video_access::VideoAccessError,
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeliverError {
    #[error("the source `{0}` is not configured")]
    UnknownSource(String),
    #[error("the subtitle could not be downloaded: {0}")]
    Source(#[from] SourceError),
    #[error("translation is not configured")]
    TranslationDisabled,
    #[error("there is no text to translate: {0}")]
    NothingToTranslate(VideoAccessError),
    #[error("the translation failed: {0}")]
    Translation(#[from] TranslationError),
    #[error("making the subtitle took too long")]
    TimedOut,
    #[error("an internal error, see the log")]
    Internal,
}

/// Why a subtitle was delivered with the timing it was uploaded with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unsynced {
    /// The video could not be read, perhaps only for now.
    NoReference { temporary: bool },
    /// No timing fitted well enough to risk a change.
    NotConvincing(Confidence),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Timing {
    /// Nobody asked for a change.
    AsUploaded,
    Synced(Confidence),
    /// The uploaded timing was already right.
    AlreadyFits(Confidence),
    Unsynced(Unsynced),
    /// The text came out of the video, and its timing with it.
    FromVideo,
    /// Made earlier. What happened then is in the log.
    Cached,
}

impl Timing {
    /// Whether trying again later could not give anything better.
    const fn is_final(self) -> bool {
        !matches!(
            self,
            Self::Unsynced(Unsynced::NoReference { temporary: true })
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub track: SubtitleTrack,
    pub timing: Timing,
    /// Cues that kept their original words because no translation came back.
    pub untranslated: usize,
}

impl Delivery {
    const fn new(track: SubtitleTrack, timing: Timing) -> Self {
        Self {
            track,
            timing,
            untranslated: 0,
        }
    }

    pub const fn is_final(&self) -> bool {
        self.timing.is_final() && self.untranslated == 0
    }
}

type Flights = SingleFlight<Result<Arc<Delivery>, DeliverError>>;

/// Makes the subtitle that the viewer picked: downloads it, fits it to the video
/// or translates it, and remembers the result.
pub struct DeliverSubtitle {
    worker: Arc<Worker>,
    flights: Flights,
}

struct Worker {
    sources: Vec<Arc<dyn SubtitleSource>>,
    cache: Arc<dyn SubtitleCache>,
    video: Option<VideoAccess>,
    translator: Option<TrackTranslator>,
    languages: Vec<Language>,
    aligner: Aligner,
    slots: Semaphore,
    deadline: Duration,
}

/// Subtitles made at the same time. One viewer needs one; the rest is margin,
/// and the limit keeps anyone who finds the address from starting hundreds.
const AT_ONCE: usize = 4;

impl fmt::Debug for DeliverSubtitle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeliverSubtitle").finish_non_exhaustive()
    }
}

impl DeliverSubtitle {
    pub fn new(
        sources: Vec<Arc<dyn SubtitleSource>>,
        cache: Arc<dyn SubtitleCache>,
        video: Option<VideoAccess>,
        translator: Option<TrackTranslator>,
        languages: Vec<Language>,
        deadline: Duration,
    ) -> Self {
        let worker = Worker {
            sources,
            cache,
            video,
            translator,
            languages,
            aligner: Aligner::default(),
            slots: Semaphore::new(AT_ONCE),
            deadline,
        };
        Self {
            worker: Arc::new(worker),
            flights: SingleFlight::new(),
        }
    }

    pub async fn execute(&self, request: DeliveryRequest) -> Result<Arc<Delivery>, DeliverError> {
        let worker = Arc::clone(&self.worker);
        self.flights
            .run(request.cache_key(), move || async move {
                let Ok(_slot) = worker.slots.acquire().await else {
                    return Err(DeliverError::Internal);
                };
                tokio::time::timeout(worker.deadline, worker.deliver(&request))
                    .await
                    .unwrap_or(Err(DeliverError::TimedOut))
                    .map(Arc::new)
            })
            .await
            .unwrap_or(Err(DeliverError::Internal))
    }
}

impl Worker {
    async fn deliver(&self, request: &DeliveryRequest) -> Result<Delivery, DeliverError> {
        if let DeliveryKind::AsUploaded(candidate) = &request.kind {
            return Ok(Delivery::new(
                self.download(candidate).await?,
                Timing::AsUploaded,
            ));
        }
        let (key, video) = (request.cache_key(), &request.video);
        if let Some(track) = self.cached(&key, request.language()).await {
            return Ok(Delivery::new(track, Timing::Cached));
        }
        let delivery = match &request.kind {
            DeliveryKind::AsUploaded(candidate) | DeliveryKind::Synced(candidate) => {
                self.sync(video, self.download(candidate).await?).await
            }
            DeliveryKind::Translated { to, fallback } => {
                self.translate(video, *to, fallback.as_ref()).await?
            }
        };
        tracing::info!(
            content = %video.content(),
            timing = ?delivery.timing,
            untranslated = delivery.untranslated,
            "made a subtitle"
        );
        self.remember(&key, &delivery.track, lifetime(delivery.is_final()))
            .await;
        Ok(delivery)
    }

    /// Never fails: a subtitle with its uploaded timing is better than none.
    async fn sync(&self, video: &VideoIdentity, track: SubtitleTrack) -> Delivery {
        let reference = match self.speech(video).await {
            Ok(reference) => reference,
            Err(unsynced) => return Delivery::new(track, Timing::Unsynced(unsynced)),
        };
        let aligner = self.aligner.clone();
        // Heavy enough to hold up other requests on a small computer.
        tokio::task::spawn_blocking(move || align(&aligner, &reference, track))
            .await
            .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
    }

    async fn speech(&self, video: &VideoIdentity) -> Result<SpeechTimeline, Unsynced> {
        let Some(access) = &self.video else {
            tracing::warn!("cannot sync: no video library is configured");
            return Err(Unsynced::NoReference { temporary: false });
        };
        access.speech(video).await.map_err(|error| {
            tracing::warn!(%error, content = %video.content(), "cannot sync: no timing reference");
            Unsynced::NoReference {
                temporary: error.is_temporary(),
            }
        })
    }

    async fn translate(
        &self,
        video: &VideoIdentity,
        to: Language,
        fallback: Option<&CandidateRef>,
    ) -> Result<Delivery, DeliverError> {
        let translator = self
            .translator
            .as_ref()
            .ok_or(DeliverError::TranslationDisabled)?;
        let embedded = match &self.video {
            Some(access) => access.text(video, &self.languages).await,
            None => Err(VideoAccessError::NotInLibrary),
        };
        match (embedded, fallback) {
            (Ok(track), _) if track.language() == to => Ok(Delivery::new(track, Timing::FromVideo)),
            (Ok(track), _) => {
                let Translated {
                    track,
                    untranslated,
                } = translator.translate(&track, to).await?;
                Ok(Delivery {
                    track,
                    timing: Timing::FromVideo,
                    untranslated,
                })
            }
            (Err(error), None) => Err(DeliverError::NothingToTranslate(error)),
            (Err(error), Some(candidate)) => {
                tracing::info!(%error, source = candidate.source, "translating a download instead");
                let translated = self.translate_download(translator, candidate, to).await?;
                let synced = self.sync(video, translated.track).await;
                Ok(Delivery {
                    untranslated: translated.untranslated,
                    ..synced
                })
            }
        }
    }

    /// Kept apart from the synced result, so that a video that cannot be read
    /// right now does not mean paying for the same translation again.
    async fn translate_download(
        &self,
        translator: &TrackTranslator,
        candidate: &CandidateRef,
        to: Language,
    ) -> Result<Translated, DeliverError> {
        let key = format!("{}|to {to}", candidate.cache_key());
        if let Some(track) = self.cached(&key, to).await {
            return Ok(Translated {
                track,
                untranslated: 0,
            });
        }
        let translated = translator
            .translate(&self.download(candidate).await?, to)
            .await?;
        self.remember(
            &key,
            &translated.track,
            lifetime(translated.untranslated == 0),
        )
        .await;
        Ok(translated)
    }

    async fn download(&self, candidate: &CandidateRef) -> Result<SubtitleTrack, DeliverError> {
        let key = candidate.cache_key();
        if let Some(track) = self.cached(&key, candidate.language).await {
            return Ok(track);
        }
        let source = self
            .sources
            .iter()
            .find(|source| source.name() == candidate.source)
            .ok_or_else(|| DeliverError::UnknownSource(candidate.source.clone()))?;
        let track = source.fetch(candidate).await?;
        // Downloads count against a small daily quota on some sites.
        self.remember(&key, &track, CacheLifetime::Long).await;
        Ok(track)
    }

    async fn cached(&self, key: &str, language: Language) -> Option<SubtitleTrack> {
        self.cache.get(key, language).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "reading the cache failed");
            None
        })
    }

    async fn remember(&self, key: &str, track: &SubtitleTrack, lifetime: CacheLifetime) {
        if let Err(error) = self.cache.put(key, track, lifetime).await {
            tracing::warn!(%error, "writing the cache failed");
        }
    }
}

const fn lifetime(is_final: bool) -> CacheLifetime {
    if is_final {
        CacheLifetime::Long
    } else {
        CacheLifetime::Short
    }
}

fn align(aligner: &Aligner, reference: &SpeechTimeline, track: SubtitleTrack) -> Delivery {
    let confidence = match aligner.align(reference, &track) {
        Alignment::AlreadyFits { confidence } => {
            return Delivery::new(track, Timing::AlreadyFits(confidence));
        }
        Alignment::Retime { map, confidence } => {
            tracing::info!(%map, %confidence, "found a new timing");
            if let Some(moved) = map.apply(&track) {
                return Delivery::new(moved, Timing::Synced(confidence));
            }
            confidence
        }
        Alignment::Unknown { confidence } => confidence,
    };
    tracing::warn!(%confidence, "cannot sync: no timing fits well enough");
    Delivery::new(track, Timing::Unsynced(Unsynced::NotConvincing(confidence)))
}
