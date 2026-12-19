use std::{fs, path::Path, sync::Arc, time::Duration};

use secrecy::SecretString;
use sublign_application::{
    DeliverSubtitle, ListSubtitles, TrackTranslator, VideoAccess,
    ports::{AnimeCatalog, SubtitleSource},
};
use sublign_infrastructure::{
    anime::{InvalidKitsuMap, KitsuMap},
    http::{AllowedHosts, HttpClient, HttpError},
    sources::{CachedSource, OpenSubtitles, SubDl, SubSource},
    storage::{DailyBudget, Database, StorageError},
    translation::OpenRouter,
    video::{MatroskaTrackReader, RealDebridLibrary},
};

use crate::{
    config::{Config, OpenRouterSettings},
    routes::Addon,
    ticket::TicketOffice,
};

/// Players give up on a list after a while, and wait for all addons together.
const SEARCH_DEADLINE: Duration = Duration::from_secs(6);
/// Enough to translate a long film. Work goes on when the player gives up, so
/// choosing the subtitle again gets the finished one.
const DELIVERY_DEADLINE: Duration = Duration::from_mins(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const VIDEO_TIMEOUT: Duration = Duration::from_mins(1);
const TRANSLATION_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("cannot use the data directory {path}: {reason}")]
    DataDirectory {
        path: String,
        reason: std::io::Error,
    },
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("cannot read KITSU_MAP_FILE: {0}")]
    KitsuFile(std::io::Error),
    #[error(transparent)]
    KitsuMap(#[from] InvalidKitsuMap),
    #[error("the system has no random numbers: {0}")]
    Random(#[from] getrandom::Error),
    #[error("the signing key in the database is damaged")]
    SigningKey,
}

/// Puts the parts together that the configuration asks for.
pub fn build(config: Config) -> Result<Addon, StartError> {
    let database = open_database(&config.data_dir)?;
    let tickets = TicketOffice::new(signing_key(&database)?);
    let sources = sources(&config)?;
    let video = config
        .real_debrid_key
        .map(|key| video_access(key, config.max_video_bytes))
        .transpose()?;
    let translator = config
        .open_router
        .map(|settings| translator(settings, &database))
        .transpose()?;
    let anime = config
        .kitsu_map
        .as_deref()
        .map(read_kitsu_map)
        .transpose()?;

    tracing::info!(
        sources = ?sources.iter().map(|source| source.name()).collect::<Vec<_>>(),
        sync = video.is_some(),
        translation = translator.is_some(),
        languages = ?config.languages.iter().map(|language| language.tag()).collect::<Vec<_>>(),
        "configured"
    );
    if sources.is_empty() && (video.is_none() || translator.is_none()) {
        tracing::warn!("no subtitle source is configured, so all lists will be empty");
    }
    let list = ListSubtitles::new(
        sources.clone(),
        anime,
        config.languages.clone(),
        SEARCH_DEADLINE,
    )
    .with_abilities(video.is_some(), translator.is_some());
    let deliver = DeliverSubtitle::new(
        sources,
        Arc::new(database),
        video,
        translator,
        config.languages,
        DELIVERY_DEADLINE,
    );
    Ok(Addon::new(
        list,
        deliver,
        tickets,
        config.public_base_url,
        config.access_token,
    ))
}

fn open_database(directory: &Path) -> Result<Database, StartError> {
    fs::create_dir_all(directory).map_err(|reason| StartError::DataDirectory {
        path: directory.display().to_string(),
        reason,
    })?;
    Ok(Database::open(&directory.join("sublign.db"))?)
}

fn signing_key(database: &Database) -> Result<[u8; 32], StartError> {
    let mut fresh = [0; 32];
    getrandom::fill(&mut fresh)?;
    database
        .secret("links", &fresh)?
        .try_into()
        .map_err(|_| StartError::SigningKey)
}

fn sources(config: &Config) -> Result<Vec<Arc<dyn SubtitleSource>>, StartError> {
    let client = |hosts: AllowedHosts| HttpClient::new(hosts, REQUEST_TIMEOUT);
    let mut sources: Vec<Arc<dyn SubtitleSource>> = Vec::new();
    if let Some(settings) = config.open_subtitles.clone() {
        let client = client(OpenSubtitles::hosts())?;
        let source = OpenSubtitles::new(client, settings.key, settings.login);
        sources.push(Arc::new(CachedSource::new(source)));
    }
    if let Some(key) = config.subdl_key.clone() {
        let source = SubDl::new(client(SubDl::hosts())?, key);
        sources.push(Arc::new(CachedSource::new(source)));
    }
    if let Some(key) = config.subsource_key.clone() {
        let source = SubSource::new(client(SubSource::hosts())?, key);
        sources.push(Arc::new(CachedSource::new(source)));
    }
    Ok(sources)
}

fn video_access(key: SecretString, max_bytes: u64) -> Result<VideoAccess, HttpError> {
    let api = HttpClient::new(RealDebridLibrary::hosts(), REQUEST_TIMEOUT)?;
    let files = HttpClient::new(RealDebridLibrary::hosts(), VIDEO_TIMEOUT)?;
    Ok(VideoAccess::new(
        Arc::new(RealDebridLibrary::new(api, key)),
        Arc::new(MatroskaTrackReader::new(files, max_bytes)),
    ))
}

fn translator(
    settings: OpenRouterSettings,
    database: &Database,
) -> Result<TrackTranslator, HttpError> {
    let client = HttpClient::new(OpenRouter::hosts(), TRANSLATION_TIMEOUT)?;
    let budget = DailyBudget::new(database.clone(), settings.daily_characters);
    let model = OpenRouter::new(client, settings.key, settings.model);
    Ok(TrackTranslator::new(Arc::new(model), Arc::new(budget)))
}

fn read_kitsu_map(path: &Path) -> Result<Arc<dyn AnimeCatalog>, StartError> {
    let text = fs::read_to_string(path).map_err(StartError::KitsuFile)?;
    Ok(Arc::new(KitsuMap::parse(&text)?))
}
