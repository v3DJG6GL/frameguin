//! What a report of a failed read calls the attempt.

use frameguin_model::reading::Extra;

#[must_use]
pub fn attempt(extra: Extra) -> &'static str {
    match extra {
        Extra::Battery => "Reading the battery",
        Extra::Condition => "Reading the battery's condition",
        Extra::Ports => "Reading the USB-C ports",
        Extra::Chassis => "Reading the chassis",
        Extra::Deck => "Reading the input deck",
        Extra::PrivacySwitches => "Reading the privacy switches",
        Extra::Extender => "Reading the battery extender",
        Extra::ChargeLimit => "Reading the charge limit",
        Extra::Usb => "Reading the USB devices",
        Extra::ChargingLedSide => "Reading the charging LED's side",
        Extra::Thermal => "Reading the temperatures",
        Extra::Thresholds => "Reading the thermal thresholds",
        Extra::FanDuty => "Reading the fan duty",
        Extra::Throttle => "Reading the throttle status",
        Extra::ChargeLimiter => "Reading the charge rate's limit",
        Extra::FanCurve => "Reading the fan curve",
    }
}

#[cfg(test)]
mod tests {
    use frameguin_model::reading::Extra::{
        Battery, ChargeLimit, ChargeLimiter, ChargingLedSide, Chassis, Condition, Deck, Extender,
        FanCurve, FanDuty, Ports, PrivacySwitches, Thermal, Thresholds, Throttle, Usb,
    };

    use super::attempt;

    #[test]
    fn every_extra_has_a_phrase() {
        for extra in [
            Battery,
            Condition,
            Ports,
            Chassis,
            Deck,
            PrivacySwitches,
            Extender,
            ChargeLimit,
            Usb,
            ChargingLedSide,
            Thermal,
            Thresholds,
            FanDuty,
            FanCurve,
            Throttle,
            ChargeLimiter,
        ] {
            assert!(attempt(extra).starts_with("Reading the "));
        }
    }
}
