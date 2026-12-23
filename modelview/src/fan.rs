//! Where the fan starts: the presets a front end offers, and the words for a
//! shift over the factory temperatures.

use crate::rows::{Custom, names, row_for, with_custom_row};

const PRESETS: [(&str, i16); 3] = [("Quieter", 5), ("Factory", 0), ("Cooler", -5)];

/// The combo's rows: presets, followed by the Custom row that reveals a
/// slider.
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
pub const fn subtitle(shift: Option<i16>) -> &'static str {
    match shift {
        Some(_) => "When the fan starts, full speed stays as it is",
        None => "Not one of these settings",
    }
}

#[cfg(test)]
mod tests {
    use super::{FanRows, shift_label, subtitle};
    use crate::rows::Custom;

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
    fn a_start_no_shift_gives_is_told_from_one_that_was_chosen() {
        assert_eq!(subtitle(Some(3)), subtitle(Some(0)));
        assert_ne!(subtitle(None), subtitle(Some(0)));
    }
}
