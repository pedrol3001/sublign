use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sublign_application::{DeliveryKind, DeliveryRequest, ports::CandidateRef};
use sublign_domain::video::{Episode, ReleaseName, VideoIdentity};

/// The ticket was not made by this server, or not in this version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the link is not valid")]
pub struct InvalidTicket;

/// Puts a request into a link and reads it back.
///
/// The link holds the whole request, so nothing has to be stored for links that
/// are never opened. The signature keeps others from asking for anything that was
/// not offered, such as translations of their own. The content is readable by
/// whoever has the link, and has no secrets in it.
#[derive(Clone)]
pub struct TicketOffice {
    key: Hmac<Sha256>,
}

impl std::fmt::Debug for TicketOffice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TicketOffice").finish_non_exhaustive()
    }
}

/// Short names, because some players cut long links.
#[derive(Debug, Serialize, Deserialize)]
struct Ticket {
    #[serde(rename = "v")]
    content: String,
    #[serde(rename = "n", skip_serializing_if = "Option::is_none")]
    release: Option<String>,
    #[serde(rename = "b", skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(rename = "k")]
    kind: TicketKind,
}

#[derive(Debug, Serialize, Deserialize)]
enum TicketKind {
    #[serde(rename = "u")]
    AsUploaded(TicketCandidate),
    #[serde(rename = "s")]
    Synced(TicketCandidate),
    #[serde(rename = "t")]
    Translated(String, Option<TicketCandidate>),
}

/// Source, ID, language, and season with episode.
#[derive(Debug, Serialize, Deserialize)]
struct TicketCandidate(String, String, String, Option<(u32, u32)>);

impl TicketOffice {
    pub fn new(key: [u8; 32]) -> Self {
        // HMAC fills a short key up with zeros to the size of a block.
        let mut block = [0; 64];
        block[..key.len()].copy_from_slice(&key);
        Self {
            key: Hmac::new(&block.into()),
        }
    }

    pub fn issue(&self, request: &DeliveryRequest) -> Result<String, InvalidTicket> {
        let content = serde_json::to_vec(&Ticket::from(request)).map_err(|_| InvalidTicket)?;
        let signature = self
            .key
            .clone()
            .chain_update(&content)
            .finalize()
            .into_bytes();
        let encode = |bytes: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(bytes);
        Ok(format!("{}.{}", encode(&signature), encode(&content)))
    }

    pub fn read(&self, ticket: &str) -> Result<DeliveryRequest, InvalidTicket> {
        let (signature, content) = ticket.split_once('.').ok_or(InvalidTicket)?;
        let decode = |part| {
            BASE64_URL_SAFE_NO_PAD
                .decode(part)
                .map_err(|_| InvalidTicket)
        };
        let (signature, content) = (decode(signature)?, decode(content)?);
        let expected = self.key.clone().chain_update(&content);
        expected
            .verify_slice(&signature)
            .map_err(|_| InvalidTicket)?;
        let ticket: Ticket = serde_json::from_slice(&content).map_err(|_| InvalidTicket)?;
        ticket.try_into()
    }
}

impl From<&DeliveryRequest> for Ticket {
    fn from(request: &DeliveryRequest) -> Self {
        Self {
            content: request.video.content().to_string(),
            release: request
                .video
                .release()
                .map(|release| release.as_str().to_owned()),
            size: request.video.size(),
            kind: match &request.kind {
                DeliveryKind::AsUploaded(candidate) => TicketKind::AsUploaded(candidate.into()),
                DeliveryKind::Synced(candidate) => TicketKind::Synced(candidate.into()),
                DeliveryKind::Translated { to, fallback } => TicketKind::Translated(
                    to.tag().to_owned(),
                    fallback.as_ref().map(TicketCandidate::from),
                ),
            },
        }
    }
}

impl TryFrom<Ticket> for DeliveryRequest {
    type Error = InvalidTicket;

    fn try_from(ticket: Ticket) -> Result<Self, InvalidTicket> {
        let content = ticket.content.parse().map_err(|_| InvalidTicket)?;
        let release = ticket.release.and_then(|name| ReleaseName::new(name).ok());
        let kind = match ticket.kind {
            TicketKind::AsUploaded(candidate) => DeliveryKind::AsUploaded(candidate.try_into()?),
            TicketKind::Synced(candidate) => DeliveryKind::Synced(candidate.try_into()?),
            TicketKind::Translated(to, fallback) => DeliveryKind::Translated {
                to: to.parse().map_err(|_| InvalidTicket)?,
                fallback: fallback.map(CandidateRef::try_from).transpose()?,
            },
        };
        let video = VideoIdentity::new(content)
            .with_release(release)
            .with_size(ticket.size);
        Ok(Self { video, kind })
    }
}

impl From<&CandidateRef> for TicketCandidate {
    fn from(candidate: &CandidateRef) -> Self {
        Self(
            candidate.source.clone(),
            candidate.id.clone(),
            candidate.language.tag().to_owned(),
            candidate
                .episode
                .map(|episode| (episode.season(), episode.number())),
        )
    }
}

impl TryFrom<TicketCandidate> for CandidateRef {
    type Error = InvalidTicket;

    fn try_from(candidate: TicketCandidate) -> Result<Self, InvalidTicket> {
        let TicketCandidate(source, id, language, episode) = candidate;
        Ok(Self {
            source,
            id,
            language: language.parse().map_err(|_| InvalidTicket)?,
            episode: episode.map(|(season, number)| Episode::new(season, number)),
        })
    }
}

#[cfg(test)]
mod tests {
    use sublign_domain::subtitle::Language;

    use super::*;

    fn requests() -> Vec<DeliveryRequest> {
        let candidate = CandidateRef {
            source: "subdl".into(),
            id: "1-2.zip".into(),
            language: Language::ENGLISH,
            episode: Some(Episode::new(1, 2)),
        };
        let to = Language::PORTUGUESE_BRAZIL;
        let video = VideoIdentity::new("tt0903747:1:2".parse().unwrap())
            .with_release(ReleaseName::new("Show & Co. S01E02 ação.mkv").ok())
            .with_size(Some(1_465_985_841));
        [
            DeliveryKind::AsUploaded(candidate.clone()),
            DeliveryKind::Synced(candidate.clone()),
            DeliveryKind::Translated {
                to,
                fallback: Some(candidate),
            },
            DeliveryKind::Translated { to, fallback: None },
        ]
        .map(|kind| DeliveryRequest {
            video: video.clone(),
            kind,
        })
        .to_vec()
    }

    #[test]
    fn a_request_comes_back_as_it_was() {
        let office = TicketOffice::new([7; 32]);
        for request in requests() {
            let ticket = office.issue(&request).unwrap();
            assert!(
                ticket
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            );
            assert_eq!(office.read(&ticket), Ok(request));
        }
    }

    #[test]
    fn changed_or_foreign_tickets_are_refused() {
        let office = TicketOffice::new([7; 32]);
        let ticket = office.issue(&requests()[0]).unwrap();
        assert_eq!(TicketOffice::new([8; 32]).read(&ticket), Err(InvalidTicket));
        let (signature, content) = ticket.split_once('.').unwrap();
        let other = office.issue(&requests()[1]).unwrap();
        let (_, other_content) = other.split_once('.').unwrap();
        for forged in [
            format!("{signature}.{other_content}"),
            format!(".{content}"),
            content.to_owned(),
            String::new(),
        ] {
            assert_eq!(office.read(&forged), Err(InvalidTicket));
        }
    }
}
