use std::{fmt, sync::Arc, time::Duration};

use async_trait::async_trait;
use moka::future::Cache;
use sublign_application::ports::{EmbeddedTrackReader, ReaderError, VideoLocation};
use sublign_domain::{
    subtitle::{Language, SubtitleTrack},
    sync::SpeechTimeline,
};

use super::{http_range::HttpRangeSource, matroska::MatroskaFile};
use crate::http::HttpClient;

/// Reads the subtitle tracks of Matroska files over HTTP.
///
/// Speech timelines are kept for a while: several subtitles are usually tried
/// for the same video, and all of them are compared with the same timeline.
pub struct MatroskaTrackReader {
    client: HttpClient,
    max_bytes: u64,
    timelines: Cache<String, Arc<SpeechTimeline>>,
}

impl fmt::Debug for MatroskaTrackReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MatroskaTrackReader")
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl MatroskaTrackReader {
    /// Never reads more than `max_bytes` of one video for one question.
    pub fn new(client: HttpClient, max_bytes: u64) -> Self {
        let timelines = Cache::builder()
            .max_capacity(32)
            .time_to_live(Duration::from_hours(6))
            .build();
        Self {
            client,
            max_bytes,
            timelines,
        }
    }

    async fn open(
        &self,
        video: &VideoLocation,
    ) -> Result<MatroskaFile<HttpRangeSource>, ReaderError> {
        let source = HttpRangeSource::new(self.client.clone(), video.clone());
        MatroskaFile::open(source, self.max_bytes).await
    }
}

fn log_cost(what: &str, file: &MatroskaFile<HttpRangeSource>) {
    let source = file.source();
    tracing::info!(
        requests = source.requests(),
        bytes = source.bytes(),
        file_size = source.len(),
        "read the {what} of a video"
    );
}

#[async_trait]
impl EmbeddedTrackReader for MatroskaTrackReader {
    async fn speech(&self, video: &VideoLocation) -> Result<SpeechTimeline, ReaderError> {
        let read = async {
            let file = self.open(video).await?;
            let speech = file.speech().await;
            log_cost("speech timeline", &file);
            speech.map(Arc::new)
        };
        self.timelines
            .try_get_with_by_ref(video.secret_address(), read)
            .await
            .map(|timeline| (*timeline).clone())
            .map_err(|error: Arc<ReaderError>| (*error).clone())
    }

    async fn text(
        &self,
        video: &VideoLocation,
        languages: &[Language],
    ) -> Result<SubtitleTrack, ReaderError> {
        let file = self.open(video).await?;
        let text = file.text(languages).await;
        log_cost("subtitle text", &file);
        text
    }
}
