use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

use async_trait::async_trait;
use sublign_application::ports::ReaderError;

/// Random access to the bytes of a file somewhere else.
#[async_trait]
pub trait RangeSource: Send + Sync {
    fn len(&self) -> u64;

    /// Exactly the bytes in `range`, which lies within the file.
    async fn read(&self, range: Range<u64>) -> Result<Vec<u8>, ReaderError>;
}

/// Counts what is read, and refuses to pass a limit. Without one, a strange
/// file could make the reader fetch all of it.
#[derive(Debug)]
pub(crate) struct Metered<S> {
    source: S,
    limit: u64,
    bytes: AtomicU64,
    requests: AtomicU64,
}

impl<S: RangeSource> Metered<S> {
    pub const fn new(source: S, limit: u64) -> Self {
        Self {
            source,
            limit,
            bytes: AtomicU64::new(0),
            requests: AtomicU64::new(0),
        }
    }

    pub fn len(&self) -> u64 {
        self.source.len()
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    /// Like [`RangeSource::read`], but cuts off what lies past the end of the file.
    pub async fn read(&self, range: Range<u64>) -> Result<Vec<u8>, ReaderError> {
        let range = range.start..range.end.min(self.len());
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let size = range.end - range.start;
        // Counted before reading, so that parallel reads cannot pass the limit.
        if self.bytes.fetch_add(size, Ordering::Relaxed) + size > self.limit {
            return Err(ReaderError::LimitReached(self.limit));
        }
        self.requests.fetch_add(1, Ordering::Relaxed);
        self.source.read(range).await
    }
}
