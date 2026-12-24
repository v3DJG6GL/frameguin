//! The fan's two settings and the words for them: where the EC's own fan
//! logic starts the fan, and the curve Frameguin runs it along in its place
//! — the presets a front end offers for each, the constant speed's curve,
//! the menu the tray builds from whichever is in force, the words for a
//! curve and its points, and where a curve's axes start and their labels
//! sit.
//!
//! A curve's speed is a share of the range the fan runs in, 1 % its slowest
//! turning and 0 % stopped. The shapes are curves on the temperature the
//! daemon follows a curve by: the hottest of the sensors the EC's own fan
//! logic weighs, which on most boards is the processor die in practice.

use frameguin_contract::{CurvePoint, CurveSetting, FanCurve, MAX_CURVE_CELSIUS, MAX_FAN_PERCENT};
use frameguin_model::curve;

use crate::battery::reading::percent_label;
use crate::rows::{Custom, names, row_for, with_custom_row};
use crate::thermal::celsius_label;
use crate::words::joined;

const PRESETS: [(&str, i16); 3] = [("Quieter", 5), ("Factory", 0), ("Cooler", -5)];

/// The Start combo's rows: presets, followed by the Custom row that reveals
/// a slider.
pub struct FanRows;
impl FanRows {
    #[must_use]
    pub const fn custom_row() -> usize {
        PRESETS.len()
    }

    /// None for the Custom row, whose shift is the slider's.
    #[must_use]
    pub fn at(row: usize) -> Option<i16> {
        PRESETS.get(row).map(|(_, degrees)| *degrees)
    }

    #[must_use]
    pub fn row(shift: Option<i16>, selected: Option<usize>, custom: Custom) -> Option<usize> {
        let preset = PRESETS
            .iter()
            .position(|(_, degrees)| Some(*degrees) == shift);
        row_for(preset, Some(Self::custom_row()), selected, custom)
    }

    #[must_use]
    pub fn labels() -> Vec<String> {
        with_custom_row(names(&PRESETS))
    }
}

#[must_use]
pub fn shift_label(degrees: i16) -> String {
    let moved = degrees.unsigned_abs();
    match degrees.signum() {
        0 => "Factory".to_owned(),
        1 => format!("{moved} °C later"),
        _ => format!("{moved} °C earlier"),
    }
}

#[must_use]
pub fn subtitle(shift: Option<i16>) -> String {
    match shift {
        Some(0) => "Fan starts at the factory temperature".to_owned(),
        Some(degrees) => format!("Fan starts {}", shift_label(degrees)),
        None => "Not one of these settings".to_owned(),
    }
}

/// A shape: its name and its points as (°C, %).
struct Shape {
    name: &'static str,
    points: &'static [(u8, u8)],
}

const SHAPES: [Shape; 3] = [
    Shape {
        name: "Quiet",
        points: &[(54, 0), (55, 1), (75, 15), (88, 35), (96, 70), (100, 100)],
    },
    Shape {
        name: "Balanced",
        points: &[(49, 0), (50, 1), (70, 20), (85, 45), (95, 75), (100, 100)],
    },
    Shape {
        name: "Performance",
        points: &[(40, 10), (60, 30), (75, 55), (85, 80), (92, 100)],
    },
];

/// The shape a curve starts from before the user picked one.
const FIRST_SHAPE: usize = 1;

const OWN_CURVE: &str = "Your own curve";

const CONSTANT: &str = "Constant";

/// Where a curve's temperature axis starts unless its first point is
/// cooler, and so where a constant speed's curve starts.
pub const AXIS_FROM_CELSIUS: u8 = 20;

/// The hottest a constant speed is held to while it is below
/// [`CONSTANT_RAMP_PERCENT`]; from there to [`MAX_CURVE_CELSIUS`] it takes
/// Balanced's last stretch to full speed, so it still answers the processor
/// nearing the hottest it reads.
pub const CONSTANT_UNTIL_CELSIUS: u8 = 94;
pub const CONSTANT_RAMP_CELSIUS: u8 = 95;
pub const CONSTANT_RAMP_PERCENT: u8 = 75;

/// The slowest constant speed, the fan's slowest turning: at 0 % it would
/// stand still up to the ramp.
pub const MIN_CONSTANT_PERCENT: u8 = 1;

/// The speed the Constant row offers before the user picked one.
pub const FIRST_CONSTANT_PERCENT: u8 = 40;

/// A constant speed's curve: `percent` from [`AXIS_FROM_CELSIUS`] until
/// [`CONSTANT_UNTIL_CELSIUS`], at least [`CONSTANT_RAMP_PERCENT`] at
/// [`CONSTANT_RAMP_CELSIUS`], and full speed at [`MAX_CURVE_CELSIUS`]. A
/// point level with both its neighbours is left out, so one curve has one
/// spelling. `percent` is held to the constant speeds.
#[must_use]
pub fn constant_curve(percent: u8) -> FanCurve {
    let percent = percent.clamp(MIN_CONSTANT_PERCENT, MAX_FAN_PERCENT);
    let drawn = [
        (AXIS_FROM_CELSIUS, percent),
        (CONSTANT_UNTIL_CELSIUS, percent),
        (CONSTANT_RAMP_CELSIUS, percent.max(CONSTANT_RAMP_PERCENT)),
        (MAX_CURVE_CELSIUS, MAX_FAN_PERCENT),
    ];
    let level = |at: usize| drawn[at - 1].1 == drawn[at].1 && drawn[at].1 == drawn[at + 1].1;
    let points = (0..drawn.len())
        .filter(|&at| at == 0 || at + 1 == drawn.len() || !level(at))
        .map(|at| CurvePoint {
            celsius: drawn[at].0,
            percent: drawn[at].1,
        })
        .collect();
    FanCurve { points }
}

/// The speed `curve` holds where it is exactly a constant speed's curve;
/// None for any other.
#[must_use]
pub fn constant_speed(curve: &FanCurve) -> Option<u8> {
    let percent = curve.points.first()?.percent;
    (percent >= MIN_CONSTANT_PERCENT && constant_curve(percent) == *curve).then_some(percent)
}

/// The Constant row's line under its name, the speed being the slider's
/// beside it.
#[must_use]
pub fn constant_description(percent: u8) -> String {
    if percent >= MAX_FAN_PERCENT {
        return "Full speed at every temperature".to_owned();
    }
    let until = if percent < CONSTANT_RAMP_PERCENT {
        CONSTANT_UNTIL_CELSIUS
    } else {
        CONSTANT_RAMP_CELSIUS
    };
    format!(
        "Steady up to {}, full speed from {}",
        celsius_label(i32::from(until)),
        celsius_label(i32::from(MAX_CURVE_CELSIUS))
    )
}

/// What a Shape row puts in the editor: a preset's curve, a constant speed's
/// at the slider's speed, or the user's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShapePick {
    Preset(FanCurve),
    Constant,
    Own,
}

/// The Shape combo's rows: the presets, the Constant row, then a Custom row,
/// offered only once the user has a curve of their own.
pub struct ShapeRows;

impl ShapeRows {
    #[must_use]
    pub const fn constant_row() -> usize {
        SHAPES.len()
    }

    #[must_use]
    pub const fn custom_row() -> usize {
        SHAPES.len() + 1
    }

    #[must_use]
    pub fn labels(own: bool) -> Vec<String> {
        let shapes = SHAPES
            .iter()
            .map(|shape| shape.name)
            .chain([CONSTANT])
            .map(str::to_owned)
            .collect();
        if own { with_custom_row(shapes) } else { shapes }
    }

    /// The curve a preset row draws; None for any other row.
    #[must_use]
    pub fn curve(row: usize) -> Option<FanCurve> {
        let shape = SHAPES.get(row)?;
        Some(FanCurve {
            points: shape
                .points
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        })
    }

    #[must_use]
    pub fn first() -> FanCurve {
        Self::curve(FIRST_SHAPE).unwrap_or_else(|| FanCurve { points: Vec::new() })
    }

    #[must_use]
    pub fn at(row: usize) -> Option<ShapePick> {
        if row == Self::constant_row() {
            return Some(ShapePick::Constant);
        }
        if row == Self::custom_row() {
            return Some(ShapePick::Own);
        }
        Self::curve(row).map(ShapePick::Preset)
    }

    /// Which preset draws `curve`; None for a curve of the user's.
    #[must_use]
    pub fn preset_row(curve: &FanCurve) -> Option<usize> {
        (0..SHAPES.len()).find(|&row| Self::curve(row).as_ref() == Some(curve))
    }

    /// The row a curve shows on: its preset's, the Constant row for exactly
    /// a constant speed's curve, else the Custom row.
    #[must_use]
    pub fn row(curve: &FanCurve) -> usize {
        Self::preset_row(curve).unwrap_or_else(|| {
            if constant_speed(curve).is_some() {
                Self::constant_row()
            } else {
                Self::custom_row()
            }
        })
    }

    /// The line under a row's name: for a preset, where it starts and where
    /// it reaches full speed, and for the Constant row, where it holds
    /// `constant` until. The user's own curve is summed up beside its
    /// drawing instead, the summary moving with every edit.
    #[must_use]
    pub fn description(row: usize, constant: u8) -> Option<String> {
        if row == Self::constant_row() {
            return Some(constant_description(constant));
        }
        if row == Self::custom_row() {
            return Some(OWN_CURVE.to_owned());
        }
        Self::curve(row).map(|curve| curve_summary(&curve))
    }
}

/// What the switch writes once it has moved to `on` and the user answered
/// the question before a curve: the curve to follow, last used or the first
/// shape, or None to hand the fan back. Declined, it writes nothing; turned
/// off, the answer is not weighed, nothing having been asked.
#[must_use]
pub fn switch_write(
    on: bool,
    confirmed: bool,
    last: Option<&FanCurve>,
) -> Option<Option<FanCurve>> {
    if !on {
        return Some(None);
    }
    confirmed.then(|| Some(last.cloned().unwrap_or_else(ShapeRows::first)))
}

/// A curve the user made, which a menu offers again under Custom; None for
/// a preset's or a constant speed's.
#[must_use]
pub fn own_curve(setting: &CurveSetting) -> Option<&FanCurve> {
    setting
        .curve
        .as_ref()
        .filter(|curve| ShapeRows::row(curve) == ShapeRows::custom_row())
}

/// The constant speed `setting` holds, which a menu offers again under
/// Constant.
#[must_use]
pub fn constant_setting(setting: &CurveSetting) -> Option<u8> {
    setting.curve.as_ref().and_then(constant_speed)
}

/// What a row of the tray's fan menu sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FanPick {
    Start(i16),
    Curve(FanCurve),
}

/// The tray's fan menu, following the switch: the start presets while the
/// EC runs the fan, and while a curve does, the shapes, the constant speed
/// last used, and the user's own curve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FanMenu {
    title: &'static str,
    rows: Vec<(String, FanPick)>,
}

impl FanMenu {
    /// `constant` is the constant speed last used, None for one never used,
    /// which the menu offers at the first.
    #[must_use]
    pub fn new(following: bool, own: Option<&FanCurve>, constant: Option<u8>) -> Self {
        if !following {
            let rows = PRESETS
                .iter()
                .map(|&(name, degrees)| (name.to_owned(), FanPick::Start(degrees)))
                .collect();
            return Self {
                title: "Fan start",
                rows,
            };
        }
        let constant = constant.unwrap_or(FIRST_CONSTANT_PERCENT);
        let rows = ShapeRows::labels(own.is_some())
            .into_iter()
            .enumerate()
            .filter_map(|(row, label)| match ShapeRows::at(row)? {
                ShapePick::Preset(curve) => Some((label, FanPick::Curve(curve))),
                ShapePick::Constant => Some((
                    constant_label(constant),
                    FanPick::Curve(constant_curve(constant)),
                )),
                ShapePick::Own => Some((label, FanPick::Curve(own?.clone()))),
            })
            .collect();
        Self {
            title: "Fan curve",
            rows,
        }
    }

    #[must_use]
    pub const fn title(&self) -> &'static str {
        self.title
    }

    #[must_use]
    pub fn labels(&self) -> Vec<String> {
        self.rows.iter().map(|(label, _)| label.clone()).collect()
    }

    /// Which row sends `pick`; None for a setting no row sends.
    #[must_use]
    pub fn row(&self, pick: &FanPick) -> Option<usize> {
        self.rows.iter().position(|(_, sent)| sent == pick)
    }

    #[must_use]
    pub fn at(&self, row: usize) -> Option<FanPick> {
        self.rows.get(row).map(|(_, pick)| pick.clone())
    }
}

/// A curve no row of the menu sends, in its own words.
pub const UNLISTED_CURVE: &str = "Custom";

/// A constant speed named with its speed, for where no slider beside it
/// shows that.
#[must_use]
pub fn constant_label(percent: u8) -> String {
    format!("{CONSTANT} {}", percent_label(percent))
}

/// One fact about a curve: a few words and, where the fact has one, the
/// temperature it happens at, kept apart so a front end can set the two
/// differently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Landmark {
    pub label: &'static str,
    pub value: Option<String>,
}

/// Where a curve starts turning the fans and where it reaches full speed,
/// as the daemon follows it between its points.
#[must_use]
pub fn curve_landmarks(curve: &FanCurve) -> Vec<Landmark> {
    let (start, full) = curve::landmarks(curve);
    let at = |celsius: u8| Some(celsius_label(i32::from(celsius)));
    let start = start.map_or(
        Landmark {
            label: "Always on",
            value: None,
        },
        |celsius| Landmark {
            label: "Off below",
            value: at(celsius),
        },
    );
    let full = full.map(|celsius| Landmark {
        label: "Full speed from",
        value: at(celsius),
    });
    std::iter::once(start).chain(full).collect()
}

/// [`curve_landmarks`] as one line, for where only plain text fits.
#[must_use]
pub fn curve_summary(curve: &FanCurve) -> String {
    let parts: Vec<String> = curve_landmarks(curve)
        .into_iter()
        .enumerate()
        .map(|(place, landmark)| {
            let label = if place == 0 {
                landmark.label.to_owned()
            } else {
                landmark.label.to_lowercase()
            };
            match landmark.value {
                Some(value) => format!("{label} {value}"),
                None => label,
            }
        })
        .collect();
    parts.join(", ")
}

/// A point as its speed at its temperature.
#[must_use]
pub fn point_label(point: CurvePoint) -> String {
    format!(
        "{} at {}",
        percent_label(point.percent),
        celsius_label(i32::from(point.celsius))
    )
}

/// The whole curve in words, point by point, for whoever cannot see it drawn.
#[must_use]
pub fn curve_description(curve: &FanCurve) -> String {
    let points: Vec<String> = curve
        .points
        .iter()
        .map(|&point| point_label(point))
        .collect();
    points.join(", ")
}

/// What the line above a curve's drawing says: what it names, and where
/// that sits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readout {
    pub title: String,
    pub value: String,
}

/// A point by its place along the curve, counted from 1.
#[must_use]
pub fn point_readout(index: usize, point: CurvePoint) -> Readout {
    Readout {
        title: format!("Point {}", index + 1),
        value: spot(i32::from(point.celsius), point.percent),
    }
}

/// The speed `curve` asks for at the temperature it is followed by,
/// `celsius`.
#[must_use]
pub fn now_readout(celsius: i32, curve: &FanCurve) -> Readout {
    Readout {
        title: format!("At {}", celsius_label(celsius)),
        value: percent_label(curve.percent_at(celsius)),
    }
}

fn spot(celsius: i32, percent: u8) -> String {
    joined([celsius_label(celsius), percent_label(percent)])
}

/// How far apart the temperature axis's labels may sit, closest first; the
/// grid under them keeps the closest whichever is taken.
pub const CELSIUS_STRIDES: [u8; 3] = [10, 20, 50];
pub const PERCENT_STRIDES: [u8; 3] = [20, 25, 50];

/// The closest of `strides` that leaves `room` for each label, `per_unit`
/// apart for every unit of the axis; the widest where none does.
#[must_use]
pub fn stride(strides: &[u8], per_unit: f64, room: f64) -> u8 {
    strides
        .iter()
        .copied()
        .find(|&stride| per_unit * f64::from(stride) >= room)
        .or_else(|| strides.last().copied())
        .unwrap_or(1)
}

/// The labelled values from `from` to `to`: the whole multiples of `stride`,
/// so 100 is among them whichever stride is taken.
pub fn ticks(from: u8, to: u8, stride: u8) -> impl Iterator<Item = u8> {
    (from..=to).filter(move |value| value % stride.max(1) == 0)
}

/// A figure on an axis, its unit at the axis's end.
#[must_use]
pub fn tick_label(value: u8) -> String {
    value.to_string()
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, CurveSetting, FanCurve};

    use frameguin_model::curve;

    use super::{
        CELSIUS_STRIDES, FanMenu, FanPick, FanRows, PERCENT_STRIDES, ShapePick, ShapeRows,
        constant_curve, constant_description, constant_setting, constant_speed, curve_description,
        curve_landmarks, curve_summary, now_readout, own_curve, point_readout, shift_label, stride,
        subtitle, switch_write, ticks,
    };
    use crate::rows::Custom;

    fn points(pairs: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    fn own() -> FanCurve {
        points(&[(40, 0), (41, 30), (80, 100)])
    }

    #[test]
    fn every_shape_is_a_curve_the_daemon_takes() {
        for row in 0..ShapeRows::constant_row() {
            assert_eq!(ShapeRows::curve(row).unwrap().check(), Ok(()));
        }
    }

    #[test]
    fn a_shape_reads_back_on_its_own_row_and_any_other_curve_on_custom() {
        for row in 0..ShapeRows::constant_row() {
            let curve = ShapeRows::curve(row).unwrap();
            assert_eq!(ShapeRows::at(row), Some(ShapePick::Preset(curve.clone())));
            assert_eq!(ShapeRows::row(&curve), row);
        }
        assert_eq!(ShapeRows::row(&own()), ShapeRows::custom_row());
        assert_eq!(
            ShapeRows::at(ShapeRows::constant_row()),
            Some(ShapePick::Constant)
        );
        assert_eq!(ShapeRows::at(ShapeRows::custom_row()), Some(ShapePick::Own));
        assert_eq!(ShapeRows::first(), ShapeRows::curve(1).unwrap());
    }

    #[test]
    fn the_custom_shape_is_listed_only_once_the_user_has_a_curve() {
        assert_eq!(
            ShapeRows::labels(false),
            ["Quiet", "Balanced", "Performance", "Constant"]
        );
        assert_eq!(
            ShapeRows::labels(true),
            ["Quiet", "Balanced", "Performance", "Constant", "Custom"]
        );
    }

    #[test]
    fn each_shape_says_where_it_starts_and_where_it_is_at_full_speed() {
        let described: Vec<_> = (0..=ShapeRows::custom_row())
            .map(|row| ShapeRows::description(row, 40).unwrap())
            .collect();
        assert_eq!(
            described,
            [
                "Off below 55 °C, full speed from 100 °C",
                "Off below 50 °C, full speed from 100 °C",
                "Always on, full speed from 92 °C",
                "Steady up to 94 °C, full speed from 100 °C",
                "Your own curve",
            ]
        );
    }

    #[test]
    fn a_constant_speed_holds_until_the_processor_nears_its_limit_then_reaches_full() {
        let cases: [(u8, &[(u8, u8)]); 6] = [
            (1, &[(20, 1), (94, 1), (95, 75), (100, 100)]),
            (40, &[(20, 40), (94, 40), (95, 75), (100, 100)]),
            (74, &[(20, 74), (94, 74), (95, 75), (100, 100)]),
            (75, &[(20, 75), (95, 75), (100, 100)]),
            (90, &[(20, 90), (95, 90), (100, 100)]),
            (100, &[(20, 100), (100, 100)]),
        ];
        for (speed, expected) in cases {
            assert_eq!(constant_curve(speed), points(expected));
        }
        assert_eq!(constant_curve(0), constant_curve(1));
    }

    #[test]
    fn every_constant_speed_is_a_curve_the_daemon_takes_and_reads_back_as_constant() {
        for speed in 1..=100 {
            let curve = constant_curve(speed);
            assert_eq!(curve.check(), Ok(()));
            assert_eq!(constant_speed(&curve), Some(speed));
            assert_eq!(ShapeRows::row(&curve), ShapeRows::constant_row());
        }
    }

    #[test]
    fn a_constant_curve_edited_in_any_way_is_custom() {
        let constant = constant_curve(40);
        let mut dragged = constant.clone();
        dragged.points[1] = curve::drag(&constant, 1, 80, 40);
        let mut added = constant.clone();
        curve::insert(&mut added, 50).unwrap();
        let mut removed = constant.clone();
        assert!(curve::remove(&mut removed, 1));
        let stopped = points(&[(20, 0), (94, 0), (95, 75), (100, 100)]);
        let respelled = points(&[(20, 80), (94, 80), (95, 80), (100, 100)]);
        for edited in [dragged, added, removed, stopped, respelled] {
            assert_eq!(constant_speed(&edited), None);
            assert_eq!(ShapeRows::row(&edited), ShapeRows::custom_row());
        }
        assert_eq!(constant_speed(&ShapeRows::first()), None);
    }

    #[test]
    fn a_constant_speed_says_where_it_stops_holding() {
        assert_eq!(
            constant_description(74),
            "Steady up to 94 °C, full speed from 100 °C"
        );
        assert_eq!(
            constant_description(75),
            "Steady up to 95 °C, full speed from 100 °C"
        );
        assert_eq!(constant_description(100), "Full speed at every temperature");
    }

    #[test]
    fn turning_the_switch_on_follows_the_last_curve_or_the_first_shape_once_confirmed() {
        assert_eq!(
            switch_write(true, true, None),
            Some(Some(ShapeRows::first()))
        );
        assert_eq!(switch_write(true, true, Some(&own())), Some(Some(own())));
        assert_eq!(switch_write(true, false, Some(&own())), None);
    }

    #[test]
    fn turning_the_switch_off_hands_the_fan_back_whatever_was_answered() {
        for confirmed in [true, false] {
            assert_eq!(switch_write(false, confirmed, Some(&own())), Some(None));
        }
    }

    #[test]
    fn only_a_curve_no_shape_draws_is_the_users_own() {
        let setting = |curve| CurveSetting {
            following: false,
            curve,
        };
        assert_eq!(own_curve(&setting(Some(own()))), Some(&own()));
        assert_eq!(own_curve(&setting(Some(ShapeRows::first()))), None);
        assert_eq!(own_curve(&setting(Some(constant_curve(55)))), None);
        assert_eq!(own_curve(&setting(None)), None);
    }

    #[test]
    fn only_a_constant_speeds_curve_holds_a_constant_speed() {
        let setting = |curve| CurveSetting {
            following: true,
            curve,
        };
        assert_eq!(
            constant_setting(&setting(Some(constant_curve(55)))),
            Some(55)
        );
        assert_eq!(constant_setting(&setting(Some(own()))), None);
        assert_eq!(constant_setting(&setting(None)), None);
    }

    #[test]
    fn the_menu_offers_the_starts_while_the_firmware_runs_the_fan() {
        let menu = FanMenu::new(false, Some(&own()), Some(55));
        assert_eq!(menu.title(), "Fan start");
        assert_eq!(menu.labels(), ["Quieter", "Factory", "Cooler"]);
        assert_eq!(menu.at(2), Some(FanPick::Start(-5)));
        assert_eq!(menu.row(&FanPick::Start(0)), Some(1));
        assert_eq!(menu.row(&FanPick::Start(3)), None);
    }

    #[test]
    fn the_menu_offers_the_shapes_and_the_users_own_while_a_curve_runs_the_fan() {
        let menu = FanMenu::new(true, None, None);
        assert_eq!(menu.title(), "Fan curve");
        assert_eq!(
            menu.labels(),
            ["Quiet", "Balanced", "Performance", "Constant 40%"]
        );
        assert_eq!(menu.at(3), Some(FanPick::Curve(constant_curve(40))));
        assert_eq!(menu.row(&FanPick::Curve(own())), None);
        let menu = FanMenu::new(true, Some(&own()), Some(55));
        assert_eq!(
            menu.labels(),
            ["Quiet", "Balanced", "Performance", "Constant 55%", "Custom"]
        );
        assert_eq!(menu.row(&FanPick::Curve(constant_curve(55))), Some(3));
        assert_eq!(menu.row(&FanPick::Curve(constant_curve(40))), None);
        assert_eq!(menu.row(&FanPick::Curve(own())), Some(4));
        assert_eq!(menu.at(4), Some(FanPick::Curve(own())));
        let balanced = FanPick::Curve(ShapeRows::first());
        assert_eq!(menu.row(&balanced), Some(1));
        assert_eq!(menu.at(5), None);
    }

    #[test]
    fn a_curve_is_described_point_by_point() {
        let curve = points(&[(40, 20), (80, 90)]);
        assert_eq!(curve_description(&curve), "20% at 40 °C, 90% at 80 °C");
    }

    #[test]
    fn a_summary_follows_the_curve_between_its_points() {
        let curve = points(&[(20, 0), (80, 20), (100, 100)]);
        assert_eq!(
            curve_summary(&curve),
            "Off below 22 °C, full speed from 100 °C"
        );
    }

    #[test]
    fn a_curve_turning_from_its_first_point_is_always_on() {
        let curve = points(&[(30, 20), (70, 100), (90, 100)]);
        assert_eq!(curve_summary(&curve), "Always on, full speed from 70 °C");
    }

    #[test]
    fn a_point_reads_by_its_place_and_where_it_sits() {
        let readout = point_readout(
            2,
            CurvePoint {
                celsius: 70,
                percent: 30,
            },
        );
        assert_eq!(readout.title, "Point 3");
        assert_eq!(readout.value, "70 °C · 30%");
    }

    #[test]
    fn now_reads_the_speed_the_curve_asks_at_the_temperature() {
        let curve = points(&[(40, 0), (80, 80), (100, 100)]);
        let readout = now_readout(60, &curve);
        assert_eq!(readout.title, "At 60 °C");
        assert_eq!(readout.value, "40%");
        assert_eq!(now_readout(120, &curve).value, "100%");
    }

    #[test]
    fn a_landmark_keeps_its_temperature_apart_from_its_words() {
        let landmarks = curve_landmarks(&points(&[(20, 0), (80, 20), (100, 100)]));
        assert_eq!(landmarks.len(), 2);
        assert_eq!(landmarks[0].label, "Off below");
        assert_eq!(landmarks[0].value.as_deref(), Some("22 °C"));
        assert_eq!(landmarks[1].label, "Full speed from");
        assert_eq!(landmarks[1].value.as_deref(), Some("100 °C"));
        let on = curve_landmarks(&points(&[(30, 20), (70, 90), (90, 90)]));
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].label, "Always on");
        assert_eq!(on[0].value, None);
    }

    #[test]
    fn the_closest_stride_with_room_is_taken_and_the_widest_without() {
        assert_eq!(stride(&CELSIUS_STRIDES, 3.0, 26.0), 10);
        assert_eq!(stride(&CELSIUS_STRIDES, 2.5, 26.0), 20);
        assert_eq!(stride(&CELSIUS_STRIDES, 1.0, 26.0), 50);
        assert_eq!(stride(&CELSIUS_STRIDES, 0.1, 26.0), 50);
        assert_eq!(stride(&PERCENT_STRIDES, 1.0, 22.0), 25);
    }

    #[test]
    fn a_hundred_is_labelled_whichever_stride_is_taken() {
        for stride in CELSIUS_STRIDES {
            assert!(ticks(20, 100, stride).any(|value| value == 100));
        }
        assert_eq!(
            ticks(20, 100, 20).collect::<Vec<_>>(),
            [20, 40, 60, 80, 100]
        );
        assert_eq!(ticks(5, 100, 50).collect::<Vec<_>>(), [50, 100]);
        assert_eq!(ticks(0, 100, 25).collect::<Vec<_>>(), [0, 25, 50, 75, 100]);
    }

    #[test]
    fn each_preset_reads_back_on_its_own_row() {
        assert_eq!(
            FanRows::labels(),
            ["Quieter", "Factory", "Cooler", "Custom"]
        );
        let shifts = [5, 0, -5];
        for (row, shift) in shifts.into_iter().enumerate() {
            assert_eq!(FanRows::at(row), Some(shift));
            assert_eq!(FanRows::row(Some(shift), None, Custom::Rederive), Some(row));
        }
        assert_eq!(FanRows::at(FanRows::custom_row()), None);
        assert_eq!(FanRows::labels()[FanRows::custom_row()], "Custom");
    }

    #[test]
    fn a_shift_no_preset_has_is_custom() {
        for shift in [Some(3), Some(-10), None] {
            assert_eq!(
                FanRows::row(shift, Some(1), Custom::Rederive),
                Some(FanRows::custom_row())
            );
        }
    }

    #[test]
    fn a_shift_is_worded_by_which_way_the_start_moved() {
        assert_eq!(shift_label(5), "5 °C later");
        assert_eq!(shift_label(-10), "10 °C earlier");
        assert_eq!(shift_label(0), "Factory");
    }

    #[test]
    fn a_start_is_described_by_where_the_fan_starts() {
        assert_eq!(subtitle(Some(0)), "Fan starts at the factory temperature");
        assert_eq!(subtitle(Some(5)), "Fan starts 5 °C later");
        assert_eq!(subtitle(Some(-10)), "Fan starts 10 °C earlier");
        assert_eq!(subtitle(None), "Not one of these settings");
    }
}
