//! The EC's restarts and forced power-offs: the words for their read.

use frameguin_contract::{PowerOffCause, ResetReason};

use crate::units::duration;

/// In place of the list where the log is empty.
pub const NO_POWER_OFFS: &str = "None recorded since the controller started";

/// In place of a value that could not be read.
pub const UNAVAILABLE: &str = "Unavailable";

/// How long the controller has run, both in Unix seconds.
#[must_use]
pub fn running_for(started: u64, now: u64) -> String {
    let seconds = u32::try_from(now.saturating_sub(started)).unwrap_or(u32::MAX);
    format!("For {}", duration(seconds))
}

#[must_use]
pub fn reset_label(reason: Option<ResetReason>) -> &'static str {
    match reason {
        Some(ResetReason::Watchdog) => "Stopped responding",
        Some(ResetReason::Brownout) => "Supply voltage dropped",
        Some(ResetReason::Hibernate) => "Woke from hibernation",
        Some(ResetReason::ResetPin) => "Reset by hardware",
        Some(ResetReason::Hard | ResetReason::Soft) => "Controller reset",
        Some(ResetReason::PowerOn) => "Power connected",
        Some(ResetReason::Other) => "Other",
        None => "Unknown",
    }
}

#[must_use]
pub fn crash_label(crashed: Option<bool>) -> &'static str {
    match crashed {
        Some(false) => "None recorded",
        Some(true) => "Recorded",
        None => UNAVAILABLE,
    }
}

#[must_use]
pub fn power_off_label(cause: PowerOffCause) -> &'static str {
    match cause {
        PowerOffCause::Overheating => "Overheating",
        PowerOffCause::CriticalBattery => "Critical battery",
        PowerOffCause::Forced => "Forced off",
        PowerOffCause::PowerFault => "Power fault",
        PowerOffCause::FailedStart => "Failed to start",
        PowerOffCause::Other => "Other",
    }
}

/// What a cause's word leaves out.
#[must_use]
pub fn power_off_note(cause: PowerOffCause) -> Option<&'static str> {
    (cause == PowerOffCause::Forced).then_some("Usually the power button being held")
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{PowerOffCause, ResetReason};

    use super::{crash_label, power_off_label, power_off_note, reset_label, running_for};

    #[test]
    fn a_run_is_worded_from_its_start_to_now() {
        assert_eq!(running_for(1_000, 1_000 + 242_955), "For 2 days 19 h");
        assert_eq!(running_for(1_000, 1_030), "For under a minute");
        assert_eq!(running_for(1_000, 900), "For under a minute");
    }

    #[test]
    fn a_reset_the_controller_made_of_itself_is_not_blamed_on_software() {
        assert_eq!(reset_label(Some(ResetReason::Soft)), "Controller reset");
        assert_eq!(reset_label(Some(ResetReason::Hard)), "Controller reset");
        assert_eq!(reset_label(Some(ResetReason::Other)), "Other");
        assert_eq!(reset_label(None), "Unknown");
    }

    #[test]
    fn a_refused_crash_read_is_not_worded_as_no_crash() {
        assert_eq!(crash_label(Some(false)), "None recorded");
        assert_eq!(crash_label(Some(true)), "Recorded");
        assert_eq!(crash_label(None), "Unavailable");
    }

    #[test]
    fn only_a_forced_power_off_carries_a_note() {
        use PowerOffCause::{CriticalBattery, FailedStart, Forced, Other, Overheating, PowerFault};
        for (cause, label) in [
            (Overheating, "Overheating"),
            (CriticalBattery, "Critical battery"),
            (Forced, "Forced off"),
            (PowerFault, "Power fault"),
            (FailedStart, "Failed to start"),
            (Other, "Other"),
        ] {
            assert_eq!(power_off_label(cause), label);
            assert_eq!(power_off_note(cause).is_some(), cause == Forced);
        }
        assert_eq!(
            power_off_note(Forced),
            Some("Usually the power button being held")
        );
    }
}
