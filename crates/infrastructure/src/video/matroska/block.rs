use super::{
    ebml::{Element, read_vint},
    ids,
};

/// A block of one track, possibly with only the first part of its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Block<'a> {
    pub track: u64,
    /// Relative to the cluster, in ticks.
    pub time: i16,
    pub duration: Option<u64>,
    pub payload: &'a [u8],
    pub complete: bool,
}

impl<'a> Block<'a> {
    /// Reads a `SimpleBlock` or a `BlockGroup`. Others give `None`, and so do
    /// laced blocks, which subtitles do not use.
    pub fn parse(element: &Element<'a>) -> Option<Self> {
        match element.id {
            ids::SIMPLE_BLOCK => Self::parse_payload(element, None),
            ids::BLOCK_GROUP => {
                let block = element.children().find(|child| child.id == ids::BLOCK)?;
                let duration = element
                    .children()
                    .find(|child| child.id == ids::BLOCK_DURATION)
                    .and_then(|duration| duration.unsigned());
                Self::parse_payload(&block, duration)
            }
            _ => None,
        }
    }

    fn parse_payload(element: &Element<'a>, duration: Option<u64>) -> Option<Self> {
        const LACING: u8 = 0b0110;
        let (track, track_len) = read_vint(element.data)?;
        let [time_high, time_low, flags, payload @ ..] = element.data.get(track_len..)? else {
            return None;
        };
        (flags & LACING == 0).then_some(Self {
            track,
            time: i16::from_be_bytes([*time_high, *time_low]),
            duration,
            payload,
            complete: element.is_complete(),
        })
    }
}

/// Whether a PGS block puts something on the screen. The other blocks clear it.
pub(super) fn pgs_shows_something(payload: &[u8]) -> bool {
    const PRESENTATION: u8 = 0x16;
    // One byte type and two bytes size, then ten bytes before the object count.
    const OBJECT_COUNT: usize = 13;
    payload.first() == Some(&PRESENTATION) && payload.get(OBJECT_COUNT).is_some_and(|n| *n > 0)
}
