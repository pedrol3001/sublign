//! What the use cases need from the outside world.

mod cache;
mod source;
mod translation;
mod video;

pub use cache::{CacheError, CacheLifetime, SubtitleCache};
pub use source::{
    AnimeCatalog, CandidateRef, SearchQuery, SourceError, SubtitleCandidate, SubtitleSource,
};
pub use translation::{
    NumberedText, TranslationBatch, TranslationBudget, Translator, TranslatorError,
};
pub use video::{EmbeddedTrackReader, LibraryError, ReaderError, VideoLibrary, VideoLocation};
