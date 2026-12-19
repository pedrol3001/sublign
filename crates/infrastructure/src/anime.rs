//! Which IMDb title and season belongs to a Kitsu ID.

use std::collections::HashMap;

use serde::Deserialize;
use sublign_application::ports::AnimeCatalog;
use sublign_domain::video::{ContentId, Episode, ImdbId};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the Kitsu map is not valid: {0}")]
pub struct InvalidKitsuMap(String);

/// A list that the owner keeps, because there is no official mapping:
///
/// ```json
/// {"12345": {"imdb": "tt0903747", "season": 2, "first_episode": 13}}
/// ```
///
/// `season` is left out for films. `first_episode` is the number that Kitsu's
/// episode 1 has on IMDb, and is 1 when left out.
#[derive(Debug, Clone)]
pub struct KitsuMap(HashMap<u64, Entry>);

#[derive(Debug, Clone, Copy)]
struct Entry {
    title: ImdbId,
    season: Option<u32>,
    first_episode: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    imdb: String,
    season: Option<u32>,
    first_episode: Option<u32>,
}

impl KitsuMap {
    pub fn parse(json: &str) -> Result<Self, InvalidKitsuMap> {
        let raw: HashMap<u64, RawEntry> =
            serde_json::from_str(json).map_err(|error| InvalidKitsuMap(error.to_string()))?;
        raw.into_iter()
            .map(|(kitsu, raw)| {
                let title = raw
                    .imdb
                    .parse()
                    .map_err(|_| InvalidKitsuMap(format!("{kitsu} has `{}`", raw.imdb)))?;
                let first_episode = raw.first_episode.unwrap_or(1);
                Ok((
                    kitsu,
                    Entry {
                        title,
                        season: raw.season,
                        first_episode,
                    },
                ))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl AnimeCatalog for KitsuMap {
    fn to_imdb(&self, content: ContentId) -> Option<(ImdbId, Option<Episode>)> {
        let ContentId::Kitsu { title, episode } = content else {
            return None;
        };
        let entry = self.0.get(&title)?;
        let episode = match (entry.season, episode) {
            (Some(season), Some(episode)) => {
                let number = entry.first_episode.checked_add(episode.checked_sub(1)?)?;
                Some(Episode::new(season, number))
            }
            (None, _) => None,
            (Some(_), None) => return None,
        };
        Some((entry.title, episode))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look_up(map: &KitsuMap, id: &str) -> Option<String> {
        let (title, episode) = map.to_imdb(id.parse().unwrap())?;
        Some(ContentId::Imdb { title, episode }.to_string())
    }

    #[test]
    fn episodes_are_counted_from_the_first_one() {
        let map = KitsuMap::parse(
            r#"{"1": {"imdb": "tt0903747", "season": 2, "first_episode": 13},
                "2": {"imdb": "tt1375666"}}"#,
        )
        .unwrap();
        assert_eq!(
            look_up(&map, "kitsu:1:3").as_deref(),
            Some("tt0903747:2:15")
        );
        assert_eq!(look_up(&map, "kitsu:2").as_deref(), Some("tt1375666"));
        assert_eq!(look_up(&map, "kitsu:3:1"), None);
        assert_eq!(look_up(&map, "kitsu:1:0"), None);
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(KitsuMap::parse("[]").is_err());
        assert!(KitsuMap::parse(r#"{"1": {"imdb": "903747"}}"#).is_err());
        assert!(KitsuMap::parse(r#"{"1": {"imdb": "tt1", "saeson": 1}}"#).is_err());
    }
}
