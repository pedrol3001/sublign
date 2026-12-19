//! ASS and SSA, both as files and as the blocks of a Matroska track.

use sublign_domain::subtitle::{Cue, TimeSpan};

use super::srt::parse_time;

/// Reads the `[Events]` section. Its `Format:` line gives the order of fields.
pub(super) fn parse(text: &str) -> Vec<Cue> {
    let mut fields: Vec<String> = Vec::new();
    let mut in_events = false;
    let mut cues = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_events = line.eq_ignore_ascii_case("[Events]");
        } else if !in_events {
        } else if let Some(format) = line.strip_prefix("Format:") {
            fields = format
                .split(',')
                .map(|field| field.trim().to_ascii_lowercase())
                .collect();
        } else if let Some(event) = line.strip_prefix("Dialogue:") {
            cues.extend(parse_event(event.trim_start(), &fields));
        }
    }
    cues
}

fn parse_event(event: &str, fields: &[String]) -> Option<Cue> {
    let values: Vec<&str> = event.splitn(fields.len(), ',').collect();
    let value = |name: &str| {
        let index = fields.iter().position(|field| field == name)?;
        values.get(index).copied()
    };
    let start = parse_time(value("start")?.trim())?;
    let end = parse_time(value("end")?.trim())?;
    let text = plain_text(value("effect").unwrap_or_default(), value("text")?)?;
    Cue::new(TimeSpan::from_millis(start, end).ok()?, text).ok()
}

/// The text of a Matroska block, which has the same fields as an event but
/// without times: `ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text`.
pub fn block_text(block: &str) -> Option<String> {
    let mut fields = block.splitn(9, ',');
    let effect = fields.nth(7)?;
    plain_text(effect, fields.next()?)
}

/// Text with line breaks and italics but no other styling. `None` for events
/// that are no text to read: drawings, and karaoke with its syllable timing.
fn plain_text(effect: &str, text: &str) -> Option<String> {
    let effect = effect.trim().to_ascii_lowercase();
    if effect == "fx" || effect.starts_with("karaoke") {
        return None;
    }
    let mut output = String::with_capacity(text.len());
    let mut italic = false;
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        output.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        for code in rest[open + 1..open + close].split('\\').skip(1) {
            if is_drawing(code) || is_karaoke(code) {
                return None;
            }
            match code.trim() {
                "i1" if !italic => {
                    output.push_str("<i>");
                    italic = true;
                }
                "i0" | "i" if italic => {
                    output.push_str("</i>");
                    italic = false;
                }
                _ => {}
            }
        }
        rest = &rest[open + close + 1..];
    }
    output.push_str(rest);
    if italic {
        output.push_str("</i>");
    }
    let output = output
        .replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", " ");
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let output = lines.join("\n");
    let has_text = output
        .replace("<i>", "")
        .replace("</i>", "")
        .chars()
        .any(|c| !c.is_whitespace());
    has_text.then_some(output)
}

/// `\p1` and up starts drawing commands instead of text. `\pos` does not.
fn is_drawing(code: &str) -> bool {
    code.strip_prefix('p')
        .and_then(|scale| scale.trim().parse::<u32>().ok())
        .is_some_and(|p| p > 0)
}

/// `\k50`, `\kf50`, `\ko50` and `\K50`, all followed by a duration.
fn is_karaoke(code: &str) -> bool {
    code.strip_prefix(['k', 'K'])
        .map(|rest| rest.strip_prefix(['f', 'o', 't']).unwrap_or(rest))
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styling_goes_and_the_words_stay() {
        assert_eq!(
            plain_text("", "{\\an8\\pos(1,2)\\fad(100,0)}Hello,\\Nyou{\\b1} there").as_deref(),
            Some("Hello,\nyou there")
        );
        assert_eq!(plain_text("", "{\\i1}Hi").as_deref(), Some("<i>Hi</i>"));
        assert_eq!(plain_text("", "a {comment} b").as_deref(), Some("a  b"));
    }

    #[test]
    fn drawings_and_karaoke_are_not_text() {
        assert_eq!(plain_text("", "{\\p1}m 0 0 l 100 0 100 100{\\p0}"), None);
        assert_eq!(plain_text("", "{\\k20}ka{\\kf30}ra"), None);
        assert_eq!(plain_text("fx", "ka"), None);
        assert_eq!(plain_text("", "{\\i1}{\\i0}"), None);
        assert!(plain_text("", "{\\pos(3,4)}sign").is_some());
    }

    #[test]
    fn a_matroska_block_keeps_commas_in_the_text() {
        let block = "12,0,Default,,0,0,0,,Well, yes, of course";
        assert_eq!(block_text(block).as_deref(), Some("Well, yes, of course"));
        assert_eq!(block_text("12,0,Default"), None);
    }

    #[test]
    fn the_format_line_decides_the_order() {
        let cues = parse(
            "[V4+ Styles]\nFormat: Name\n[Events]\nFormat: Start, End, Text\n\
             Comment: 0:00:01.00,0:00:02.00,no\nDialogue: 0:00:01.00,0:00:02.00,yes, sir\n",
        );
        assert_eq!(cues.iter().map(Cue::text).collect::<Vec<_>>(), ["yes, sir"]);
    }
}
