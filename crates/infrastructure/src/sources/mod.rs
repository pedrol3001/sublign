//! Sites with subtitles, one adapter each.

mod archive;
mod cached;
mod open_subtitles;
mod subdl;
mod subsource;

use reqwest::{RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use sublign_application::ports::{SearchQuery, SourceError};
use sublign_domain::video::ReleaseName;

pub use cached::CachedSource;
pub use open_subtitles::{OpenSubtitles, OpenSubtitlesLogin};
pub use subdl::SubDl;
pub use subsource::SubSource;

use crate::http::{HttpError, read_body};

const MAX_ANSWER: usize = 8 * 1024 * 1024;
/// Season packs of text subtitles stay well below this.
const MAX_DOWNLOAD: usize = 20 * 1024 * 1024;

impl From<HttpError> for SourceError {
    fn from(error: HttpError) -> Self {
        Self::Unavailable(error.to_string())
    }
}

/// Sends a request and turns the status codes that all sites share into errors.
async fn send(request: RequestBuilder) -> Result<Response, SourceError> {
    let response = request.send().await.map_err(HttpError::from)?;
    match response.status() {
        status if status.is_success() => Ok(response),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(SourceError::Unauthorized),
        StatusCode::TOO_MANY_REQUESTS => Err(SourceError::RateLimited),
        StatusCode::NOT_FOUND | StatusCode::GONE => Err(SourceError::NotFound),
        status => Err(SourceError::Unavailable(status.to_string())),
    }
}

async fn json<T: DeserializeOwned>(response: Response) -> Result<T, SourceError> {
    let body = read_body(response, MAX_ANSWER).await?;
    // The message may quote the answer, so only the place is kept.
    serde_json::from_slice(&body).map_err(|error| {
        SourceError::Invalid(format!(
            "{:?} error at byte {}",
            error.classify(),
            error.column()
        ))
    })
}

/// Of the releases that an upload names, the one closest to the playing file.
fn closest_release<'a>(
    names: impl Iterator<Item = &'a str>,
    query: &SearchQuery,
) -> Option<ReleaseName> {
    names
        .filter_map(|name| ReleaseName::new(name).ok())
        .max_by_key(|name| {
            let right_episode = match (query.episode, name.episode()) {
                (Some(wanted), Some(found)) => wanted == found,
                _ => true,
            };
            (
                right_episode,
                query
                    .release
                    .as_ref()
                    .map(|playing| playing.similarity(name)),
            )
        })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sublign_domain::{subtitle::Language, video::Episode};

    use super::*;
    use crate::http::{AllowedHosts, HttpClient};

    pub(super) const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\nOlá\n";

    pub(super) fn client() -> HttpClient {
        HttpClient::new(AllowedHosts::loopback(), Duration::from_secs(2)).unwrap()
    }

    pub(super) fn episode_query() -> SearchQuery {
        SearchQuery {
            title: "tt0903747".parse().unwrap(),
            episode: Some(Episode::new(1, 2)),
            languages: vec![Language::PORTUGUESE_BRAZIL, Language::ENGLISH],
            hash: "8e245d9679d31e12".parse().ok(),
            release: ReleaseName::new("Show.S01E02.1080p.WEB.H264-CAKES.mkv").ok(),
        }
    }

    pub(super) fn film_query() -> SearchQuery {
        SearchQuery {
            title: "tt1375666".parse().unwrap(),
            episode: None,
            ..episode_query()
        }
    }

    #[test]
    fn the_closest_release_stands_for_an_upload() {
        let names = [
            "Show.S01E02.HDTV.x264-LOL",
            "Show.S01E02.720p.WEB.H264-CAKES",
            "!",
        ];
        let closest = closest_release(names.into_iter(), &episode_query()).unwrap();
        assert_eq!(closest.as_str(), names[1]);
        assert!(closest_release(["?"].into_iter(), &episode_query()).is_none());
    }
}
