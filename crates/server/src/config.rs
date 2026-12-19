use std::{fmt, path::PathBuf, str::FromStr};

use secrecy::SecretString;
use sublign_domain::subtitle::Language;
use sublign_infrastructure::sources::OpenSubtitlesLogin;
use tracing::Level;
use url::Url;

const DEFAULT_MODEL: &str = "google/gemini-3.5-flash-lite";
const SHORTEST_TOKEN: usize = 16;

/// Names the variable but never repeats its value, which can be a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{variable} {problem}")]
pub struct ConfigError {
    variable: &'static str,
    problem: String,
}

/// Everything that can be set, read once at the start.
#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    /// What links to subtitles start with, without a slash at the end.
    pub public_base_url: String,
    pub access_token: Option<SecretString>,
    pub data_dir: PathBuf,
    pub log_level: Level,
    /// Most wanted first. Never empty.
    pub languages: Vec<Language>,
    pub real_debrid_key: Option<SecretString>,
    pub open_subtitles: Option<OpenSubtitlesSettings>,
    pub subdl_key: Option<SecretString>,
    pub subsource_key: Option<SecretString>,
    pub open_router: Option<OpenRouterSettings>,
    pub max_video_bytes: u64,
    pub kitsu_map: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct OpenSubtitlesSettings {
    pub key: SecretString,
    pub login: Option<OpenSubtitlesLogin>,
}

#[derive(Debug, Clone)]
pub struct OpenRouterSettings {
    pub key: SecretString,
    pub model: String,
    pub daily_characters: u64,
}

struct Variables<F>(F);

impl<F: Fn(&str) -> Option<String>> Variables<F> {
    /// An empty variable counts as missing, which is what Compose passes on for
    /// one that is not set.
    fn text(&self, name: &str) -> Option<String> {
        (self.0)(name)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    fn secret(&self, name: &str) -> Option<SecretString> {
        self.text(name).map(SecretString::from)
    }

    fn parsed<T>(&self, variable: &'static str, default: T) -> Result<T, ConfigError>
    where
        T: FromStr<Err: fmt::Display>,
    {
        self.text(variable).map_or(Ok(default), |value| {
            value.parse().map_err(|error: T::Err| ConfigError {
                variable,
                problem: error.to_string(),
            })
        })
    }
}

impl Config {
    pub fn from_environment() -> Result<Self, ConfigError> {
        Self::read(|name| std::env::var(name).ok())
    }

    pub fn read(variable: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let variables = Variables(variable);
        let port = variables.parsed("PORT", 7000)?;
        let max_video_megabytes: u32 = variables.parsed("MAX_VIDEO_MEGABYTES", 160)?;
        Ok(Self {
            port,
            public_base_url: base_url(variables.text("PUBLIC_BASE_URL"), port)?,
            access_token: access_token(variables.text("ACCESS_TOKEN"))?,
            data_dir: variables
                .text("DATA_DIR")
                .unwrap_or_else(|| "data".to_owned())
                .into(),
            log_level: variables.parsed("LOG_LEVEL", Level::INFO)?,
            languages: languages(variables.text("LANGUAGES"))?,
            real_debrid_key: variables.secret("REAL_DEBRID_API_KEY"),
            open_subtitles: open_subtitles(&variables)?,
            subdl_key: variables.secret("SUBDL_API_KEY"),
            subsource_key: variables.secret("SUBSOURCE_API_KEY"),
            open_router: open_router(&variables)?,
            max_video_bytes: u64::from(max_video_megabytes) * 1024 * 1024,
            kitsu_map: variables.text("KITSU_MAP_FILE").map(PathBuf::from),
        })
    }
}

fn open_subtitles<F: Fn(&str) -> Option<String>>(
    variables: &Variables<F>,
) -> Result<Option<OpenSubtitlesSettings>, ConfigError> {
    let username = variables.text("OPENSUBTITLES_USERNAME");
    let password = variables.secret("OPENSUBTITLES_PASSWORD");
    let login = match (username, password) {
        (Some(username), Some(password)) => Some(OpenSubtitlesLogin { username, password }),
        (None, None) => None,
        (Some(_), None) => return Err(missing("OPENSUBTITLES_PASSWORD")),
        (None, Some(_)) => return Err(missing("OPENSUBTITLES_USERNAME")),
    };
    let key = variables.secret("OPENSUBTITLES_API_KEY");
    Ok(key.map(|key| OpenSubtitlesSettings { key, login }))
}

fn missing(variable: &'static str) -> ConfigError {
    ConfigError {
        variable,
        problem: "is missing, and a login needs both".to_owned(),
    }
}

fn open_router<F: Fn(&str) -> Option<String>>(
    variables: &Variables<F>,
) -> Result<Option<OpenRouterSettings>, ConfigError> {
    let daily_characters = variables.parsed("TRANSLATION_DAILY_CHARACTER_LIMIT", 300_000)?;
    let model = variables
        .text("OPENROUTER_MODEL")
        .unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    let key = variables.secret("OPENROUTER_API_KEY");
    Ok(key.map(|key| OpenRouterSettings {
        key,
        model,
        daily_characters,
    }))
}

fn base_url(value: Option<String>, port: u16) -> Result<String, ConfigError> {
    let Some(value) = value else {
        return Ok(format!("http://localhost:{port}"));
    };
    let error = |problem: &str| ConfigError {
        variable: "PUBLIC_BASE_URL",
        problem: problem.to_owned(),
    };
    let url = Url::parse(&value).map_err(|_| error("is not an address"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(error("must start with http:// or https://"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(error("must not have anything after the path"));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn access_token(value: Option<String>) -> Result<Option<SecretString>, ConfigError> {
    let Some(value) = value else { return Ok(None) };
    let fits = value.len() >= SHORTEST_TOKEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
    if fits {
        Ok(Some(value.into()))
    } else {
        Err(ConfigError {
            variable: "ACCESS_TOKEN",
            problem: format!("needs at least {SHORTEST_TOKEN} letters, digits, `-` or `_`"),
        })
    }
}

fn languages(value: Option<String>) -> Result<Vec<Language>, ConfigError> {
    let Some(value) = value else {
        return Ok(vec![Language::PORTUGUESE_BRAZIL, Language::ENGLISH]);
    };
    let error = |problem: String| ConfigError {
        variable: "LANGUAGES",
        problem,
    };
    let mut languages: Vec<Language> = Vec::new();
    for name in value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        let language = name
            .parse()
            .map_err(|_| error(format!("has an unknown language: {name}")))?;
        if !languages.contains(&language) {
            languages.push(language);
        }
    }
    if languages.is_empty() {
        Err(error("is empty".to_owned()))
    } else {
        Ok(languages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(variables: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::read(|name| {
            variables
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn nothing_has_to_be_set() {
        let config = read(&[("SUBDL_API_KEY", ""), ("ACCESS_TOKEN", " ")]).unwrap();
        assert_eq!(config.public_base_url, "http://localhost:7000");
        assert_eq!(
            config.languages,
            [Language::PORTUGUESE_BRAZIL, Language::ENGLISH]
        );
        assert!(config.subdl_key.is_none() && config.access_token.is_none());
        assert!(config.open_router.is_none() && config.open_subtitles.is_none());
    }

    #[test]
    fn values_are_checked() {
        for (name, value) in [
            ("PORT", "70000"),
            ("PUBLIC_BASE_URL", "sublign.example.com"),
            ("PUBLIC_BASE_URL", "ftp://sublign.example.com"),
            ("PUBLIC_BASE_URL", "https://sublign.example.com/?a=1"),
            ("ACCESS_TOKEN", "short"),
            ("ACCESS_TOKEN", "with/a/slash/inside/it"),
            ("LANGUAGES", "en,klingon"),
            ("LANGUAGES", ","),
            ("LOG_LEVEL", "loud"),
            ("TRANSLATION_DAILY_CHARACTER_LIMIT", "-1"),
        ] {
            assert_eq!(
                read(&[(name, value)]).unwrap_err().variable,
                name,
                "{value}"
            );
        }
        let half = read(&[("OPENSUBTITLES_USERNAME", "me")]).unwrap_err();
        assert_eq!(half.variable, "OPENSUBTITLES_PASSWORD");
        let config = read(&[
            ("PUBLIC_BASE_URL", "https://sublign.example.com/"),
            ("LANGUAGES", "en, pt-BR, en"),
        ])
        .unwrap();
        assert_eq!(config.public_base_url, "https://sublign.example.com");
        assert_eq!(
            config.languages,
            [Language::ENGLISH, Language::PORTUGUESE_BRAZIL]
        );
    }

    #[test]
    fn secrets_are_not_printed() {
        let secret = "Very-Secret-Value-123";
        let names = [
            "ACCESS_TOKEN",
            "REAL_DEBRID_API_KEY",
            "OPENSUBTITLES_API_KEY",
            "OPENSUBTITLES_PASSWORD",
            "SUBDL_API_KEY",
            "SUBSOURCE_API_KEY",
            "OPENROUTER_API_KEY",
        ];
        let mut variables = names.map(|name| (name, secret)).to_vec();
        variables.push(("OPENSUBTITLES_USERNAME", "me"));
        let printed = format!("{:?}", read(&variables).unwrap());
        assert!(
            printed.contains("REDACTED") && !printed.contains(secret),
            "{printed}"
        );
        let error = read(&[("ACCESS_TOKEN", "secret")]).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("secret"));
    }
}
