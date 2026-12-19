//! What Sublign does, written against ports and free of any HTTP, SQL or file
//! format. Adapters for the ports live in `sublign-infrastructure`.

mod deliver_subtitle;
mod list_subtitles;
pub mod ports;
mod request;
mod single_flight;
mod translate_track;
mod video_access;

pub use deliver_subtitle::{DeliverError, DeliverSubtitle, Delivery, Timing, Unsynced};
pub use list_subtitles::{ListSubtitles, Listing, Offer};
pub use request::{DeliveryKind, DeliveryRequest};
pub use translate_track::{TrackTranslator, TranslationError};
pub use video_access::{VideoAccess, VideoAccessError};
