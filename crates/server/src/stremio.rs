//! The messages of the Stremio addon protocol.

use serde::Serialize;
use sublign_application::{Listing, Offer};
use sublign_domain::video::{ReleaseName, VideoIdentity};
use url::form_urlencoded;

use crate::ticket::{InvalidTicket, TicketOffice};

/// How long players may keep a list, in seconds.
const KEEP: u32 = 3_600;
/// New episodes get subtitles at any moment, and a failed source may be back.
const KEEP_UNFINISHED: u32 = 300;
const KEEP_STALE: u32 = 24 * 3_600;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    id: &'static str,
    version: &'static str,
    name: &'static str,
    description: &'static str,
    resources: [&'static str; 1],
    types: [&'static str; 3],
    id_prefixes: [&'static str; 2],
    catalogs: [(); 0],
}

pub const MANIFEST: Manifest = Manifest {
    id: "io.github.pedrol3001.sublign",
    version: env!("CARGO_PKG_VERSION"),
    name: "Sublign",
    description: "Subtitles timed to the exact video you are playing, \
                  and translated when there are none.",
    resources: ["subtitles"],
    types: ["movie", "series", "anime"],
    id_prefixes: ["tt", "kitsu"],
    catalogs: [],
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleList {
    subtitles: Vec<Subtitle>,
    cache_max_age: u32,
    stale_revalidate: u32,
    stale_error: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Subtitle {
    id: String,
    url: String,
    lang: &'static str,
    label: String,
    /// Not in the protocol, but AIOStreams reads it.
    hearing_impaired: bool,
}

impl SubtitleList {
    pub fn new(
        listing: Listing,
        base_url: &str,
        tickets: &TicketOffice,
    ) -> Result<Self, InvalidTicket> {
        let is_finished = listing.complete && !listing.offers.is_empty();
        let keep = if is_finished { KEEP } else { KEEP_UNFINISHED };
        let subtitles = listing
            .offers
            .into_iter()
            .map(|offer| Subtitle::new(offer, base_url, tickets))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            subtitles,
            cache_max_age: keep,
            stale_revalidate: keep,
            stale_error: KEEP_STALE,
        })
    }

    pub const fn cache_max_age(&self) -> u32 {
        self.cache_max_age
    }
}

impl Subtitle {
    fn new(offer: Offer, base_url: &str, tickets: &TicketOffice) -> Result<Self, InvalidTicket> {
        let ticket = tickets.issue(&offer.request)?;
        Ok(Self {
            // The start of the signature is different for every request.
            id: format!("sublign-{}", ticket.get(..16).unwrap_or(&ticket)),
            url: format!("{base_url}/subtitle/{ticket}.srt"),
            lang: offer.request.language().player_code(),
            label: offer.label,
            hearing_impaired: offer.hearing_impaired,
        })
    }
}

/// Adds what the player says about the file. All of it is optional, and values
/// that make no sense are ignored rather than refused.
pub fn add_extras(mut video: VideoIdentity, extras: &str) -> VideoIdentity {
    for (name, value) in form_urlencoded::parse(extras.as_bytes()) {
        video = match &*name {
            "videoHash" => video.with_hash(value.parse().ok()),
            "videoSize" => video.with_size(value.parse().ok().filter(|size| *size > 0)),
            "filename" => {
                // Some players send the whole path.
                let name = value.rsplit(['/', '\\']).next().unwrap_or_default();
                video.with_release(ReleaseName::new(name).ok())
            }
            _ => video,
        };
    }
    video
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extras(text: &str) -> VideoIdentity {
        add_extras(VideoIdentity::new("tt1".parse().unwrap()), text)
    }

    #[test]
    fn extras_come_in_any_order() {
        let video = extras(
            "filename=Show%20%26%20Co%2B.S01E02%5BGRP%5D.mkv&videoSize=123&videoHash=8e245d9679d31e12",
        );
        assert_eq!(
            video.release().unwrap().as_str(),
            "Show & Co+.S01E02[GRP].mkv"
        );
        assert_eq!(video.size(), Some(123));
        assert_eq!(video.hash().unwrap().to_string(), "8e245d9679d31e12");
    }

    #[test]
    fn nonsense_is_ignored() {
        let video = extras("videoSize=-1&videoHash=undefined&filename=&x=y&&=");
        assert_eq!(video, extras(""));
        assert_eq!(extras("videoSize=0").size(), None);
        assert_eq!(
            extras("filename=a%2Fb%2Fc.mkv").release().unwrap().as_str(),
            "c.mkv"
        );
    }
}
