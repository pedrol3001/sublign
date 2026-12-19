use std::{cmp::Reverse, collections::HashSet, fmt, sync::Arc, time::Duration};

use futures::future::join_all;
use sublign_domain::{
    subtitle::Language,
    video::{ContentId, VideoIdentity},
};

use crate::{
    DeliveryKind, DeliveryRequest, VideoAccess,
    ports::{AnimeCatalog, SearchQuery, SubtitleCandidate, SubtitleSource},
};

/// One entry for the player's subtitle menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub request: DeliveryRequest,
    pub label: String,
    pub hearing_impaired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub offers: Vec<Offer>,
    /// False when a source failed or was too slow, so more may turn up later.
    pub complete: bool,
}

/// Answers "which subtitles are there?" quickly. Nothing is downloaded, aligned
/// or translated here, and a source that fails only means a shorter list.
pub struct ListSubtitles {
    sources: Vec<Arc<dyn SubtitleSource>>,
    anime: Option<Arc<dyn AnimeCatalog>>,
    languages: Vec<Language>,
    deadline: Duration,
    can_sync: bool,
    can_translate: bool,
}

/// Different uploads that are offered with syncing, per language.
const SYNCED_PER_LANGUAGE: usize = 2;
/// Uploads offered as they are, for when a sync goes wrong.
const AS_UPLOADED_PER_LANGUAGE: usize = 1;
/// Without syncing, choosing by release name is all the viewer can do.
const AS_UPLOADED_WITHOUT_SYNC: usize = 3;
/// Menus on a television cut off longer names anyway.
const LABEL_RELEASE_CHARS: usize = 70;

impl fmt::Debug for ListSubtitles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListSubtitles")
            .field(
                "sources",
                &self.sources.iter().map(|s| s.name()).collect::<Vec<_>>(),
            )
            .field("languages", &self.languages)
            .finish_non_exhaustive()
    }
}

impl ListSubtitles {
    /// `languages` are in order of preference. The first one is the language to
    /// translate into.
    pub fn new(
        sources: Vec<Arc<dyn SubtitleSource>>,
        anime: Option<Arc<dyn AnimeCatalog>>,
        languages: Vec<Language>,
        deadline: Duration,
    ) -> Self {
        Self {
            sources,
            anime,
            languages,
            deadline,
            can_sync: false,
            can_translate: false,
        }
    }

    /// Offers syncing and translation only where the parts they need exist.
    #[must_use]
    pub const fn with_abilities(mut self, sync: bool, translate: bool) -> Self {
        self.can_sync = sync;
        self.can_translate = translate;
        self
    }

    pub async fn execute(&self, video: &VideoIdentity) -> Listing {
        let (candidates, complete) = self.search(video).await;
        let ranked = rank(candidates, video);
        let sync = self.can_sync && VideoAccess::can_identify(video);
        let (synced, as_uploaded) = if sync {
            (SYNCED_PER_LANGUAGE, AS_UPLOADED_PER_LANGUAGE)
        } else {
            (0, AS_UPLOADED_WITHOUT_SYNC)
        };

        let mut offers = Vec::new();
        for (index, language) in self.languages.iter().enumerate() {
            let own: Vec<&SubtitleCandidate> = ranked
                .iter()
                .filter(|c| c.reference.language == *language)
                .collect();
            offers.extend(own.iter().take(synced).map(|candidate| {
                offer(
                    video,
                    DeliveryKind::Synced(candidate.reference.clone()),
                    candidate,
                )
            }));
            offers.extend(own.iter().take(as_uploaded).map(|candidate| {
                offer(
                    video,
                    DeliveryKind::AsUploaded(candidate.reference.clone()),
                    candidate,
                )
            }));
            if index == 0 && self.can_translate {
                offers.extend(self.translation_offer(video, *language, &ranked, sync));
            }
        }
        Listing { offers, complete }
    }

    /// Translation needs text to start from: the video's own subtitle, or a
    /// download in another of the configured languages.
    fn translation_offer(
        &self,
        video: &VideoIdentity,
        to: Language,
        ranked: &[SubtitleCandidate],
        can_read_video: bool,
    ) -> Option<Offer> {
        let fallback = self
            .languages
            .iter()
            .filter(|other| **other != to)
            .find_map(|other| ranked.iter().find(|c| c.reference.language == *other))
            .map(|candidate| candidate.reference.clone());
        (can_read_video || fallback.is_some()).then(|| Offer {
            request: DeliveryRequest {
                video: video.clone(),
                kind: DeliveryKind::Translated { to, fallback },
            },
            label: "AI translation".to_owned(),
            hearing_impaired: false,
        })
    }

    async fn search(&self, video: &VideoIdentity) -> (Vec<SubtitleCandidate>, bool) {
        let (title, episode) = match video.content() {
            ContentId::Imdb { title, episode } => (title, episode),
            content @ ContentId::Kitsu { .. } => {
                let Some(known) = self.anime.as_ref().and_then(|anime| anime.to_imdb(content))
                else {
                    tracing::info!(%content, "no IMDb title is known for this anime");
                    return (Vec::new(), true);
                };
                known
            }
        };
        let query = SearchQuery {
            title,
            episode,
            languages: self.languages.clone(),
            hash: video.hash().cloned(),
            release: video.release().cloned(),
        };
        let searches = self
            .sources
            .iter()
            .map(|source| search_one(source.as_ref(), &query, self.deadline))
            .collect::<Vec<_>>();
        let answers = join_all(searches).await;
        let complete = answers.iter().all(Option::is_some);
        (answers.into_iter().flatten().flatten().collect(), complete)
    }
}

/// `None` when the source failed. The reason goes to the log, not to the viewer.
async fn search_one(
    source: &dyn SubtitleSource,
    query: &SearchQuery,
    deadline: Duration,
) -> Option<Vec<SubtitleCandidate>> {
    match tokio::time::timeout(deadline, source.search(query)).await {
        Ok(Ok(found)) => {
            tracing::debug!(source = source.name(), found = found.len(), "searched");
            Some(found)
        }
        Ok(Err(error)) => {
            tracing::warn!(source = source.name(), %error, "a search failed");
            None
        }
        Err(_) => {
            tracing::warn!(source = source.name(), "a search took too long");
            None
        }
    }
}

/// Best first, without those for another episode or only for foreign parts.
fn rank(candidates: Vec<SubtitleCandidate>, video: &VideoIdentity) -> Vec<SubtitleCandidate> {
    let mut scored: Vec<(i32, SubtitleCandidate)> = candidates
        .into_iter()
        .filter(|candidate| !candidate.forced)
        .filter(
            |candidate| match (candidate.reference.episode, candidate.release.episode()) {
                (Some(wanted), Some(named)) => wanted == named,
                _ => true,
            },
        )
        .map(|candidate| (score(&candidate, video), candidate))
        .collect();
    scored.sort_by_key(|(score, candidate)| (Reverse(*score), Reverse(candidate.downloads)));
    let mut seen = HashSet::new();
    scored
        .into_iter()
        .map(|(_, candidate)| candidate)
        // The same upload is often on several sites.
        .filter(|c| seen.insert((c.reference.language, c.release.as_str().to_lowercase())))
        .collect()
}

fn score(candidate: &SubtitleCandidate, video: &VideoIdentity) -> i32 {
    let similarity = video.release().map_or(0, |release| {
        i32::from(release.similarity(&candidate.release))
    });
    let hash = if candidate.hash_match { 200 } else { 0 };
    let machine = if candidate.machine_translated { 60 } else { 0 };
    let sdh = if candidate.hearing_impaired { 4 } else { 0 };
    similarity + hash - machine - sdh
}

fn offer(video: &VideoIdentity, kind: DeliveryKind, candidate: &SubtitleCandidate) -> Offer {
    // Nothing has been compared yet, so the label says what will be tried and
    // does not claim that the subtitle is in sync.
    let action = match kind {
        DeliveryKind::Synced(_) => "Auto-sync",
        DeliveryKind::AsUploaded(_) | DeliveryKind::Translated { .. } => "As uploaded",
    };
    let full = candidate.release.as_str();
    let mut release: String = full.chars().take(LABEL_RELEASE_CHARS).collect();
    if release.len() < full.len() {
        release.push('…');
    }
    let sdh = if candidate.hearing_impaired {
        " [SDH]"
    } else {
        ""
    };
    let machine = if candidate.machine_translated {
        " [machine translated]"
    } else {
        ""
    };
    Offer {
        request: DeliveryRequest {
            video: video.clone(),
            kind,
        },
        label: format!("{action} · {release}{sdh}{machine}"),
        hearing_impaired: candidate.hearing_impaired,
    }
}
