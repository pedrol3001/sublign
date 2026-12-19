use std::fmt::Write;

use sublign_domain::subtitle::{Cue, SubtitleTrack, TimeSpan};

use super::markup::{drop_ass_codes, keep_basic_tags};

/// Reads SRT. Cues are found by their timing lines, because blank lines inside
/// a cue and wrong or missing numbers are common.
pub(super) fn parse(text: &str) -> Vec<Cue> {
    let lines: Vec<&str> = text.lines().collect();
    let timings: Vec<(usize, TimeSpan)> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| Some((index, parse_timing(line)?)))
        .collect();
    let ends = timings
        .iter()
        .skip(1)
        .map(|(next, _)| *next)
        .chain([lines.len()]);
    timings
        .iter()
        .zip(ends)
        .filter_map(|((index, span), end)| {
            let mut body = &lines[index + 1..end];
            // The last line before the next timing is the next cue's number.
            if end < lines.len()
                && let [before @ .., number] = body
                && !number.trim().is_empty()
                && number.trim().bytes().all(|byte| byte.is_ascii_digit())
            {
                body = before;
            }
            cue(*span, body)
        })
        .collect()
}

/// Reads WebVTT, where a blank line does end a cue. Notes and styles follow one.
pub(super) fn parse_web_vtt(text: &str) -> Vec<Cue> {
    let lines: Vec<&str> = text.lines().collect();
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let body = &lines[index + 1..];
            let end = body
                .iter()
                .position(|line| line.trim().is_empty())
                .unwrap_or(body.len());
            cue(parse_timing(line)?, &body[..end])
        })
        .collect()
}

pub fn write(track: &SubtitleTrack) -> String {
    let mut output = String::new();
    for (index, cue) in track.cues().iter().enumerate() {
        let time = |time: sublign_domain::subtitle::Timestamp| time.to_string().replace('.', ",");
        // Writing to a `String` cannot fail.
        let _ = write!(
            output,
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            time(cue.start()),
            time(cue.end()),
            cue.text()
        );
    }
    output
}

fn cue(span: TimeSpan, lines: &[&str]) -> Option<Cue> {
    Cue::new(span, clean_text(&lines.join("\n"))).ok()
}

/// The text of a cue without blank lines, and with only basic markup.
pub fn clean_text(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| keep_basic_tags(&drop_ass_codes(line)).trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}

fn parse_timing(line: &str) -> Option<TimeSpan> {
    let (start, rest) = line.split_once("-->")?;
    let end = rest.split_whitespace().next()?;
    TimeSpan::from_millis(parse_time(start.trim())?, parse_time(end)?).ok()
}

/// Reads `01:02:03,004`, `02:03.004`, and sloppy forms such as `1:2:3,4`.
pub(super) fn parse_time(text: &str) -> Option<u64> {
    let (clock, fraction) = text.split_once([',', '.']).unwrap_or((text, "0"));
    let mut seconds = 0_u64;
    for part in clock.split(':') {
        let part: u64 = part.trim().parse().ok()?;
        seconds = seconds.checked_mul(60)?.checked_add(part)?;
    }
    let digits: String = fraction.chars().take(3).collect();
    let millis = digits.parse::<u64>().ok()? * 10_u64.pow(3 - u32::try_from(digits.len()).ok()?);
    // More than this is no video, and would overflow further on.
    (seconds < 1_000_000).then_some(seconds * 1_000 + millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(cues: &[Cue]) -> Vec<&str> {
        cues.iter().map(Cue::text).collect()
    }

    #[test]
    fn sloppy_files_are_still_read() {
        let input = "\n00:00:01,000 --> 00:00:02,000\nno number\n\n\
                     7\n0:0:3,5 --> 00:00:04.250\nblank line\n\ninside\n\n\
                     8\n00:00:09,000 --> 00:00:08,000\nbackwards\n\n\
                     9\n00:00:10,000 --> 00:00:11,000\n\n\n\
                     10\n00:00:12,000 --> 00:00:13,000\n1984\n";
        let cues = parse(input);
        assert_eq!(cues[1].start().as_millis(), 3_500);
        assert_eq!(cues[1].end().as_millis(), 4_250);
        assert_eq!(texts(&cues)[2], "1984");
        assert!(texts(&cues)[1].starts_with("blank line\ninside"));
    }

    #[test]
    fn web_vtt_notes_and_settings_are_not_text() {
        let input = "WEBVTT - title\n\nSTYLE\n::cue{}\n\nid-1\n00:01.000 --> 00:02.000 align:start\n\
                     <v Ann>Hello\n\nNOTE a comment\n\n01:00:00.000 --> 01:00:01.000\nlate\n";
        let cues = parse_web_vtt(input);
        assert_eq!(texts(&cues), ["Hello", "late"]);
        assert_eq!(cues[1].start().as_millis(), 3_600_000);
    }

    #[test]
    fn impossible_times_are_refused() {
        for time in [
            "",
            "a:b",
            "99999999999999999999:00",
            "1:-2:3",
            "999999:00:00",
        ] {
            assert_eq!(parse_time(time), None, "{time}");
        }
        assert_eq!(parse_time("00:01"), Some(1_000));
    }
}
