//! Fitting the timing of one subtitle to a reference that is known to be right.
//!
//! Only *when* people speak is compared, never the words, so the two may be in
//! different languages.

mod aligner;
mod confidence;
mod correlation;
mod interval;
mod timeline;
mod timing;

pub use aligner::{Aligner, Alignment};
pub use confidence::Confidence;
pub use timeline::SpeechTimeline;
pub use timing::{InvalidTimingMap, Speed, TimingMap, TimingSegment};
