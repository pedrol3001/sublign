use std::{
    borrow::Cow,
    io::{Cursor, Read},
};

use sublign_application::ports::SourceError;
use sublign_domain::{
    subtitle::{Language, SubtitleFormat, SubtitleTrack},
    video::{Episode, ReleaseName},
};
use zip::ZipArchive;

use crate::parsing;

/// Unpacked size of one subtitle. Real ones are below 1 MiB.
const MAX_FILE: u64 = 8 * 1024 * 1024;
const MAX_FILES: usize = 2_000;

/// Takes the subtitle for one episode out of a ZIP file.
///
/// Files are only read into memory and never written, so a name like
/// `../../etc/passwd` in the archive has no effect.
pub(super) fn read_subtitle(
    archive: Vec<u8>,
    language: Language,
    episode: Option<Episode>,
) -> Result<SubtitleTrack, SourceError> {
    let damaged = |_| SourceError::Invalid("a damaged archive".to_owned());
    let mut archive = ZipArchive::new(Cursor::new(archive)).map_err(damaged)?;
    if archive.len() > MAX_FILES {
        return Err(SourceError::Invalid(
            "an archive with too many files".to_owned(),
        ));
    }
    let names: Vec<String> = archive
        .file_names()
        .flatten()
        .map(Cow::into_owned)
        .collect();
    let name = choose(&names, episode).ok_or(SourceError::NotFound)?;
    let file = archive.by_name(name).map_err(damaged)?;
    let mut bytes = Vec::new();
    // The size in the header can lie, so what comes out is what counts.
    let read = file.take(MAX_FILE + 1).read_to_end(&mut bytes);
    read.map_err(|_| SourceError::Invalid("a damaged archive".to_owned()))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(SourceError::Invalid(
            "a file that unpacks to an absurd size".to_owned(),
        ));
    }
    parsing::parse(&bytes, language).map_err(|error| SourceError::Invalid(error.to_string()))
}

fn choose(names: &[String], episode: Option<Episode>) -> Option<&str> {
    let base = |name: &str| name.rsplit(['/', '\\']).next().unwrap_or(name).to_owned();
    let subtitles: Vec<&String> = names
        .iter()
        .filter(|name| !name.contains("__MACOSX"))
        .filter(|name| SubtitleFormat::from_file_name(name).is_some())
        .collect();
    let episode_of = |name: &str| ReleaseName::new(base(name)).ok()?.episode();
    let fitting: Vec<&String> = match episode {
        // In a pack, a file that does not name its episode could be any of them.
        Some(wanted) => subtitles
            .iter()
            .copied()
            .filter(|name| episode_of(name).map_or(subtitles.len() == 1, |found| found == wanted))
            .collect(),
        None => subtitles,
    };
    fitting
        .into_iter()
        .min_by_key(|name| {
            let lower = base(name).to_lowercase();
            let srt = SubtitleFormat::from_file_name(name) == Some(SubtitleFormat::Srt);
            (lower.contains("forced") || lower.contains("sign"), !srt)
        })
        .map(String::as_str)
}

#[cfg(test)]
pub(super) fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;

    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in files {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PT: Language = Language::PORTUGUESE_BRAZIL;

    fn srt(text: &str) -> Vec<u8> {
        format!("1\n00:00:01,000 --> 00:00:02,000\n{text}\n").into_bytes()
    }

    fn read(files: &[(&str, &[u8])], episode: Option<Episode>) -> Result<String, SourceError> {
        read_subtitle(zip(files), PT, episode).map(|track| track.cues()[0].text().to_owned())
    }

    #[test]
    fn the_right_episode_is_taken_from_a_pack() {
        let (one, two, forced) = (srt("one"), srt("two"), srt("forced"));
        let pack: &[(&str, &[u8])] = &[
            ("readme.txt", b"hi"),
            ("Show/Show.S01E01.srt", &one),
            ("Show/Show.S01E02.forced.srt", &forced),
            ("Show/Show.S01E02.srt", &two),
        ];
        assert_eq!(read(pack, Some(Episode::new(1, 2))).unwrap(), "two");
        assert_eq!(
            read(pack, Some(Episode::new(1, 3))),
            Err(SourceError::NotFound)
        );
    }

    #[test]
    fn a_single_file_may_have_any_name_but_not_another_episode() {
        let one = srt("one");
        let episode = Some(Episode::new(1, 2));
        assert_eq!(
            read(&[("../../legenda.srt", &one)], episode).unwrap(),
            "one"
        );
        assert_eq!(
            read(&[("Show.S01E01.srt", &one)], episode),
            Err(SourceError::NotFound)
        );
    }

    #[test]
    fn bombs_and_junk_are_refused() {
        let bomb = vec![b' '; usize::try_from(MAX_FILE).unwrap() + 1];
        assert!(zip(&[("a.srt", &bomb)]).len() < 100_000);
        assert!(matches!(
            read(&[("a.srt", &bomb)], None),
            Err(SourceError::Invalid(_))
        ));
        assert!(matches!(
            read_subtitle(vec![1, 2, 3], PT, None),
            Err(SourceError::Invalid(_))
        ));
        assert_eq!(read(&[("a.txt", b"x")], None), Err(SourceError::NotFound));
    }
}
