use std::{fmt, str::FromStr};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a content ID Sublign understands")]
pub struct InvalidContentId(String);

/// An IMDb title number, written `tt0903747`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImdbId(u64);

impl ImdbId {
    pub const fn number(self) -> u64 {
        self.0
    }
}

impl FromStr for ImdbId {
    type Err = InvalidContentId;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        input
            .strip_prefix("tt")
            .and_then(parse_number)
            .map(Self)
            .ok_or_else(|| InvalidContentId(input.to_owned()))
    }
}

impl fmt::Display for ImdbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tt{:07}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Episode {
    season: u32,
    number: u32,
}

impl Episode {
    pub const fn new(season: u32, number: u32) -> Self {
        Self { season, number }
    }

    pub const fn season(self) -> u32 {
        self.season
    }

    pub const fn number(self) -> u32 {
        self.number
    }
}

impl fmt::Display for Episode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "S{:02}E{:02}", self.season, self.number)
    }
}

/// What is being watched, in the catalogues Stremio uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContentId {
    Imdb {
        title: ImdbId,
        episode: Option<Episode>,
    },
    /// Kitsu lists each season as a title of its own, so there is no season.
    Kitsu { title: u64, episode: Option<u32> },
}

impl FromStr for ContentId {
    type Err = InvalidContentId;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let number = |part: &str| parse_number(part);
        let parts: Vec<&str> = input.split(':').collect();
        let parsed = match parts.as_slice() {
            ["kitsu", title] => parse_number(title).map(|title| Self::Kitsu {
                title,
                episode: None,
            }),
            ["kitsu", title, episode] => {
                parse_number(title)
                    .zip(number(episode))
                    .map(|(title, episode)| Self::Kitsu {
                        title,
                        episode: Some(episode),
                    })
            }
            [title] => title.parse().ok().map(|title| Self::Imdb {
                title,
                episode: None,
            }),
            [title, season, episode] => title
                .parse()
                .ok()
                .zip(number(season).zip(number(episode)))
                .map(|(title, (season, episode))| Self::Imdb {
                    title,
                    episode: Some(Episode::new(season, episode)),
                }),
            _ => None,
        };
        parsed.ok_or_else(|| InvalidContentId(input.to_owned()))
    }
}

impl fmt::Display for ContentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Imdb {
                title,
                episode: None,
            } => write!(f, "{title}"),
            Self::Imdb {
                title,
                episode: Some(episode),
            } => {
                write!(f, "{title}:{}:{}", episode.season, episode.number)
            }
            Self::Kitsu {
                title,
                episode: None,
            } => write!(f, "kitsu:{title}"),
            Self::Kitsu {
                title,
                episode: Some(episode),
            } => write!(f, "kitsu:{title}:{episode}"),
        }
    }
}

/// `str::parse` accepts a leading `+`, which no catalogue uses.
fn parse_number<T: FromStr>(input: &str) -> Option<T> {
    input
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| input.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ids_survive_a_round_trip() {
        for id in [
            "tt1375666",
            "tt0903747:1:2",
            "kitsu:12345:5",
            "kitsu:12345",
            "tt10919420:2:1",
        ] {
            assert_eq!(id.parse::<ContentId>().unwrap().to_string(), id);
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for id in [
            "",
            "tt",
            "ttabc",
            "tt1:2",
            "tt1:2:3:4",
            "kitsu:",
            "kitsu:x:1",
            "tmdb:1",
            "tt+1",
        ] {
            assert!(id.parse::<ContentId>().is_err(), "{id}");
        }
    }
}
