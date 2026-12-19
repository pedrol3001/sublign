use sublign_domain::{subtitle::Language, video::VideoIdentity};

use crate::ports::CandidateRef;

/// A choice in the player's subtitle menu: all that is needed to make the
/// subtitle when it is picked, perhaps after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRequest {
    pub video: VideoIdentity,
    pub kind: DeliveryKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryKind {
    AsUploaded(CandidateRef),
    Synced(CandidateRef),
    Translated {
        to: Language,
        /// What to translate when the video has no readable subtitle.
        fallback: Option<CandidateRef>,
    },
}

impl DeliveryRequest {
    pub const fn language(&self) -> Language {
        match &self.kind {
            DeliveryKind::AsUploaded(candidate) | DeliveryKind::Synced(candidate) => {
                candidate.language
            }
            DeliveryKind::Translated { to, .. } => *to,
        }
    }

    /// Equal for requests that have the same result. The number in front changes
    /// when a better algorithm makes older results obsolete.
    pub(crate) fn cache_key(&self) -> String {
        let video = || {
            let release = self.video.release().map_or("", |release| release.as_str());
            let size = self.video.size().unwrap_or(0);
            format!("{}|{size}|{release}", self.video.content())
        };
        match &self.kind {
            DeliveryKind::AsUploaded(candidate) => candidate.cache_key(),
            DeliveryKind::Synced(candidate) => {
                format!("1|synced|{}|{}", candidate.cache_key(), video())
            }
            DeliveryKind::Translated { to, .. } => format!("1|translated|{to}|{}", video()),
        }
    }
}

impl CandidateRef {
    pub(crate) fn cache_key(&self) -> String {
        let episode = self.episode.map_or_default(|episode| episode.to_string());
        format!(
            "1|uploaded|{}|{}|{}|{episode}",
            self.source, self.id, self.language
        )
    }
}
