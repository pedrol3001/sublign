use super::{
    ebml::{Element, children},
    ids,
};

/// Where a subtitle block is, from the `Cues` index of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CueEntry {
    pub time: u64,
    pub duration: Option<u64>,
    pub track: u64,
    /// From the start of the segment payload.
    pub cluster: u64,
    /// From the start of the cluster payload. Older files do not have it.
    pub in_cluster: Option<u64>,
}

pub(super) fn parse_cues(payload: &[u8]) -> Vec<CueEntry> {
    let mut entries = Vec::new();
    for point in children(payload).filter(|child| child.id == ids::CUE_POINT) {
        let Some(time) = point.children().find(|c| c.id == ids::CUE_TIME) else {
            continue;
        };
        let Some(time) = time.unsigned() else {
            continue;
        };
        for positions in point
            .children()
            .filter(|c| c.id == ids::CUE_TRACK_POSITIONS)
        {
            let find = |id| positions.children().find(|c| c.id == id)?.unsigned();
            if let (Some(track), Some(cluster)) =
                (find(ids::CUE_TRACK), find(ids::CUE_CLUSTER_POSITION))
            {
                entries.push(CueEntry {
                    time,
                    duration: find(ids::CUE_DURATION).filter(|duration| *duration > 0),
                    track,
                    cluster,
                    in_cluster: find(ids::CUE_RELATIVE_POSITION),
                });
            }
        }
    }
    entries
}

/// The positions of top-level elements, relative to the segment payload.
pub(super) fn parse_seek_head(element: &Element<'_>) -> Vec<(u32, u64)> {
    element
        .children()
        .filter(|child| child.id == ids::SEEK)
        .filter_map(|seek| {
            let find = |id| seek.children().find(|c| c.id == id)?.unsigned();
            Some((
                u32::try_from(find(ids::SEEK_ID)?).ok()?,
                find(ids::SEEK_POSITION)?,
            ))
        })
        .collect()
}
