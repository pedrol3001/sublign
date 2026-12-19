//! Finding the video being played, and reading the subtitles inside it.

mod http_range;
mod matroska;
mod range;
mod rate_limit;
mod real_debrid;
mod track_reader;

pub use real_debrid::RealDebridLibrary;
pub use track_reader::MatroskaTrackReader;
