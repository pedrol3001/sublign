use std::{cmp::Reverse, fmt, sync::Arc, time::Duration};

use async_trait::async_trait;
use moka::future::Cache;
use reqwest::{Method, RequestBuilder, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, de::DeserializeOwned};
use sublign_application::ports::{LibraryError, VideoLibrary, VideoLocation};
use sublign_domain::video::{ReleaseName, VideoIdentity};

use super::rate_limit::RateLimiter;
use crate::http::{AllowedHosts, HttpClient, HttpError, is_temporary, read_body, retry_after};

const API: &str = "https://api.real-debrid.com/rest/1.0";
/// The API allows 250. The rest is left to the player, which uses the same account.
const REQUESTS_PER_MINUTE: usize = 120;
const ATTEMPTS: u32 = 3;
/// The newest torrents. What is being watched was almost always added recently.
const LISTED_TORRENTS: usize = 1_000;
/// Torrents opened to look for the file, best match first.
const INSPECTED_TORRENTS: usize = 12;
const MAX_ANSWER: usize = 16 * 1024 * 1024;

/// Finds the playing file among the torrents of the owner's Real-Debrid account.
pub struct RealDebridLibrary {
    client: HttpClient,
    key: SecretString,
    api: String,
    limiter: RateLimiter,
    torrents: Cache<(), Arc<Vec<Torrent>>>,
    details: Cache<String, Arc<TorrentDetails>>,
    locations: Cache<VideoIdentity, VideoLocation>,
}

#[derive(Debug, Clone, Deserialize)]
struct Torrent {
    id: String,
    filename: String,
    bytes: u64,
    status: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TorrentDetails {
    files: Vec<TorrentFile>,
    links: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TorrentFile {
    path: String,
    bytes: u64,
    selected: u8,
}

#[derive(Debug, Deserialize)]
struct Unrestricted {
    download: String,
    filesize: u64,
}

impl fmt::Debug for RealDebridLibrary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealDebridLibrary").finish_non_exhaustive()
    }
}

impl RealDebridLibrary {
    /// The hosts of the API and of the files.
    pub fn hosts() -> AllowedHosts {
        AllowedHosts::new(&["real-debrid.com"])
    }

    pub fn new(client: HttpClient, key: SecretString) -> Self {
        Self::with_api(client, key, API.to_owned())
    }

    /// For tests, which have the API somewhere else.
    pub fn with_api(client: HttpClient, key: SecretString, api: String) -> Self {
        let keep_for = |minutes| Duration::from_mins(minutes);
        Self {
            client,
            key,
            api,
            limiter: RateLimiter::new(REQUESTS_PER_MINUTE),
            // Short, because a video can be added seconds before it is played.
            torrents: Cache::builder()
                .max_capacity(1)
                .time_to_live(keep_for(1))
                .build(),
            details: Cache::builder()
                .max_capacity(500)
                .time_to_live(keep_for(60))
                .build(),
            locations: Cache::builder()
                .max_capacity(100)
                .time_to_live(keep_for(60))
                .build(),
        }
    }

    async fn find(&self, video: &VideoIdentity) -> Result<Option<VideoLocation>, LibraryError> {
        let torrents = self
            .torrents
            .try_get_with((), self.list_torrents())
            .await
            .map_err(unshared)?;
        for torrent in most_likely(&torrents, video) {
            let details = self
                .details
                .try_get_with_by_ref(&torrent.id, self.inspect(&torrent.id))
                .await
                .map_err(unshared)?;
            if let Some((link, size)) = details.link_of(video) {
                return self.unrestrict(link, size).await.map(Some);
            }
        }
        Ok(None)
    }

    async fn list_torrents(&self) -> Result<Arc<Vec<Torrent>>, LibraryError> {
        let path = format!("/torrents?limit={LISTED_TORRENTS}");
        self.call(Method::GET, &path, |request| request)
            .await
            .map(Arc::new)
    }

    async fn inspect(&self, id: &str) -> Result<Arc<TorrentDetails>, LibraryError> {
        if !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(LibraryError::Invalid("a strange torrent ID".to_owned()));
        }
        let path = format!("/torrents/info/{id}");
        self.call(Method::GET, &path, |request| request)
            .await
            .map(Arc::new)
    }

    async fn unrestrict(&self, link: &str, size: u64) -> Result<VideoLocation, LibraryError> {
        let form = [("link", link)];
        let file: Unrestricted = self
            .call(Method::POST, "/unrestrict/link", |request| {
                request.form(&form)
            })
            .await?;
        // Zero means "unknown". Anything else tells whether the order of links
        // really was the order of files.
        if file.filesize != 0 && file.filesize != size {
            return Err(LibraryError::Invalid(
                "a link led to another file".to_owned(),
            ));
        }
        Ok(VideoLocation::new(file.download, size))
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        fill_in: impl Fn(RequestBuilder) -> RequestBuilder,
    ) -> Result<T, LibraryError> {
        let unavailable = |error: HttpError| LibraryError::Unavailable(error.to_string());
        let url = format!("{}{path}", self.api);
        for attempt in 1.. {
            self.limiter.acquire().await;
            let request = self
                .client
                .request(method.clone(), &url)
                .map_err(unavailable)?
                .bearer_auth(self.key.expose_secret());
            let response = fill_in(request)
                .send()
                .await
                .map_err(|error| unavailable(error.into()))?;
            let status = response.status();
            if is_temporary(status) && attempt < ATTEMPTS {
                let wait = retry_after(response.headers());
                // Refused requests count too, so everyone has to hold back.
                let wait = wait.unwrap_or(Duration::from_secs(2 << attempt));
                tracing::warn!(%status, ?wait, "Real-Debrid asks to slow down");
                self.limiter.block_for(wait).await;
                continue;
            }
            return match status {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(LibraryError::Unauthorized),
                StatusCode::TOO_MANY_REQUESTS => Err(LibraryError::RateLimited),
                // An empty account answers "no content".
                StatusCode::NO_CONTENT => parse(b"[]"),
                status if status.is_success() => {
                    parse(&read_body(response, MAX_ANSWER).await.map_err(unavailable)?)
                }
                status => Err(LibraryError::Unavailable(status.to_string())),
            };
        }
        Err(LibraryError::RateLimited)
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, LibraryError> {
    // The message can quote the answer, which can hold a secret link, so only
    // the position is kept.
    serde_json::from_slice(body).map_err(|error| {
        LibraryError::Invalid(format!(
            "{:?} error at byte {}",
            error.classify(),
            error.column()
        ))
    })
}

fn unshared(error: Arc<LibraryError>) -> LibraryError {
    Arc::unwrap_or_clone(error)
}

/// Torrents that can hold the file, the most similar name first.
fn most_likely<'a>(torrents: &'a [Torrent], video: &VideoIdentity) -> Vec<&'a Torrent> {
    let mut scored: Vec<(bool, u8, &Torrent)> = torrents
        .iter()
        .filter(|torrent| torrent.status == "downloaded")
        .filter(|torrent| video.size().is_none_or(|size| torrent.bytes >= size))
        .filter_map(|torrent| {
            let same_size = video.size() == Some(torrent.bytes);
            let name = ReleaseName::new(torrent.filename.as_str()).ok()?;
            let similarity = video
                .release()
                .map_or(0, |release| release.similarity(&name));
            (same_size || similarity > 0).then_some((same_size, similarity, torrent))
        })
        .collect();
    scored.sort_by_key(|(same_size, similarity, _)| Reverse((*same_size, *similarity)));
    scored
        .into_iter()
        .take(INSPECTED_TORRENTS)
        .map(|(_, _, torrent)| torrent)
        .collect()
}

impl TorrentDetails {
    /// Links are in the order of the selected files. When the counts differ, the
    /// files were packed into archives, and no link is the video itself.
    fn link_of(&self, video: &VideoIdentity) -> Option<(&str, u64)> {
        let selected: Vec<&TorrentFile> = self
            .files
            .iter()
            .filter(|file| file.selected == 1)
            .collect();
        if selected.len() != self.links.len() {
            return None;
        }
        let position = selected.iter().position(|file| {
            let name = file.path.rsplit('/').next().unwrap_or_default();
            ReleaseName::new(name).is_ok_and(|name| video.is_file(&name, file.bytes))
        })?;
        Some((self.links.get(position)?, selected[position].bytes))
    }
}

#[async_trait]
impl VideoLibrary for RealDebridLibrary {
    async fn locate(&self, video: &VideoIdentity) -> Result<Option<VideoLocation>, LibraryError> {
        if let Some(location) = self.locations.get(video).await {
            return Ok(Some(location));
        }
        let found = self.find(video).await?;
        if let Some(location) = &found {
            self.locations.insert(video.clone(), location.clone()).await;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_string_contains, header, method, path},
    };

    use super::*;

    async fn server() -> MockServer {
        let server = MockServer::start().await;
        let torrents = json!([
            {"id": "OTHER", "filename": "Another.Show.S01E02.1080p.WEB.x264-GRP.mkv", "bytes": 500,
             "status": "downloaded", "hash": "x", "links": []},
            {"id": "WAIT", "filename": "Show.S01E02.1080p.WEB.x264-GRP.mkv", "bytes": 500,
             "status": "downloading", "progress": 4},
            {"id": "PACK", "filename": "Show.S01.1080p.WEB.x264-GRP", "bytes": 1500,
             "status": "downloaded"},
        ]);
        answer(&server, "/torrents", 200, torrents).await;
        let pack = json!({
            "id": "PACK",
            "files": [
                {"id": 1, "path": "/Show/Show.S01E01.1080p.WEB.x264-GRP.mkv", "bytes": 490, "selected": 1},
                {"id": 2, "path": "/Show/readme.txt", "bytes": 1, "selected": 0},
                {"id": 3, "path": "/Show/Show.S01E02.1080p.WEB.x264-GRP.mkv", "bytes": 500, "selected": 1},
            ],
            "links": ["https://host/ONE", "https://host/TWO"],
        });
        answer(&server, "/torrents/info/PACK", 200, pack).await;
        answer(
            &server,
            "/torrents/info/OTHER",
            200,
            json!({"files": [], "links": []}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path("/unrestrict/link"))
            .and(header("Authorization", "Bearer KEY"))
            .and(body_string_contains("link=https%3A%2F%2Fhost%2FTWO"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"download": "https://x.download.real-debrid.com/d/SECRET/file.mkv",
                       "filesize": 500, "filename": "file.mkv"}),
            ))
            .expect(..=1)
            .mount(&server)
            .await;
        server
    }

    async fn answer(server: &MockServer, at: &str, status: u16, body: Value) {
        Mock::given(path(at))
            .and(header("Authorization", "Bearer KEY"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    fn library(server: &MockServer) -> RealDebridLibrary {
        let client = HttpClient::new(AllowedHosts::loopback(), Duration::from_secs(2)).unwrap();
        RealDebridLibrary::with_api(client, "KEY".into(), server.uri())
    }

    fn playing(name: &str, size: Option<u64>) -> VideoIdentity {
        VideoIdentity::new("tt1:1:2".parse().unwrap())
            .with_release(ReleaseName::new(name).ok())
            .with_size(size)
    }

    const EPISODE: &str = "Show.S01E02.1080p.WEB.x264-GRP.mkv";

    #[tokio::test]
    async fn an_episode_is_found_inside_a_season_pack() {
        let server = server().await;
        let library = library(&server);
        for _ in 0..2 {
            let found = library
                .locate(&playing(EPISODE, Some(500)))
                .await
                .unwrap()
                .unwrap();
            assert!(found.secret_address().ends_with("/SECRET/file.mkv"));
            assert_eq!(found.size(), 500);
        }
        assert!(!format!("{library:?}").contains("KEY"));
    }

    #[tokio::test]
    async fn the_name_is_enough_when_the_size_is_unknown() {
        let server = server().await;
        assert!(
            library(&server)
                .locate(&playing(EPISODE, None))
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_file_that_is_not_there_is_not_guessed() {
        let server = server().await;
        let library = library(&server);
        assert_eq!(library.locate(&playing(EPISODE, Some(501))).await, Ok(None));
        let other = playing("Show.S01E07.1080p.WEB.x264-GRP.mkv", Some(500));
        assert_eq!(library.locate(&other).await, Ok(None));
    }

    #[tokio::test]
    async fn an_empty_account_has_no_videos() {
        let server = MockServer::start().await;
        Mock::given(path("/torrents"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        assert_eq!(
            library(&server).locate(&playing(EPISODE, None)).await,
            Ok(None)
        );
    }

    #[tokio::test]
    async fn too_many_requests_are_retried_after_the_given_time() {
        let server = MockServer::start().await;
        Mock::given(path("/torrents"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        answer(&server, "/torrents", 200, json!([])).await;
        assert_eq!(
            library(&server).locate(&playing(EPISODE, None)).await,
            Ok(None)
        );
    }

    #[tokio::test]
    async fn failures_have_their_own_errors() {
        let video = playing(EPISODE, Some(500));
        for (status, expected) in [
            (401, LibraryError::Unauthorized),
            (403, LibraryError::Unauthorized),
        ] {
            let server = MockServer::start().await;
            answer(&server, "/torrents", status, json!({"error": "bad_token"})).await;
            assert_eq!(library(&server).locate(&video).await, Err(expected));
        }
        let server = MockServer::start().await;
        Mock::given(path("/torrents"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .expect(3)
            .mount(&server)
            .await;
        assert_eq!(
            library(&server).locate(&video).await,
            Err(LibraryError::RateLimited)
        );
    }
}
