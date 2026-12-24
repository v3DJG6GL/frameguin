//! What speed a fan curve asks of a fan, the step a tick takes toward it, and
//! each board's speed range the share is spread over, apart from the thermal
//! device so the stepping and the mapping are testable without an EC or a
//! clock.
//!
//! The stepping is ported from framework-control's
//! `service/src/tasks/fan_curve.rs`, Copyright (c) 2025 Kemal Ozturk, used
//! under the MIT License, the same terms as this crate's `LICENSE`.

use frameguin_contract::{FanCurve, MAX_FAN_PERCENT, Platform};

/// How far a reading must fall below where the speed last rose before a
/// lower speed is taken, so a sensor hovering at a point does not hunt.
const HYSTERESIS_C: i32 = 3;

/// The most a tick raises the share by.
const UP_PER_TICK: u8 = 10;

/// The most a tick lowers the share by: slower than the rise, so a short
/// load ending is not heard as the fan dropping at once.
const DOWN_PER_TICK: u8 = 3;

/// The slowest and fastest a board's fan is driven at, in RPM, as its EC's
/// devicetree or board file sets them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Speeds {
    pub(crate) min: u32,
    pub(crate) max: u32,
}

/// None for a board whose fan logic is its own, which is not offered a curve.
/// The EC reports neither end, and `hx20` and `hx30` hold a target outside
/// them as asked, so the daemon keeps to them itself.
pub(crate) const fn speeds(platform: Platform) -> Option<Speeds> {
    let (min, max) = match platform {
        Platform::Laptop13Gen11 | Platform::Laptop13Gen12 | Platform::Laptop13Gen13 => (1800, 6800),
        Platform::Laptop13Amd7040 => (2100, 6800),
        Platform::Laptop13AmdAi300 => (2100, 6200),
        Platform::Laptop13ProUltra3 => (1800, 6100),
        Platform::Laptop12Gen13 => (2000, 5600),
        Platform::Laptop12Core3 => (2000, 5400),
        Platform::Laptop13Ultra1
        | Platform::Laptop16Amd7040
        | Platform::Laptop16AmdAi300
        | Platform::DesktopAmdAiMax300
        | Platform::DesktopAmdAiMax400
        | Platform::Unknown => return None,
    };
    Some(Speeds { min, max })
}

impl Speeds {
    /// The target for a share, as the EC's own `fan_percent_to_rpm` maps one:
    /// 0 stops the fan, 1 is the slowest it turns at and 100 its fastest.
    pub(crate) fn rpm(self, percent: u8) -> u32 {
        let percent = u32::from(percent.min(MAX_FAN_PERCENT));
        if percent == 0 {
            return 0;
        }
        ((percent - 1) * self.max + (100 - percent) * self.min) / 99
    }
}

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
    /// The share last written, None until the first write lands.
    last: Option<u8>,
    /// The share the stepper is heading for, and the reading it was taken at.
    target: Option<(u8, i32)>,
}

impl CurveStepper {
    /// Forgets where it was, so the next reading is taken at once rather
    /// than stepped toward.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn note_applied(&mut self, percent: u8) {
        self.last = Some(percent);
    }

    /// The share to write at `celsius`: the curve's own as soon as it rises,
    /// and once it falls only when the reading has fallen past the
    /// hysteresis band or risen again, stepped toward from the last share
    /// written.
    pub(crate) fn next(&mut self, celsius: i32, curve: &FanCurve) -> u8 {
        let wanted = curve.percent_at(celsius);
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
        match self.last {
            Some(last) if target >= last => rate_limited(last, target, UP_PER_TICK),
            Some(last) => rate_limited(last, target, DOWN_PER_TICK),
            None => target,
        }
    }
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, FanCurve, Platform};

    use super::{CurveStepper, Speeds, rate_limited, speeds};
    use crate::fan_start::stock_fan_logic;

    fn curve(pairs: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    const SAKURA: Speeds = Speeds {
        min: 1800,
        max: 6100,
    };

    #[test]
    fn a_share_is_spread_over_the_boards_range_as_the_ec_spreads_its_own() {
        assert_eq!(SAKURA.rpm(0), 0);
        assert_eq!(SAKURA.rpm(1), 1800);
        assert_eq!(SAKURA.rpm(26), 2885);
        assert_eq!(SAKURA.rpm(100), 6100);
        assert_eq!(SAKURA.rpm(150), 6100);
    }

    #[test]
    fn every_board_with_the_stock_fan_logic_has_a_range_and_no_other_does() {
        for platform in Platform::ALL {
            assert_eq!(
                speeds(platform).is_some(),
                stock_fan_logic(platform),
                "{platform:?}"
            );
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
