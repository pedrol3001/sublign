//! The SQLite file: finished subtitles, what was spent today, and the key that
//! signs links.

use std::{
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, params};
use sublign_application::ports::{CacheError, CacheLifetime, SubtitleCache, TranslationBudget};
use sublign_domain::subtitle::{Language, SubtitleTrack};

use crate::parsing;

const LONG: Duration = Duration::from_hours(90 * 24);
const SHORT: Duration = Duration::from_mins(5);
const SECONDS_PER_DAY: u64 = 86_400;

#[derive(Debug, thiserror::Error)]
#[error("the database failed: {0}")]
pub struct StorageError(#[from] rusqlite::Error);

impl From<StorageError> for CacheError {
    fn from(error: StorageError) -> Self {
        Self(error.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct Database {
    connection: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        Self::prepare(Connection::open(path)?)
    }

    fn prepare(connection: Connection) -> Result<Self, StorageError> {
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS subtitles (
                 key TEXT PRIMARY KEY, srt TEXT NOT NULL, expires INTEGER NOT NULL
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS translated (
                 day INTEGER PRIMARY KEY, characters INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS secrets (
                 name TEXT PRIMARY KEY, value BLOB NOT NULL
             ) WITHOUT ROWID;",
        )?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
        })
    }

    /// The key under this name, which is `fresh` the first time.
    ///
    /// Keeping it means that links in a player's list survive a restart.
    pub fn secret(&self, name: &str, fresh: &[u8]) -> Result<Vec<u8>, StorageError> {
        self.with(|connection| {
            connection.execute(
                "INSERT OR IGNORE INTO secrets VALUES (?1, ?2)",
                params![name, fresh],
            )?;
            connection.query_row("SELECT value FROM secrets WHERE name = ?1", [name], |row| {
                row.get(0)
            })
        })
    }

    fn with<T>(
        &self,
        work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StorageError> {
        // SQLite rolls back what a panicking thread had started, so the
        // connection is still good.
        let mut connection = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(work(&mut connection)?)
    }

    /// Runs on a thread where waiting for the disk holds nobody up.
    async fn in_background<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, CacheError> {
        let database = self.clone();
        tokio::task::spawn_blocking(move || database.with(work))
            .await
            .map_err(|error| CacheError(error.to_string()))?
            .map_err(CacheError::from)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[async_trait]
impl SubtitleCache for Database {
    async fn get(
        &self,
        key: &str,
        language: Language,
    ) -> Result<Option<SubtitleTrack>, CacheError> {
        let (key, now) = (key.to_owned(), now());
        let srt: Option<String> = self
            .in_background(move |connection| {
                connection
                    .query_row(
                        "SELECT srt FROM subtitles WHERE key = ?1 AND expires > ?2",
                        params![key, now],
                        |row| row.get(0),
                    )
                    .optional()
            })
            .await?;
        Ok(srt.and_then(|srt| parsing::parse(srt.as_bytes(), language).ok()))
    }

    async fn put(
        &self,
        key: &str,
        track: &SubtitleTrack,
        lifetime: CacheLifetime,
    ) -> Result<(), CacheError> {
        let (key, srt, now) = (key.to_owned(), parsing::write_srt(track), now());
        let lifetime = match lifetime {
            CacheLifetime::Long => LONG,
            CacheLifetime::Short => SHORT,
        };
        self.in_background(move |connection| {
            connection.execute("DELETE FROM subtitles WHERE expires <= ?1", [now])?;
            connection.execute(
                "INSERT OR REPLACE INTO subtitles VALUES (?1, ?2, ?3)",
                params![key, srt, now + lifetime.as_secs()],
            )
        })
        .await
        .map(|_| ())
    }
}

/// Counts translated characters per day (UTC), also across restarts.
#[derive(Debug, Clone)]
pub struct DailyBudget {
    database: Database,
    limit: u64,
}

impl DailyBudget {
    pub const fn new(database: Database, limit: u64) -> Self {
        Self { database, limit }
    }

    async fn spend_on(&self, day: u64, characters: u64) -> bool {
        let limit = self.limit;
        let spent = self.database.in_background(move |connection| {
            let transaction = connection.transaction()?;
            let before: Option<u64> = transaction
                .query_row(
                    "SELECT characters FROM translated WHERE day = ?1",
                    [day],
                    |row| row.get(0),
                )
                .optional()?;
            let after = before.unwrap_or(0).saturating_add(characters);
            if after > limit {
                return Ok(false);
            }
            transaction.execute(
                "INSERT OR REPLACE INTO translated VALUES (?1, ?2)",
                params![day, after],
            )?;
            transaction.commit()?;
            Ok(true)
        });
        // Without a working count there is no limit, so nothing may be spent.
        spent.await.unwrap_or_else(|error| {
            tracing::error!(%error, "cannot count translated characters");
            false
        })
    }
}

#[async_trait]
impl TranslationBudget for DailyBudget {
    async fn try_spend(&self, characters: u64) -> bool {
        self.spend_on(now() / SECONDS_PER_DAY, characters).await
    }
}

#[cfg(test)]
mod tests {
    use sublign_domain::subtitle::{Cue, TimeSpan};

    use super::*;

    const PT: Language = Language::PORTUGUESE_BRAZIL;

    fn in_memory() -> Database {
        Database::prepare(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn track() -> SubtitleTrack {
        let span = TimeSpan::from_millis(1_234, 5_678).unwrap();
        SubtitleTrack::new(PT, vec![Cue::new(span, "<i>Olá</i>\n1984").unwrap()]).unwrap()
    }

    #[tokio::test]
    async fn subtitles_are_kept_until_they_expire() {
        let database = in_memory();
        assert_eq!(database.get("a", PT).await.unwrap(), None);
        database
            .put("a", &track(), CacheLifetime::Short)
            .await
            .unwrap();
        assert_eq!(database.get("a", PT).await.unwrap(), Some(track()));
        database
            .with(|c| c.execute("UPDATE subtitles SET expires = 1", []))
            .unwrap();
        assert_eq!(database.get("a", PT).await.unwrap(), None);
        database
            .put("b", &track(), CacheLifetime::Long)
            .await
            .unwrap();
        let rows = database
            .with(|c| c.query_row("SELECT count(*) FROM subtitles", [], |r| r.get::<_, i64>(0)));
        assert_eq!(rows.unwrap(), 1, "expired rows are removed");
    }

    #[tokio::test]
    async fn the_allowance_is_per_day_and_survives_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let open = || Database::open(&directory.path().join("test.db")).unwrap();
        assert!(DailyBudget::new(open(), 100).spend_on(1, 60).await);
        let budget = DailyBudget::new(open(), 100);
        assert!(!budget.spend_on(1, 41).await);
        assert!(budget.spend_on(1, 40).await);
        assert!(!budget.spend_on(1, 1).await);
        assert!(budget.spend_on(2, 100).await);
    }

    #[test]
    fn a_secret_stays_the_same() {
        let database = in_memory();
        assert_eq!(database.secret("links", b"first").unwrap(), b"first");
        assert_eq!(database.secret("links", b"second").unwrap(), b"first");
    }
}
