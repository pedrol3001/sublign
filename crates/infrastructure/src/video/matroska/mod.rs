//! Reads the subtitle tracks of a Matroska file through small ranged reads.
//!
//! The `matroska-demuxer` crate was considered first. It finds frames by walking
//! over every cluster, which over HTTP touches the whole file, and it does not
//! expose the `Cues` index. This reader goes straight from that index to the
//! blocks it needs. See `docs/adr/0003-own-matroska-reader.md`.

mod block;
mod ebml;
mod file;
mod ids;
mod index;
mod sampling;
#[cfg(test)]
mod tests;
mod track;

pub(crate) use file::MatroskaFile;
