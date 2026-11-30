//! The live sound level of a volume row (FR-054): how a level read from Windows becomes
//! the length drawn in the slider track, and how it moves between two readings.
//!
//! Windows gives the loudest sample of its last audio period (0.0 to 1.0). The track
//! shows it on a decibel scale, which follows what the ear hears: the quietest level
//! shown is [`slider::LEVEL_RANGE_DB`] below full scale. The drawn level rises at once
//! with the sound and falls smoothly; a mark stays a moment at the highest level, then
//! falls too.

use std::time::Instant;

use crate::motion::{LEVEL_FALL_PER_S, PEAK_FALL_PER_S, PEAK_HOLD_MS};
use crate::tokens::slider;

/// Longest time between two readings that the falls take into account: after a pause
/// (the flyout was busy), the level does not drop in one jump.
const LONGEST_STEP_S: f32 = 0.1;

/// The share of the track (0 to 1) for a level read from Windows.
pub(crate) fn fraction(peak: f32) -> f32 {
    if !peak.is_finite() || peak <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * peak.min(1.0).log10();
    ((db + slider::LEVEL_RANGE_DB) / slider::LEVEL_RANGE_DB).clamp(0.0, 1.0)
}

/// What one row's level shows, and since when.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Meter {
    /// Share of the track drawn now.
    pub(crate) shown: f32,
    /// Share of the track where the mark of the highest level is.
    pub(crate) peak: f32,
    /// When the mark reached its place (it holds there for [`PEAK_HOLD_MS`]).
    held_since: Instant,
    /// When the meter was last moved.
    at: Instant,
}

impl Meter {
    /// A silent meter.
    pub(crate) fn new(now: Instant) -> Meter {
        Meter { shown: 0.0, peak: 0.0, held_since: now, at: now }
    }

    /// Moves the meter towards `target` (a share of the track) at `now`.
    pub(crate) fn step(&mut self, target: f32, now: Instant) {
        let dt = now.saturating_duration_since(self.at).as_secs_f32().min(LONGEST_STEP_S);
        self.at = now;
        let target = target.clamp(0.0, 1.0);
        self.shown = if target >= self.shown {
            target
        } else {
            (self.shown - LEVEL_FALL_PER_S * dt).max(target)
        };
        if self.shown >= self.peak {
            self.peak = self.shown;
            self.held_since = now;
        } else if now.saturating_duration_since(self.held_since).as_millis()
            >= u128::from(PEAK_HOLD_MS)
        {
            self.peak = (self.peak - PEAK_FALL_PER_S * dt).max(self.shown);
        }
    }

    /// Nothing to draw: the level and its mark are at zero.
    pub(crate) fn silent(&self) -> bool {
        self.shown <= 0.0 && self.peak <= 0.0
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn levels_are_shown_on_a_decibel_scale() {
        assert_eq!(fraction(1.0), 1.0);
        assert_eq!(fraction(0.0), 0.0);
        assert_eq!(fraction(-1.0), 0.0);
        assert_eq!(fraction(f32::NAN), 0.0);
        assert_eq!(fraction(2.0), 1.0, "never past the end of the track");
        // Half of the range below full scale fills half of the track.
        let half = 10f32.powf(-slider::LEVEL_RANGE_DB / 2.0 / 20.0);
        assert!((fraction(half) - 0.5).abs() < 1e-4);
        // Quieter than the range: nothing.
        assert_eq!(fraction(10f32.powf(-(slider::LEVEL_RANGE_DB + 1.0) / 20.0)), 0.0);
    }

    #[test]
    fn a_level_rises_at_once_and_falls_smoothly() {
        let start = Instant::now();
        let mut meter = Meter::new(start);
        assert!(meter.silent());
        meter.step(0.8, start + Duration::from_millis(16));
        assert_eq!(meter.shown, 0.8, "rises at once");
        assert_eq!(meter.peak, 0.8);
        // 100 ms later, silence: it has fallen by the fall speed only.
        meter.step(0.0, start + Duration::from_millis(116));
        assert!((meter.shown - (0.8 - LEVEL_FALL_PER_S * 0.1)).abs() < 1e-4);
        assert_eq!(meter.peak, 0.8, "the mark holds");
        // A long pause counts as a short step: no jump to silence.
        meter.step(0.0, start + Duration::from_secs(5));
        assert!(meter.shown > 0.0);
    }

    #[test]
    fn the_peak_mark_holds_then_falls_to_silence() {
        let start = Instant::now();
        let mut meter = Meter::new(start);
        meter.step(0.6, start);
        let mut now = start;
        // Silence, read every 16 ms.
        let mut held_until = None;
        for _ in 0..400 {
            now += Duration::from_millis(16);
            meter.step(0.0, now);
            if held_until.is_none() && meter.peak < 0.6 {
                held_until = Some(now.duration_since(start));
            }
        }
        let held = held_until.expect("the mark falls in the end");
        assert!(held >= Duration::from_millis(u64::from(PEAK_HOLD_MS)), "{held:?}");
        assert!(held < Duration::from_millis(u64::from(PEAK_HOLD_MS) + 50), "{held:?}");
        assert!(meter.silent(), "everything back to zero: nothing left to draw");
        // A louder sound moves the mark up at once.
        meter.step(0.3, now);
        assert_eq!((meter.shown, meter.peak), (0.3, 0.3));
    }
}
