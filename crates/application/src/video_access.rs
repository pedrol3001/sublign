use std::sync::Arc;

use sublign_domain::{
    subtitle::{Language, SubtitleTrack},
    sync::SpeechTimeline,
    video::VideoIdentity,
};

use crate::ports::{EmbeddedTrackReader, LibraryError, ReaderError, VideoLibrary, VideoLocation};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VideoAccessError {
    #[error("the video is not in the library")]
    NotInLibrary,
    #[error("the library failed: {0}")]
    Library(#[from] LibraryError),
    #[error("the video could not be read: {0}")]
    Reader(#[from] ReaderError),
}

impl VideoAccessError {
    /// Whether another try later could work. A file will not change its format.
    pub(crate) const fn is_temporary(&self) -> bool {
        match self {
            // The player can ask before a fresh download shows up in the library.
            Self::NotInLibrary | Self::Library(_) => true,
            Self::Reader(error) => matches!(error, ReaderError::Unavailable(_)),
        }
    }
}

/// Finds the file being played and reads the subtitles inside it.
#[derive(Clone)]
pub struct VideoAccess {
    library: Arc<dyn VideoLibrary>,
    reader: Arc<dyn EmbeddedTrackReader>,
}

impl std::fmt::Debug for VideoAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoAccess").finish_non_exhaustive()
    }
}

impl VideoAccess {
    pub fn new(library: Arc<dyn VideoLibrary>, reader: Arc<dyn EmbeddedTrackReader>) -> Self {
        Self { library, reader }
    }

    /// Without a file name there is nothing to look for in the library.
    pub(crate) const fn can_identify(video: &VideoIdentity) -> bool {
        video.release().is_some()
    }

    pub(crate) async fn speech(
        &self,
        video: &VideoIdentity,
    ) -> Result<SpeechTimeline, VideoAccessError> {
        Ok(self.reader.speech(&self.locate(video).await?).await?)
    }

    pub(crate) async fn text(
        &self,
        video: &VideoIdentity,
        languages: &[Language],
    ) -> Result<SubtitleTrack, VideoAccessError> {
        Ok(self
            .reader
            .text(&self.locate(video).await?, languages)
            .await?)
    }

    async fn locate(&self, video: &VideoIdentity) -> Result<VideoLocation, VideoAccessError> {
        self.library
            .locate(video)
            .await?
            .ok_or(VideoAccessError::NotInLibrary)
    }
}
