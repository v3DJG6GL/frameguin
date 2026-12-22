//! What `EC_CMD_GET_UPTIME_INFO` says of the EC's restarts and the power-offs
//! it forced, apart from `ec` so the decoding is testable without an EC.

use frameguin_contract::{EcLog, PowerOff, PowerOffCause, ResetReason};

pub struct RawUptime {
    pub uptime_ms: u32,
    pub reset_flags: u32,
    /// A cause and when it was logged, in ms since the EC booted, oldest
    /// first. The EC writes an empty slot with a time of zero.
    pub resets: [(u16, u32); 4],
}

/// `now` is in Unix seconds, read together with `raw`.
pub(crate) fn decode(raw: &RawUptime, crashed: Option<bool>, now: u64) -> EcLog {
    let before = |age_ms: u32| now.saturating_sub(u64::from(age_ms) / 1000);
    EcLog {
        started: before(raw.uptime_ms),
        reset: reset_reason(raw.reset_flags),
        crashed,
        power_offs: raw
            .resets
            .iter()
            .rev()
            .filter(|(_, logged_ms)| *logged_ms != 0)
            .map(|&(code, logged_ms)| PowerOff {
                cause: cause(code),
                // The EC's counter wraps, and the log can hold entries from
                // before it did.
                at: before(raw.uptime_ms.wrapping_sub(logged_ms)),
            })
            .collect(),
    }
}

/// One restart can set several of the EC's `EC_RESET_FLAG_*`, so these bits
/// are ordered most specific first.
const RESET_FLAGS: [(u32, ResetReason); 7] = [
    (4, ResetReason::Watchdog),
    (2, ResetReason::Brownout),
    (6, ResetReason::Hibernate),
    (1, ResetReason::ResetPin),
    (11, ResetReason::Hard),
    (5, ResetReason::Soft),
    (3, ResetReason::PowerOn),
];

fn reset_reason(flags: u32) -> Option<ResetReason> {
    RESET_FLAGS
        .iter()
        .find(|(bit, _)| flags & (1 << bit) != 0)
        .map(|&(_, reason)| reason)
        .or((flags != 0).then_some(ResetReason::Other))
}

/// The EC's `chipset_reset_reason` and `chipset_shutdown_reason`, which share
/// one number space.
fn cause(code: u16) -> PowerOffCause {
    match code {
        // CHIPSET_RESET_HANG_REBOOT
        0x0002 => PowerOffCause::FailedStart,
        // CHIPSET_SHUTDOWN_POWERFAIL, _WAIT
        0x8000 | 0x8004 => PowerOffCause::PowerFault,
        // CHIPSET_SHUTDOWN_BOARD_CUSTOM, _G3, _BUTTON
        0x8002 | 0x8007 | 0x8009 => PowerOffCause::Forced,
        // CHIPSET_SHUTDOWN_BATTERY_CRIT
        0x8005 => PowerOffCause::CriticalBattery,
        // CHIPSET_SHUTDOWN_THERMAL
        0x8008 => PowerOffCause::Overheating,
        _ => PowerOffCause::Other,
    }
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{PowerOff, PowerOffCause, ResetReason};

    use super::{RawUptime, decode};

    const NOW: u64 = 1_000_000;
    const EMPTY: (u16, u32) = (0, 0);

    fn raw(uptime_ms: u32, reset_flags: u32, resets: [(u16, u32); 4]) -> RawUptime {
        RawUptime {
            uptime_ms,
            reset_flags,
            resets,
        }
    }

    #[test]
    fn power_offs_are_newest_first_and_empty_slots_are_skipped() {
        let resets = [EMPTY, EMPTY, (0x8005, 100_000), (0x8008, 300_000)];
        let log = decode(&raw(600_000, 0, resets), Some(false), NOW);
        assert_eq!(log.started, NOW - 600);
        assert_eq!(
            log.power_offs,
            [
                PowerOff {
                    cause: PowerOffCause::Overheating,
                    at: NOW - 300
                },
                PowerOff {
                    cause: PowerOffCause::CriticalBattery,
                    at: NOW - 500
                },
            ]
        );
    }

    #[test]
    fn an_entry_logged_before_the_counter_wrapped_keeps_its_time() {
        let resets = [EMPTY, EMPTY, EMPTY, (0x8008, u32::MAX - 4_999)];
        let log = decode(&raw(5_000, 0, resets), None, NOW);
        assert_eq!(log.power_offs[0].at, NOW - 10);
    }

    #[test]
    fn a_host_clock_behind_the_uptime_stops_at_zero() {
        let log = decode(
            &raw(600_000, 0, [EMPTY, EMPTY, EMPTY, (0x8008, 1)]),
            None,
            5,
        );
        assert_eq!((log.started, log.power_offs[0].at), (0, 0));
    }

    #[test]
    fn every_cause_the_firmware_defines_has_its_word_and_the_rest_are_other() {
        for (code, cause) in [
            (0x0002, PowerOffCause::FailedStart),
            (0x8000, PowerOffCause::PowerFault),
            (0x8002, PowerOffCause::Forced),
            (0x8004, PowerOffCause::PowerFault),
            (0x8005, PowerOffCause::CriticalBattery),
            (0x8007, PowerOffCause::Forced),
            (0x8008, PowerOffCause::Overheating),
            (0x8009, PowerOffCause::Forced),
            (0x8006, PowerOffCause::Other),
            (0x9999, PowerOffCause::Other),
        ] {
            let log = decode(&raw(2, 0, [EMPTY, EMPTY, EMPTY, (code, 1)]), None, NOW);
            assert_eq!(log.power_offs[0].cause, cause, "{code:#06x}");
        }
    }

    #[test]
    fn the_most_specific_reset_flag_is_the_reason() {
        let reset = |flags| decode(&raw(1, flags, [EMPTY; 4]), None, NOW).reset;
        for (flags, reason) in [
            (0x48, Some(ResetReason::Hibernate)),
            (0x58, Some(ResetReason::Watchdog)),
            (0x0c, Some(ResetReason::Brownout)),
            (0x0a, Some(ResetReason::ResetPin)),
            (0x28, Some(ResetReason::Soft)),
            (0x808, Some(ResetReason::Hard)),
            (0x09, Some(ResetReason::PowerOn)),
            (1 << 13 | 1 << 30, Some(ResetReason::Other)),
            (0, None),
        ] {
            assert_eq!(reset(flags), reason, "{flags:#x}");
        }
    }
}
