//! The whole addon over HTTP, with the real adapters talking to mocked sites.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sublign::{routes::Addon, ticket::TicketOffice};
use sublign_application::{
    DeliverSubtitle, ListSubtitles, TrackTranslator, VideoAccess,
    ports::{SubtitleSource, TranslationBudget},
};
use sublign_domain::subtitle::{Language, SubtitleTrack};
use sublign_infrastructure::{
    http::{AllowedHosts, HttpClient},
    parsing,
    sources::SubSource,
    storage::{DailyBudget, Database},
    translation::OpenRouter,
    video::{MatroskaTrackReader, RealDebridLibrary},
};
use tower::ServiceExt;
use wiremock::{
    Mock, MockServer, Respond, ResponseTemplate,
    matchers::{method, path, query_param},
};

const VIDEO: &[u8] = include_bytes!("../../infrastructure/tests/fixtures/ffmpeg-srt.mkv");
const DIALOGUE: &str = include_str!("../../infrastructure/tests/fixtures/dialogue.srt");
const TOKEN: &str = "an-access-token-for-tests";
const BASE: &str = "https://sublign.example.com";
const NAME: &str = "Show & Co.S01E02.1080p.WEB.H264-CAKES.mkv";

/// Answers ranges of the video, like a file server.
struct FileServer;

impl Respond for FileServer {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let range = request.headers["range"].to_str().unwrap();
        let (start, end) = range
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let start: usize = start.parse().unwrap();
        let end = end.parse::<usize>().unwrap().min(VIDEO.len() - 1);
        ResponseTemplate::new(206)
            .insert_header(
                "Content-Range",
                format!("bytes {start}-{end}/{}", VIDEO.len()),
            )
            .set_body_bytes(&VIDEO[start..=end])
    }
}

/// Puts `[pt]` before every line.
struct Model;

impl Respond for Model {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let body: Value = request.body_json().unwrap();
        let question = body["messages"][1]["content"].as_str().unwrap();
        let mut question: Value = serde_json::from_str(question).unwrap();
        for cue in question["cues"].as_array_mut().unwrap() {
            cue["text"] = format!("[pt] {}", cue["text"].as_str().unwrap()).into();
        }
        let content = json!({"cues": question["cues"]}).to_string();
        ResponseTemplate::new(200)
            .set_body_json(json!({"choices": [{"message": {"content": content}}]}))
    }
}

/// Has to live as long as the test: the mocked sites stop when it is dropped.
struct World {
    sites: MockServer,
    directory: tempfile::TempDir,
}

impl World {
    async fn new() -> Self {
        Self {
            sites: MockServer::start().await,
            directory: tempfile::tempdir().unwrap(),
        }
    }

    /// The torrent with the video, and one subtitle that is 4 seconds late.
    async fn with_everything() -> Self {
        let world = Self::new().await;
        let size = VIDEO.len();
        world
            .answer(
                "/torrents",
                json!([
                    {"id": "T", "filename": NAME, "bytes": size, "status": "downloaded"}
                ]),
            )
            .await;
        world
            .answer(
                "/torrents/info/T",
                json!({
                    "files": [{"path": format!("/{NAME}"), "bytes": size, "selected": 1}],
                    "links": ["https://host/T"],
                }),
            )
            .await;
        let download = format!("{}/file.mkv", world.sites.uri());
        world
            .answer(
                "/unrestrict/link",
                json!({"download": download, "filesize": size}),
            )
            .await;
        Mock::given(path("/file.mkv"))
            .respond_with(FileServer)
            .mount(&world.sites)
            .await;
        Mock::given(path("/chat/completions"))
            .respond_with(Model)
            .mount(&world.sites)
            .await;

        world
            .answer(
                "/movies/search",
                json!({"data": [{"movieId": 7, "season": 1}]}),
            )
            .await;
        let upload = json!({"data": [
            {"subtitleId": 70, "releaseInfo": ["Show.Co.S01E02.720p.HDTV.x264-LOL"], "downloads": 3}
        ]});
        Mock::given(path("/subtitles"))
            .and(query_param("language", "brazilian_portuguese"))
            .respond_with(ResponseTemplate::new(200).set_body_json(upload))
            .mount(&world.sites)
            .await;
        world.answer("/subtitles", json!({"data": []})).await;
        // Never downloaded twice, however often it is asked for.
        Mock::given(path("/subtitles/70/download"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(zipped(&late(4_000))))
            .expect(..=1)
            .mount(&world.sites)
            .await;
        world
    }

    async fn answer(&self, at: &str, body: Value) {
        Mock::given(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&self.sites)
            .await;
    }

    fn addon(&self, token: Option<&str>) -> Router {
        let client = || HttpClient::new(AllowedHosts::loopback(), Duration::from_secs(5)).unwrap();
        let api = || self.sites.uri();
        let database = Database::open(&self.directory.path().join("test.db")).unwrap();
        let languages = vec![Language::PORTUGUESE_BRAZIL, Language::ENGLISH];
        let sources: Vec<Arc<dyn SubtitleSource>> =
            vec![Arc::new(SubSource::with_api(client(), "KEY".into(), api()))];
        let video = VideoAccess::new(
            Arc::new(RealDebridLibrary::with_api(client(), "KEY".into(), api())),
            Arc::new(MatroskaTrackReader::new(client(), 1_000_000)),
        );
        let model = OpenRouter::with_api(client(), "KEY".into(), "some/model".into(), api());
        let budget: Arc<dyn TranslationBudget> =
            Arc::new(DailyBudget::new(database.clone(), 100_000));
        let translator = TrackTranslator::new(Arc::new(model), budget);
        let deadline = Duration::from_secs(10);
        Addon::new(
            ListSubtitles::new(sources.clone(), None, languages.clone(), deadline)
                .with_abilities(true, true),
            DeliverSubtitle::new(
                sources,
                Arc::new(database),
                Some(video),
                Some(translator),
                languages,
                deadline,
            ),
            TicketOffice::new([1; 32]),
            BASE.to_owned(),
            token.map(Into::into),
        )
        .router()
    }
}

fn late(millis: u64) -> String {
    let track = original();
    let cues = track.cues().iter().map(|cue| {
        let span = cue.span();
        let (start, end) = (
            span.start().as_millis() + millis,
            span.end().as_millis() + millis,
        );
        let span = sublign_domain::subtitle::TimeSpan::from_millis(start, end).unwrap();
        sublign_domain::subtitle::Cue::new(span, cue.text()).unwrap()
    });
    parsing::write_srt(&SubtitleTrack::new(track.language(), cues.collect()).unwrap())
}

fn original() -> SubtitleTrack {
    parsing::parse(DIALOGUE.as_bytes(), Language::PORTUGUESE_BRAZIL).unwrap()
}

fn zipped(text: &str) -> Vec<u8> {
    use std::io::{Cursor, Write};

    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("upload.srt", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(text.as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

async fn fetch(app: &Router, address: &str) -> (StatusCode, HeaderMap, String) {
    let request = Request::get(address).header("Origin", "https://web.stremio.com");
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        parts.headers,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

async fn list(app: &Router, address: &str) -> Vec<(String, String, String)> {
    let (status, _, body) = fetch(app, address).await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_str(&body).unwrap();
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let subtitles = body["subtitles"].as_array().unwrap().iter();
    subtitles
        .map(|item| {
            let url = text(&item["url"]);
            (
                text(&item["lang"]),
                text(&item["label"]),
                url.strip_prefix(BASE).unwrap().to_owned(),
            )
        })
        .collect()
}

fn episode() -> String {
    let name = NAME.replace('&', "%26").replace(' ', "%20");
    format!(
        "/subtitles/series/tt0903747%3A1%3A2/filename={name}&videoSize={}.json",
        VIDEO.len()
    )
}

#[tokio::test]
async fn the_manifest_is_what_stremio_expects() {
    let world = World::new().await;
    let app = world.addon(None);
    let (status, headers, body) = fetch(&app, "/manifest.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert!(
        headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    let manifest: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(manifest["resources"], json!(["subtitles"]));
    assert_eq!(manifest["idPrefixes"], json!(["tt", "kitsu"]));
    assert_eq!(manifest["catalogs"], json!([]));
    assert_eq!(fetch(&app, "/health").await.2, "ok");
}

#[tokio::test]
async fn a_late_subtitle_is_put_in_time_with_the_video() {
    let world = World::with_everything().await;
    let app = world.addon(None);
    let offers = list(&app, &episode()).await;
    let labels: Vec<_> = offers
        .iter()
        .map(|(lang, label, _)| format!("{lang} {label}"))
        .collect();
    assert_eq!(
        labels,
        [
            "pob Auto-sync · Show.Co.S01E02.720p.HDTV.x264-LOL",
            "pob As uploaded · Show.Co.S01E02.720p.HDTV.x264-LOL",
            "pob AI translation",
        ]
    );

    let start_of = |srt: &str, index: usize| {
        let track = parsing::parse(srt.as_bytes(), Language::PORTUGUESE_BRAZIL).unwrap();
        track.cues()[index].span().start().as_millis()
    };
    // Twice, the second time from the cache.
    for _ in 0..2 {
        let (status, headers, srt) = fetch(&app, &offers[0].2).await;
        assert_eq!(status, StatusCode::OK, "{srt}");
        assert_eq!(
            headers["content-type"],
            "application/x-subrip; charset=utf-8"
        );
        assert_eq!(headers["access-control-allow-origin"], "*");
        for index in [0, 30, 70] {
            let expected = original().cues()[index].span().start().as_millis();
            assert!(
                start_of(&srt, index).abs_diff(expected) <= 60,
                "cue {index}"
            );
        }
    }
    let (_, _, unchanged) = fetch(&app, &offers[1].2).await;
    assert_eq!(unchanged, late(4_000));
}

#[tokio::test]
async fn the_text_in_the_video_is_translated() {
    let world = World::with_everything().await;
    let app = world.addon(None);
    let offers = list(&app, &episode()).await;
    let (status, _, srt) = fetch(&app, &offers[2].2).await;
    assert_eq!(status, StatusCode::OK, "{srt}");
    let track = parsing::parse(srt.as_bytes(), Language::PORTUGUESE_BRAZIL).unwrap();
    assert_eq!(track.cues().len(), original().cues().len());
    assert_eq!(track.cues()[0].text(), "[pt] Line 1, as spoken.");
}

#[tokio::test]
async fn sites_that_are_down_give_an_empty_list() {
    let world = World::new().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&world.sites)
        .await;
    let app = world.addon(None);
    let (status, headers, body) = fetch(&app, "/subtitles/movie/tt1375666.json").await;
    assert_eq!(
        (status, headers["cache-control"].to_str().unwrap()),
        (StatusCode::OK, "public, max-age=300")
    );
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (&body["subtitles"], &body["cacheMaxAge"]),
        (&json!([]), &json!(300))
    );
}

#[tokio::test]
async fn anime_ids_without_a_mapping_get_no_guesses() {
    let world = World::with_everything().await;
    let app = world.addon(None);
    assert!(
        list(&app, "/subtitles/anime/kitsu%3A1%3A2.json")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn strange_addresses_are_not_found() {
    let world = World::new().await;
    let app = world.addon(None);
    for address in [
        "/",
        "/subtitles/movie/nonsense.json",
        "/subtitles/movie/tt1..%2F..%2Fetc.json",
        "/subtitle/forged.srt",
        "/subtitle/AAAA.AAAA.srt",
    ] {
        assert_eq!(
            fetch(&app, address).await.0,
            StatusCode::NOT_FOUND,
            "{address}"
        );
    }
}

#[tokio::test]
async fn the_access_token_guards_everything_but_signed_links() {
    let world = World::with_everything().await;
    let app = world.addon(Some(TOKEN));
    for address in [
        "/manifest.json".to_owned(),
        "/wrong/manifest.json".to_owned(),
        format!("/{TOKEN}x/manifest.json"),
        episode(),
        format!("/wrong{}", episode()),
    ] {
        assert_eq!(
            fetch(&app, &address).await.0,
            StatusCode::NOT_FOUND,
            "{address}"
        );
    }
    assert_eq!(
        fetch(&app, &format!("/{TOKEN}/manifest.json")).await.0,
        StatusCode::OK
    );
    assert_eq!(fetch(&app, "/health").await.0, StatusCode::OK);
    let offers = list(&app, &format!("/{TOKEN}{}", episode())).await;
    assert!(!offers[0].2.contains(TOKEN));
    assert_eq!(fetch(&app, &offers[0].2).await.0, StatusCode::OK);
}
