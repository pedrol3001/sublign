//! Finding the video being played, and reading the subtitles inside it.

mod http_range;
mod matroska;
mod range;
mod track_reader;

pub use track_reader::MatroskaTrackReader;
