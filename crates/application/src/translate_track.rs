use std::{collections::BTreeMap, fmt, sync::Arc, time::Duration};

use futures::{StreamExt, stream};
use sublign_domain::subtitle::{Language, SubtitleTrack};

use crate::ports::{
    NumberedText, TranslationBatch, TranslationBudget, Translator, TranslatorError,
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TranslationError {
    #[error("today's translation allowance does not cover {characters} more characters")]
    BudgetSpent { characters: u64 },
    #[error("{missing} of {total} texts came back untranslated")]
    Incomplete { missing: usize, total: usize },
    #[error(transparent)]
    Translator(#[from] TranslatorError),
}

/// Translates a whole track in batches and checks every answer.
#[derive(Clone)]
pub struct TrackTranslator {
    translator: Arc<dyn Translator>,
    budget: Arc<dyn TranslationBudget>,
}

/// Enough lines to keep a conversation together, few enough to count reliably.
const BATCH: usize = 40;
const CONTEXT: usize = 6;
const PARALLEL: usize = 4;
const ATTEMPTS: u32 = 3;
/// Above this share of untranslated cues, a result is not worth watching.
const TOLERATED_MISSING_PERCENT: usize = 10;
const TAGS: [&str; 6] = ["<i>", "</i>", "<b>", "</b>", "<u>", "</u>"];

impl fmt::Debug for TrackTranslator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrackTranslator").finish_non_exhaustive()
    }
}

/// A translated track, and how many cues kept their original words.
pub(crate) struct Translated {
    pub track: SubtitleTrack,
    pub untranslated: usize,
}

impl TrackTranslator {
    pub fn new(translator: Arc<dyn Translator>, budget: Arc<dyn TranslationBudget>) -> Self {
        Self { translator, budget }
    }

    pub(crate) async fn translate(
        &self,
        track: &SubtitleTrack,
        to: Language,
    ) -> Result<Translated, TranslationError> {
        let texts: Vec<String> = track.texts().map(str::to_owned).collect();
        // Reserved as a whole first, so the allowance never ends halfway, after
        // money was already spent on a subtitle that nobody gets.
        self.spend(characters(texts.iter())).await?;

        let batches: Vec<TranslationBatch> = (0..texts.len())
            .step_by(BATCH)
            .map(|first| TranslationBatch {
                from: track.language(),
                to,
                context: texts[first.saturating_sub(CONTEXT)..first].to_vec(),
                texts: (first..texts.len().min(first + BATCH))
                    .map(|number| NumberedText {
                        number,
                        text: texts[number].clone(),
                    })
                    .collect(),
            })
            .collect();

        let mut answers = BTreeMap::new();
        let mut first_error = None;
        let mut running = stream::iter(batches)
            .map(|batch| self.translate_batch(batch))
            .buffer_unordered(PARALLEL);
        while let Some((accepted, error)) = running.next().await {
            answers.extend(accepted);
            if let Some(error) = error {
                if !error.is_worth_retrying() {
                    return Err(error.into());
                }
                first_error.get_or_insert(error);
            }
        }

        let total = texts.len();
        let missing = total - answers.len();
        if missing * 100 > total * TOLERATED_MISSING_PERCENT {
            return Err(first_error.map_or(
                TranslationError::Incomplete { missing, total },
                TranslationError::Translator,
            ));
        }
        let merged: Vec<String> = texts
            .into_iter()
            .enumerate()
            .map(|(number, original)| answers.remove(&number).unwrap_or(original))
            .collect();
        let track = track
            .translated(to, &merged)
            .map_err(|error| TranslatorError::Invalid(error.to_string()))?;
        Ok(Translated {
            track,
            untranslated: missing,
        })
    }

    /// Asks again for whatever is missing. What is still missing in the end is
    /// left out, together with the last error.
    async fn translate_batch(
        &self,
        mut batch: TranslationBatch,
    ) -> (BTreeMap<usize, String>, Option<TranslatorError>) {
        let mut accepted = BTreeMap::new();
        let mut last_error = None;
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                let retried = characters(batch.texts.iter().map(|text| &text.text));
                if self.spend(retried).await.is_err() {
                    break;
                }
                if last_error.is_some() {
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
            }
            match self.translator.translate(&batch).await {
                Ok(answers) => {
                    last_error = None;
                    for answer in answers {
                        let source = batch.texts.iter().find(|text| text.number == answer.number);
                        if let Some(text) = source.and_then(|s| checked(&s.text, &answer.text)) {
                            accepted.insert(answer.number, text);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, attempt, "a translation batch failed");
                    let give_up = !error.is_worth_retrying();
                    last_error = Some(error);
                    if give_up {
                        break;
                    }
                }
            }
            batch
                .texts
                .retain(|text| !accepted.contains_key(&text.number));
            if batch.texts.is_empty() {
                break;
            }
        }
        (accepted, last_error)
    }

    async fn spend(&self, characters: u64) -> Result<(), TranslationError> {
        if self.budget.try_spend(characters).await {
            Ok(())
        } else {
            Err(TranslationError::BudgetSpent { characters })
        }
    }
}

fn characters<'a>(texts: impl Iterator<Item = &'a String>) -> u64 {
    texts.map(|text| text.chars().count() as u64).sum()
}

/// Accepts an answer only if it can stand in for the original text.
fn checked(original: &str, answer: &str) -> Option<String> {
    // No language needs five times the letters. This is a model that explains
    // itself or repeats a line forever.
    let limit = original.chars().count() * 5 + 100;
    if answer.chars().count() > limit {
        return None;
    }
    // Cues never hold blank lines: in SRT one would end the cue.
    let lines: Vec<&str> = answer
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let answer = lines.join("\n");
    let plain = TAGS
        .iter()
        .fold(answer.clone(), |text, tag| text.replace(tag, ""));
    if plain.trim().is_empty() {
        return None;
    }
    let intact = TAGS
        .iter()
        .all(|tag| original.matches(tag).count() == answer.matches(tag).count());
    Some(if intact { answer } else { plain })
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use sublign_domain::subtitle::{Cue, TimeSpan};
    use tokio::sync::Mutex;

    use super::*;

    type Answer = Result<Vec<NumberedText>, TranslatorError>;
    type Script = Box<dyn FnMut(&TranslationBatch) -> Answer + Send>;

    struct Scripted(Mutex<Script>);

    #[async_trait]
    impl Translator for Scripted {
        async fn translate(&self, batch: &TranslationBatch) -> Answer {
            (self.0.lock().await)(batch)
        }
    }

    struct Allowance(Mutex<u64>);

    #[async_trait]
    impl TranslationBudget for Allowance {
        async fn try_spend(&self, characters: u64) -> bool {
            let mut left = self.0.lock().await;
            let enough = *left >= characters;
            if enough {
                *left -= characters;
            }
            enough
        }
    }

    fn track(cues: usize) -> SubtitleTrack {
        let cues = (0..cues)
            .map(|i| {
                let start = i as u64 * 1_000;
                let span = TimeSpan::from_millis(start, start + 900).unwrap();
                Cue::new(span, format!("<i>line {i}</i>")).unwrap()
            })
            .collect();
        SubtitleTrack::new(Language::ENGLISH, cues).unwrap()
    }

    fn translated(batch: &TranslationBatch) -> Vec<NumberedText> {
        let translate = |t: &NumberedText| NumberedText {
            number: t.number,
            text: t.text.replace("line", "linha"),
        };
        batch.texts.iter().map(translate).collect()
    }

    async fn run(
        cues: usize,
        allowance: u64,
        script: impl FnMut(&TranslationBatch) -> Answer + Send + 'static,
    ) -> Result<Translated, TranslationError> {
        let translator = TrackTranslator::new(
            Arc::new(Scripted(Mutex::new(Box::new(script)))),
            Arc::new(Allowance(Mutex::new(allowance))),
        );
        translator
            .translate(&track(cues), Language::PORTUGUESE_BRAZIL)
            .await
    }

    #[tokio::test]
    async fn every_cue_is_translated_and_keeps_its_time() {
        let result = run(95, 10_000, |batch| {
            assert!(batch.texts.len() <= BATCH);
            assert_eq!(
                batch.context.len(),
                if batch.texts[0].number == 0 {
                    0
                } else {
                    CONTEXT
                }
            );
            let mut answers = translated(batch);
            answers.reverse();
            Ok(answers)
        })
        .await
        .unwrap();
        assert_eq!(result.untranslated, 0);
        assert_eq!(result.track.cues()[94].text(), "<i>linha 94</i>");
        assert_eq!(result.track.cues()[94].span(), track(95).cues()[94].span());
    }

    #[tokio::test]
    async fn only_the_missing_cues_are_asked_again() {
        let mut calls = 0;
        let result = run(10, 10_000, move |batch| {
            calls += 1;
            let mut answers = translated(batch);
            if calls == 1 {
                answers.remove(3);
                answers[0].text = "  ".into();
                // Numbers that were never asked for must not land anywhere.
                answers.push(NumberedText {
                    number: 77,
                    text: "x".into(),
                });
            } else {
                assert_eq!(
                    batch.texts.iter().map(|t| t.number).collect::<Vec<_>>(),
                    [0, 3]
                );
            }
            Ok(answers)
        })
        .await
        .unwrap();
        assert_eq!(result.untranslated, 0);
        assert_eq!(result.track.cues().len(), 10);
    }

    #[tokio::test]
    async fn a_few_stubborn_cues_keep_the_original_words() {
        let result = run(40, 100_000, |batch| {
            Ok(translated(batch)
                .into_iter()
                .filter(|text| text.number != 5)
                .collect())
        })
        .await
        .unwrap();
        assert_eq!(result.untranslated, 1);
        assert_eq!(result.track.cues()[5].text(), "<i>line 5</i>");
    }

    #[tokio::test]
    async fn a_mostly_missing_translation_is_an_error() {
        let failed = run(40, 100_000, |_| Ok(Vec::new())).await;
        assert!(matches!(
            failed,
            Err(TranslationError::Incomplete {
                missing: 40,
                total: 40
            })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn temporary_errors_are_retried_and_then_reported() {
        let mut calls = 0;
        let recovered = run(5, 10_000, move |batch| {
            calls += 1;
            if calls < 3 {
                Err(TranslatorError::RateLimited)
            } else {
                Ok(translated(batch))
            }
        });
        assert_eq!(recovered.await.unwrap().untranslated, 0);

        let failed = run(5, 10_000, |_| Err(TranslatorError::RateLimited)).await;
        assert!(matches!(
            failed,
            Err(TranslationError::Translator(TranslatorError::RateLimited))
        ));
    }

    #[tokio::test]
    async fn a_refused_key_is_not_tried_again() {
        let mut calls = 0;
        let failed = run(5, 10_000, move |_| {
            calls += 1;
            assert_eq!(calls, 1);
            Err(TranslatorError::Unauthorized)
        });
        assert!(matches!(
            failed.await,
            Err(TranslationError::Translator(TranslatorError::Unauthorized))
        ));
    }

    #[tokio::test]
    async fn nothing_is_sent_when_the_allowance_is_too_small() {
        let failed = run(5, 10, |_| panic!("the translator must not be called")).await;
        assert!(matches!(failed, Err(TranslationError::BudgetSpent { .. })));
    }

    #[test]
    fn answers_are_checked_before_use() {
        assert_eq!(checked("<i>Hi</i>", "<i>Oi").as_deref(), Some("Oi"));
        assert_eq!(
            checked("<i>Hi</i>", "<i>Oi</i>").as_deref(),
            Some("<i>Oi</i>")
        );
        assert_eq!(checked("a\nb", "c\r\n\r\nd").as_deref(), Some("c\nd"));
        assert_eq!(checked("Hi", &"very long ".repeat(50)), None);
        assert_eq!(checked("<i>Hi</i>", "<i></i>"), None);
    }
}
