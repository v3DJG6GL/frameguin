//! Where the EC's fan curve starts, moved in degrees over the factory
//! temperatures: which sensors move, where to, and which shift the EC holds.
//!
//! Full speed stays at its factory temperature, so no shift costs cooling
//! where the machine is hottest.

use frameguin_contract::{
    BATTERY_SENSOR_PREFIX, MAX_FAN_SHIFT, MIN_FAN_SHIFT, Platform, Thresholds,
};

/// Firmware starts a ramp at 100 °C to keep its sensor from driving the fan.
const OUT_OF_REACH: u16 = 373;
/// A ramp narrower than this would take the fan from off to full speed at
/// once.
const NARROWEST: u16 = 3;

/// The two ends of one sensor's fan range, in kelvin.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Ramp {
    pub(crate) index: u8,
    pub(crate) start: u16,
    pub(crate) full: u16,
}

impl Ramp {
    /// None for a sensor whose range lacks an end, which drives no fan.
    pub(crate) fn of(thresholds: &Thresholds) -> Option<Self> {
        Some(Self {
            index: thresholds.index,
            start: thresholds.fan_off?,
            full: thresholds.fan_max?,
        })
    }
}

/// No command restores the ramps as the firmware of `build` sets them.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Factory {
    build: String,
    ramps: Vec<Ramp>,
}

impl Factory {
    /// None where none of `ramps` moves.
    pub(crate) fn of(build: &str, ramps: &[Ramp]) -> Option<Self> {
        let moving: Vec<Ramp> = ramps
            .iter()
            .filter(|ramp| ramp.start < OUT_OF_REACH)
            .cloned()
            .collect();
        (!moving.is_empty()).then(|| Self {
            build: build.to_owned(),
            ramps: moving,
        })
    }

    pub(crate) fn ramps(&self) -> &[Ramp] {
        &self.ramps
    }

    /// None for a record that is damaged or that another build made.
    pub(crate) fn recorded(record: &str, build: &str) -> Option<Self> {
        let (ramps, made_on) = record.split_once(' ')?;
        if made_on != build {
            return None;
        }
        ramps
            .split(',')
            .map(|ramp| {
                let mut fields = ramp.split(':');
                let ramp = Ramp {
                    index: fields.next()?.parse().ok()?,
                    start: fields.next()?.parse().ok()?,
                    full: fields.next()?.parse().ok()?,
                };
                fields.next().is_none().then_some(ramp)
            })
            .collect::<Option<_>>()
            .map(|ramps| Self {
                build: build.to_owned(),
                ramps,
            })
    }

    pub(crate) fn record(&self) -> String {
        let ramps = self
            .ramps
            .iter()
            .map(|ramp| format!("{}:{}:{}", ramp.index, ramp.start, ramp.full))
            .collect::<Vec<_>>()
            .join(",");
        format!("{ramps} {}", self.build)
    }
}

/// The battery sensor's fan start stays the firmware's: heat ages the pack.
pub(crate) fn may_move(name: &str) -> bool {
    !name.to_ascii_lowercase().starts_with(BATTERY_SENSOR_PREFIX)
}

/// A start moved later stops short of full speed, and never lands earlier
/// than the factory's.
pub(crate) fn moved(ramp: &Ramp, degrees: i16) -> u16 {
    let latest = ramp.full.saturating_sub(NARROWEST).max(ramp.start);
    ramp.start.saturating_add_signed(degrees).min(latest)
}

/// None where the EC holds a start or a full speed no shift gives.
pub(crate) fn shift(factory: &Factory, held: &[Ramp]) -> Option<i16> {
    let gives = |degrees: &i16| {
        factory.ramps.iter().all(|ramp| {
            held.iter().any(|held| {
                held.index == ramp.index
                    && held.full == ramp.full
                    && held.start == moved(ramp, *degrees)
            })
        })
    };
    (MIN_FAN_SHIFT..=MAX_FAN_SHIFT)
        .filter(gives)
        .min_by_key(|degrees| degrees.abs())
}

/// Only the stock fan logic reads the ramps.
pub(crate) const fn stock_fan_logic(platform: Platform) -> bool {
    match platform {
        Platform::Laptop13Gen11
        | Platform::Laptop13Gen12
        | Platform::Laptop13Gen13
        | Platform::Laptop13Amd7040
        | Platform::Laptop13AmdAi300
        | Platform::Laptop13ProUltra3
        | Platform::Laptop12Gen13
        | Platform::Laptop12Core3 => true,
        Platform::Laptop13Ultra1
        | Platform::Laptop16Amd7040
        | Platform::Laptop16AmdAi300
        | Platform::DesktopAmdAiMax300
        | Platform::DesktopAmdAiMax400
        | Platform::Unknown => false,
    }
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{MAX_FAN_SHIFT, MIN_FAN_SHIFT};

    use super::{Factory, Ramp, may_move, moved, shift};

    const BUILD: &str = "sakura-3.0.4-34ebc93 2026-05-26 04:34:57 a@b";

    const fn ramp(index: u8, start: u16, full: u16) -> Ramp {
        Ramp { index, start, full }
    }

    #[test]
    fn a_start_moves_by_the_shift_and_stops_three_short_of_full_speed() {
        assert_eq!(moved(&ramp(0, 313, 348), 5), 318);
        assert_eq!(moved(&ramp(0, 313, 348), -10), 303);
        assert_eq!(moved(&ramp(0, 319, 327), 5), 324);
        assert_eq!(moved(&ramp(0, 313, 317), 5), 314);
        assert_eq!(moved(&ramp(0, 313, 315), 5), 313);
        assert_eq!(moved(&ramp(0, 313, 315), -5), 308);
    }

    #[test]
    fn the_battery_never_moves() {
        assert!(may_move("cpu_f75303@4d"));
        assert!(may_move("F75303_Local"));
        assert!(!may_move("battery_temp@b"));
        assert!(!may_move("battery-temp"));
        assert!(!may_move("Battery"));
    }

    #[test]
    fn a_ramp_out_of_reach_is_not_in_the_factory_set() {
        let ramps = [ramp(0, 313, 348), ramp(1, 373, 378), ramp(4, 372, 380)];
        let factory = Factory::of(BUILD, &ramps).unwrap();
        assert_eq!(factory.ramps(), [ramp(0, 313, 348), ramp(4, 372, 380)]);
        assert_eq!(Factory::of(BUILD, &[ramp(1, 376, 378)]), None);
        assert_eq!(Factory::of(BUILD, &[]), None);
    }

    #[test]
    fn the_shift_in_force_is_the_smallest_that_gives_what_the_ec_holds() {
        let ramps = [ramp(0, 313, 348), ramp(3, 313, 316)];
        let factory = Factory::of(BUILD, &ramps).unwrap();
        let held = |degrees| {
            ramps
                .iter()
                .map(|r| ramp(r.index, moved(r, degrees), r.full))
                .collect::<Vec<_>>()
        };
        for degrees in MIN_FAN_SHIFT..=MAX_FAN_SHIFT {
            assert_eq!(shift(&factory, &held(degrees)), Some(degrees));
        }
        let narrow = Factory::of(BUILD, &ramps[1..]).unwrap();
        assert_eq!(shift(&narrow, &held(5)), Some(0));
        assert_eq!(
            shift(&factory, &[ramp(0, 308, 348), ramp(3, 313, 316)]),
            None
        );
        assert_eq!(
            shift(&factory, &[ramp(0, 313, 350), ramp(3, 313, 316)]),
            None
        );
        assert_eq!(shift(&factory, &[ramp(0, 313, 348)]), None);
        assert_eq!(
            shift(&factory, &[ramp(0, 293, 348), ramp(3, 293, 316)]),
            None
        );
    }

    #[test]
    fn a_record_is_read_back_only_for_the_build_it_was_made_on() {
        let factory = Factory::of(BUILD, &[ramp(0, 313, 348), ramp(1, 313, 351)]).unwrap();
        let record = factory.record();
        assert_eq!(record, format!("0:313:348,1:313:351 {BUILD}"));
        assert_eq!(Factory::recorded(&record, BUILD), Some(factory));
        let rebuilt = "sakura-3.0.4-34ebc93 2026-05-27 09:00:00 a@b";
        assert_eq!(Factory::recorded(&record, rebuilt), None);
        for damaged in ["", "0:313", "0:313:348:9", "0:313:348,", "0:x:348"] {
            let record = format!("{damaged} {BUILD}");
            assert_eq!(Factory::recorded(&record, BUILD), None, "{damaged:?}");
        }
    }
}
