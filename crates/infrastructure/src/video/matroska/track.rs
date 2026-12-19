use std::{borrow::Cow, io::Read};

use flate2::read::ZlibDecoder;
use sublign_domain::subtitle::Language;

use super::{ebml::Element, ids};

/// A subtitle block is never this large once unpacked, except a decompression bomb.
const MAX_UNPACKED: u64 = 4 * 1024 * 1024;
const SUBTITLE_TRACK: u64 = 0x11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Codec {
    Utf8,
    Ass,
    /// Pictures of text, as on Blu-ray. They give timing but no words.
    Pgs,
    /// Another picture format. Only its position in the index is usable.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Packing {
    None,
    Zlib,
    /// Every block lacks these same first bytes.
    Prefix(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubtitleTrackInfo {
    pub number: u64,
    pub codec: Codec,
    /// `None` when the file names a language that Sublign does not know.
    pub language: Option<Language>,
    /// Does not cover all dialogue: only foreign parts, signs or songs.
    pub partial: bool,
    packing: Packing,
}

impl SubtitleTrackInfo {
    /// `None` for other kinds of tracks, and for tracks that cannot be unpacked.
    pub fn parse(entry: &Element<'_>) -> Option<Self> {
        let find = |id| entry.children().find(|child| child.id == id);
        if find(ids::TRACK_TYPE)?.unsigned()? != SUBTITLE_TRACK {
            return None;
        }
        let codec = match find(ids::CODEC_ID)?.text().as_str() {
            "S_TEXT/UTF8" | "S_TEXT/ASCII" => Codec::Utf8,
            "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => Codec::Ass,
            "S_HDMV/PGS" => Codec::Pgs,
            _ => Codec::Other,
        };
        // The specification makes English the default for a missing language.
        let language = find(ids::LANGUAGE_BCP47)
            .or_else(|| find(ids::LANGUAGE))
            .map_or(Some(Language::ENGLISH), |language| {
                language.text().parse().ok()
            });
        let name = find(ids::NAME).map_or_default(|name| name.text().to_lowercase());
        let forced = find(ids::FLAG_FORCED).and_then(|flag| flag.unsigned()) == Some(1);
        let says = |words: &[&str]| words.iter().any(|word| name.contains(word));
        let partial = forced || (says(&["forced", "sign", "song"]) && !says(&["full", "dialog"]));
        Some(Self {
            number: find(ids::TRACK_NUMBER)?.unsigned()?,
            codec,
            language,
            partial,
            packing: Packing::parse(find(ids::CONTENT_ENCODINGS))?,
        })
    }

    pub const fn has_text(&self) -> bool {
        matches!(self.codec, Codec::Utf8 | Codec::Ass)
    }

    /// The original bytes of a block, or the beginning of them if `packed` is
    /// only the beginning of the block.
    pub fn unpack<'a>(&self, packed: &'a [u8]) -> Cow<'a, [u8]> {
        match &self.packing {
            Packing::None => Cow::Borrowed(packed),
            Packing::Prefix(prefix) => Cow::Owned([prefix, packed].concat()),
            Packing::Zlib => {
                let mut unpacked = Vec::new();
                // An error only means that the input ended early. Everything
                // before that point was written to `unpacked`.
                let _ = ZlibDecoder::new(packed)
                    .take(MAX_UNPACKED)
                    .read_to_end(&mut unpacked);
                Cow::Owned(unpacked)
            }
        }
    }
}

impl Packing {
    /// `None` when the packing is not supported.
    fn parse(encodings: Option<Element<'_>>) -> Option<Self> {
        let Some(encodings) = encodings else {
            return Some(Self::None);
        };
        let mut found = Self::None;
        for encoding in encodings
            .children()
            .filter(|child| child.id == ids::CONTENT_ENCODING)
        {
            let find = |id| encoding.children().find(|child| child.id == id);
            let scope = find(ids::CONTENT_ENCODING_SCOPE)
                .and_then(|s| s.unsigned())
                .unwrap_or(1);
            if scope & 1 == 0 {
                continue; // Only the track header is packed, which is not read.
            }
            if find(ids::CONTENT_ENCRYPTION).is_some() || found != Self::None {
                return None;
            }
            let compression = find(ids::CONTENT_COMPRESSION)?;
            let find = |id| compression.children().find(|child| child.id == id);
            found = match find(ids::CONTENT_COMP_ALGO)
                .and_then(|a| a.unsigned())
                .unwrap_or(0)
            {
                0 => Self::Zlib,
                3 => Self::Prefix(find(ids::CONTENT_COMP_SETTINGS)?.data.to_vec()),
                _ => return None,
            };
        }
        Some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track entry with one content encoding.
    fn track(encoding: &[u8]) -> Option<SubtitleTrackInfo> {
        let element = |id: &[u8], data: &[u8]| {
            [id, &[0x80 | u8::try_from(data.len()).unwrap()], data].concat()
        };
        let codec = element(&[0x86], b"S_TEXT/UTF8");
        let encodings = element(&[0x6D, 0x80], &element(&[0x62, 0x40], encoding));
        let payload = [
            element(&[0xD7], &[3]),
            element(&[0x83], &[0x11]),
            codec,
            encodings,
        ]
        .concat();
        SubtitleTrackInfo::parse(&Element::parse(&element(&[0xAE], &payload)).unwrap())
    }

    #[test]
    fn stripped_bytes_are_put_back() {
        // Compression { algorithm 3, settings "ab" }
        let track = track(&[
            0x50, 0x34, 0x89, 0x42, 0x54, 0x81, 3, 0x42, 0x55, 0x82, b'a', b'b',
        ]);
        assert_eq!(&*track.unwrap().unpack(b"cd"), b"abcd");
    }

    #[test]
    fn encrypted_and_unknown_packings_are_refused() {
        assert_eq!(track(&[0x50, 0x35, 0x80]), None);
        assert_eq!(track(&[0x50, 0x34, 0x84, 0x42, 0x54, 0x81, 1]), None);
    }

    #[test]
    fn a_missing_language_means_english() {
        let track = track(&[0x50, 0x34, 0x80]).unwrap();
        assert_eq!((track.number, track.language), (3, Some(Language::ENGLISH)));
    }
}
