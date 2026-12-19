use async_trait::async_trait;
use sublign_domain::{
    subtitle::{Language, SubtitleTrack},
    video::{ContentId, Episode, ImdbId, MovieHash, ReleaseName},
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    #[error("the key was refused")]
    Unauthorized,
    #[error("too many requests")]
    RateLimited,
    #[error("the download quota is used up")]
    QuotaExceeded,
    #[error("the subtitle is gone")]
    NotFound,
    #[error("unexpected answer: {0}")]
    Invalid(String),
    #[error("not reachable: {0}")]
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchQuery {
    pub title: ImdbId,
    pub episode: Option<Episode>,
    pub languages: Vec<Language>,
    pub hash: Option<MovieHash>,
    /// The release being played. One upload often names several releases, and
    /// this tells the source which of them to report.
    pub release: Option<ReleaseName>,
}

/// Everything needed to download a subtitle later, without searching again.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CandidateRef {
    /// The [`SubtitleSource::name`] it came from.
    pub source: String,
    /// The source's own ID. Only that source gives it meaning, and it must check
    /// the ID before putting it in a URL.
    pub id: String,
    pub language: Language,
    /// Which file to take when the download is a whole season.
    pub episode: Option<Episode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts, in any combination"
)]
pub struct SubtitleCandidate {
    pub reference: CandidateRef,
    pub release: ReleaseName,
    /// The source says it was made for exactly this file.
    pub hash_match: bool,
    pub hearing_impaired: bool,
    /// Only covers foreign dialogue and signs.
    pub forced: bool,
    pub machine_translated: bool,
    pub downloads: u64,
}

/// A site with subtitles. A new site is one new implementation of this trait.
#[async_trait]
pub trait SubtitleSource: Send + Sync {
    /// A short fixed name, used in logs and to find the source again.
    fn name(&self) -> &'static str;

    async fn search(&self, query: &SearchQuery) -> Result<Vec<SubtitleCandidate>, SourceError>;

    async fn fetch(&self, candidate: &CandidateRef) -> Result<SubtitleTrack, SourceError>;
}

/// Finds the IMDb title of an anime that the player knows by its Kitsu ID.
pub trait AnimeCatalog: Send + Sync {
    /// `None` means that it is not known. It must never be a guess.
    fn to_imdb(&self, content: ContentId) -> Option<(ImdbId, Option<Episode>)>;
}
