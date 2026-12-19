use std::fmt;

use async_trait::async_trait;
use futures::future::try_join_all;
use reqwest::{RequestBuilder, StatusCode, header::ACCEPT};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::json;
use sublign_application::ports::{
    CandidateRef, SearchQuery, SourceError, SubtitleCandidate, SubtitleSource,
};
use sublign_domain::subtitle::{Language, SubtitleTrack};
use tokio::sync::Mutex;

use super::{MAX_DOWNLOAD, closest_release, json, send};
use crate::{
    http::{AllowedHosts, HttpClient, read_body},
    parsing,
};

const API: &str = "https://api.opensubtitles.com/api/v1";

#[derive(Debug, Clone)]
pub struct OpenSubtitlesLogin {
    pub username: String,
    pub password: SecretString,
}

/// The REST API of opensubtitles.com.
///
/// Searching only needs a key. Downloads without a login come out of a very
/// small daily allowance, so a login is worth having.
pub struct OpenSubtitles {
    client: HttpClient,
    key: SecretString,
    login: Option<OpenSubtitlesLogin>,
    token: Mutex<Option<SecretString>>,
    api: String,
}

#[derive(Debug, Deserialize)]
struct SearchAnswer {
    data: Vec<Item>,
}

#[derive(Debug, Deserialize)]
struct Item {
    attributes: Attributes,
}

#[derive(Debug, Deserialize)]
#[expect(clippy::struct_excessive_bools, reason = "the shape of the answer")]
struct Attributes {
    release: Option<String>,
    #[serde(default)]
    download_count: u64,
    #[serde(default)]
    hearing_impaired: bool,
    #[serde(default)]
    foreign_parts_only: bool,
    #[serde(default)]
    ai_translated: bool,
    #[serde(default)]
    machine_translated: bool,
    #[serde(default)]
    moviehash_match: bool,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Debug, Deserialize)]
struct File {
    file_id: u64,
    file_name: Option<String>,
}

#[derive(Deserialize)]
struct LoginAnswer {
    token: String,
}

#[derive(Debug, Deserialize)]
struct DownloadAnswer {
    link: String,
}

impl fmt::Debug for OpenSubtitles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenSubtitles").finish_non_exhaustive()
    }
}

impl OpenSubtitles {
    pub fn hosts() -> AllowedHosts {
        AllowedHosts::new(&["opensubtitles.com"])
    }

    pub fn new(client: HttpClient, key: SecretString, login: Option<OpenSubtitlesLogin>) -> Self {
        Self::with_api(client, key, login, API.to_owned())
    }

    /// For tests, which have the API somewhere else.
    pub fn with_api(
        client: HttpClient,
        key: SecretString,
        login: Option<OpenSubtitlesLogin>,
        api: String,
    ) -> Self {
        Self {
            client,
            key,
            login,
            token: Mutex::default(),
            api,
        }
    }

    fn with_key(&self, request: RequestBuilder) -> RequestBuilder {
        request
            .header("Api-Key", self.key.expose_secret())
            .header(ACCEPT, "application/json")
    }

    /// The token of the owner's login, or `None` to download without one.
    async fn token(&self) -> Result<Option<SecretString>, SourceError> {
        let Some(login) = &self.login else {
            return Ok(None);
        };
        // Locked while logging in, because the API allows one login per second.
        let mut token = self.token.lock().await;
        if token.is_none() {
            let body =
                json!({"username": login.username, "password": login.password.expose_secret()});
            let request = self
                .client
                .request(reqwest::Method::POST, &self.url("/login"))?;
            let answer: LoginAnswer = json(send(self.with_key(request).json(&body)).await?).await?;
            *token = Some(answer.token.into());
        }
        Ok(token.clone())
    }

    async fn download_link(&self, file_id: u64) -> Result<String, SourceError> {
        let token = self.token().await?;
        let request = self
            .client
            .request(reqwest::Method::POST, &self.url("/download"))?;
        let mut request = self.with_key(request).json(&json!({"file_id": file_id}));
        if let Some(token) = &token {
            request = request.bearer_auth(token.expose_secret());
        }
        let response = request.send().await.map_err(crate::http::HttpError::from)?;
        match response.status() {
            status if status.is_success() => Ok(json::<DownloadAnswer>(response).await?.link),
            StatusCode::NOT_ACCEPTABLE => Err(SourceError::QuotaExceeded),
            StatusCode::TOO_MANY_REQUESTS => Err(SourceError::RateLimited),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                // Tokens last a day. The next download logs in again.
                self.token.lock().await.take();
                Err(SourceError::Unauthorized)
            }
            status => Err(SourceError::Unavailable(status.to_string())),
        }
    }

    /// One language at a time. An answer has one page of results, which a
    /// common language would fill up alone.
    async fn search_language(
        &self,
        query: &SearchQuery,
        language: Language,
    ) -> Result<Vec<SubtitleCandidate>, SourceError> {
        let request = self
            .client
            .get(&self.url("/subtitles"))?
            .query(&search_parameters(query, language));
        let answer: SearchAnswer = json(send(self.with_key(request)).await?).await?;
        let candidates = answer.data.into_iter().filter_map(|item| {
            let found = item.attributes;
            // Subtitles in several files are for films split over several discs.
            let [file] = found.files.as_slice() else {
                return None;
            };
            let names = [found.release.as_deref(), file.file_name.as_deref()];
            Some(SubtitleCandidate {
                reference: CandidateRef {
                    source: self.name().to_owned(),
                    id: file.file_id.to_string(),
                    language,
                    episode: query.episode,
                },
                release: closest_release(names.into_iter().flatten(), query)?,
                hash_match: found.moviehash_match,
                hearing_impaired: found.hearing_impaired,
                forced: found.foreign_parts_only,
                machine_translated: found.ai_translated || found.machine_translated,
                downloads: found.download_count,
            })
        });
        Ok(candidates.collect())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.api)
    }
}

/// The API redirects requests whose parameters are not sorted and in lower case.
fn search_parameters(query: &SearchQuery, language: Language) -> Vec<(&'static str, String)> {
    let language = match language.tag() {
        "zh" => "zh-cn,zh-tw".to_owned(),
        tag => tag.to_lowercase(),
    };
    let title = query.title.number().to_string();
    let mut parameters = vec![("languages", language)];
    if let Some(episode) = query.episode {
        parameters.push(("episode_number", episode.number().to_string()));
        parameters.push(("parent_imdb_id", title));
        parameters.push(("season_number", episode.season().to_string()));
    } else {
        parameters.push(("imdb_id", title));
    }
    if let Some(hash) = &query.hash {
        parameters.push(("moviehash", hash.to_string()));
    }
    parameters.sort_unstable();
    parameters
}

#[async_trait]
impl SubtitleSource for OpenSubtitles {
    fn name(&self) -> &'static str {
        "opensubtitles"
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<SubtitleCandidate>, SourceError> {
        let mut searches = Vec::with_capacity(query.languages.len());
        for language in &query.languages {
            searches.push(self.search_language(query, *language));
        }
        Ok(try_join_all(searches).await?.concat())
    }

    async fn fetch(&self, candidate: &CandidateRef) -> Result<SubtitleTrack, SourceError> {
        let file_id = candidate.id.parse().map_err(|_| SourceError::NotFound)?;
        let mut link = self.download_link(file_id).await;
        if link == Err(SourceError::Unauthorized) && self.login.is_some() {
            link = self.download_link(file_id).await;
        }
        let response = send(self.client.get(&link?)?).await?;
        let bytes = read_body(response, MAX_DOWNLOAD).await?;
        parsing::parse(&bytes, candidate.language)
            .map_err(|error| SourceError::Invalid(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param, query_param_is_missing},
    };

    use super::{
        super::tests::{SRT, client, episode_query, film_query},
        *,
    };

    fn source(server: &MockServer, login: bool) -> OpenSubtitles {
        let login = login.then(|| OpenSubtitlesLogin {
            username: "me".into(),
            password: "PASSWORD".into(),
        });
        OpenSubtitles::with_api(client(), "KEY".into(), login, server.uri())
    }

    fn reference(id: &str) -> CandidateRef {
        CandidateRef {
            source: "opensubtitles".into(),
            id: id.into(),
            language: Language::PORTUGUESE_BRAZIL,
            episode: None,
        }
    }

    fn found(extra: &Value) -> Value {
        let mut attributes = json!({
            "release": "Show.S01E02.1080p.WEB.H264-CAKES",
            "download_count": 12, "files": [{"file_id": 99, "file_name": "a.srt"}],
        });
        attributes
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"type": "subtitle", "attributes": attributes})
    }

    #[tokio::test]
    async fn an_episode_is_searched_by_its_series() {
        let server = MockServer::start().await;
        let data = [
            found(&json!({"moviehash_match": true})),
            found(&json!({"files": []})),
            found(&json!({"ai_translated": true, "release": null, "hearing_impaired": true})),
        ];
        Mock::given(method("GET"))
            .and(path("/subtitles"))
            .and(header("Api-Key", "KEY"))
            .and(query_param("parent_imdb_id", "903747"))
            .and(query_param("season_number", "1"))
            .and(query_param("episode_number", "2"))
            .and(query_param("languages", "pt-br"))
            .and(query_param("moviehash", "8e245d9679d31e12"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": data})))
            .mount(&server)
            .await;
        Mock::given(query_param("languages", "en"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
            .expect(1)
            .mount(&server)
            .await;
        let candidates = source(&server, false)
            .search(&episode_query())
            .await
            .unwrap();
        assert_eq!(candidates.len(), 2);
        assert!(candidates[0].hash_match && candidates[0].downloads == 12);
        assert_eq!(
            candidates[0].reference,
            CandidateRef {
                episode: Some(sublign_domain::video::Episode::new(1, 2)),
                ..reference("99")
            }
        );
        assert!(candidates[1].machine_translated && candidates[1].hearing_impaired);
        assert_eq!(candidates[1].release.as_str(), "a.srt");
    }

    #[tokio::test]
    async fn a_film_is_searched_by_its_own_number() {
        let server = MockServer::start().await;
        Mock::given(path("/subtitles"))
            .and(query_param("imdb_id", "1375666"))
            .and(query_param_is_missing("season_number"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
            .expect(2)
            .mount(&server)
            .await;
        assert!(
            source(&server, false)
                .search(&film_query())
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn an_expired_login_is_renewed_once() {
        let server = MockServer::start().await;
        Mock::given(path("/login"))
            .and(body_json(json!({"username": "me", "password": "PASSWORD"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"token": "T"})))
            .expect(2)
            .mount(&server)
            .await;
        let download = || Mock::given(path("/download")).and(header("Authorization", "Bearer T"));
        download()
            .respond_with(ResponseTemplate::new(401))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let link = json!({"link": format!("{}/file", server.uri()), "remaining": 9});
        download()
            .and(body_json(json!({"file_id": 99})))
            .respond_with(ResponseTemplate::new(200).set_body_json(link))
            .mount(&server)
            .await;
        Mock::given(path("/file"))
            .respond_with(ResponseTemplate::new(200).set_body_string(SRT))
            .mount(&server)
            .await;
        let track = source(&server, true).fetch(&reference("99")).await.unwrap();
        assert_eq!(track.cues()[0].text(), "Olá");
    }

    #[tokio::test]
    async fn failures_have_their_own_errors() {
        for (status, expected) in [
            (406, SourceError::QuotaExceeded),
            (429, SourceError::RateLimited),
            (401, SourceError::Unauthorized),
            (
                503,
                SourceError::Unavailable("503 Service Unavailable".into()),
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(path("/download"))
                .respond_with(ResponseTemplate::new(status))
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(
                source(&server, false).fetch(&reference("99")).await,
                Err(expected)
            );
        }
    }

    #[tokio::test]
    async fn a_link_to_another_host_is_not_followed() {
        let server = MockServer::start().await;
        let link = json!({"link": "http://169.254.169.254/latest/meta-data"});
        Mock::given(path("/download"))
            .respond_with(ResponseTemplate::new(200).set_body_json(link))
            .mount(&server)
            .await;
        let result = source(&server, false).fetch(&reference("99")).await;
        assert!(matches!(result, Err(SourceError::Unavailable(reason)) if reason.contains("host")));
        assert_eq!(
            source(&server, false).fetch(&reference("../x")).await,
            Err(SourceError::NotFound)
        );
    }
}
