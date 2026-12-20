//! The step toward a fan curve's duty a tick takes, with its hysteresis
//! and rate limits, apart from the thermal device so the stepping is testable
//! without an EC or a clock.
//!
//! Ported from framework-control's `service/src/tasks/fan_curve.rs`,
//! Copyright (c) 2025 Kemal Ozturk, used under the MIT License, the same
//! terms as this crate's `LICENSE`.

use frameguin_contract::FanCurve;

/// How far a reading must fall below where the duty last rose before a
/// lower duty is taken, so a sensor hovering at a point does not hunt.
const HYSTERESIS_C: i32 = 3;

/// The most a tick raises the duty by.
const UP_PER_TICK: u8 = 10;

/// The most a tick lowers the duty by: slower than the rise, so a short
/// load ending is not heard as the fans dropping at once.
const DOWN_PER_TICK: u8 = 3;

/// `current` moved toward `target` by at most `step`.
pub(crate) fn rate_limited(current: u8, target: u8, step: u8) -> u8 {
    if target > current {
        current.saturating_add(step).min(target)
    } else {
        current.saturating_sub(step).max(target)
    }
}

/// One curve's hysteresis and rate limit, over the ticks it is followed for.
#[derive(Default)]
pub(crate) struct CurveStepper {
    /// The duty last written, None until the first write lands.
    last_duty: Option<u8>,
    /// The duty the stepper is heading for, and the reading it was taken at.
    target: Option<(u8, i32)>,
}

impl CurveStepper {
    /// Forgets where it was, so the next reading is taken at once rather
    /// than stepped toward.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn note_applied(&mut self, duty: u8) {
        self.last_duty = Some(duty);
    }

    /// The duty to write at `celsius`: the curve's own as soon as it rises,
    /// and once it falls only when the reading has fallen past the
    /// hysteresis band or risen again, stepped toward from the last duty
    /// written.
    pub(crate) fn next(&mut self, celsius: i32, curve: &FanCurve) -> u8 {
        let wanted = curve.duty_at(celsius);
        let target = match self.target {
            Some((current, since))
                if wanted < current && celsius < since && celsius > since - HYSTERESIS_C =>
            {
                (current, since)
            }
            Some((current, since)) if wanted == current => (current, since),
            _ => (wanted, celsius),
        };
        self.target = Some(target);
        let (target, _) = target;
        match self.last_duty {
            Some(last) if target >= last => rate_limited(last, target, UP_PER_TICK),
            Some(last) => rate_limited(last, target, DOWN_PER_TICK),
            None => target,
        }
    }
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, FanCurve};

    use super::{CurveStepper, rate_limited};

    fn curve(pairs: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    #[test]
    fn a_step_is_capped_either_way() {
        assert_eq!(rate_limited(30, 50, 10), 40);
        assert_eq!(rate_limited(30, 35, 10), 35);
        assert_eq!(rate_limited(50, 30, 10), 40);
        assert_eq!(rate_limited(50, 45, 10), 45);
        assert_eq!(rate_limited(30, 80, 100), 80);
        assert_eq!(rate_limited(5, 0, 10), 0);
    }

    #[test]
    fn the_first_reading_is_taken_at_once_and_then_held() {
        let curve = curve(&[(40, 20), (60, 40)]);
        let mut stepper = CurveStepper::default();
        assert_eq!(stepper.next(50, &curve), 30);
        stepper.note_applied(30);
        assert_eq!(stepper.next(50, &curve), 30);
    }

    #[test]
    fn a_small_drop_is_held_and_a_larger_one_followed() {
        let curve = curve(&[(40, 20), (60, 40)]);
        let mut stepper = CurveStepper::default();
        assert_eq!(stepper.next(60, &curve), 40);
        stepper.note_applied(40);
        assert_eq!(stepper.next(58, &curve), 40);
        assert_eq!(stepper.next(57, &curve), 37);
    }

    #[test]
    fn a_rise_is_followed_at_once_whatever_the_band() {
        let curve = curve(&[(40, 20), (60, 40)]);
        let mut stepper = CurveStepper::default();
        stepper.next(50, &curve);
        stepper.note_applied(30);
        assert_eq!(stepper.next(52, &curve), 32);
    }

    #[test]
    fn a_rise_is_stepped_toward_ten_points_a_tick() {
        let curve = curve(&[(40, 20), (60, 80)]);
        let mut stepper = CurveStepper::default();
        stepper.next(40, &curve);
        stepper.note_applied(20);
        assert_eq!(stepper.next(60, &curve), 30);
        stepper.note_applied(30);
        assert_eq!(stepper.next(60, &curve), 40);
    }

    #[test]
    fn a_fall_is_stepped_toward_three_points_a_tick() {
        let curve = curve(&[(40, 20), (60, 80)]);
        let mut stepper = CurveStepper::default();
        stepper.next(60, &curve);
        stepper.note_applied(80);
        assert_eq!(stepper.next(40, &curve), 77);
        stepper.note_applied(77);
        assert_eq!(stepper.next(40, &curve), 74);
    }

    #[test]
    fn a_reset_takes_the_next_reading_at_once() {
        let curve = curve(&[(40, 20), (60, 80)]);
        let mut stepper = CurveStepper::default();
        stepper.next(60, &curve);
        stepper.note_applied(80);
        stepper.reset();
        assert_eq!(stepper.next(40, &curve), 20);
    }
}
