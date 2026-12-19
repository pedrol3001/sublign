//! The little of EBML, the binary format under Matroska, that is needed here.

/// A child element whose payload may be cut off by the end of the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Element<'a> {
    pub id: u32,
    pub header_len: usize,
    /// As declared. `None` means "until the parent ends", used by live streams.
    pub size: Option<u64>,
    /// The part of the payload that is in the buffer.
    pub data: &'a [u8],
}

impl<'a> Element<'a> {
    /// Reads the element that starts at the beginning of `buffer`.
    pub fn parse(buffer: &'a [u8]) -> Option<Self> {
        let (id, id_len) = read_id(buffer)?;
        let (size, size_len) = read_size(&buffer[id_len..])?;
        let header_len = id_len + size_len;
        let rest = &buffer[header_len..];
        let available = size
            .and_then(|size| usize::try_from(size).ok())
            .map_or(rest.len(), |size| size.min(rest.len()));
        Some(Self {
            id,
            header_len,
            size,
            data: &rest[..available],
        })
    }

    pub fn is_complete(&self) -> bool {
        self.size.is_some_and(|size| size == self.data.len() as u64)
    }

    pub fn children(&self) -> Children<'a> {
        children(self.data)
    }

    pub fn unsigned(&self) -> Option<u64> {
        (self.data.len() <= 8).then(|| {
            self.data
                .iter()
                .fold(0, |value, byte| value << 8 | u64::from(*byte))
        })
    }

    /// Strings may be padded with zero bytes.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(self.data)
            .trim_end_matches('\0')
            .to_owned()
    }
}

pub(super) fn children(buffer: &[u8]) -> Children<'_> {
    Children {
        buffer,
        position: 0,
    }
}

/// Walks over sibling elements and stops at the first one that cannot be read.
#[derive(Debug)]
pub(super) struct Children<'a> {
    buffer: &'a [u8],
    position: usize,
}

impl<'a> Iterator for Children<'a> {
    type Item = Element<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let element = Element::parse(self.buffer.get(self.position..)?)?;
        self.position += element.header_len + element.data.len();
        Some(element)
    }
}

/// IDs keep their length marker, as they are written in the specification.
fn read_id(buffer: &[u8]) -> Option<(u32, usize)> {
    let len = buffer.first()?.leading_zeros() as usize + 1;
    if len > 4 {
        return None;
    }
    let bytes = buffer.get(..len)?;
    Some((
        bytes.iter().fold(0, |id, byte| id << 8 | u32::from(*byte)),
        len,
    ))
}

fn read_size(buffer: &[u8]) -> Option<(Option<u64>, usize)> {
    let (value, len) = read_vint(buffer)?;
    let unknown = (1_u64 << (7 * len)) - 1;
    Some(((value != unknown).then_some(value), len))
}

/// A variable-length number: the position of the first set bit gives the length.
pub(super) fn read_vint(buffer: &[u8]) -> Option<(u64, usize)> {
    let first = *buffer.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let bytes = buffer.get(1..len)?;
    let marker_removed = u64::from(first) & ((1 << (8 - len)) - 1);
    Some((
        bytes
            .iter()
            .fold(marker_removed, |value, byte| value << 8 | u64::from(*byte)),
        len,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_any_length_are_read() {
        assert_eq!(read_vint(&[0x81]), Some((1, 1)));
        assert_eq!(read_vint(&[0x40, 0x02]), Some((2, 2)));
        assert_eq!(read_vint(&[0x01, 0, 0, 0, 0, 0, 0, 9]), Some((9, 8)));
        assert_eq!(read_vint(&[0x40]), None);
        assert_eq!(read_vint(&[0x00]), None);
        assert_eq!(read_vint(&[]), None);
    }

    #[test]
    fn an_unknown_size_reaches_to_the_end() {
        let element = Element::parse(&[0x1F, 0x43, 0xB6, 0x75, 0xFF, 1, 2]).unwrap();
        assert_eq!((element.size, element.data), (None, [1, 2].as_slice()));
    }

    #[test]
    fn a_cut_off_element_is_marked_incomplete() {
        let element = Element::parse(&[0xE7, 0x84, 1, 2]).unwrap();
        assert_eq!(
            (element.id, element.data.len(), element.is_complete()),
            (0xE7, 2, false)
        );
    }

    #[test]
    fn children_stop_at_garbage() {
        let data = [0xE7, 0x81, 5, 0xD7, 0x82, 1, 0, 0x00, 0x00];
        let found: Vec<_> = children(&data).map(|e| (e.id, e.unsigned())).collect();
        assert_eq!(found, [(0xE7, Some(5)), (0xD7, Some(256))]);
    }
}
