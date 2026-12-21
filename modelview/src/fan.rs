//! Who drives the fans: the rows a front end offers, the curves behind the
//! preset ones, the settings of the user's a menu offers again, the words
//! for a curve and its points, and where the labels along a curve's axes
//! sit.
//!
//! The presets are curves on the temperature the daemon follows a curve by:
//! the hottest of the sensors the EC's own fan logic weighs, which on most
//! boards is the processor die in practice.

use frameguin_contract::{CurvePoint, FanControl, FanCurve};
use frameguin_model::curve;

use crate::battery::reading::percent_label;
use crate::rows::{Custom, row_for};
use crate::thermal::celsius_label;
use crate::words::joined;

/// A preset row: its name and its points as (°C, %).
struct Preset {
    name: &'static str,
    points: &'static [(u8, u8)],
}

const PRESETS: [Preset; 3] = [
    Preset {
        name: "Quiet",
        points: &[(54, 0), (55, 20), (75, 24), (88, 34), (96, 60), (100, 100)],
    },
    Preset {
        name: "Balanced",
        points: &[(49, 0), (50, 22), (70, 30), (85, 44), (95, 70), (100, 100)],
    },
    Preset {
        name: "Performance",
        points: &[(40, 25), (60, 40), (75, 60), (85, 80), (92, 100)],
    },
];

const AUTO: (&str, &str) = ("Automatic", "The firmware's own curve");
const FIXED: (&str, &str) = ("Fixed speed", "One speed at every temperature");
const CUSTOM: &str = "Custom curve";
const CUSTOM_DESCRIPTION: &str = "Your own points";

/// The row a combo shows when the firmware drives the fans.
pub const AUTO_ROW: usize = 0;
/// The row that reveals a speed slider.
pub const FIXED_ROW: usize = PRESETS.len() + 1;
/// The row that reveals the curve editor.
pub const CUSTOM_ROW: usize = PRESETS.len() + 2;

/// What picking a row does: sends a setting of its own, or asks for the speed
/// or the curve that goes with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FanPick {
    Send(FanControl),
    Fixed,
    Custom,
}

/// The fan combo's rows: Automatic, the preset curves, then the rows that
/// reveal a speed and a curve of the user's.
pub struct FanRows;

impl FanRows {
    #[must_use]
    pub fn labels() -> Vec<String> {
        std::iter::once(AUTO.0)
            .chain(PRESETS.iter().map(|preset| preset.name))
            .chain([FIXED.0, CUSTOM])
            .map(str::to_owned)
            .collect()
    }

    /// Which preset row, Automatic included, a setting sits on; None for a
    /// fixed speed or a curve no preset draws, which [`setting_label`] names
    /// instead.
    #[must_use]
    pub fn preset_row(control: &FanControl) -> Option<usize> {
        Self::row(control, None, Custom::Rederive).filter(|&row| row < FIXED_ROW)
    }

    /// The line under a row's name: for a preset curve, where it starts and
    /// where it reaches full speed. The user's own curve is summed up beside
    /// its drawing instead, its summary moving with every edit. None for a
    /// row nothing is listed at.
    #[must_use]
    pub fn description(row: usize) -> Option<String> {
        match row {
            AUTO_ROW => Some(AUTO.1.to_owned()),
            FIXED_ROW => Some(FIXED.1.to_owned()),
            CUSTOM_ROW => Some(CUSTOM_DESCRIPTION.to_owned()),
            _ => Self::preset_curve(row).map(|curve| curve_summary(&curve)),
        }
    }

    /// What a row does; None for a row nothing is listed at.
    #[must_use]
    pub fn at(row: usize) -> Option<FanPick> {
        match row {
            AUTO_ROW => Some(FanPick::Send(FanControl::Auto)),
            FIXED_ROW => Some(FanPick::Fixed),
            CUSTOM_ROW => Some(FanPick::Custom),
            _ => Self::preset_curve(row).map(|curve| FanPick::Send(FanControl::Curve(curve))),
        }
    }

    /// The curve a preset row sends; None for any other row.
    #[must_use]
    pub fn preset_curve(row: usize) -> Option<FanCurve> {
        let preset = PRESETS.get(row.checked_sub(1)?)?;
        Some(FanCurve {
            points: preset
                .points
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        })
    }

    fn curve_row(curve: &FanCurve) -> Option<usize> {
        (1..=PRESETS.len()).find(|&row| Self::preset_curve(row).as_ref() == Some(curve))
    }

    /// Which row a combo shows for the setting read, given where it sits now.
    /// A curve equal to a preset's sits on that preset unless `custom` keeps
    /// it on the Custom row it was just saved from.
    #[must_use]
    pub fn row(control: &FanControl, selected: Option<usize>, custom: Custom) -> Option<usize> {
        match control {
            FanControl::Auto => Some(AUTO_ROW),
            FanControl::Fixed(_) => Some(FIXED_ROW),
            FanControl::Curve(curve) => {
                row_for(Self::curve_row(curve), Some(CUSTOM_ROW), selected, custom)
            }
        }
    }
}

/// A setting no preset row names, in its own words: a fixed speed as one,
/// lest its percentage read as the speed the fans are turning at, a curve of the user's as the row it sits on. None for one a
/// preset row names.
#[must_use]
pub fn setting_label(control: &FanControl) -> Option<String> {
    if FanRows::preset_row(control).is_some() {
        return None;
    }
    match control {
        FanControl::Fixed(percent) => Some(format!("Fixed {}", percent_label(*percent))),
        FanControl::Curve(_) => Some(CUSTOM.to_owned()),
        FanControl::Auto => None,
    }
}

/// The settings of the user's a menu with no slider and no editor offers
/// again: the last fixed speed and the last curve no preset draws, each
/// found in force.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    pub fixed: Option<u8>,
    pub curve: Option<FanCurve>,
}

impl Recent {
    /// Keeps `control` where a menu would offer it again, and answers
    /// whether that changed anything. A fixed stop is never kept: a menu
    /// asks nothing before a write, and the stop is the one setting the
    /// window asks about.
    pub fn remember(&mut self, control: &FanControl) -> bool {
        match control {
            FanControl::Fixed(percent) if *percent > 0 && self.fixed != Some(*percent) => {
                self.fixed = Some(*percent);
                true
            }
            FanControl::Curve(curve)
                if FanRows::preset_row(control).is_none() && self.curve.as_ref() != Some(curve) =>
            {
                self.curve = Some(curve.clone());
                true
            }
            FanControl::Auto | FanControl::Fixed(_) | FanControl::Curve(_) => false,
        }
    }
}

/// Where a speed starts before any was read: one sure to turn the fans.
const FIRST_SPEED: u8 = 50;

/// Where a speed slider sits: at the fixed speed in force, and under any other
/// mode at the last one that turned the fans, so picking [`FIXED_ROW`] after a
/// fixed stop neither stops them again nor asks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SliderSpeed {
    percent: u8,
    turning: u8,
}

impl Default for SliderSpeed {
    fn default() -> Self {
        Self {
            percent: FIRST_SPEED,
            turning: FIRST_SPEED,
        }
    }
}

impl SliderSpeed {
    #[must_use]
    pub const fn percent(self) -> u8 {
        self.percent
    }

    /// Where the slider goes once `control` is read.
    #[must_use]
    pub const fn after(self, control: &FanControl) -> Self {
        let percent = match control {
            FanControl::Fixed(percent) => *percent,
            FanControl::Auto | FanControl::Curve(_) => self.turning,
        };
        Self {
            percent,
            turning: if percent > 0 { percent } else { self.turning },
        }
    }
}

/// A menu's rows, each sending the setting it names: Automatic, the preset
/// curves, then whatever [`Recent`] holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FanMenu(Vec<(String, FanControl)>);

impl FanMenu {
    #[must_use]
    pub fn new(recent: &Recent) -> Self {
        let presets = FanRows::labels()
            .into_iter()
            .take(FIXED_ROW)
            .enumerate()
            .filter_map(|(row, label)| match FanRows::at(row) {
                Some(FanPick::Send(control)) => Some((label, control)),
                _ => None,
            });
        let own = [
            recent.fixed.map(FanControl::Fixed),
            recent.curve.clone().map(FanControl::Curve),
        ]
        .into_iter()
        .flatten()
        .filter_map(|control| Some((setting_label(&control)?, control)));
        Self(presets.chain(own).collect())
    }

    #[must_use]
    pub fn labels(&self) -> Vec<String> {
        self.0.iter().map(|(label, _)| label.clone()).collect()
    }

    /// Which row `control` sits on; None for a setting no row sends, which
    /// [`setting_label`] names instead.
    #[must_use]
    pub fn row(&self, control: &FanControl) -> Option<usize> {
        self.0.iter().position(|(_, sent)| sent == control)
    }

    /// The setting a row sends; None for a row nothing is listed at.
    #[must_use]
    pub fn at(&self, row: usize) -> Option<FanControl> {
        self.0.get(row).map(|(_, control)| control.clone())
    }
}

/// What becomes of `control` after a sleep or a restart with the restore
/// switch off, and where to keep it; None for the firmware's own curve,
/// which every such event leaves the fans on anyway. A curve is paused for a
/// sleep and taken up after it, where a fixed speed is handed back.
#[must_use]
pub fn unkept_label(control: &FanControl) -> Option<&'static str> {
    match control {
        FanControl::Auto => None,
        FanControl::Fixed(_) => Some(
            "Back to automatic after a sleep or a restart. Restore settings in Preferences \
             keeps it.",
        ),
        FanControl::Curve(_) => {
            Some("Back to automatic after a restart. Restore settings in Preferences keeps it.")
        }
    }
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

/// A point as its duty at its temperature.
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
        value: percent_label(curve.duty_at(celsius)),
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
    use frameguin_contract::{CurvePoint, FanControl, FanCurve};

    use super::{
        CELSIUS_STRIDES, CUSTOM_ROW, FIXED_ROW, FanMenu, FanPick, FanRows, PERCENT_STRIDES,
        PRESETS, Recent, SliderSpeed, curve_description, curve_landmarks, curve_summary,
        now_readout, point_readout, setting_label, stride, ticks, unkept_label,
    };
    use crate::rows::Custom;

    #[test]
    fn every_preset_is_a_curve_the_daemon_takes() {
        for row in 1..=PRESETS.len() {
            let curve = FanRows::preset_curve(row).expect("every preset has a curve");
            assert_eq!(FanControl::Curve(curve).check(), Ok(()));
        }
    }

    #[test]
    fn every_row_is_named_and_described() {
        assert_eq!(FanRows::labels().len(), CUSTOM_ROW + 1);
        assert!((0..=CUSTOM_ROW).all(|row| FanRows::description(row).is_some()));
        assert_eq!(FanRows::description(CUSTOM_ROW + 1), None);
        assert_eq!(FanRows::at(CUSTOM_ROW + 1), None);
    }

    #[test]
    fn a_row_sending_a_setting_is_the_row_that_setting_shows_on() {
        for row in 0..FIXED_ROW {
            let Some(FanPick::Send(control)) = FanRows::at(row) else {
                panic!("row {row} sends a setting");
            };
            assert_eq!(FanRows::row(&control, None, Custom::Rederive), Some(row));
        }
        assert_eq!(FanRows::at(FIXED_ROW), Some(FanPick::Fixed));
        assert_eq!(FanRows::at(CUSTOM_ROW), Some(FanPick::Custom));
    }

    #[test]
    fn a_preset_curve_saved_as_custom_stays_custom_until_rederived() {
        let balanced = FanRows::preset_curve(2).unwrap();
        let control = FanControl::Curve(balanced);
        assert_eq!(
            FanRows::row(&control, Some(CUSTOM_ROW), Custom::Keep),
            Some(CUSTOM_ROW)
        );
        assert_eq!(
            FanRows::row(&control, Some(CUSTOM_ROW), Custom::Rederive),
            Some(2)
        );
    }

    #[test]
    fn a_curve_no_preset_draws_is_custom() {
        let control = FanControl::Curve(FanCurve {
            points: vec![
                CurvePoint {
                    celsius: 40,
                    percent: 20,
                },
                CurvePoint {
                    celsius: 80,
                    percent: 90,
                },
            ],
        });
        assert_eq!(
            FanRows::row(&control, Some(0), Custom::Rederive),
            Some(CUSTOM_ROW)
        );
    }

    #[test]
    fn a_fixed_speed_or_the_firmware_never_lands_on_custom() {
        for selected in [None, Some(0), Some(CUSTOM_ROW)] {
            for custom in [Custom::Keep, Custom::Rederive] {
                assert_eq!(FanRows::row(&FanControl::Auto, selected, custom), Some(0));
                assert_eq!(
                    FanRows::row(&FanControl::Fixed(40), selected, custom),
                    Some(FIXED_ROW)
                );
            }
        }
    }

    #[test]
    fn a_curve_is_described_point_by_point() {
        let curve = FanCurve {
            points: vec![
                CurvePoint {
                    celsius: 40,
                    percent: 20,
                },
                CurvePoint {
                    celsius: 80,
                    percent: 90,
                },
            ],
        };
        assert_eq!(curve_description(&curve), "20% at 40 °C, 90% at 80 °C");
    }

    fn points(pairs: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    #[test]
    fn each_preset_says_where_it_starts_and_where_it_is_at_full_speed() {
        let described: Vec<_> = (1..=PRESETS.len())
            .map(|row| FanRows::description(row).unwrap())
            .collect();
        assert_eq!(
            described,
            [
                "Off below 55 °C, full speed from 100 °C",
                "Off below 50 °C, full speed from 100 °C",
                "Always on, full speed from 92 °C",
            ]
        );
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
    fn the_custom_row_says_the_points_are_the_users() {
        let curve = points(&[(20, 0), (45, 0), (46, 30), (80, 100)]);
        assert_eq!(FanRows::description(CUSTOM_ROW).unwrap(), "Your own points");
        assert_eq!(
            curve_summary(&curve),
            "Off below 46 °C, full speed from 80 °C"
        );
    }

    #[test]
    fn a_speed_slider_leaves_a_fixed_stop_behind_once_another_mode_drives_the_fans() {
        let stopped = SliderSpeed::default()
            .after(&FanControl::Fixed(35))
            .after(&FanControl::Fixed(0));
        assert_eq!(stopped.percent(), 0);
        assert_eq!(stopped.after(&FanControl::Auto).percent(), 35);
        let curve = FanControl::Curve(FanRows::preset_curve(1).unwrap());
        assert_eq!(stopped.after(&curve).percent(), 35);
    }

    #[test]
    fn a_speed_slider_starts_at_a_speed_that_turns_the_fans() {
        let first = SliderSpeed::default();
        assert_eq!(first.percent(), 50);
        let stopped = first.after(&FanControl::Fixed(0));
        assert_eq!(stopped.after(&FanControl::Auto).percent(), 50);
    }

    #[test]
    fn a_menu_offers_automatic_and_the_presets_and_names_anything_else() {
        let menu = FanMenu::new(&Recent::default());
        assert_eq!(
            menu.labels(),
            ["Automatic", "Quiet", "Balanced", "Performance"]
        );
        let balanced = FanControl::Curve(FanRows::preset_curve(2).unwrap());
        assert_eq!(menu.row(&balanced), Some(2));
        assert_eq!(menu.at(2), Some(balanced.clone()));
        assert_eq!(setting_label(&balanced), None);
        assert_eq!(menu.row(&FanControl::Auto), Some(0));
        assert_eq!(menu.row(&FanControl::Fixed(50)), None);
        assert_eq!(setting_label(&FanControl::Fixed(50)).unwrap(), "Fixed 50%");
        let own = FanControl::Curve(points(&[(40, 0), (41, 30), (80, 100)]));
        assert_eq!(menu.row(&own), None);
        assert_eq!(setting_label(&own).unwrap(), "Custom curve");
    }

    #[test]
    fn a_menu_offers_the_last_fixed_speed_and_curve_again_after_the_presets() {
        let own = points(&[(40, 0), (41, 30), (80, 100)]);
        let mut recent = Recent::default();
        assert!(recent.remember(&FanControl::Fixed(40)));
        assert!(recent.remember(&FanControl::Curve(own.clone())));
        let menu = FanMenu::new(&recent);
        assert_eq!(
            menu.labels(),
            [
                "Automatic",
                "Quiet",
                "Balanced",
                "Performance",
                "Fixed 40%",
                "Custom curve"
            ]
        );
        assert_eq!(menu.row(&FanControl::Fixed(40)), Some(4));
        assert_eq!(menu.at(4), Some(FanControl::Fixed(40)));
        assert_eq!(menu.row(&FanControl::Curve(own.clone())), Some(5));
        assert_eq!(menu.at(5), Some(FanControl::Curve(own)));
        assert_eq!(menu.row(&FanControl::Fixed(60)), None);
        assert_eq!(menu.at(6), None);
    }

    #[test]
    fn only_the_last_of_each_is_kept() {
        let mut recent = Recent::default();
        recent.remember(&FanControl::Fixed(40));
        recent.remember(&FanControl::Curve(points(&[(40, 0), (80, 100)])));
        assert!(recent.remember(&FanControl::Fixed(70)));
        assert!(!recent.remember(&FanControl::Fixed(70)));
        let later = points(&[(30, 20), (90, 100)]);
        assert!(recent.remember(&FanControl::Curve(later.clone())));
        assert_eq!(
            recent,
            Recent {
                fixed: Some(70),
                curve: Some(later),
            }
        );
    }

    #[test]
    fn a_stop_the_firmware_and_a_preset_are_never_kept() {
        let mut recent = Recent::default();
        assert!(recent.remember(&FanControl::Fixed(40)));
        assert!(!recent.remember(&FanControl::Fixed(0)));
        assert!(!recent.remember(&FanControl::Auto));
        let balanced = FanRows::preset_curve(2).unwrap();
        assert!(!recent.remember(&FanControl::Curve(balanced)));
        assert_eq!(
            recent,
            Recent {
                fixed: Some(40),
                curve: None,
            }
        );
        assert_eq!(FanMenu::new(&recent).row(&FanControl::Fixed(0)), None);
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
            assert!(ticks(20, 110, stride).any(|value| value == 100));
        }
        assert_eq!(
            ticks(20, 110, 20).collect::<Vec<_>>(),
            [20, 40, 60, 80, 100]
        );
        assert_eq!(ticks(5, 110, 50).collect::<Vec<_>>(), [50, 100]);
        assert_eq!(ticks(0, 100, 25).collect::<Vec<_>>(), [0, 25, 50, 75, 100]);
    }

    #[test]
    fn a_fixed_speed_is_lost_to_a_sleep_and_a_curve_only_to_a_restart() {
        assert_eq!(unkept_label(&FanControl::Auto), None);
        assert!(
            unkept_label(&FanControl::Fixed(40))
                .unwrap()
                .contains("a sleep or a restart")
        );
        let curve = FanControl::Curve(FanRows::preset_curve(2).unwrap());
        let words = unkept_label(&curve).unwrap();
        assert!(words.contains("after a restart") && !words.contains("sleep"));
    }
}
