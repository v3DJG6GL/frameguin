//! The RAA489108 charger's registers and what they say limits the charge
//! rate, apart from [`crate::ec`] so the rule is testable without an EC.

use frameguin_contract::ChargeLimiter;

/// The charger's address, on the pack's bus.
pub(crate) const I2C_ADDR: u16 = 0x09;

pub(crate) const CURRENT_LIMIT: u16 = 0x14;
pub(crate) const INFORMATION_1: u16 = 0x3a;
pub(crate) const INFORMATION_2: u16 = 0x4d;
pub(crate) const MANUFACTURER_ID: u16 = 0xfe;
pub(crate) const DEVICE_ID: u16 = 0xff;

/// The [`MANUFACTURER_ID`] and the [`DEVICE_ID`] the RAA489108 answers with.
pub(crate) const RAA489108: (u16, u16) = (0x0049, 0x001c);

/// One set of the words the rule weighs, as they were read.
#[derive(Clone, Copy)]
pub(crate) struct Words {
    pub(crate) information_1: u16,
    pub(crate) information_2: u16,
    /// The charge current the EC told the charger to give, in mA.
    pub(crate) told: u16,
    /// The charge current the pack asks for, in mA.
    pub(crate) asked: u16,
    /// The pack's current in mA, signed, a charge positive.
    pub(crate) current: u16,
}

/// The state machine's code for charging, in [`INFORMATION_2`]'s bits 11:8.
const CHARGING: u16 = 0b0101;

/// The step the charge current limit is set in, in mA. A request between two
/// steps is told to the charger rounded down.
const CURRENT_STEP: u16 = 4;

/// The control loops [`INFORMATION_1`] reports active in its bits 14:13,
/// besides the charge current's.
const SYSTEM_VOLTAGE: u16 = 0b00;
const ADAPTER_CURRENT: u16 = 0b10;
const INPUT_VOLTAGE: u16 = 0b11;

/// The rate is weighed before the loop: under a supply that just keeps up,
/// the active loop flips between the adapter's and the charge current's while
/// the pack gets nearly all it asks for.
pub(crate) fn limiter(words: Words) -> ChargeLimiter {
    if words.information_2 >> 8 & 0b1111 != CHARGING || words.told == 0 {
        return ChargeLimiter::Unclear;
    }
    if keeps_up(words) {
        return if words.told.saturating_add(CURRENT_STEP) <= words.asked {
            ChargeLimiter::ChargeSpeed
        } else {
            ChargeLimiter::Battery
        };
    }
    match words.information_1 >> 13 & 0b11 {
        ADAPTER_CURRENT | INPUT_VOLTAGE => ChargeLimiter::Charger,
        SYSTEM_VOLTAGE => ChargeLimiter::Battery,
        _ => ChargeLimiter::Unclear,
    }
}

/// Whether the pack gets at least nine tenths of what the charger was told
/// to give: under a supply that keeps up it measures 93% and over, under one
/// that falls short 78% and under.
fn keeps_up(words: Words) -> bool {
    i32::from(words.current.cast_signed()) * 10 >= i32::from(words.told) * 9
}

#[cfg(test)]
mod tests {
    use frameguin_contract::ChargeLimiter;

    use super::{Words, limiter};

    const CHARGING: u16 = 0x4557;
    const HELD: u16 = 0x4057;

    const CEILING: u16 = 0x8007;
    const CHARGE_CURRENT: u16 = 0xa047;
    const ADAPTER_CURRENT: u16 = 0xc007;
    const INPUT_VOLTAGE: u16 = 0xe007;

    fn words(information_1: u16, told: u16, asked: u16, current: i16) -> Words {
        Words {
            information_1,
            information_2: CHARGING,
            told,
            asked,
            current: current.cast_unsigned(),
        }
    }

    #[test]
    fn a_charger_that_cannot_keep_up_is_the_limit_capped_or_not() {
        for falling_short in [
            words(ADAPTER_CURRENT, 2320, 4640, 1751),
            words(ADAPTER_CURRENT, 4640, 4640, 1743),
            words(INPUT_VOLTAGE, 4640, 4640, 1743),
        ] {
            assert_eq!(limiter(falling_short), ChargeLimiter::Charger);
        }
    }

    #[test]
    fn a_pack_still_draining_under_a_weak_charger_is_limited_by_it() {
        let draining = words(ADAPTER_CURRENT, 4640, 4640, -1500);
        assert_eq!(limiter(draining), ChargeLimiter::Charger);
    }

    #[test]
    fn a_pack_getting_what_it_asks_for_is_the_limit_whichever_loop_is_active() {
        for kept_up in [
            words(ADAPTER_CURRENT, 4640, 4640, 4344),
            words(CHARGE_CURRENT, 4640, 4640, 4564),
        ] {
            assert_eq!(limiter(kept_up), ChargeLimiter::Battery);
        }
    }

    #[test]
    fn a_cap_the_pack_fills_is_the_limit() {
        let capped = words(CHARGE_CURRENT, 2320, 4640, 2310);
        assert_eq!(limiter(capped), ChargeLimiter::ChargeSpeed);
    }

    #[test]
    fn a_request_between_two_charger_steps_is_not_a_cap() {
        let rounded = words(CHARGE_CURRENT, 4640, 4643, 4600);
        assert_eq!(limiter(rounded), ChargeLimiter::Battery);
    }

    #[test]
    fn a_pack_near_full_is_the_limit() {
        for near_full in [
            words(CEILING, 4640, 4640, 900),
            words(CHARGE_CURRENT, 1000, 1000, 990),
        ] {
            assert_eq!(limiter(near_full), ChargeLimiter::Battery);
        }
    }

    #[test]
    fn a_shortfall_the_loop_does_not_explain_is_unclear() {
        let unexplained = words(CHARGE_CURRENT, 4640, 4640, 1743);
        assert_eq!(limiter(unexplained), ChargeLimiter::Unclear);
    }

    #[test]
    fn a_charger_that_is_not_charging_names_nothing() {
        let held = Words {
            information_2: HELD,
            ..words(ADAPTER_CURRENT, 4640, 4640, 1743)
        };
        assert_eq!(limiter(held), ChargeLimiter::Unclear);
        let told_nothing = words(ADAPTER_CURRENT, 0, 4640, 0);
        assert_eq!(limiter(told_nothing), ChargeLimiter::Unclear);
    }
}
