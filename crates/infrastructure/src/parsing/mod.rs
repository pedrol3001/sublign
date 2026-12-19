//! Subtitle files to and from [`SubtitleTrack`].

pub(crate) mod ass;
mod encoding;
mod markup;
mod srt;

use sublign_domain::subtitle::{InvalidTrack, Language, SubtitleFormat, SubtitleTrack};

pub(crate) use srt::clean_text as clean_srt_text;
pub use srt::write as write_srt;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("not a subtitle file that Sublign can read")]
    UnknownFormat,
    #[error("the subtitle has no usable cues")]
    Empty(#[from] InvalidTrack),
}

/// Reads a subtitle in any supported format and character encoding.
///
/// Broken cues are skipped, because hand-made files have them and the rest of
/// the file is still worth showing.
pub fn parse(bytes: &[u8], language: Language) -> Result<SubtitleTrack, ParseError> {
    let text = encoding::decode(bytes, language)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let cues = match SubtitleFormat::detect(&text).ok_or(ParseError::UnknownFormat)? {
        SubtitleFormat::Srt => srt::parse(&text),
        SubtitleFormat::WebVtt => srt::parse_web_vtt(&text),
        SubtitleFormat::Ass => ass::parse(&text),
    };
    Ok(SubtitleTrack::new(language, cues)?.without_repeats())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PT: Language = Language::PORTUGUESE_BRAZIL;

    fn texts(input: &[u8]) -> Vec<String> {
        parse(input, PT)
            .unwrap()
            .texts()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn all_formats_give_the_same_track() {
        let srt = b"1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Oi</i>\r\ntudo bem?\r\n\r\n";
        let vtt = b"WEBVTT\n\n00:01.000 --> 00:02.500 line:90%\n<i>Oi</i>\ntudo bem?\n";
        let ass = b"[Script Info]\n\n[Events]\n\
            Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
            Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,{\\i1}Oi{\\i0}\\Ntudo bem?\n";
        let expected = parse(srt, PT).unwrap();
        assert_eq!(expected.cues()[0].text(), "<i>Oi</i>\ntudo bem?");
        assert_eq!(parse(vtt, PT).unwrap(), expected);
        assert_eq!(parse(ass, PT).unwrap(), expected);
    }

    #[test]
    fn written_srt_reads_back_the_same() {
        let input = "1\n01:02:03,004 --> 01:02:05,006\nOlá,\nmundo\n\n\
                     2\n01:02:06,000 --> 01:02:07,000\n<i>ação</i>\n";
        let track = parse(input.as_bytes(), PT).unwrap();
        let written = write_srt(&track);
        assert_eq!(written.trim_end(), input.trim_end());
        assert_eq!(parse(written.as_bytes(), PT).unwrap(), track);
    }

    #[test]
    fn old_encodings_are_recognised() {
        let text = "1\n00:00:01,000 --> 00:00:02,000\nNão é possível, irmão! Você está ótimo.\n";
        let (latin, _, _) = encoding_rs::WINDOWS_1252.encode(text);
        assert_eq!(texts(&latin), ["Não é possível, irmão! Você está ótimo."]);
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(texts(&utf16), ["Não é possível, irmão! Você está ótimo."]);
        let with_bom = [b"\xEF\xBB\xBF".as_slice(), text.as_bytes()].concat();
        assert_eq!(texts(&with_bom).len(), 1);
    }

    #[test]
    fn junk_is_refused() {
        assert_eq!(
            parse(b"<html>blocked</html>", PT),
            Err(ParseError::UnknownFormat)
        );
        assert!(matches!(parse(b"a --> b", PT), Err(ParseError::Empty(_))));
        assert_eq!(parse(b"", PT), Err(ParseError::UnknownFormat));
    }
}
