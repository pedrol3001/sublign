use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;
use sublign_domain::subtitle::Language;

/// Turns the bytes of a subtitle file into text. A byte order mark decides,
/// then valid UTF-8, and only then a guess.
pub(super) fn decode(bytes: &[u8], language: Language) -> String {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return encoding.decode(bytes).0.into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    // The detector expects a country domain as a hint. For most languages the
    // code is the same or close, and a wrong hint is only a small nudge.
    let hint = language.tag().split('-').next().map(str::as_bytes);
    detector
        .guess(hint, Utf8Detection::Allow)
        .decode(bytes)
        .0
        .into_owned()
}
