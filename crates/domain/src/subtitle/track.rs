use super::{Cue, Language, TimeSpan};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidTrack {
    #[error("a subtitle track needs at least one cue")]
    Empty,
    #[error("expected {expected} texts, got {actual}")]
    TextCount { expected: usize, actual: usize },
    #[error("a translated text is blank")]
    BlankText,
}

/// A whole subtitle in one language: at least one cue, in order of start time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleTrack {
    language: Language,
    cues: Vec<Cue>,
}

impl SubtitleTrack {
    pub fn new(language: Language, mut cues: Vec<Cue>) -> Result<Self, InvalidTrack> {
        if cues.is_empty() {
            return Err(InvalidTrack::Empty);
        }
        // Stable, so that simultaneous cues keep the order of the file.
        cues.sort_by_key(Cue::span);
        Ok(Self { language, cues })
    }

    pub const fn language(&self) -> Language {
        self.language
    }

    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    pub fn texts(&self) -> impl ExactSizeIterator<Item = &str> {
        self.cues.iter().map(Cue::text)
    }

    /// When something is on screen, as ordered spans that do not overlap.
    pub fn activity(&self) -> Vec<TimeSpan> {
        TimeSpan::merge(self.cues.iter().map(Cue::span).collect())
    }

    /// The same timing with other words, one text per cue.
    pub fn translated(&self, language: Language, texts: &[String]) -> Result<Self, InvalidTrack> {
        if texts.len() != self.cues.len() {
            return Err(InvalidTrack::TextCount {
                expected: self.cues.len(),
                actual: texts.len(),
            });
        }
        let cues = self
            .cues
            .iter()
            .zip(texts)
            .map(|(cue, text)| cue.with_text(text.as_str()))
            .collect::<Result<_, _>>()
            .map_err(|_| InvalidTrack::BlankText)?;
        Self::new(language, cues)
    }

    /// Joins consecutive cues that show the same text without a visible gap.
    ///
    /// Animated ASS signs are written as dozens of one-frame events. Left alone
    /// they flicker as SRT and would each be paid for in a translation.
    #[must_use]
    pub fn without_repeats(self) -> Self {
        const VISIBLE_GAP_MS: u64 = 100;
        let mut kept: Vec<Cue> = Vec::with_capacity(self.cues.len());
        for cue in self.cues {
            // Two events can be interleaved, so look a little further back.
            let repeated = kept.iter_mut().rev().take(4).find(|earlier| {
                earlier.text() == cue.text()
                    && cue.start().as_millis() <= earlier.end().as_millis() + VISIBLE_GAP_MS
            });
            match repeated {
                Some(earlier) => {
                    let end = earlier.end().max(cue.end());
                    if let Ok(span) = TimeSpan::new(earlier.start(), end) {
                        *earlier = earlier.with_span(span);
                    }
                }
                None => kept.push(cue),
            }
        }
        Self {
            language: self.language,
            cues: kept,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: u64, end: u64, text: &str) -> Cue {
        Cue::new(TimeSpan::from_millis(start, end).unwrap(), text).unwrap()
    }

    #[test]
    fn cues_are_ordered_and_never_empty() {
        assert_eq!(
            SubtitleTrack::new(Language::ENGLISH, vec![]),
            Err(InvalidTrack::Empty)
        );
        let track =
            SubtitleTrack::new(Language::ENGLISH, vec![cue(5, 6, "b"), cue(1, 2, "a")]).unwrap();
        assert_eq!(track.texts().collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn translation_keeps_the_timing() {
        let track =
            SubtitleTrack::new(Language::ENGLISH, vec![cue(1, 2, "a"), cue(5, 6, "b")]).unwrap();
        let texts = ["x".to_owned(), "y".to_owned()];
        let translated = track
            .translated(Language::PORTUGUESE_BRAZIL, &texts)
            .unwrap();
        assert_eq!(translated.cues()[1], cue(5, 6, "y"));
        assert_eq!(translated.language(), Language::PORTUGUESE_BRAZIL);
        assert!(track.translated(Language::ENGLISH, &texts[..1]).is_err());
    }

    #[test]
    fn frame_by_frame_repeats_become_one_cue() {
        let cues = vec![
            cue(0, 40, "SIGN"),
            cue(10, 900, "talk"),
            cue(40, 80, "SIGN"),
            cue(80, 120, "SIGN"),
            cue(5_000, 5_500, "SIGN"),
        ];
        let track = SubtitleTrack::new(Language::ENGLISH, cues)
            .unwrap()
            .without_repeats();
        assert_eq!(
            track.cues(),
            [
                cue(0, 120, "SIGN"),
                cue(10, 900, "talk"),
                cue(5_000, 5_500, "SIGN")
            ]
        );
    }
}
