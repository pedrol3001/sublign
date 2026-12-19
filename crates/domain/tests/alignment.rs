//! Synthetic dialogue is shifted, stretched and cut, and the aligner has to
//! find the way back.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test helpers with small, known numbers"
)]

use proptest::prelude::*;
use sublign_domain::{
    subtitle::{Cue, Language, SubtitleTrack, TimeSpan},
    sync::{Aligner, Alignment, SpeechTimeline},
};

type Spans = Vec<(u64, u64)>;

/// A small deterministic generator, so that failures can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, from: u64, to: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        from + (z ^ (z >> 31)) % (to - from)
    }
}

/// Dialogue in bursts with silences between scenes, as in a real episode.
fn dialogue(seed: u64, minutes: u64) -> Spans {
    let mut dice = Dice(seed);
    let mut spans = Vec::new();
    let mut time = dice.roll(2_000, 20_000);
    while time < minutes * 60_000 {
        for _ in 0..dice.roll(4, 25) {
            let length = dice.roll(800, 4_500);
            spans.push((time, time + length));
            time += length + dice.roll(60, 2_500);
        }
        time += dice.roll(3_000, 25_000);
    }
    spans
}

/// The same dialogue as another translator would time it: some cues are joined
/// or left out, starts differ a little and ends differ a lot.
fn other_translation(spans: &Spans, seed: u64) -> Spans {
    let mut dice = Dice(seed ^ 0xABCD);
    let mut result: Spans = Vec::new();
    for (start, end) in spans {
        match dice.roll(0, 10) {
            0 => {}
            1 if result.last().is_some_and(|last| *start < last.1 + 800) => {
                result.last_mut().unwrap().1 = *end;
            }
            _ => {
                let start = (start + dice.roll(0, 160)).saturating_sub(80);
                result.push((
                    start,
                    (end + dice.roll(0, 700))
                        .saturating_sub(250)
                        .max(start + 300),
                ));
            }
        }
    }
    result
}

fn track(spans: &Spans) -> SubtitleTrack {
    let cues = spans
        .iter()
        .map(|(a, b)| Cue::new(TimeSpan::from_millis(*a, *b).unwrap(), "x").unwrap())
        .collect();
    SubtitleTrack::new(Language::ENGLISH, cues).unwrap()
}

fn timeline(spans: &Spans) -> SpeechTimeline {
    SpeechTimeline::from(&track(spans))
}

fn moved(spans: &Spans, by: impl Fn(f64) -> f64) -> Spans {
    spans
        .iter()
        .map(|(a, b)| (by(*a as f64), by(*b as f64)))
        .filter(|(a, _)| *a >= 0.0)
        .map(|(a, b)| (a as u64, b as u64))
        .collect()
}

/// The share of cues that end up within `tolerance` of where they belong.
fn share_in_place(result: &SubtitleTrack, truth: &Spans, tolerance: u64) -> f64 {
    let good = result
        .cues()
        .iter()
        .filter(|cue| {
            truth
                .iter()
                .any(|(start, _)| cue.start().as_millis().abs_diff(*start) <= tolerance)
        })
        .count();
    good as f64 / truth.len().max(result.cues().len()) as f64
}

fn retimed(reference: &SpeechTimeline, subtitle: &Spans) -> SubtitleTrack {
    let subtitle = track(subtitle);
    match Aligner::default().align(reference, &subtitle) {
        Alignment::Retime { map, .. } => map.apply(&subtitle).unwrap(),
        other => panic!("expected a new timing, got {other:?}"),
    }
}

#[test]
fn a_constant_offset_is_removed() {
    for (seed, offset) in [
        (1, 12_340.0),
        (2, -7_770.0),
        (3, 88_000.0),
        (4, 350.0),
        (5, -240_000.0),
    ] {
        let truth = dialogue(seed, 22);
        let translation = other_translation(&truth, seed);
        let expected: Spans = translation
            .iter()
            .copied()
            .filter(|(a, _)| *a as f64 + offset >= 0.0)
            .collect();
        let result = retimed(&timeline(&truth), &moved(&translation, |t| t + offset));
        assert!(share_in_place(&result, &expected, 60) > 0.98, "seed {seed}");
    }
}

#[test]
fn frame_rate_conversions_are_undone() {
    for (seed, speed) in [
        (11, 24_000.0 / 25_025.0),
        (12, 25_025.0 / 24_000.0),
        (13, 24.0 / 25.0),
        (14, 25.0 / 24.0),
    ] {
        let truth = dialogue(seed, 45);
        let translation = other_translation(&truth, seed);
        let result = retimed(
            &timeline(&truth),
            &moved(&translation, |t| t * speed + 4_000.0),
        );
        assert!(
            share_in_place(&result, &translation, 80) > 0.98,
            "seed {seed}"
        );
    }
}

#[test]
fn the_small_difference_between_24_and_23_976_is_found_in_a_film() {
    let truth = dialogue(21, 110);
    let translation = other_translation(&truth, 21);
    let result = retimed(&timeline(&truth), &moved(&translation, |t| t * 1.001));
    assert!(share_in_place(&result, &translation, 80) > 0.98);
}

#[test]
fn a_subtitle_that_fits_is_left_alone() {
    for seed in 30..50 {
        let truth = dialogue(seed, 22);
        let subtitle = track(&other_translation(&truth, seed));
        let alignment = Aligner::default().align(&timeline(&truth), &subtitle);
        assert!(
            matches!(alignment, Alignment::AlreadyFits { .. }),
            "seed {seed}: {alignment:?}"
        );
    }
}

#[test]
fn a_subtitle_for_another_video_is_not_touched() {
    for seed in 100..160 {
        let subtitle = track(&dialogue(seed, 24));
        let alignment = Aligner::default().align(&timeline(&dialogue(seed + 500, 24)), &subtitle);
        assert!(
            matches!(alignment, Alignment::Unknown { .. }),
            "seed {seed}: {alignment:?}"
        );
    }
}

#[test]
fn a_recap_that_the_video_lacks_is_cut_out() {
    let truth = dialogue(61, 24);
    let translation = other_translation(&truth, 61);
    // The subtitle has 75 more seconds from minute 3 on.
    let mut subtitle: Spans = translation
        .iter()
        .copied()
        .filter(|(a, _)| *a < 180_000)
        .collect();
    subtitle.extend(
        dialogue(62, 1)
            .iter()
            .map(|(a, b)| (a + 183_000, b + 183_000)),
    );
    let later = translation.iter().filter(|(a, _)| *a >= 180_000);
    subtitle.extend(later.map(|(a, b)| (a + 75_000, b + 75_000)));
    let result = retimed(&timeline(&truth), &subtitle);
    let share = share_in_place(&result, &translation, 80);
    assert!(share > 0.95, "{share}");
}

#[test]
fn an_intro_at_another_place_gives_different_offsets() {
    let truth = dialogue(71, 24);
    let translation = other_translation(&truth, 71);
    // The video has 30 extra seconds at minute 8 and 20 more at minute 16.
    let subtitle = moved(&translation, |t| match t as u64 {
        ..480_000 => t,
        480_000..960_000 => t - 30_000.0,
        _ => t - 50_000.0,
    });
    let result = retimed(&timeline(&truth), &subtitle);
    let share = share_in_place(&result, &translation, 80);
    assert!(share > 0.93, "{share}");
}

#[test]
fn samples_of_the_video_are_enough_for_an_offset() {
    let truth = dialogue(81, 45);
    let windows: Vec<TimeSpan> = [3, 11, 19, 27, 35, 42]
        .map(|minute| TimeSpan::from_millis(minute * 60_000, minute * 60_000 + 60_000).unwrap())
        .into();
    let speech = track(&truth).activity();
    let reference = SpeechTimeline::sampled(speech, windows);
    let translation = other_translation(&truth, 81);
    let result = retimed(&reference, &moved(&translation, |t| t + 23_000.0));
    let share = share_in_place(&result, &translation, 80);
    assert!(share > 0.98, "{share}");
}

#[test]
fn a_few_samples_never_convince_for_another_video() {
    for seed in 200..260 {
        let windows = [5, 14]
            .map(|m| TimeSpan::from_millis(m * 60_000, m * 60_000 + 40_000).unwrap())
            .into();
        let reference = SpeechTimeline::sampled(track(&dialogue(seed, 22)).activity(), windows);
        let subtitle = track(&dialogue(seed + 900, 22));
        let alignment = Aligner::default().align(&reference, &subtitle);
        assert!(
            matches!(alignment, Alignment::Unknown { .. }),
            "seed {seed}: {alignment:?}"
        );
    }
}

#[test]
fn almost_nothing_to_compare_is_not_enough() {
    let few: Spans = (0..5).map(|i| (i * 10_000, i * 10_000 + 2_000)).collect();
    let alignment = Aligner::default().align(&timeline(&few), &track(&few));
    assert!(matches!(alignment, Alignment::Unknown { .. }));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn any_offset_within_reach_is_found(seed in 0_u64..10_000, offset in -60_000_i64..60_000) {
        prop_assume!(offset.abs() > 250);
        let truth = dialogue(seed, 22);
        let translation = other_translation(&truth, seed);
        let subtitle = track(&moved(&translation, |t| t + offset as f64));
        match Aligner::default().align(&timeline(&truth), &subtitle) {
            Alignment::Retime { map, .. } => {
                prop_assert_eq!(map.segments().len(), 1);
                prop_assert!((map.segments()[0].offset_millis + offset).abs() <= 60, "{}", map);
            }
            other => prop_assert!(false, "{:?}", other),
        }
    }

    #[test]
    fn moved_cues_are_always_valid_and_in_order(seed in 0_u64..10_000, offset in -600_000_i64..600_000) {
        use sublign_domain::sync::{Speed, TimingMap};
        let subtitle = track(&dialogue(seed, 10));
        if let Some(result) = TimingMap::linear(Speed::new(24, 25).unwrap(), offset).apply(&subtitle) {
            prop_assert!(result.cues().windows(2).all(|pair| pair[0].start() <= pair[1].start()));
            prop_assert!(result.cues().iter().all(|cue| cue.end() > cue.start()));
        }
    }
}
