/// Subtitle file formats Sublign understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SubtitleFormat {
    Srt,
    Ass,
    WebVtt,
}

impl SubtitleFormat {
    pub fn from_file_name(name: &str) -> Option<Self> {
        let (_, extension) = name.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "srt" => Some(Self::Srt),
            "ass" | "ssa" => Some(Self::Ass),
            "vtt" => Some(Self::WebVtt),
            _ => None,
        }
    }

    /// Recognises a format from the text itself, because uploads are often
    /// misnamed. Only SRT has no marker of its own, so it is the last guess.
    pub fn detect(text: &str) -> Option<Self> {
        let head = text.trim_start();
        if head.starts_with("WEBVTT") {
            Some(Self::WebVtt)
        } else if head.starts_with("[Script Info]") || text.contains("\n[Events]") {
            Some(Self::Ass)
        } else if text.contains("-->") {
            Some(Self::Srt)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_decides_the_format() {
        assert_eq!(
            SubtitleFormat::detect("WEBVTT\n\n"),
            Some(SubtitleFormat::WebVtt)
        );
        assert_eq!(
            SubtitleFormat::detect("[Script Info]\n"),
            Some(SubtitleFormat::Ass)
        );
        assert_eq!(
            SubtitleFormat::detect("1\n00:00:01,000 --> 00:00:02,000\nhi"),
            Some(SubtitleFormat::Srt)
        );
        assert_eq!(SubtitleFormat::detect("<html>"), None);
    }

    #[test]
    fn names_are_matched_without_case() {
        assert_eq!(
            SubtitleFormat::from_file_name("a.b.SSA"),
            Some(SubtitleFormat::Ass)
        );
        assert_eq!(SubtitleFormat::from_file_name("readme"), None);
    }
}
