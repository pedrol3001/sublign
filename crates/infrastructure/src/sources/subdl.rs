use std::fmt;

use async_trait::async_trait;
use futures::future::try_join_all;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use sublign_application::ports::{
    CandidateRef, SearchQuery, SourceError, SubtitleCandidate, SubtitleSource,
};
use sublign_domain::subtitle::{Language, SubtitleTrack};

use super::{MAX_DOWNLOAD, archive, closest_release, json, send};
use crate::http::{AllowedHosts, HttpClient, read_body};

const API: &str = "https://api.subdl.com/api/v1";
const DOWNLOADS: &str = "https://dl.subdl.com";

/// The API of subdl.com. Downloads come from another host.
pub struct SubDl {
    client: HttpClient,
    key: SecretString,
    api: String,
    downloads: String,
}

#[derive(Debug, Deserialize)]
struct SearchAnswer {
    status: bool,
    error: Option<String>,
    #[serde(default)]
    subtitles: Vec<Item>,
}

#[derive(Debug, Deserialize)]
struct Item {
    release_name: Option<String>,
    name: Option<String>,
    url: String,
    season: Option<u32>,
    episode: Option<u32>,
    #[serde(default)]
    hi: bool,
    #[serde(default)]
    full_season: bool,
}

impl fmt::Debug for SubDl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubDl").finish_non_exhaustive()
    }
}

impl SubDl {
    pub fn hosts() -> AllowedHosts {
        AllowedHosts::new(&["api.subdl.com", "dl.subdl.com"])
    }

    pub fn new(client: HttpClient, key: SecretString) -> Self {
        Self::with_addresses(client, key, API.to_owned(), DOWNLOADS.to_owned())
    }

    /// For tests, which have the site somewhere else.
    pub fn with_addresses(
        client: HttpClient,
        key: SecretString,
        api: String,
        downloads: String,
    ) -> Self {
        Self {
            client,
            key,
            api,
            downloads,
        }
    }

    /// One language at a time, because the documented answer does not say which
    /// subtitle has which language.
    async fn search_language(
        &self,
        query: &SearchQuery,
        language: Language,
    ) -> Result<Vec<SubtitleCandidate>, SourceError> {
        // This API only takes its key in the address. `HttpError` leaves the
        // address out of its messages.
        let mut parameters = vec![
            ("api_key", self.key.expose_secret().to_owned()),
            ("imdb_id", query.title.to_string()),
            ("languages", language_code(language)),
            ("subs_per_page", "30".to_owned()),
        ];
        if let Some(episode) = query.episode {
            parameters.push(("type", "tv".to_owned()));
            parameters.push(("season_number", episode.season().to_string()));
            parameters.push(("episode_number", episode.number().to_string()));
        } else {
            parameters.push(("type", "movie".to_owned()));
        }
        let request = self
            .client
            .get(&format!("{}/subtitles", self.api))?
            .query(&parameters);
        let answer: SearchAnswer = json(send(request).await?).await?;
        if !answer.status {
            // Titles that the site does not know are reported as an error too.
            let reason = answer.error.unwrap_or_default();
            return if reason.to_lowercase().contains("find") {
                Ok(Vec::new())
            } else {
                Err(SourceError::Invalid(reason.chars().take(100).collect()))
            };
        }
        let items = answer
            .subtitles
            .into_iter()
            .filter(|item| item.may_hold(query));
        let candidates = items.filter_map(|item| {
            let names = [item.release_name.as_deref(), item.name.as_deref()];
            Some(SubtitleCandidate {
                reference: CandidateRef {
                    source: self.name().to_owned(),
                    id: item.url.strip_prefix("/subtitle/")?.to_owned(),
                    language,
                    episode: query.episode,
                },
                release: closest_release(names.into_iter().flatten(), query)?,
                hash_match: false,
                hearing_impaired: item.hi,
                forced: false,
                machine_translated: false,
                downloads: 0,
            })
        });
        Ok(candidates.collect())
    }
}

impl Item {
    /// A season pack lists only its first episode, so that says nothing.
    fn may_hold(&self, query: &SearchQuery) -> bool {
        let Some(wanted) = query.episode else {
            return true;
        };
        self.full_season
            || (self.season.is_none_or(|season| season == wanted.season())
                && self
                    .episode
                    .is_none_or(|episode| episode == wanted.number()))
    }
}

/// Upper case, with a name of its own for Brazilian Portuguese.
fn language_code(language: Language) -> String {
    match language.tag() {
        "pt-BR" => "BR_PT".to_owned(),
        "pt-PT" => "PT".to_owned(),
        tag => tag.to_uppercase(),
    }
}

#[async_trait]
impl SubtitleSource for SubDl {
    fn name(&self) -> &'static str {
        "subdl"
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<SubtitleCandidate>, SourceError> {
        let mut searches = Vec::with_capacity(query.languages.len());
        for language in &query.languages {
            searches.push(self.search_language(query, *language));
        }
        Ok(try_join_all(searches).await?.concat())
    }

    async fn fetch(&self, candidate: &CandidateRef) -> Result<SubtitleTrack, SourceError> {
        let is_file_name = candidate.id.strip_suffix(".zip").is_some_and(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
        if !is_file_name {
            return Err(SourceError::NotFound);
        }
        let url = format!("{}/subtitle/{}", self.downloads, candidate.id);
        let request = self.client.get(&url)?;
        let response = send(request.header("x-api-key", self.key.expose_secret())).await?;
        let bytes = read_body(response, MAX_DOWNLOAD).await?;
        archive::read_subtitle(bytes, candidate.language, candidate.episode)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sublign_domain::video::Episode;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, path, query_param},
    };

    use super::{
        super::tests::{SRT, client, episode_query, film_query},
        *,
    };

    fn source(server: &MockServer) -> SubDl {
        SubDl::with_addresses(client(), "KEY".into(), server.uri(), server.uri())
    }

    async fn answer(server: &MockServer, body: serde_json::Value) {
        Mock::given(path("/subtitles"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn each_language_is_searched_and_other_episodes_are_left_out() {
        let server = MockServer::start().await;
        let item = |url: &str, episode: u32, pack: bool| {
            json!({"release_name": "Show.S01.WEB", "name": "x.zip", "url": url, "season": 1,
                   "episode": episode, "hi": false, "full_season": pack, "fps": null})
        };
        let portuguese = [
            item("/subtitle/1-2.zip", 2, false),
            item("/subtitle/1-3.zip", 3, false),
        ];
        let english = [item("/subtitle/1-4.zip", 1, true)];
        for (code, subtitles) in [("BR_PT", portuguese.as_slice()), ("EN", english.as_slice())] {
            let body = json!({"status": true, "results": [], "subtitles": subtitles});
            Mock::given(path("/subtitles"))
                .and(query_param("api_key", "KEY"))
                .and(query_param("imdb_id", "tt0903747"))
                .and(query_param("type", "tv"))
                .and(query_param("season_number", "1"))
                .and(query_param("episode_number", "2"))
                .and(query_param("languages", code))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        let found = source(&server).search(&episode_query()).await.unwrap();
        let ids: Vec<_> = found
            .iter()
            .map(|c| (c.reference.id.as_str(), c.reference.language.tag()))
            .collect();
        assert_eq!(ids, [("1-2.zip", "pt-BR"), ("1-4.zip", "en")]);
    }

    #[tokio::test]
    async fn an_unknown_title_is_an_empty_list_and_not_a_failure() {
        let server = MockServer::start().await;
        answer(
            &server,
            json!({"status": false, "error": "can't find movie or tv"}),
        )
        .await;
        assert!(
            source(&server)
                .search(&film_query())
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn other_errors_are_failures() {
        let server = MockServer::start().await;
        answer(
            &server,
            json!({"status": false, "error": "invalid api key"}),
        )
        .await;
        let error = source(&server).search(&film_query()).await.unwrap_err();
        assert_eq!(error, SourceError::Invalid("invalid api key".into()));
    }

    #[tokio::test]
    async fn the_key_never_shows_in_an_error() {
        let server = MockServer::start().await;
        Mock::given(path("/subtitles"))
            .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(9)))
            .mount(&server)
            .await;
        let error = source(&server)
            .search(&film_query())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("not reachable") && !error.contains("KEY"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn the_episode_is_unpacked_from_the_download() {
        let server = MockServer::start().await;
        let pack = archive::zip(&[
            ("Show.S01E01.srt", b"x"),
            ("Show.S01E02.srt", SRT.as_bytes()),
        ]);
        Mock::given(path("/subtitle/1-2.zip"))
            .and(header("x-api-key", "KEY"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(pack))
            .mount(&server)
            .await;
        let mut candidate = CandidateRef {
            source: "subdl".into(),
            id: "1-2.zip".into(),
            language: Language::PORTUGUESE_BRAZIL,
            episode: Some(Episode::new(1, 2)),
        };
        let source = source(&server);
        assert_eq!(
            source.fetch(&candidate).await.unwrap().cues()[0].text(),
            "Olá"
        );
        candidate.id = "../api/v1/me.zip".into();
        assert_eq!(source.fetch(&candidate).await, Err(SourceError::NotFound));
    }
}
