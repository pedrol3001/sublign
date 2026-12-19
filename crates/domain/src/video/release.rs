use std::{collections::BTreeSet, fmt};

use super::Episode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a release name needs at least one letter or digit")]
pub struct BlankReleaseName;

/// The name of a video release, such as `Show.S01E02.1080p.WEB.x264-GRP`.
///
/// Two files of the same release have the same cut and so the same timing,
/// which is why names are compared by what decides the cut: the release group
/// first, then where the video came from. Resolution and codec barely matter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ReleaseName(String);

const SOURCES: &[(&str, &[&str])] = &[
    (
        "bluray",
        &["bluray", "bdrip", "brrip", "bdremux", "bd", "uhd"],
    ),
    ("web", &["web", "webdl", "webrip"]),
    ("hdtv", &["hdtv", "pdtv", "tvrip"]),
    ("dvd", &["dvd", "dvdrip"]),
];
const SERVICES: &[&str] = &[
    "amzn", "nf", "dsnp", "hmax", "max", "atvp", "hulu", "pcok", "pmtp", "cr", "hidive", "stan",
];
const CUTS: &[&str] = &[
    "extended",
    "uncut",
    "unrated",
    "theatrical",
    "directors",
    "remastered",
];
const FILE_EXTENSIONS: &[&str] = &["mkv", "mp4", "avi", "m4v", "ts", "webm", "srt", "ass"];

impl ReleaseName {
    pub fn new(name: impl Into<String>) -> Result<Self, BlankReleaseName> {
        let name = name.into();
        let trimmed = name.trim();
        if trimmed.chars().any(char::is_alphanumeric) {
            Ok(Self(trimmed.to_owned()))
        } else {
            Err(BlankReleaseName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Equal apart from case, separators and file extension.
    pub fn same_as(&self, other: &Self) -> bool {
        self.tokens() == other.tokens()
    }

    /// How likely two releases share their timing, from 0 (a different episode)
    /// to 100 (the same release).
    pub fn similarity(&self, other: &Self) -> u8 {
        if let (Some(mine), Some(theirs)) = (self.episode(), other.episode())
            && mine != theirs
        {
            return 0;
        }
        if self.same_as(other) {
            return 100;
        }
        let (mine, theirs) = (self.token_set(), other.token_set());

        let mut score = 1;
        if self.group().is_some_and(|group| theirs.contains(&group))
            || other.group().is_some_and(|group| mine.contains(&group))
        {
            score += 45;
        }
        if self.source().is_some() && self.source() == other.source() {
            score += 25;
        }
        if SERVICES
            .iter()
            .any(|service| mine.contains(*service) && theirs.contains(*service))
        {
            score += 10;
        }
        if CUTS
            .iter()
            .all(|cut| mine.contains(*cut) == theirs.contains(*cut))
        {
            score += 5;
        }
        let shared = mine.intersection(&theirs).count();
        let all = mine.union(&theirs).count().max(1);
        // At most 13, so a full score stays reserved for equal names.
        score + u8::try_from(shared * 13 / all).unwrap_or(13)
    }

    /// The episode named in the release, if it uses the `S01E02` or `1x02` form.
    pub fn episode(&self) -> Option<Episode> {
        self.tokens().iter().find_map(|token| parse_episode(token))
    }

    fn source(&self) -> Option<&'static str> {
        let tokens = self.token_set();
        SOURCES
            .iter()
            .find(|(_, names)| names.iter().any(|name| tokens.contains(*name)))
            .map(|(source, _)| *source)
    }

    fn group(&self) -> Option<String> {
        let name = self.without_extension();
        // Anime releases put the group first in brackets, the rest put it last.
        let raw = match name.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
            Some((group, _)) => group,
            None => name.rsplit_once('-')?.1,
        };
        let group: String = raw
            .chars()
            .take_while(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase();
        // `WEB-DL` and `- 05` also have a dash, but no group after it.
        let is_group = group.len() > 1
            && group != "dl"
            && !group.bytes().all(|byte| byte.is_ascii_digit())
            && !SOURCES
                .iter()
                .any(|(_, names)| names.contains(&group.as_str()));
        is_group.then_some(group)
    }

    fn without_extension(&self) -> &str {
        match self.0.rsplit_once('.') {
            Some((stem, extension))
                if FILE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()) =>
            {
                stem
            }
            _ => &self.0,
        }
    }

    fn tokens(&self) -> Vec<String> {
        self.without_extension()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|token| !token.is_empty())
            .map(str::to_lowercase)
            .collect()
    }

    fn token_set(&self) -> BTreeSet<String> {
        self.tokens().into_iter().collect()
    }
}

impl fmt::Display for ReleaseName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn parse_episode(token: &str) -> Option<Episode> {
    let (season, number) = match token.strip_prefix('s') {
        Some(rest) => rest.split_once('e')?,
        None => token.split_once('x')?,
    };
    // `S01E02E03` and `S01E02v2` start with the episode we want.
    let digits = number
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(number.len());
    let number = &number[..digits];
    // Four digits are a resolution, such as `1920x1080`.
    let plausible = |part: &str| {
        (1..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    (plausible(season) && plausible(number))
        .then(|| Some(Episode::new(season.parse().ok()?, number.parse().ok()?)))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(name: &str) -> ReleaseName {
        ReleaseName::new(name).unwrap()
    }

    #[test]
    fn episodes_are_read_from_common_forms() {
        let episode = |text| name(text).episode();
        assert_eq!(episode("Show.S01E02.1080p.mkv"), Some(Episode::new(1, 2)));
        assert_eq!(episode("show 1x02 hdtv"), Some(Episode::new(1, 2)));
        assert_eq!(episode("Show.S01E02v2.mkv"), Some(Episode::new(1, 2)));
        assert_eq!(episode("Film.2010.1920x1080.mkv"), None);
        assert_eq!(episode("Show.Season.1"), None);
    }

    #[test]
    fn the_same_group_beats_the_same_source() {
        let playing = name("Show.S01E02.1080p.AMZN.WEB-DL.DDP5.1.H.264-NTb.mkv");
        let same_group = playing.similarity(&name("Show.S01E02.720p.AMZN.WEB-DL.DDP5.1.H.264-NTb"));
        let same_source = playing.similarity(&name("Show.S01E02.1080p.WEB.H264-CAKES"));
        let other_source = playing.similarity(&name("Show.S01E02.1080p.BluRay.x264-ROVERS"));
        assert!(same_group > same_source && same_source > other_source && other_source > 0);
        assert_eq!(playing.similarity(&playing), 100);
    }

    #[test]
    fn another_episode_is_never_similar() {
        let playing = name("Show.S01E02.1080p.WEB.H264-CAKES");
        assert_eq!(
            playing.similarity(&name("Show.S01E03.1080p.WEB.H264-CAKES")),
            0
        );
    }

    #[test]
    fn web_dl_is_not_a_group() {
        assert_eq!(name("Film.2010.1080p.WEB-DL").group(), None);
        assert_eq!(
            name("[SubGroup] Show - 05 (1080p).mkv").group().as_deref(),
            Some("subgroup")
        );
        assert_eq!(
            name("Show.S01E02.x264-GRP[tag].mkv").group().as_deref(),
            Some("grp")
        );
    }
}
