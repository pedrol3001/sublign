use std::{fmt, sync::Arc, time::Duration};

use async_trait::async_trait;
use moka::future::Cache;
use sublign_application::ports::{
    CandidateRef, SearchQuery, SourceError, SubtitleCandidate, SubtitleSource,
};
use sublign_domain::subtitle::SubtitleTrack;

/// Remembers the searches of another source for a while. Players ask for the
/// list again whenever the menu opens, and sites count every request.
pub struct CachedSource<S> {
    source: S,
    searches: Cache<SearchQuery, Arc<Vec<SubtitleCandidate>>>,
}

impl<S> fmt::Debug for CachedSource<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedSource").finish_non_exhaustive()
    }
}

impl<S: SubtitleSource> CachedSource<S> {
    pub fn new(source: S) -> Self {
        let searches = Cache::builder()
            .max_capacity(200)
            .time_to_live(Duration::from_mins(20))
            .build();
        Self { source, searches }
    }
}

#[async_trait]
impl<S: SubtitleSource> SubtitleSource for CachedSource<S> {
    fn name(&self) -> &'static str {
        self.source.name()
    }

    /// Failures are not remembered, so the next request tries again.
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SubtitleCandidate>, SourceError> {
        let search = async { self.source.search(query).await.map(Arc::new) };
        self.searches
            .try_get_with_by_ref(query, search)
            .await
            .map(Arc::unwrap_or_clone)
            .map_err(Arc::unwrap_or_clone)
    }

    async fn fetch(&self, candidate: &CandidateRef) -> Result<SubtitleTrack, SourceError> {
        self.source.fetch(candidate).await
    }
}
