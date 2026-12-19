use async_trait::async_trait;
use sublign_domain::subtitle::Language;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TranslatorError {
    #[error("the key was refused or has no credit")]
    Unauthorized,
    #[error("too many requests")]
    RateLimited,
    #[error("unexpected answer: {0}")]
    Invalid(String),
    #[error("not reachable: {0}")]
    Unavailable(String),
}

impl TranslatorError {
    pub const fn is_worth_retrying(&self) -> bool {
        !matches!(self, Self::Unauthorized)
    }
}

/// A text with a number, so that every answer can be put back in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberedText {
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationBatch {
    pub from: Language,
    pub to: Language,
    /// The lines just before this batch. They are not to be translated.
    pub context: Vec<String>,
    pub texts: Vec<NumberedText>,
}

/// Translates one batch. The answer is not trusted: the use case checks it.
#[async_trait]
pub trait Translator: Send + Sync {
    async fn translate(
        &self,
        batch: &TranslationBatch,
    ) -> Result<Vec<NumberedText>, TranslatorError>;
}

/// A daily allowance, so that a bug cannot run up a bill.
#[async_trait]
pub trait TranslationBudget: Send + Sync {
    /// Takes `characters` from today's allowance, or nothing if it is too much.
    async fn try_spend(&self, characters: u64) -> bool;
}
