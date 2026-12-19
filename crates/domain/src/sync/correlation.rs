use super::interval::Interval;

/// Offsets are tried in steps of this many milliseconds.
pub(super) const STEP: i64 = 10;

/// How long two sets of intervals overlap, for every offset in a range.
///
/// Sliding one interval over another gives a trapezoid: the overlap starts to
/// grow, stays level, shrinks, and ends. Adding up where those slopes change,
/// and then summing twice, gives the overlap at all offsets at once. The cost
/// depends on the number of cues and not on the length of the video.
pub(super) fn overlap_by_offset(
    reference: &[Interval],
    candidate: &[Interval],
    max_offset: i64,
) -> Vec<i64> {
    let limit = max_offset / STEP;
    let steps = usize::try_from(2 * limit + 1).unwrap_or(0);
    let mut slope_changes = vec![0_i64; steps];
    let mut first_slope = 0;
    let mut first_value = 0;

    let mut change = |offset: i64, by: i64| {
        let position = offset + limit;
        if position < 0 {
            first_slope += by;
            first_value += by * -position;
        } else if let Some(slot) = usize::try_from(position)
            .ok()
            .and_then(|i| slope_changes.get_mut(i))
        {
            *slot += by;
        }
    };
    let in_steps = |interval: &Interval| {
        (
            interval.start.div_euclid(STEP),
            interval.end.div_euclid(STEP),
        )
    };
    for (c_start, c_end) in candidate.iter().map(in_steps) {
        // Only reference intervals within reach of this one can matter.
        let nearest = (c_start - limit - 1) * STEP;
        let furthest = (c_end + limit + 1) * STEP;
        let first = reference.partition_point(|interval| interval.end < nearest);
        let reachable = reference[first..]
            .iter()
            .take_while(|interval| interval.start <= furthest);
        for (r_start, r_end) in reachable.map(in_steps) {
            change(r_start - c_end, 1);
            change(r_start - c_start, -1);
            change(r_end - c_end, -1);
            change(r_end - c_start, 1);
        }
    }

    let mut slope = first_slope;
    let mut value = first_value;
    slope_changes
        .into_iter()
        .map(|slope_change| {
            let here = value;
            slope += slope_change;
            value += slope;
            here * STEP
        })
        .collect()
}

/// The offset in milliseconds at a position in the result of [`overlap_by_offset`].
pub(super) fn offset_at(position: usize, max_offset: i64) -> i64 {
    (i64::try_from(position).unwrap_or(i64::MAX / (2 * STEP)) - max_offset / STEP) * STEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::interval::overlap_with;

    #[test]
    fn it_agrees_with_measuring_each_offset() {
        let reference: Vec<_> = [(0, 100), (250, 400), (900, 1_500), (4_000, 4_100)]
            .map(|(start, end)| Interval { start, end })
            .into();
        let candidate: Vec<_> = [(50, 200), (300, 350), (1_000, 1_900)]
            .map(|(start, end)| Interval { start, end })
            .into();
        let overlaps = overlap_by_offset(&reference, &candidate, 1_000);
        assert_eq!(overlaps.len(), 201);
        for (position, overlap) in overlaps.iter().enumerate() {
            let offset = offset_at(position, 1_000);
            let expected: i64 = candidate
                .iter()
                .map(|c| overlap_with(c.shifted(offset), &reference))
                .sum();
            assert_eq!(*overlap, expected, "offset {offset}");
        }
    }
}
