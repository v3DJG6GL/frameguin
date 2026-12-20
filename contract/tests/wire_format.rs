//! Pins the bytes, not the Rust. Every enum here is spelled once, in a serde
//! attribute, and the string it produces is what the other end matches on —
//! so a rename, a reorder or a changed `signature` is a protocol break that
//! no compiler on either side would report.

use frameguin_contract::{
    BatteryAlarm, BatteryCondition, BatteryFeature, BatteryInfo, BatteryState, Board,
    ChargeCurrentLimit, ChargeFlow, ChargeLimiter, ChassisFeature, ClickForce, CurvePoint,
    DeckState, ExtenderStage, ExtenderState, Fan, FanControl, FanCurve, FanDuty, Identity,
    PartKind, Platform, PowerLedFeature, PowerLedLevel, Sensor, SensorReading, Temperature,
    ThermalFeature, ThermalLayout, ThermalState, Thresholds, VENDOR,
};
use zvariant::serialized::Context;
use zvariant::{LE, Type, to_bytes};

fn wire_string<T: serde::Serialize + Type>(value: T) -> String {
    let encoded = to_bytes(Context::new_dbus(LE, 0), &value).unwrap();
    encoded.deserialize::<String>().unwrap().0
}

#[test]
fn every_enum_crosses_the_bus_as_a_plain_string() {
    assert_eq!(BatteryFeature::SIGNATURE, "s");
    assert_eq!(PowerLedLevel::SIGNATURE, "s");
    assert_eq!(ClickForce::SIGNATURE, "s");
    assert_eq!(ChargeFlow::SIGNATURE, "s");
    assert_eq!(BatteryAlarm::SIGNATURE, "s");
    assert_eq!(ExtenderStage::SIGNATURE, "s");
    assert_eq!(ChassisFeature::SIGNATURE, "s");
    assert_eq!(DeckState::SIGNATURE, "s");
    assert_eq!(ThermalFeature::SIGNATURE, "s");
    assert_eq!(PowerLedFeature::SIGNATURE, "s");
}

/// The shapes the interface actually carries, as they appear in
/// introspection: the battery's `GetFeatures` answers `as`, the power LED's
/// `GetBrightness` answers `(ys)`, `GetInfo` the battery block as a struct
/// carrying a struct.
#[test]
fn the_composite_signatures_are_the_ones_the_methods_declare() {
    assert_eq!(Vec::<BatteryFeature>::SIGNATURE, "as");
    assert_eq!(<(u8, PowerLedLevel)>::SIGNATURE, "(ys)");
    // Field order is the protocol here, the members being positional and
    // unnamed: reordering the struct silently re-maps every field a client
    // reads.
    assert_eq!(BatteryState::SIGNATURE, "(ysuu)");
    // The report carries the reading rather than restating its fields, so the
    // block above appears nested inside this one — flattening it would be a
    // protocol break that reads in the diff like a tidy-up.
    assert_eq!(BatteryInfo::SIGNATURE, "((ysuu)uuuuubb)");
    // The pack's own report: cell voltages, alarms by name, and a temperature
    // in tenths of a degree.
    assert_eq!(BatteryCondition::SIGNATURE, "(auasn)");
    assert_eq!(Board::SIGNATURE, "(sss)");
    assert_eq!(ChargeCurrentLimit::SIGNATURE, "au");
    assert_eq!(ExtenderState::SIGNATURE, "(bsqauqaua(yy))");
    assert_eq!(Identity::SIGNATURE, "(sssssssa((sy)sss)a(sv))");
}

#[test]
fn part_kind_names_are_kebab_case() {
    assert_eq!(wire_string(PartKind::Mainboard), "mainboard");
    assert_eq!(wire_string(PartKind::Battery), "battery");
    assert_eq!(wire_string(PartKind::Memory), "memory");
    assert_eq!(wire_string(PartKind::Storage), "storage");
    assert_eq!(wire_string(PartKind::Wifi), "wifi");
    assert_eq!(wire_string(PartKind::Display), "display");
    assert_eq!(wire_string(PartKind::Touchpad), "touchpad");
}

#[test]
fn battery_alarm_names_are_kebab_case() {
    assert_eq!(wire_string(BatteryAlarm::OverCharged), "over-charged");
    assert_eq!(
        wire_string(BatteryAlarm::OverTemperature),
        "over-temperature"
    );
    assert_eq!(wire_string(BatteryAlarm::SafetyFault), "safety-fault");
}

#[test]
fn battery_feature_names_are_kebab_case() {
    assert_eq!(wire_string(BatteryFeature::Condition), "condition");
    assert_eq!(wire_string(BatteryFeature::ChargeLimit), "charge-limit");
    assert_eq!(
        wire_string(BatteryFeature::ChargeCurrentLimit),
        "charge-current-limit"
    );
    assert_eq!(wire_string(BatteryFeature::Extender), "extender");
    assert_eq!(wire_string(BatteryFeature::ChargeLimiter), "charge-limiter");
}

#[test]
fn charge_limiter_names_are_kebab_case() {
    assert_eq!(wire_string(ChargeLimiter::Charger), "charger");
    assert_eq!(wire_string(ChargeLimiter::ChargeSpeed), "charge-speed");
    assert_eq!(wire_string(ChargeLimiter::Battery), "battery");
    assert_eq!(wire_string(ChargeLimiter::Unclear), "unclear");
}

#[test]
fn chassis_feature_and_deck_state_names_are_kebab_case() {
    assert_eq!(wire_string(ChassisFeature::Deck), "deck");
    assert_eq!(wire_string(DeckState::Off), "off");
    assert_eq!(wire_string(DeckState::Disconnected), "disconnected");
    assert_eq!(wire_string(DeckState::TurningOn), "turning-on");
    assert_eq!(wire_string(DeckState::On), "on");
    assert_eq!(wire_string(DeckState::ForceOff), "force-off");
    assert_eq!(wire_string(DeckState::ForceOn), "force-on");
    assert_eq!(wire_string(DeckState::NoDetection), "no-detection");
}

#[test]
fn extender_stage_names_are_kebab_case() {
    assert_eq!(wire_string(ExtenderStage::Inactive), "inactive");
    assert_eq!(wire_string(ExtenderStage::First), "first");
    assert_eq!(wire_string(ExtenderStage::Second), "second");
}

#[test]
fn power_led_level_names_are_kebab_case() {
    assert_eq!(wire_string(PowerLedLevel::Auto), "auto");
    assert_eq!(wire_string(PowerLedLevel::High), "high");
    assert_eq!(wire_string(PowerLedLevel::Medium), "medium");
    assert_eq!(wire_string(PowerLedLevel::Low), "low");
    assert_eq!(wire_string(PowerLedLevel::UltraLow), "ultra-low");
    assert_eq!(wire_string(PowerLedLevel::Off), "off");
    assert_eq!(wire_string(PowerLedLevel::Custom), "custom");
}

#[test]
fn a_power_led_level_is_named_as_it_travels() {
    for level in PowerLedLevel::ALL {
        assert_eq!(level.name(), wire_string(level));
        assert_eq!(PowerLedLevel::from_name(level.name()), Some(level));
    }
    assert_eq!(PowerLedLevel::from_name("bright"), None);
}

#[test]
fn click_force_names_are_kebab_case() {
    assert_eq!(wire_string(ClickForce::Low), "low");
    assert_eq!(wire_string(ClickForce::Medium), "medium");
    assert_eq!(wire_string(ClickForce::High), "high");
}

#[test]
fn charge_flow_names_are_kebab_case() {
    assert_eq!(wire_string(ChargeFlow::Charging), "charging");
    assert_eq!(wire_string(ChargeFlow::Discharging), "discharging");
    assert_eq!(wire_string(ChargeFlow::Idle), "idle");
}

/// The pairing `hardware` derives is the only one a board can hold: a
/// product name another manufacturer ships cannot carry a platform with it.
#[test]
fn another_vendors_machine_takes_no_platform_whatever_it_reports() {
    let board = |vendor: &str| {
        Board::new(
            vendor.to_owned(),
            "Laptop".to_owned(),
            Platform::Laptop13Gen11,
        )
    };
    assert_eq!(board(VENDOR).platform(), Platform::Laptop13Gen11);
    assert_eq!(board("LENOVO").platform(), Platform::Unknown);
    assert_eq!(board("").platform(), Platform::Unknown);
}

#[test]
fn only_this_vendor_is_this_hardware() {
    let board = |vendor: &str| Board::new(vendor.to_owned(), String::new(), Platform::Unknown);
    assert!(board(VENDOR).is_framework());
    assert!(!board("LENOVO").is_framework());
    assert!(!board("").is_framework());
}

#[test]
fn a_platform_crosses_as_its_own_name() {
    assert_eq!(
        wire_string(Platform::Laptop13ProUltra3),
        "laptop13-pro-ultra3"
    );
    assert_eq!(wire_string(Platform::Unknown), "unknown");
}

/// Custom is the one level the EC reports but will not take.
#[test]
fn every_level_but_custom_is_settable() {
    for level in PowerLedLevel::ALL {
        assert_eq!(
            level != PowerLedLevel::Custom,
            level.is_settable(),
            "{level:?}"
        );
    }
}

#[test]
fn the_thermal_shapes_are_the_ones_the_methods_declare() {
    assert_eq!(Sensor::SIGNATURE, "(yas)");
    assert_eq!(ThermalLayout::SIGNATURE, "(a(yas)ay)");
    assert_eq!(Temperature::SIGNATURE, "(sq)");
    assert_eq!(SensorReading::SIGNATURE, "(y(sq))");
    assert_eq!(Fan::SIGNATURE, "(yq)");
    assert_eq!(FanDuty::SIGNATURE, "(yy)");
    assert_eq!(ThermalState::SIGNATURE, "(a(y(sq))a(yq))");
    assert_eq!(Thresholds::SIGNATURE, "(yaqaqaqaqaq)");
    assert_eq!(CurvePoint::SIGNATURE, "(yy)");
    assert_eq!(FanControl::SIGNATURE, "(sya(yy))");
}

#[test]
fn thermal_feature_names_are_kebab_case() {
    assert_eq!(wire_string(ThermalFeature::Thresholds), "thresholds");
    assert_eq!(wire_string(ThermalFeature::FanDuty), "fan-duty");
    assert_eq!(wire_string(ThermalFeature::FanControl), "fan-control");
}

#[test]
fn power_led_feature_names_are_kebab_case() {
    assert_eq!(
        wire_string(PowerLedFeature::FingerprintBlink),
        "fingerprint-blink"
    );
}

fn round_trip(temperature: Temperature) -> Temperature {
    let encoded = to_bytes(Context::new_dbus(LE, 0), &temperature).unwrap();
    encoded.deserialize::<Temperature>().unwrap().0
}

#[test]
fn every_temperature_survives_the_bus() {
    for temperature in [
        Temperature::Kelvin(340),
        Temperature::Failed,
        Temperature::Unpowered,
        Temperature::Uncalibrated,
    ] {
        assert_eq!(round_trip(temperature), temperature);
    }
}

fn fan_round_trip(control: &FanControl) -> FanControl {
    let encoded = to_bytes(Context::new_dbus(LE, 0), control).unwrap();
    encoded.deserialize::<FanControl>().unwrap().0
}

#[test]
fn every_fan_control_survives_the_bus() {
    let curve = FanControl::Curve(FanCurve {
        points: vec![
            CurvePoint {
                celsius: 40,
                percent: 0,
            },
            CurvePoint {
                celsius: 85,
                percent: 100,
            },
        ],
    });
    for control in [FanControl::Auto, FanControl::Fixed(40), curve] {
        assert_eq!(fan_round_trip(&control), control);
    }
}

#[test]
fn a_fan_control_leads_with_its_mode_by_name() {
    let encoded = to_bytes(Context::new_dbus(LE, 0), &FanControl::Fixed(40)).unwrap();
    let (mode, percent, points): (String, u8, Vec<(u8, u8)>) = encoded.deserialize().unwrap().0;
    assert_eq!((mode.as_str(), percent, points), ("fixed", 40, vec![]));
    let encoded = to_bytes(Context::new_dbus(LE, 0), &FanControl::Auto).unwrap();
    let (mode, _, _): (String, u8, Vec<(u8, u8)>) = encoded.deserialize().unwrap().0;
    assert_eq!(mode, "auto");
}
