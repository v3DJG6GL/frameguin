//! Volts, amps, watts and lengths of time as a reader sees them, one rule per
//! unit, and per [`Kind`] for an electrical one.

use crate::words::{joined, span, trimmed};

/// How a figure moves, which decides its precision.
#[derive(Clone, Copy)]
pub enum Kind {
    /// Settled once, on a plug or a write, so a whole value reads whole.
    Static,
    /// Moving while it is shown, read on every tick or dragged, at a fixed
    /// precision so the figure does not change width as it moves.
    Dynamic,
}

fn spell(value: f64, decimals: usize, unit: &str, kind: Kind) -> String {
    format!("{} {unit}", figure(value, decimals, kind))
}

fn figure(value: f64, decimals: usize, kind: Kind) -> String {
    let spelled = format!("{value:.decimals$}");
    match kind {
        Kind::Static => trimmed(spelled),
        Kind::Dynamic => spelled,
    }
}

const VOLT_DECIMALS: usize = 2;

#[must_use]
pub fn volts(millivolts: u32, kind: Kind) -> String {
    spell(f64::from(millivolts) / 1000.0, VOLT_DECIMALS, "V", kind)
}

/// A reading whose source resolves only a tenth of a volt, fixed to that
/// tenth.
#[must_use]
pub fn tenth_volts(millivolts: u32) -> String {
    spell(f64::from(millivolts) / 1000.0, 1, "V", Kind::Dynamic)
}

/// The millivolts between cells are what this line is read for, which two
/// decimals would round away.
#[must_use]
pub fn cell_volts(cell_millivolts: &[u32]) -> String {
    let cells = joined(
        cell_millivolts
            .iter()
            .map(|millivolts| format!("{:.3}", f64::from(*millivolts) / 1000.0)),
    );
    format!("{cells} V")
}

/// A static voltage with no unit.
#[must_use]
pub fn volt_figure(millivolts: u32) -> String {
    figure(f64::from(millivolts) / 1000.0, VOLT_DECIMALS, Kind::Static)
}

/// Both ends at a static voltage's precision.
#[must_use]
pub fn volt_span(low_millivolts: u32, high_millivolts: u32) -> String {
    span(
        volt_figure(low_millivolts),
        volts(high_millivolts, Kind::Static),
    )
}

#[must_use]
pub fn millivolts(millivolts: u32) -> String {
    format!("{millivolts} mV")
}

#[must_use]
pub fn amps(milliamps: u32, kind: Kind) -> String {
    let decimals = match kind {
        Kind::Static => 2,
        Kind::Dynamic => 1,
    };
    spell(f64::from(milliamps) / 1000.0, decimals, "A", kind)
}

/// A current read afresh, at the precision the EC reports it.
#[must_use]
pub fn milliamps(milliamps: u32) -> String {
    format!("{milliamps} mA")
}

#[must_use]
pub fn watts(millivolts: u32, milliamps: u32, kind: Kind) -> String {
    let watts = f64::from(millivolts) * f64::from(milliamps) / 1_000_000.0;
    spell(watts, 1, "W", kind)
}

#[must_use]
pub fn watt_hours(milliamp_hours: u32, millivolts: u32) -> String {
    let watt_hours = f64::from(milliamp_hours) * f64::from(millivolts) / 1_000_000.0;
    spell(watt_hours, 1, "Wh", Kind::Static)
}

pub(crate) const SECONDS_PER_MINUTE: u32 = 60;
const SECONDS_PER_HOUR: u32 = 60 * SECONDS_PER_MINUTE;
const SECONDS_PER_DAY: u32 = 24 * SECONDS_PER_HOUR;

/// To the minute under a day, and to the hour from a day on.
pub(crate) fn duration(seconds: u32) -> String {
    let days = seconds / SECONDS_PER_DAY;
    let hours = seconds % SECONDS_PER_DAY / SECONDS_PER_HOUR;
    let minutes = seconds % SECONDS_PER_HOUR / SECONDS_PER_MINUTE;
    match (days, hours, minutes) {
        (0, 0, 0) => "under a minute".to_owned(),
        (0, 0, _) => format!("{minutes} min"),
        (0, _, _) => format!("{hours} h {minutes} min"),
        _ => format!("{} {hours} h", days_label(days)),
    }
}

pub(crate) fn days_label(days: impl Into<u32>) -> String {
    match days.into() {
        1 => "1 day".to_owned(),
        days => format!("{days} days"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Kind, amps, cell_volts, milliamps, millivolts, tenth_volts, volt_span, volts, watt_hours,
        watts,
    };

    #[test]
    fn a_span_of_voltages_drops_trailing_zeros_under_one_unit() {
        assert_eq!(volt_span(18_500, 21_000), "18.5–21 V");
        assert_eq!(volt_span(4_750, 5_250), "4.75–5.25 V");
    }

    #[test]
    fn a_static_voltage_drops_its_trailing_zeros() {
        assert_eq!(volts(20_000, Kind::Static), "20 V");
        assert_eq!(volts(4_500, Kind::Static), "4.5 V");
        assert_eq!(volts(9_020, Kind::Static), "9.02 V");
    }

    #[test]
    fn a_dynamic_voltage_keeps_two_decimals() {
        assert_eq!(volts(15_400, Kind::Dynamic), "15.40 V");
        assert_eq!(volts(15_410, Kind::Dynamic), "15.41 V");
    }

    #[test]
    fn a_tenth_volt_reading_keeps_its_tenth() {
        assert_eq!(tenth_volts(20_000), "20.0 V");
        assert_eq!(tenth_volts(20_100), "20.1 V");
    }

    #[test]
    fn cells_read_to_the_millivolt() {
        assert_eq!(cell_volts(&[3_850, 3_851]), "3.850 · 3.851 V");
        assert_eq!(millivolts(12), "12 mV");
    }

    #[test]
    fn a_static_current_drops_its_trailing_zeros() {
        assert_eq!(amps(5_000, Kind::Static), "5 A");
        assert_eq!(amps(4_500, Kind::Static), "4.5 A");
        assert_eq!(amps(2_250, Kind::Static), "2.25 A");
    }

    #[test]
    fn a_dynamic_current_keeps_its_tenth() {
        assert_eq!(amps(1_000, Kind::Dynamic), "1.0 A");
        assert_eq!(amps(2_320, Kind::Dynamic), "2.3 A");
    }

    #[test]
    fn a_dynamic_current_reads_in_milliamps() {
        assert_eq!(milliamps(2_320), "2320 mA");
    }

    #[test]
    fn a_static_power_drops_its_trailing_zero() {
        assert_eq!(watts(20_000, 5_000, Kind::Static), "100 W");
        assert_eq!(watts(5_000, 1_500, Kind::Static), "7.5 W");
    }

    #[test]
    fn an_energy_drops_its_trailing_zero() {
        assert_eq!(watt_hours(4_640, 15_640), "72.6 Wh");
        assert_eq!(watt_hours(4_000, 15_000), "60 Wh");
        assert_eq!(watt_hours(0, 15_640), "0 Wh");
    }

    #[test]
    fn a_dynamic_power_keeps_its_tenth() {
        assert_eq!(watts(15_400, 2_320, Kind::Dynamic), "35.7 W");
        assert_eq!(watts(15_000, 2_400, Kind::Dynamic), "36.0 W");
    }
}
