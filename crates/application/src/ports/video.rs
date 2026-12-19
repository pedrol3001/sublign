use std::fmt;

use async_trait::async_trait;
use sublign_domain::{
    subtitle::{Language, SubtitleTrack},
    sync::SpeechTimeline,
    video::VideoIdentity,
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LibraryError {
    #[error("the key was refused")]
    Unauthorized,
    #[error("too many requests")]
    RateLimited,
    #[error("unexpected answer: {0}")]
    Invalid(String),
    #[error("not reachable: {0}")]
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReaderError {
    #[error("not a Matroska file")]
    UnsupportedContainer,
    #[error("the file has no usable subtitle track")]
    NoSubtitleTrack,
    #[error("the subtitle text cannot be read without downloading the whole file: {0}")]
    TextOutOfReach(&'static str),
    #[error("the file is damaged or unusual: {0}")]
    Malformed(String),
    #[error("reading more would pass the limit of {0} bytes")]
    LimitReached(u64),
    #[error("not reachable: {0}")]
    Unavailable(String),
}

/// Where the bytes of a video can be read.
///
/// The address gives access to the owner's account, so it never appears in
/// `Debug` output and has to be asked for by name.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoLocation {
    address: String,
    size: u64,
}

impl VideoLocation {
    pub const fn new(address: String, size: u64) -> Self {
        Self { address, size }
    }

    pub fn secret_address(&self) -> &str {
        &self.address
    }

    pub const fn size(&self) -> u64 {
        self.size
    }
}

impl fmt::Debug for VideoLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoLocation")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Where the owner's videos are.
#[async_trait]
pub trait VideoLibrary: Send + Sync {
    /// `None` means that the library does not have this file.
    async fn locate(&self, video: &VideoIdentity) -> Result<Option<VideoLocation>, LibraryError>;
}

/// Reads subtitle tracks inside a video without downloading all of it.
#[async_trait]
pub trait EmbeddedTrackReader: Send + Sync {
    /// When people speak, from the track that covers the dialogue best.
    async fn speech(&self, video: &VideoLocation) -> Result<SpeechTimeline, ReaderError>;

    /// The complete text of a track, from the first of `languages` that the
    /// video has, or from any other language if it has none of them.
    async fn text(
        &self,
        video: &VideoLocation,
        languages: &[Language],
    ) -> Result<SubtitleTrack, ReaderError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_location_never_prints_its_address() {
        let location = VideoLocation::new("https://host/d/SECRET/file.mkv".into(), 7);
        assert!(!format!("{location:?}").contains("SECRET"));
    }
}
