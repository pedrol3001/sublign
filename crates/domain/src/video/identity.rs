use std::{fmt, str::FromStr};

use super::{ContentId, ReleaseName};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a movie hash is 16 hexadecimal digits")]
pub struct InvalidMovieHash;

/// The OpenSubtitles hash of a video file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MovieHash(String);

impl FromStr for MovieHash {
    type Err = InvalidMovieHash;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        if input.len() == 16 && input.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            Ok(Self(input.to_ascii_lowercase()))
        } else {
            Err(InvalidMovieHash)
        }
    }
}

impl fmt::Display for MovieHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Everything the player told us about the file it is playing. Only the content
/// is certain; players leave out what they do not know.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VideoIdentity {
    content: ContentId,
    release: Option<ReleaseName>,
    size: Option<u64>,
    hash: Option<MovieHash>,
}

impl VideoIdentity {
    pub const fn new(content: ContentId) -> Self {
        Self {
            content,
            release: None,
            size: None,
            hash: None,
        }
    }

    #[must_use]
    pub fn with_release(mut self, release: Option<ReleaseName>) -> Self {
        self.release = release;
        self
    }

    /// A size of zero means that the player did not know it.
    #[must_use]
    pub fn with_size(mut self, size: Option<u64>) -> Self {
        self.size = size.filter(|size| *size > 0);
        self
    }

    #[must_use]
    pub fn with_hash(mut self, hash: Option<MovieHash>) -> Self {
        self.hash = hash;
        self
    }

    pub const fn content(&self) -> ContentId {
        self.content
    }

    pub const fn release(&self) -> Option<&ReleaseName> {
        self.release.as_ref()
    }

    pub const fn size(&self) -> Option<u64> {
        self.size
    }

    pub const fn hash(&self) -> Option<&MovieHash> {
        self.hash.as_ref()
    }

    /// Whether a file with this name and size is the one being played.
    ///
    /// The exact byte size is strong evidence, so a slightly different name
    /// still matches when the size agrees. Without a size the name has to be
    /// the same.
    pub fn is_file(&self, name: &ReleaseName, size: u64) -> bool {
        let Some(release) = &self.release else {
            return self.size == Some(size);
        };
        match self.size {
            Some(wanted) => wanted == size && release.similarity(name) > 0,
            None => release.same_as(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(release: Option<&str>, size: Option<u64>) -> VideoIdentity {
        VideoIdentity::new("tt1:1:2".parse().unwrap())
            .with_release(release.and_then(|name| ReleaseName::new(name).ok()))
            .with_size(size)
    }

    fn name(name: &str) -> ReleaseName {
        ReleaseName::new(name).unwrap()
    }

    #[test]
    fn a_hash_is_sixteen_hex_digits() {
        assert_eq!(
            "8E245D9679D31E12".parse::<MovieHash>().unwrap().to_string(),
            "8e245d9679d31e12"
        );
        assert!("8e245d9679d31e1".parse::<MovieHash>().is_err());
        assert!("8e245d9679d31e1z".parse::<MovieHash>().is_err());
    }

    #[test]
    fn size_and_name_together_identify_a_file() {
        let video = playing(Some("Show.S01E02.1080p.WEB.x264-GRP.mkv"), Some(100));
        assert!(video.is_file(&name("Show S01E02 1080p WEB x264-GRP.mkv"), 100));
        assert!(!video.is_file(&name("Show.S01E02.1080p.WEB.x264-GRP.mkv"), 101));
        assert!(!video.is_file(&name("Show.S01E03.1080p.WEB.x264-GRP.mkv"), 100));
    }

    #[test]
    fn without_a_size_the_name_must_be_equal() {
        let video = playing(Some("Show.S01E02.1080p.WEB.x264-GRP.mkv"), None);
        assert!(video.is_file(&name("show.s01e02.1080p.web.x264-grp.mkv"), 100));
        assert!(!video.is_file(&name("Show.S01E02.720p.WEB.x264-GRP.mkv"), 100));
        assert!(!playing(None, None).is_file(&name("Show.S01E02.mkv"), 100));
    }
}
