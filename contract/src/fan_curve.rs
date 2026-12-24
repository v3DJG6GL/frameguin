//! The fan curve the daemon follows in place of the EC's own fan logic: its
//! points, the rules every end checks it by, and the sensor it follows.

use serde::{Deserialize, Serialize};
use zvariant::Type;

use crate::error::DeviceError;
use crate::vocabulary::{Temperature, ThermalState, Thresholds};

/// The fewest points a [`FanCurve`] takes.
pub const MIN_CURVE_POINTS: usize = 2;

/// The most points a [`FanCurve`] takes.
pub const MAX_CURVE_POINTS: usize = 8;

/// The hottest a [`CurvePoint`] may sit at, in °C, and so where every curve
/// has reached full speed: the processor die reads no higher on the boards
/// the curve is offered on, and a curve reaching full speed past it would
/// leave the fan short of it at the hottest the die gets.
pub const MAX_CURVE_CELSIUS: u8 = 100;

/// Full speed, as a share of the fan's range.
pub const MAX_FAN_PERCENT: u8 = 100;

/// One point of a [`FanCurve`]: the share of the fan's speed range asked for
/// at this temperature, 0 being stopped and 1 its slowest turning speed.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct CurvePoint {
    pub celsius: u8,
    pub percent: u8,
}

/// The fan's speed by temperature, interpolated between its points and held
/// at the first below it and at the last above it.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct FanCurve {
    pub points: Vec<CurvePoint>,
}

impl FanCurve {
    /// The share at `celsius`: interpolated between the two points around
    /// it, rounded to the nearest percent, and the first or last point's own
    /// below or above the curve. 0 for a curve with no points, which
    /// [`FanCurve::check`] refuses. One function rather than one per end, so
    /// what the app draws is what the daemon asks of the fan.
    ///
    /// Adapted from framework-control's `calculate_duty_from_curve`,
    /// Copyright (c) 2025 Kemal Ozturk, used under the MIT License.
    #[must_use]
    pub fn percent_at(&self, celsius: i32) -> u8 {
        let Some(first) = self.points.first() else {
            return 0;
        };
        if celsius <= i32::from(first.celsius) {
            return first.percent;
        }
        for pair in self.points.windows(2) {
            let (low, high) = (pair[0], pair[1]);
            let (x1, x2) = (i32::from(low.celsius), i32::from(high.celsius));
            if celsius <= x2 {
                let (y1, y2) = (i32::from(low.percent), i32::from(high.percent));
                let span = x2 - x1;
                let rise = (celsius - x1) * (y2 - y1);
                let percent = y1 + (2 * rise + span) / (2 * span);
                return u8::try_from(percent).unwrap_or(high.percent);
            }
        }
        self.points.last().map_or(0, |last| last.percent)
    }

    /// Whether the daemon takes this curve: [`MIN_CURVE_POINTS`] to
    /// [`MAX_CURVE_POINTS`] points rising in temperature up to
    /// [`MAX_CURVE_CELSIUS`], never falling in speed, and ending at
    /// [`MAX_FAN_PERCENT`] — however a curve is drawn, the fan is at full
    /// speed by the hottest the die reads.
    ///
    /// # Errors
    ///
    /// [`DeviceError::InvalidArgs`], naming the first rule broken.
    pub fn check(&self) -> Result<(), DeviceError> {
        let invalid = |message: String| Err(DeviceError::InvalidArgs(message));
        let points = &self.points;
        if !(MIN_CURVE_POINTS..=MAX_CURVE_POINTS).contains(&points.len()) {
            return invalid(format!(
                "a fan curve has {MIN_CURVE_POINTS} to {MAX_CURVE_POINTS} points"
            ));
        }
        if points.iter().any(|point| point.percent > MAX_FAN_PERCENT) {
            return invalid(format!("a fan curve's speed is at most {MAX_FAN_PERCENT}%"));
        }
        if points.iter().any(|point| point.celsius > MAX_CURVE_CELSIUS) {
            return invalid(format!(
                "a fan curve reaches full speed by {MAX_CURVE_CELSIUS} °C, the hottest the \
                 processor reads"
            ));
        }
        if points
            .windows(2)
            .any(|pair| pair[1].celsius <= pair[0].celsius)
        {
            return invalid("a fan curve's temperatures rise from point to point".into());
        }
        if points
            .windows(2)
            .any(|pair| pair[1].percent < pair[0].percent)
        {
            return invalid("a fan curve's speed never falls as it gets hotter".into());
        }
        if points.last().map(|point| point.percent) != Some(MAX_FAN_PERCENT) {
            return invalid(format!(
                "a fan curve ends at full speed by {MAX_CURVE_CELSIUS} °C"
            ));
        }
        Ok(())
    }
}

/// Who runs the fan, and the curve last set, which is kept while the EC
/// runs it so turning the curve back on takes it up again. None where no
/// curve was ever set.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct CurveSetting {
    pub following: bool,
    pub curve: Option<FanCurve>,
}

/// Kelvin at 0 °C, to the EC's whole-kelvin resolution.
const KELVIN_AT_ZERO_CELSIUS: i32 = 273;

/// A [`Temperature::Kelvin`] reading in whole °C, which is what a
/// [`CurvePoint`] is placed by.
#[must_use]
pub fn kelvin_to_celsius(kelvin: u16) -> i32 {
    i32::from(kelvin) - KELVIN_AT_ZERO_CELSIUS
}

/// The temperature a fan curve is followed by, in kelvin: the hottest
/// reading among the sensors the EC's own fan logic listens to — those whose
/// thresholds hold both a fan-off and a fan-max — and where none does, the
/// hottest reading of all. None where no sensor that counts is reading.
///
/// One function rather than a rule each end restates, so what the app marks
/// on a curve is what the daemon steers by.
#[must_use]
pub fn curve_input(state: &ThermalState, thresholds: &[Thresholds]) -> Option<u16> {
    curve_sensor(state, thresholds).map(|(_, kelvin)| kelvin)
}

/// The sensor [`curve_input`] reads, by its index, with its reading in
/// kelvin.
#[must_use]
pub fn curve_sensor(state: &ThermalState, thresholds: &[Thresholds]) -> Option<(u8, u16)> {
    let listened_to =
        |thresholds: &&Thresholds| thresholds.fan_off.is_some() && thresholds.fan_max.is_some();
    let any_listened_to = thresholds.iter().any(|t| listened_to(&t));
    let drives_fan = |index: u8| {
        thresholds
            .iter()
            .filter(listened_to)
            .any(|thresholds| thresholds.index == index)
    };
    state
        .sensors
        .iter()
        .filter(|reading| !any_listened_to || drives_fan(reading.index))
        .filter_map(|reading| match reading.temperature {
            Temperature::Kelvin(kelvin) => Some((reading.index, kelvin)),
            _ => None,
        })
        .max_by_key(|&(_, kelvin)| kelvin)
}

#[cfg(test)]
mod tests {
    use super::{CurvePoint, FanCurve, curve_input, curve_sensor, kelvin_to_celsius};
    use crate::{DeviceError, SensorReading, Temperature, ThermalState, Thresholds};

    fn curve(points: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: points
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    fn refused(curve: &FanCurve) -> bool {
        matches!(curve.check(), Err(DeviceError::InvalidArgs(_)))
    }

    #[test]
    fn a_curve_rising_in_both_is_taken() {
        assert_eq!(curve(&[(40, 0), (60, 100)]).check(), Ok(()));
        assert_eq!(curve(&[(40, 30), (60, 30), (100, 100)]).check(), Ok(()));
        assert_eq!(
            curve(&[
                (10, 0),
                (20, 10),
                (30, 20),
                (40, 30),
                (50, 40),
                (60, 50),
                (70, 60),
                (80, 100)
            ])
            .check(),
            Ok(())
        );
    }

    #[test]
    fn a_curve_ending_short_of_full_speed_is_refused() {
        assert!(refused(&curve(&[(40, 0), (60, 40)])));
        assert!(refused(&curve(&[(40, 0), (60, 99)])));
    }

    #[test]
    fn a_curve_reaching_full_speed_past_100_degrees_is_refused() {
        assert!(refused(&curve(&[(109, 0), (110, 100)])));
        assert!(refused(&curve(&[(40, 0), (101, 100)])));
        assert_eq!(curve(&[(99, 0), (100, 100)]).check(), Ok(()));
    }

    #[test]
    fn a_curve_of_too_few_or_too_many_points_is_refused() {
        assert!(refused(&curve(&[])));
        assert!(refused(&curve(&[(50, 100)])));
        assert!(refused(&curve(&[
            (10, 0),
            (20, 10),
            (30, 20),
            (40, 30),
            (50, 40),
            (60, 50),
            (70, 60),
            (80, 70),
            (90, 100)
        ])));
    }

    #[test]
    fn a_curve_out_of_range_or_out_of_order_is_refused() {
        assert!(refused(&curve(&[(40, 0), (60, 101)])));
        assert!(refused(&curve(&[(60, 0), (40, 100)])));
        assert!(refused(&curve(&[(40, 0), (40, 100)])));
        assert!(refused(&curve(&[(40, 50), (60, 40), (80, 100)])));
    }

    #[test]
    fn a_share_is_interpolated_between_the_points_around_it() {
        let curve = curve(&[(40, 20), (60, 40), (75, 80)]);
        assert_eq!(curve.percent_at(40), 20);
        assert_eq!(curve.percent_at(50), 30);
        assert_eq!(curve.percent_at(60), 40);
        assert_eq!(curve.percent_at(70), 67);
        assert_eq!(curve.percent_at(75), 80);
    }

    #[test]
    fn past_either_end_the_curve_holds_that_ends_share() {
        let points = curve(&[(40, 20), (60, 40), (75, 80)]);
        assert_eq!(points.percent_at(-10), 20);
        assert_eq!(points.percent_at(0), 20);
        assert_eq!(points.percent_at(87), 80);
        assert_eq!(points.percent_at(200), 80);
        assert_eq!(curve(&[]).percent_at(50), 0);
    }

    #[test]
    fn a_flat_stretch_holds_its_share() {
        let curve = curve(&[(40, 30), (60, 30), (80, 100)]);
        assert_eq!(curve.percent_at(50), 30);
        assert_eq!(curve.percent_at(70), 65);
    }

    #[test]
    fn a_reading_is_whole_degrees_past_freezing() {
        assert_eq!(kelvin_to_celsius(340), 67);
        assert_eq!(kelvin_to_celsius(273), 0);
        assert_eq!(kelvin_to_celsius(200), -73);
    }

    fn reading(index: u8, temperature: Temperature) -> SensorReading {
        SensorReading { index, temperature }
    }

    fn thresholds(index: u8, fan_off: Option<u16>, fan_max: Option<u16>) -> Thresholds {
        Thresholds {
            index,
            warn: None,
            high: None,
            halt: None,
            fan_off,
            fan_max,
        }
    }

    fn state() -> ThermalState {
        ThermalState {
            sensors: vec![
                reading(0, Temperature::Kelvin(330)),
                reading(1, Temperature::Kelvin(350)),
                reading(2, Temperature::Kelvin(320)),
                reading(3, Temperature::Unpowered),
            ],
            fans: Vec::new(),
        }
    }

    #[test]
    fn a_curve_follows_the_hottest_sensor_the_ec_listens_to() {
        let held = [
            thresholds(0, Some(313), Some(348)),
            thresholds(1, None, Some(360)),
            thresholds(2, Some(313), Some(348)),
        ];
        assert_eq!(curve_input(&state(), &held), Some(330));
    }

    #[test]
    fn a_curve_follows_the_hottest_of_all_where_the_ec_listens_to_none() {
        assert_eq!(curve_input(&state(), &[]), Some(350));
        assert_eq!(
            curve_input(&state(), &[thresholds(0, None, None)]),
            Some(350)
        );
    }

    #[test]
    fn no_reading_among_the_sensors_listened_to_is_no_input() {
        let held = [thresholds(3, Some(313), Some(348))];
        assert_eq!(curve_input(&state(), &held), None);
    }

    #[test]
    fn the_die_is_followed_where_its_ramp_sits_above_what_it_reads() {
        let held = [
            thresholds(0, Some(313), Some(348)),
            thresholds(1, Some(313), Some(351)),
            thresholds(2, Some(313), Some(323)),
            thresholds(3, Some(313), Some(323)),
            thresholds(4, Some(376), Some(378)),
        ];
        let sakura = ThermalState {
            sensors: vec![
                reading(0, Temperature::Kelvin(334)),
                reading(1, Temperature::Kelvin(346)),
                reading(2, Temperature::Kelvin(312)),
                reading(3, Temperature::Kelvin(326)),
                reading(4, Temperature::Kelvin(371)),
            ],
            fans: Vec::new(),
        };
        assert_eq!(curve_sensor(&sakura, &held), Some((4, 371)));
        assert_eq!(curve_input(&sakura, &held).map(kelvin_to_celsius), Some(98));
    }
}
