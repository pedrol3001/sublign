use async_trait::async_trait;
use sublign_domain::subtitle::{Language, SubtitleTrack};

#[derive(Debug, Clone, thiserror::Error)]
#[error("the cache failed: {0}")]
pub struct CacheError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheLifetime {
    /// The result will not get better by trying again.
    Long,
    /// Something went wrong that may be gone later.
    Short,
}

/// Keeps finished subtitles, because making them costs time, quota or money.
#[async_trait]
pub trait SubtitleCache: Send + Sync {
    async fn get(&self, key: &str, language: Language)
    -> Result<Option<SubtitleTrack>, CacheError>;

    async fn put(
        &self,
        key: &str,
        track: &SubtitleTrack,
        lifetime: CacheLifetime,
    ) -> Result<(), CacheError>;
}
