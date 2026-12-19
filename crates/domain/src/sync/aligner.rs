use super::{
    Confidence, SpeechTimeline, Speed, TimingMap, TimingSegment,
    correlation::{STEP, offset_at, overlap_by_offset},
    interval::{Interval, overlap_with, signed, total_length},
    timeline::ratio,
};
use crate::subtitle::{SubtitleTrack, Timestamp};

/// What to do with the timing of a subtitle.
#[derive(Clone, Debug, PartialEq)]
pub enum Alignment {
    /// It already fits, so it is better left alone.
    AlreadyFits { confidence: Confidence },
    /// It fits after moving its cues.
    Retime {
        map: TimingMap,
        confidence: Confidence,
    },
    /// No timing is convincing. The subtitle may be for another video.
    Unknown { confidence: Confidence },
}

/// Finds the timing that makes a subtitle speak when the reference speaks.
#[derive(Clone, Debug)]
pub struct Aligner {
    max_offset: i64,
    min_confidence: f64,
}

/// Cues closer than this to the reference look in sync to a viewer.
const UNNOTICEABLE_MS: i64 = 100;
/// How much better a less simple explanation must be. This keeps noise from
/// turning a plain offset into a speed change or a set of cuts.
const SPEED_CHANGE_GAIN: f64 = 0.03;
const CUTS_GAIN: f64 = 0.05;
const REPAIR_GAIN: f64 = 0.03;
/// What changing the offset costs, in milliseconds of matching speech.
const CUT_COST: f64 = 10_000.0;
/// A run of cues shorter than this is too little evidence for a cut.
const MIN_CUES_BETWEEN_CUTS: usize = 8;
/// Below this number of spoken passages anything can be made to fit.
const MIN_PASSAGES: usize = 10;

struct Reference {
    speech: Vec<Interval>,
    coverage: Vec<Interval>,
    density: f64,
}

struct Fit {
    map: TimingMap,
    agreement: f64,
}

impl Default for Aligner {
    /// Looks up to five minutes away, which is longer than any recap or intro.
    fn default() -> Self {
        Self {
            max_offset: 300_000,
            min_confidence: 0.4,
        }
    }
}

impl Aligner {
    pub fn align(&self, reference: &SpeechTimeline, subtitle: &SubtitleTrack) -> Alignment {
        let reference = Reference::new(reference);
        let passages = merged_intervals(subtitle);
        if reference.speech.len().min(passages.len()) < MIN_PASSAGES {
            return Alignment::Unknown {
                confidence: Confidence::NONE,
            };
        }

        let unchanged = reference.agreement(&TimingMap::linear(Speed::UNCHANGED, 0), subtitle);
        let Some(best) = self.best_fit(&reference, &passages, subtitle) else {
            return Alignment::Unknown {
                confidence: Confidence::new(unchanged),
            };
        };
        let needed = self
            .min_confidence
            .max(chance_level(&reference, &best.map, subtitle));

        if unchanged >= needed
            && (is_unnoticeable(&best.map) || best.agreement < unchanged + REPAIR_GAIN)
        {
            Alignment::AlreadyFits {
                confidence: Confidence::new(unchanged),
            }
        } else if best.agreement >= needed {
            Alignment::Retime {
                confidence: Confidence::new(best.agreement),
                map: best.map,
            }
        } else {
            Alignment::Unknown {
                confidence: Confidence::new(best.agreement),
            }
        }
    }

    fn best_fit(
        &self,
        reference: &Reference,
        passages: &[Interval],
        subtitle: &SubtitleTrack,
    ) -> Option<Fit> {
        let linear: Vec<Fit> = Speed::COMMON
            .into_iter()
            .filter_map(|speed| self.best_offset(reference, passages, subtitle, speed))
            .collect();
        let top = linear.iter().map(|fit| fit.agreement).fold(0.0, f64::max);

        // With cuts, no single offset fits well, so look for them at every
        // speed that came close and not only at the winner.
        let with_cuts: Vec<Fit> = linear
            .iter()
            .filter(|fit| fit.agreement >= top * 0.6)
            .filter_map(|fit| self.best_cuts(reference, passages, subtitle, fit.map.speed()))
            .collect();

        let handicap = |fit: &Fit| {
            let speed = if fit.map.speed().is_unchanged() {
                0.0
            } else {
                SPEED_CHANGE_GAIN
            };
            let cuts = if fit.map.segments().len() > 1 {
                CUTS_GAIN
            } else {
                0.0
            };
            fit.agreement - speed - cuts
        };
        linear
            .into_iter()
            .chain(with_cuts)
            .max_by(|a, b| handicap(a).total_cmp(&handicap(b)))
    }

    fn best_offset(
        &self,
        reference: &Reference,
        passages: &[Interval],
        subtitle: &SubtitleTrack,
        speed: Speed,
    ) -> Option<Fit> {
        let scaled: Vec<_> = passages.iter().map(|p| speed.scale_interval(*p)).collect();
        self.promising_offsets(reference, &scaled, 8)
            .into_iter()
            .map(|offset| reference.refined(TimingMap::linear(speed, offset), passages, subtitle))
            .max_by(|a, b| a.agreement.total_cmp(&b.agreement))
    }

    /// Splits the subtitle into runs of cues that each have their own offset.
    ///
    /// Candidate offsets come from matching short stretches of the subtitle on
    /// their own. Dynamic programming then picks the best offset for every cue,
    /// where each change has to pay for itself with `CUT_COST`.
    fn best_cuts(
        &self,
        reference: &Reference,
        passages: &[Interval],
        subtitle: &SubtitleTrack,
        speed: Speed,
    ) -> Option<Fit> {
        const STRETCH: usize = 40;
        let scaled: Vec<_> = passages.iter().map(|p| speed.scale_interval(*p)).collect();
        let mut offsets: Vec<i64> = (0..scaled.len())
            .step_by(STRETCH / 2)
            .map(|first| &scaled[first..scaled.len().min(first + STRETCH)])
            .flat_map(|stretch| self.promising_offsets(reference, stretch, 2))
            .collect();
        offsets.sort_unstable();
        offsets.dedup_by(|b, a| *b - *a < 5 * STEP);

        let chosen = cheapest_path(reference, &scaled, &offsets)?;
        let mut runs: Vec<(usize, i64, usize)> = Vec::new();
        for (cue, offset) in chosen.into_iter().enumerate() {
            match runs.last_mut() {
                Some((_, current, length)) if *current == offset => *length += 1,
                _ => runs.push((cue, offset, 1)),
            }
        }
        runs.retain(|(_, _, length)| *length >= MIN_CUES_BETWEEN_CUTS);
        runs.dedup_by(|later, earlier| later.1 == earlier.1);
        if runs.len() < 2 {
            return None;
        }
        let segments = runs
            .iter()
            .enumerate()
            .map(|(index, (first_cue, offset, _))| TimingSegment {
                from: if index == 0 {
                    Timestamp::ZERO
                } else {
                    start_of(passages[*first_cue])
                },
                offset_millis: *offset,
            })
            .collect();
        let map = TimingMap::piecewise(speed, segments).ok()?;
        Some(reference.refined(map, passages, subtitle))
    }

    /// The offsets where `passages` match best, best first.
    fn promising_offsets(
        &self,
        reference: &Reference,
        passages: &[Interval],
        count: usize,
    ) -> Vec<i64> {
        const APART: usize = 50;
        let speech = overlap_by_offset(&reference.speech, passages, self.max_offset);
        let covered = overlap_by_offset(&reference.coverage, passages, self.max_offset);
        // Overlap with speech alone favours putting the busiest scenes inside
        // the covered part. Subtracting what chance would give removes that.
        let scores: Vec<f64> = speech
            .iter()
            .zip(&covered)
            .map(|(speech, covered)| reference.better_than_chance(*speech, *covered))
            .collect();
        let mut peaks: Vec<usize> = (1..scores.len().saturating_sub(1))
            .filter(|&i| scores[i] > 0.0 && scores[i] >= scores[i - 1] && scores[i] > scores[i + 1])
            .collect();
        peaks.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
        let mut chosen: Vec<usize> = Vec::with_capacity(count);
        for peak in peaks {
            if chosen.len() == count {
                break;
            }
            if chosen.iter().all(|other| other.abs_diff(peak) >= APART) {
                chosen.push(peak);
            }
        }
        chosen
            .into_iter()
            .map(|position| offset_at(position, self.max_offset))
            .collect()
    }
}

impl Reference {
    fn new(timeline: &SpeechTimeline) -> Self {
        Self {
            speech: timeline.speech_intervals(),
            coverage: timeline.coverage_intervals(),
            density: timeline.density(),
        }
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "a video is far shorter than 2^52 ms"
    )]
    fn better_than_chance(&self, on_speech: i64, on_covered: i64) -> f64 {
        on_speech as f64 - self.density * on_covered as f64
    }

    /// The correlation between "the reference speaks" and "the subtitle
    /// speaks" over the covered time: 0 for unrelated subtitles, 1 for equal.
    fn agreement(&self, map: &TimingMap, subtitle: &SubtitleTrack) -> f64 {
        let Some(moved) = map.apply(subtitle) else {
            return 0.0;
        };
        let moved = merged_intervals(&moved);
        let covered = total_length(&self.coverage);
        let sum = |others: &[Interval]| moved.iter().map(|i| overlap_with(*i, others)).sum();
        let mine = ratio(sum(&self.coverage), covered);
        let both = ratio(sum(&self.speech), covered);
        let spread = (self.density * (1.0 - self.density) * mine * (1.0 - mine)).sqrt();
        if spread > 0.0 {
            (both - self.density * mine) / spread
        } else {
            0.0
        }
    }

    /// Corrects each offset by the typical distance between the starts of cues.
    ///
    /// Maximum overlap is a little vague when two languages keep their cues on
    /// screen for different times. Starts follow the voice in both.
    fn refined(&self, map: TimingMap, passages: &[Interval], subtitle: &SubtitleTrack) -> Fit {
        const NEARBY_MS: i64 = 400;
        let speed = map.speed();
        let segments = map.segments();
        let nudged: Vec<TimingSegment> = segments
            .iter()
            .enumerate()
            .map(|(index, segment)| {
                let from = signed(segment.from.as_millis());
                let until = segments
                    .get(index + 1)
                    .map_or(i64::MAX, |next| signed(next.from.as_millis()));
                let own = passages
                    .iter()
                    .filter(|p| p.start >= from && p.start < until);
                let (mut total, mut distances) = (0_usize, Vec::new());
                for passage in own {
                    total += 1;
                    let start = speed.scale(passage.start) + segment.offset_millis;
                    let distance = self.distance_to_nearest_start(start);
                    if distance.abs() <= NEARBY_MS {
                        distances.push(distance);
                    }
                }
                distances.sort_unstable();
                let enough = distances.len() >= MIN_CUES_BETWEEN_CUTS.max(total / 5);
                let nudge = if enough {
                    distances[distances.len() / 2]
                } else {
                    0
                };
                TimingSegment {
                    offset_millis: segment.offset_millis + nudge,
                    ..*segment
                }
            })
            .collect();

        let before = self.agreement(&map, subtitle);
        match TimingMap::piecewise(speed, nudged) {
            // The overlap may drop slightly, but a real drop means that the
            // nearest starts belonged to other cues.
            Ok(nudged) if self.agreement(&nudged, subtitle) >= before - 0.02 => Fit {
                agreement: self.agreement(&nudged, subtitle),
                map: nudged,
            },
            _ => Fit {
                agreement: before,
                map,
            },
        }
    }

    fn distance_to_nearest_start(&self, time: i64) -> i64 {
        let next = self
            .speech
            .partition_point(|interval| interval.start < time);
        [next.checked_sub(1), Some(next)]
            .into_iter()
            .flatten()
            .filter_map(|index| self.speech.get(index))
            .map(|interval| interval.start - time)
            .min_by_key(|distance| distance.abs())
            .unwrap_or(i64::MAX)
    }
}

/// The offset of every passage on the best path through `offsets`.
fn cheapest_path(
    reference: &Reference,
    passages: &[Interval],
    offsets: &[i64],
) -> Option<Vec<i64>> {
    let mut totals = vec![0.0_f64; offsets.len()];
    // For each passage, where each offset's best path came from.
    let mut came_from: Vec<Vec<usize>> = Vec::with_capacity(passages.len());
    for passage in passages {
        let best = index_of_max(&totals)?;
        let after_cut = totals[best] - CUT_COST;
        let origins: Vec<usize> = totals
            .iter()
            .enumerate()
            .map(|(index, total)| if *total >= after_cut { index } else { best })
            .collect();
        for (total, offset) in totals.iter_mut().zip(offsets) {
            let moved = passage.shifted(*offset);
            *total = total.max(after_cut)
                + reference.better_than_chance(
                    overlap_with(moved, &reference.speech),
                    overlap_with(moved, &reference.coverage),
                );
        }
        came_from.push(origins);
    }
    let mut at = index_of_max(&totals)?;
    let mut path: Vec<i64> = came_from
        .iter()
        .rev()
        .map(|origins| {
            let here = offsets[at];
            at = origins[at];
            here
        })
        .collect();
    path.reverse();
    Some(path)
}

fn index_of_max(values: &[f64]) -> Option<usize> {
    values
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(index, _)| index)
}

/// The agreement that unrelated subtitles can reach by luck.
///
/// The best of many offsets is always somewhat good, and the more so the fewer
/// passages there are to compare. Over 300 pairs of unrelated synthetic episodes the
/// luckiest result was 5.2 / sqrt(passages) with the whole video, where the fixed
/// minimum is higher anyway, and 4.0 / sqrt(passages) with samples. The lowest
/// result of a matching pair was 13 and 4.8.
#[expect(clippy::cast_precision_loss, reason = "these are counts of cues")]
fn chance_level(reference: &Reference, map: &TimingMap, subtitle: &SubtitleTrack) -> f64 {
    const LUCK: f64 = 4.5;
    let compared = map.apply(subtitle).map_or(0, |moved| {
        merged_intervals(&moved)
            .into_iter()
            .filter(|passage| overlap_with(*passage, &reference.coverage) > 0)
            .count()
    });
    LUCK / (compared.min(reference.speech.len()).max(1) as f64).sqrt()
}

fn is_unnoticeable(map: &TimingMap) -> bool {
    map.speed().is_unchanged()
        && map
            .segments()
            .iter()
            .all(|segment| segment.offset_millis.abs() <= UNNOTICEABLE_MS)
}

fn merged_intervals(subtitle: &SubtitleTrack) -> Vec<Interval> {
    subtitle
        .activity()
        .into_iter()
        .map(Interval::from)
        .collect()
}

fn start_of(passage: Interval) -> Timestamp {
    Timestamp::from_millis(u64::try_from(passage.start).unwrap_or(0))
}
