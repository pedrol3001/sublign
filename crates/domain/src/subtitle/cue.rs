use super::{TimeSpan, Timestamp};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidCue {
    #[error("a cue needs some text")]
    Blank,
}

/// One piece of text shown for a stretch of time. Lines are separated by `\n`,
/// and the only markup is `<i>`, `<b>` and `<u>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    span: TimeSpan,
    text: String,
}

impl Cue {
    pub fn new(span: TimeSpan, text: impl Into<String>) -> Result<Self, InvalidCue> {
        let text = text.into();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(InvalidCue::Blank);
        }
        let text = if trimmed.len() == text.len() {
            text
        } else {
            trimmed.to_owned()
        };
        Ok(Self { span, text })
    }

    pub const fn span(&self) -> TimeSpan {
        self.span
    }

    pub const fn start(&self) -> Timestamp {
        self.span.start()
    }

    pub const fn end(&self) -> Timestamp {
        self.span.end()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn with_span(&self, span: TimeSpan) -> Self {
        Self {
            span,
            text: self.text.clone(),
        }
    }

    pub fn with_text(&self, text: impl Into<String>) -> Result<Self, InvalidCue> {
        Self::new(self.span, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_trimmed_and_never_blank() {
        let span = TimeSpan::from_millis(0, 1).unwrap();
        assert_eq!(Cue::new(span, " \n "), Err(InvalidCue::Blank));
        assert_eq!(Cue::new(span, " hi\n").unwrap().text(), "hi");
    }
}
