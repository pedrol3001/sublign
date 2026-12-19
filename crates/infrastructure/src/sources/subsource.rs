use std::fmt;

use async_trait::async_trait;
use futures::future::try_join_all;
use reqwest::RequestBuilder;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use sublign_application::ports::{
    CandidateRef, SearchQuery, SourceError, SubtitleCandidate, SubtitleSource,
};
use sublign_domain::{
    subtitle::{Language, SubtitleTrack},
    video::Episode,
};

use super::{MAX_DOWNLOAD, archive, closest_release, json, send};
use crate::http::{AllowedHosts, HttpClient, read_body};

const API: &str = "https://api.subsource.net/api/v1";

/// The API of subsource.net, which lists each season as a title of its own.
pub struct SubSource {
    client: HttpClient,
    key: SecretString,
    api: String,
}

#[derive(Debug, Deserialize)]
struct Answer<T> {
    data: Vec<T>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Title {
    movie_id: u64,
    season: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    subtitle_id: u64,
    #[serde(default)]
    release_info: Vec<String>,
    hearing_impaired: Option<bool>,
    foreign_parts: Option<bool>,
    #[serde(default)]
    downloads: u64,
}

impl fmt::Debug for SubSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubSource").finish_non_exhaustive()
    }
}

impl SubSource {
    pub fn hosts() -> AllowedHosts {
        AllowedHosts::new(&["api.subsource.net"])
    }

    pub fn new(client: HttpClient, key: SecretString) -> Self {
        Self::with_api(client, key, API.to_owned())
    }

    /// For tests, which have the API somewhere else.
    pub fn with_api(client: HttpClient, key: SecretString, api: String) -> Self {
        Self { client, key, api }
    }

    fn get(&self, path: &str) -> Result<RequestBuilder, SourceError> {
        let request = self.client.get(&format!("{}{path}", self.api))?;
        Ok(request.header("X-API-Key", self.key.expose_secret()))
    }

    async fn find_title(&self, query: &SearchQuery) -> Result<Option<u64>, SourceError> {
        let season = query.episode.map(Episode::season);
        let mut parameters = vec![
            ("searchType", "imdb".to_owned()),
            ("imdb", query.title.to_string()),
        ];
        parameters.extend(season.map(|season| ("season", season.to_string())));
        let request = self.get("/movies/search")?.query(&parameters);
        let answer: Answer<Title> = json(send(request).await?).await?;
        let title = answer
            .data
            .into_iter()
            .find(|title| match (season, title.season) {
                (Some(wanted), Some(listed)) => wanted == listed,
                _ => true,
            });
        Ok(title.map(|title| title.movie_id))
    }

    async fn search_language(
        &self,
        title: u64,
        query: &SearchQuery,
        language: Language,
    ) -> Result<Vec<SubtitleCandidate>, SourceError> {
        let request = self.get("/subtitles")?.query(&[
            ("movieId", title.to_string()),
            ("language", language_code(language)),
            ("sort", "popular".to_owned()),
            ("limit", "100".to_owned()),
        ]);
        let answer: Answer<Item> = json(send(request).await?).await?;
        let candidates = answer.data.into_iter().filter_map(|item| {
            Some(SubtitleCandidate {
                reference: CandidateRef {
                    source: self.name().to_owned(),
                    id: item.subtitle_id.to_string(),
                    language,
                    episode: query.episode,
                },
                release: closest_release(item.release_info.iter().map(String::as_str), query)?,
                hash_match: false,
                hearing_impaired: item.hearing_impaired.unwrap_or(false),
                forced: item.foreign_parts.unwrap_or(false),
                machine_translated: false,
                downloads: item.downloads,
            })
        });
        Ok(candidates.collect())
    }
}

/// The site uses English names, such as `brazilian_portuguese`.
fn language_code(language: Language) -> String {
    match language.tag() {
        "pt-BR" => "brazilian_portuguese".to_owned(),
        "pt-PT" => "portuguese".to_owned(),
        "fa" => "farsi_persian".to_owned(),
        _ => language.name().to_lowercase(),
    }
}

#[async_trait]
impl SubtitleSource for SubSource {
    fn name(&self) -> &'static str {
        "subsource"
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<SubtitleCandidate>, SourceError> {
        let title = match self.find_title(query).await {
            Ok(Some(title)) => title,
            Ok(None) | Err(SourceError::NotFound) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut searches = Vec::with_capacity(query.languages.len());
        for language in &query.languages {
            searches.push(self.search_language(title, query, *language));
        }
        Ok(try_join_all(searches).await?.concat())
    }

    async fn fetch(&self, candidate: &CandidateRef) -> Result<SubtitleTrack, SourceError> {
        let id: u64 = candidate.id.parse().map_err(|_| SourceError::NotFound)?;
        let response = send(self.get(&format!("/subtitles/{id}/download"))?).await?;
        let bytes = read_body(response, MAX_DOWNLOAD).await?;
        archive::read_subtitle(bytes, candidate.language, candidate.episode)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, path, query_param},
    };

    use super::{
        super::tests::{SRT, client, episode_query, film_query},
        *,
    };

    fn source(server: &MockServer) -> SubSource {
        SubSource::with_api(client(), "KEY".into(), server.uri())
    }

    #[tokio::test]
    async fn the_season_is_found_first_and_then_its_subtitles() {
        let server = MockServer::start().await;
        let titles = json!({"success": true, "data": [
            {"movieId": 5, "title": "Show", "season": 2},
            {"movieId": 7, "title": "Show", "season": 1},
        ]});
        Mock::given(path("/movies/search"))
            .and(header("X-API-Key", "KEY"))
            .and(query_param("searchType", "imdb"))
            .and(query_param("imdb", "tt0903747"))
            .and(query_param("season", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(titles))
            .mount(&server)
            .await;
        for (code, id) in [("brazilian_portuguese", 70), ("english", 71)] {
            let data = json!({"success": true, "data": [
                {"subtitleId": id, "downloads": 5, "hearingImpaired": null,
                 "releaseInfo": ["Show.S01E01.WEB-AAA", "Show.S01E02.1080p.WEB.H264-CAKES"]},
                {"subtitleId": 1, "releaseInfo": []},
            ]});
            Mock::given(path("/subtitles"))
                .and(query_param("movieId", "7"))
                .and(query_param("language", code))
                .respond_with(ResponseTemplate::new(200).set_body_json(data))
                .expect(1)
                .mount(&server)
                .await;
        }
        let found = source(&server).search(&episode_query()).await.unwrap();
        let ids: Vec<_> = found.iter().map(|c| c.reference.id.as_str()).collect();
        assert_eq!(ids, ["70", "71"]);
        assert_eq!(
            found[0].release.as_str(),
            "Show.S01E02.1080p.WEB.H264-CAKES"
        );
    }

    #[tokio::test]
    async fn an_unknown_title_is_an_empty_list() {
        for response in [
            ResponseTemplate::new(404),
            ResponseTemplate::new(200).set_body_json(json!({"success": true, "data": []})),
        ] {
            let server = MockServer::start().await;
            Mock::given(path("/movies/search"))
                .respond_with(response)
                .mount(&server)
                .await;
            assert!(
                source(&server)
                    .search(&film_query())
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn failures_have_their_own_errors() {
        for (status, expected) in [
            (401, SourceError::Unauthorized),
            (429, SourceError::RateLimited),
            (
                500,
                SourceError::Unavailable("500 Internal Server Error".into()),
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(path("/movies/search"))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
            assert_eq!(source(&server).search(&film_query()).await, Err(expected));
        }
    }

    #[tokio::test]
    async fn the_download_is_unpacked() {
        let server = MockServer::start().await;
        let zip = archive::zip(&[("a.srt", SRT.as_bytes())]);
        Mock::given(path("/subtitles/70/download"))
            .and(header("X-API-Key", "KEY"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(zip))
            .mount(&server)
            .await;
        let candidate = CandidateRef {
            source: "subsource".into(),
            id: "70".into(),
            language: Language::ENGLISH,
            episode: Some(Episode::new(1, 2)),
        };
        assert_eq!(
            source(&server)
                .fetch(&candidate)
                .await
                .unwrap()
                .cues()
                .len(),
            1
        );
        let strange = CandidateRef {
            id: "70/../1".into(),
            ..candidate
        };
        assert_eq!(
            source(&server).fetch(&strange).await,
            Err(SourceError::NotFound)
        );
    }
}
