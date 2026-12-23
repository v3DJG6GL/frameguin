//! The battery's presets and the figures behind them: what a reading is
//! called is [`reading`]'s.
//!
//! Row order is settled here. A control that caps something starts at the
//! setting that caps nothing and tightens down the list; the row that
//! reveals a slider trails the presets it extends.

pub mod reading;

use std::num::NonZeroU32;

use frameguin_contract::ChargeCurrentLimit;
use frameguin_model::control::battery::{
    CUSTOM_CHARGE_STEP_MA, ChargeSpeeds, NO_CHARGE_LIMIT, custom_charge_ma,
};

use crate::rows::{Custom, names, row_for, with_custom_row};
use crate::units::{Kind, amps};

const CHARGE_PRESETS: [u8; 4] = [NO_CHARGE_LIMIT, 80, 70, 60];

/// The charge speeds the combo offers, each beside the divisor it applies to
/// the battery's 1C design current; `None` is full speed, no limit at all.
const CHARGE_SPEEDS: [(&str, Option<u32>); 3] = [
    ("Full speed", None),
    ("Half", Some(2)),
    ("Quarter", Some(4)),
];

/// The charge-limit combo's rows: presets, followed by the Custom row that
/// reveals a slider in the window.
pub struct ChargeLimitRows;

impl ChargeLimitRows {
    /// Where the row that reveals the slider sits in [`Self::combo_labels`].
    #[must_use]
    pub const fn custom_row() -> usize {
        CHARGE_PRESETS.len()
    }

    /// The ceiling a preset row asks the daemon for; None for a row nothing is
    /// listed at.
    #[must_use]
    pub fn at(row: usize) -> Option<u8> {
        CHARGE_PRESETS.get(row).copied()
    }

    /// Which preset row a ceiling sits on, and `None` when it matches none —
    /// `framework_tool` can set any value, and guessing the nearest preset
    /// would misreport it.
    #[must_use]
    pub fn preset_row(percent: u8) -> Option<usize> {
        CHARGE_PRESETS.iter().position(|preset| *preset == percent)
    }

    /// Which row the window's combo shows for a ceiling, Custom included.
    #[must_use]
    pub fn row(percent: u8, selected: Option<usize>, custom: Custom) -> Option<usize> {
        row_for(
            Self::preset_row(percent),
            Some(Self::custom_row()),
            selected,
            custom,
        )
    }

    #[must_use]
    pub fn preset_labels() -> Vec<String> {
        CHARGE_PRESETS
            .iter()
            // Named as a state rather than as the absence of one, so a title
            // quoting the selected row still reads.
            .map(|percent| {
                if *percent == NO_CHARGE_LIMIT {
                    "Off".to_string()
                } else {
                    reading::percent_label(*percent)
                }
            })
            .collect()
    }

    /// The window's combo rows: the presets followed by "Custom".
    #[must_use]
    pub fn combo_labels() -> Vec<String> {
        with_custom_row(Self::preset_labels())
    }
}

/// The charge-speed combo's rows for a pack's [`ChargeSpeeds`]: presets,
/// followed by the Custom row that reveals a slider in the window. The tray
/// offers only the presets: a slider has no menu form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChargeSpeedRows {
    speeds: ChargeSpeeds,
}

impl ChargeSpeedRows {
    #[must_use]
    pub const fn new(speeds: ChargeSpeeds) -> Self {
        Self { speeds }
    }

    /// Where the row that reveals the slider sits in [`Self::combo_labels`].
    #[must_use]
    pub const fn custom_row() -> usize {
        CHARGE_SPEEDS.len()
    }

    /// The preset names without their rates, which are the same for every pack.
    #[must_use]
    pub fn preset_names() -> Vec<String> {
        names(&CHARGE_SPEEDS)
    }

    /// The limit a row asks for; None for a row nothing is listed at, and for a
    /// fraction that comes to zero.
    #[must_use]
    pub fn at(self, row: usize) -> Option<ChargeCurrentLimit> {
        match CHARGE_SPEEDS.get(row)? {
            (_, None) => Some(ChargeCurrentLimit::NoLimit),
            (_, Some(divisor)) => NonZeroU32::new(self.speeds.design_capacity() / divisor)
                .map(ChargeCurrentLimit::Limit),
        }
    }

    /// Which preset row a limit sits on, and `None` when it matches no preset —
    /// `framework_tool` can set any value, and guessing the nearest would
    /// misreport it.
    #[must_use]
    pub fn preset_row(self, limit: ChargeCurrentLimit) -> Option<usize> {
        (0..CHARGE_SPEEDS.len()).find(|&row| self.at(row) == Some(limit))
    }

    /// Which row a limit shows on, Custom included.
    #[must_use]
    pub fn row(
        self,
        limit: ChargeCurrentLimit,
        selected: Option<usize>,
        custom: Custom,
    ) -> Option<usize> {
        row_for(
            self.preset_row(limit),
            Some(Self::custom_row()),
            selected,
            custom,
        )
    }

    /// Labels carrying the rate each fraction works out to — "Half" alone
    /// doesn't say half of what — followed by "Custom".
    #[must_use]
    pub fn combo_labels(self) -> Vec<String> {
        let presets = CHARGE_SPEEDS
            .iter()
            .map(|(name, divisor)| match divisor {
                Some(divisor) => {
                    format!(
                        "{name} ({})",
                        charge_speed_label(self.speeds.design_capacity() / divisor)
                    )
                }
                None => (*name).to_string(),
            })
            .collect();
        with_custom_row(presets)
    }

    /// 1C is as fast as the pack ever asks, so a limit above it never binds.
    /// Floored to the step the custom slider rounds to, so the far end of its
    /// track sends what it shows.
    #[must_use]
    pub fn fastest_custom(self) -> NonZeroU32 {
        custom_charge_ma(
            self.speeds.design_capacity() / CUSTOM_CHARGE_STEP_MA * CUSTOM_CHARGE_STEP_MA,
        )
    }
}

/// Dynamic: the custom slider moves a cap while it is shown.
#[must_use]
pub fn charge_speed_label(milliamps: u32) -> String {
    amps(milliamps, Kind::Dynamic)
}

#[cfg(test)]
mod tests {
    use frameguin_contract::ChargeCurrentLimit;
    use frameguin_model::control::battery::{ChargeSpeeds, MIN_CUSTOM_CHARGE_MA};

    use super::{CHARGE_SPEEDS, ChargeLimitRows, ChargeSpeedRows, NO_CHARGE_LIMIT};
    use crate::rows::Custom;
    use frameguin_model::fixtures::{SPEEDS, cap};

    #[test]
    fn the_off_row_is_the_one_that_sends_no_limit() {
        let row = ChargeLimitRows::preset_row(NO_CHARGE_LIMIT).expect("the off row is a preset");
        assert_eq!(ChargeLimitRows::at(row), Some(NO_CHARGE_LIMIT));
        assert_eq!(ChargeLimitRows::preset_labels()[row], "Off");
    }

    #[test]
    fn full_speed_lifts_the_limit_rather_than_naming_the_pack_rate() {
        assert_eq!(
            ChargeSpeedRows::new(SPEEDS).at(0),
            Some(ChargeCurrentLimit::NoLimit)
        );
    }

    #[test]
    fn presets_are_fractions_of_the_pack_rate() {
        let rows = ChargeSpeedRows::new(SPEEDS);
        assert_eq!(rows.at(1), Some(cap(2320)));
        assert_eq!(rows.at(2), Some(cap(1160)));
    }

    #[test]
    fn a_fraction_that_comes_to_zero_sends_nothing() {
        let tiny = ChargeSpeedRows::new(ChargeSpeeds::new(3));
        assert_eq!(tiny.at(2), None);
    }

    #[test]
    fn the_fastest_custom_speed_is_one_c_floored_to_the_step() {
        assert_eq!(ChargeSpeedRows::new(SPEEDS).fastest_custom().get(), 4600);
        let tiny = ChargeSpeedRows::new(ChargeSpeeds::new(50));
        assert_eq!(tiny.fastest_custom(), MIN_CUSTOM_CHARGE_MA);
    }

    #[test]
    fn a_preset_round_trips_to_its_own_row() {
        let rows = ChargeSpeedRows::new(SPEEDS);
        for row in 0..CHARGE_SPEEDS.len() {
            let limit = rows.at(row).expect("every preset has a row");
            assert_eq!(rows.preset_row(limit), Some(row));
        }
        assert_eq!(rows.at(CHARGE_SPEEDS.len()), None);
    }

    #[test]
    fn a_dialled_in_value_matches_no_preset() {
        assert_eq!(ChargeSpeedRows::new(SPEEDS).preset_row(cap(1500)), None);
    }

    #[test]
    fn each_combo_holds_its_own_custom_row() {
        let preset = ChargeLimitRows::at(1).expect("the second row is a preset");
        let on_custom = Some(ChargeLimitRows::custom_row());
        assert_eq!(
            ChargeLimitRows::row(preset, on_custom, Custom::Keep),
            on_custom
        );
        assert_eq!(
            ChargeLimitRows::row(preset, on_custom, Custom::Rederive),
            Some(1)
        );

        let rows = ChargeSpeedRows::new(SPEEDS);
        let half = rows.at(1).expect("half is a preset");
        let on_custom = Some(ChargeSpeedRows::custom_row());
        assert_eq!(rows.row(half, on_custom, Custom::Keep), on_custom);
        assert_eq!(rows.row(half, on_custom, Custom::Rederive), Some(1));
    }

    #[test]
    fn labels_name_the_rate_and_end_with_the_custom_row() {
        let labels = ChargeSpeedRows::new(SPEEDS).combo_labels();
        assert_eq!(labels.len(), CHARGE_SPEEDS.len() + 1);
        assert_eq!(labels[0], "Full speed");
        assert_eq!(labels[1], "Half (2.3 A)");
        assert_eq!(labels[ChargeSpeedRows::custom_row()], "Custom");
    }
}
