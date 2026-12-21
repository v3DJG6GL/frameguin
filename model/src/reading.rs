//! One reading of the machine: what a front end asked to be read, read in one
//! pass over the controls, and every value that arrived.
//!
//! Nothing here needs a pack. The block is an absent extra on a board with
//! none, the way a failed read is, and the ports are still read.
//!
//! The reading is always the whole block, never the summary the battery row
//! alone would need. The daemon walks the same memmap for either, and the two
//! figures it reaches past the memmap for are asked of the pack once per
//! daemon run and remembered — so the wide call costs a few strings of
//! marshalling, where the narrow one would cost a branch that can be wrong,
//! and being wrong here means a report showing a row it did not read.

use frameguin_contract::{
    Attached, BatteryCondition, BatteryControl, BatteryFeature, BatteryInfo, ChargeFlow,
    ChargeLimiter, ChargingLedControl, ChargingLedFeature, ChargingLedSide, ChassisControl,
    ChassisFeature, ChassisState, DeckState, DeviceError, DeviceResult, ExtenderState, FanControl,
    FanDuty, PortState, PortsControl, PrivacyState, PrivacySwitchesControl, ThermalControl,
    ThermalFeature, ThermalState, Thresholds, Throttle, UsbControl,
};

use crate::control::Controls;
use crate::control::battery::ChargeSpeeds;

/// The extras one reading asks for.
///
/// A set rather than a flag apiece in the signatures: each extra is its own
/// call to the daemon, over a connection whose calls block one another, so a
/// reading asking for none of them costs none of them — and a new extra
/// should be a constant here rather than another parameter everywhere.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Request(u16);

impl Request {
    pub const EMPTY: Self = Self(0);
    /// The EC's battery block.
    pub const BATTERY: Self = Self(1 << 0);
    /// A transfer per cell plus two, each an EC host command carrying an
    /// `SMBus` pair to a gauge the EC is itself polling.
    pub const CONDITION: Self = Self(1 << 1);
    /// The USB-C ports: one call, an EC host command per port, an I2C
    /// transfer per controller for its mask, and one per enabled port on a
    /// controller read directly.
    pub const PORTS: Self = Self(1 << 2);
    /// Two host commands and no transfer past them.
    pub const CHASSIS: Self = Self(1 << 3);
    /// One host command.
    pub const DECK: Self = Self(1 << 4);
    /// One host command, whose handler prints two lines to the EC console.
    pub const PRIVACY_SWITCHES: Self = Self(1 << 5);
    /// The extender, the window held and the charge limit that window is
    /// weighed against: three host commands. The battery block comes with it,
    /// being what says whether a charger holds the extender's reset back.
    pub const EXTENDER: Self = Self(1 << 6);
    /// The devices on the USB root ports: a walk of sysfs, no EC transfer.
    pub const USB: Self = Self(1 << 7);
    /// Two host commands.
    pub const CHARGING_LED_SIDE: Self = Self(1 << 8);
    /// Reads of the EC's memmap, no host command.
    pub const THERMAL: Self = Self(1 << 9);
    /// A host command per sensor.
    pub const THRESHOLDS: Self = Self(1 << 10);
    /// A host command per fan.
    pub const FAN_DUTY: Self = Self(1 << 11);
    /// One host command.
    pub const THROTTLE: Self = Self(1 << 12);
    /// I2C transfers to the charger and the pack's gauge, only while the pack
    /// charges.
    pub const CHARGE_LIMITER: Self = Self(1 << 13);
    /// No host command: the daemon answers what it holds the fans to.
    pub const FAN_CONTROL: Self = Self(1 << 14);

    /// Every extra either asks for.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// `self` with every extra in `other` cleared.
    #[must_use]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Whether every extra in `other` is asked for by `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// `self` when `included` is true, empty otherwise.
    #[must_use]
    pub const fn when(self, included: bool) -> Self {
        if included { self } else { Self::EMPTY }
    }
}

/// The extender with the charge limit its held window is weighed against, read
/// together or not at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ExtenderReading {
    pub state: ExtenderState,
    pub charge_limit: u8,
}

/// An extra is None where nothing asked for it and where the ask failed alike.
pub struct Reading {
    pub info: Option<BatteryInfo>,
    pub condition: Option<BatteryCondition>,
    pub charge_limiter: Option<ChargeLimiter>,
    pub ports: Option<Vec<PortState>>,
    pub chassis: Option<ChassisState>,
    pub deck: Option<DeckState>,
    pub privacy_switches: Option<PrivacyState>,
    pub extender: Option<ExtenderReading>,
    pub usb: Option<Vec<Attached>>,
    pub charging_led_side: Option<ChargingLedSide>,
    pub thermal: Option<ThermalState>,
    pub thresholds: Option<Vec<Thresholds>>,
    pub fan_duties: Option<Vec<FanDuty>>,
    pub throttle: Option<Throttle>,
    pub fan_control: Option<FanControl>,
}

impl Reading {
    /// Arrives with the battery block.
    #[must_use]
    pub fn charge_speeds(&self) -> Option<ChargeSpeeds> {
        self.info
            .as_ref()
            .map(|info| ChargeSpeeds::new(info.design_capacity))
    }
}

/// One extra a [`Request`] can ask for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Extra {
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
    Throttle,
    ChargeLimiter,
    FanControl,
}

impl Extra {
    #[must_use]
    pub const fn requested(self, request: Request) -> bool {
        match self {
            Self::Battery => {
                request.contains(Request::BATTERY)
                    || request.contains(Request::EXTENDER)
                    || request.contains(Request::CHARGE_LIMITER)
            }
            Self::Condition => request.contains(Request::CONDITION),
            Self::Ports => request.contains(Request::PORTS),
            Self::Chassis => request.contains(Request::CHASSIS),
            Self::Deck => request.contains(Request::DECK),
            Self::PrivacySwitches => request.contains(Request::PRIVACY_SWITCHES),
            Self::Extender | Self::ChargeLimit => request.contains(Request::EXTENDER),
            Self::Usb => request.contains(Request::USB),
            Self::ChargingLedSide => request.contains(Request::CHARGING_LED_SIDE),
            Self::Thermal => request.contains(Request::THERMAL),
            Self::Thresholds => request.contains(Request::THRESHOLDS),
            Self::FanDuty => request.contains(Request::FAN_DUTY),
            Self::Throttle => request.contains(Request::THROTTLE),
            Self::ChargeLimiter => request.contains(Request::CHARGE_LIMITER),
            Self::FanControl => request.contains(Request::FAN_CONTROL),
        }
    }
}

#[derive(Debug)]
pub struct Failure {
    pub extra: Extra,
    pub error: DeviceError,
}

struct Extras {
    request: Request,
    failures: Vec<Failure>,
}

impl Extras {
    /// None where nothing asked for `extra`, where the board has no device to
    /// ask, where the read failed, and once the daemon has not answered.
    async fn read<T>(
        &mut self,
        extra: Extra,
        read: Option<impl Future<Output = DeviceResult<T>>>,
    ) -> Option<T> {
        if !extra.requested(self.request) || self.unreachable() {
            return None;
        }
        match read?.await {
            Ok(value) => Some(value),
            Err(error) => {
                self.failures.push(Failure { extra, error });
                None
            }
        }
    }

    /// A daemon that left one call unanswered leaves every later call waiting
    /// as long.
    fn unreachable(&self) -> bool {
        self.failures
            .iter()
            .any(|failure| matches!(failure.error, DeviceError::Unreachable(_)))
    }
}

async fn battery_column<C: BatteryControl>(
    extras: &mut Extras,
    controls: &Controls<C>,
) -> (
    Option<BatteryInfo>,
    Option<BatteryCondition>,
    Option<ChargeLimiter>,
) {
    let battery = controls.battery.as_ref();
    let info = extras.read(Extra::Battery, battery.map(|b| b.read())).await;
    let condition = extras
        .read(
            Extra::Condition,
            battery
                .filter(|b| b.has(BatteryFeature::Condition))
                .map(|b| b.condition()),
        )
        .await;
    let charging = info
        .as_ref()
        .is_some_and(|info| info.state.flow == ChargeFlow::Charging);
    let charge_limiter = extras
        .read(
            Extra::ChargeLimiter,
            battery.filter(|_| charging).map(|b| b.charge_limiter()),
        )
        .await;
    (info, condition, charge_limiter)
}

async fn extender_column<C: BatteryControl>(
    extras: &mut Extras,
    controls: &Controls<C>,
) -> Option<ExtenderReading> {
    let battery = controls
        .battery
        .as_ref()
        .filter(|b| b.has(BatteryFeature::Extender));
    let state = extras
        .read(Extra::Extender, battery.map(|b| b.extender()))
        .await;
    let charge_limit = extras
        .read(Extra::ChargeLimit, battery.map(|b| b.charge_limit()))
        .await;
    Some(ExtenderReading {
        state: state?,
        charge_limit: charge_limit?,
    })
}

async fn chassis_column<C: ChassisControl>(
    extras: &mut Extras,
    controls: &Controls<C>,
) -> (Option<ChassisState>, Option<DeckState>) {
    let chassis_control = controls.chassis.as_ref();
    let chassis = extras
        .read(Extra::Chassis, chassis_control.map(|c| c.read()))
        .await;
    let deck = extras
        .read(
            Extra::Deck,
            chassis_control
                .filter(|c| c.has(ChassisFeature::Deck))
                .map(|c| c.deck_state()),
        )
        .await;
    (chassis, deck)
}

async fn thermal_column<C: ThermalControl>(
    extras: &mut Extras,
    controls: &Controls<C>,
) -> (
    Option<ThermalState>,
    Option<Vec<Thresholds>>,
    Option<Vec<FanDuty>>,
    Option<Throttle>,
    Option<FanControl>,
) {
    let thermal_control = controls.thermal.as_ref();
    let thermal = extras
        .read(Extra::Thermal, thermal_control.map(|t| t.read()))
        .await;
    let thresholds = extras
        .read(
            Extra::Thresholds,
            thermal_control
                .filter(|t| t.has(ThermalFeature::Thresholds))
                .map(|t| t.thresholds()),
        )
        .await;
    let fan_duties = extras
        .read(
            Extra::FanDuty,
            thermal_control
                .filter(|t| t.has(ThermalFeature::FanDuty))
                .map(|t| t.fan_duties()),
        )
        .await;
    let throttle = extras
        .read(
            Extra::Throttle,
            thermal_control
                .filter(|t| t.has(ThermalFeature::Throttle))
                .map(|t| t.throttle()),
        )
        .await;
    let fan_control = extras
        .read(
            Extra::FanControl,
            thermal_control
                .filter(|t| t.has(ThermalFeature::FanControl))
                .map(|t| t.fan_control()),
        )
        .await;
    (thermal, thresholds, fan_duties, throttle, fan_control)
}

/// Reads what `request` asks for, and hands back the extras that failed. A
/// device the board does not have, or an extra its device does not offer, is
/// not a failure: its field arrives as None, as one nothing asked for does. The
/// charge limiter alone arrives as [`ChargeLimiter::Unclear`] where the pack
/// charges and does not offer it, None there being a read that missed.
pub async fn read<C>(controls: &Controls<C>, request: Request) -> (Reading, Vec<Failure>)
where
    C: BatteryControl
        + ChargingLedControl
        + ChassisControl
        + PortsControl
        + PrivacySwitchesControl
        + ThermalControl
        + UsbControl,
{
    let mut extras = Extras {
        request,
        failures: Vec::new(),
    };
    let (info, condition, charge_limiter) = battery_column(&mut extras, controls).await;
    // Asked of the ports control rather than the pack's: a board can have
    // one and not the other.
    let ports = extras
        .read(Extra::Ports, controls.ports.as_ref().map(|p| p.read()))
        .await;
    let (chassis, deck) = chassis_column(&mut extras, controls).await;
    let privacy_switches = extras
        .read(
            Extra::PrivacySwitches,
            controls.privacy_switches.as_ref().map(|s| s.read()),
        )
        .await;
    let extender = extender_column(&mut extras, controls).await;
    let usb = extras
        .read(Extra::Usb, controls.usb.as_ref().map(|u| u.read()))
        .await;
    let charging_led_side = extras
        .read(
            Extra::ChargingLedSide,
            controls
                .charging_led
                .as_ref()
                .filter(|l| l.has(ChargingLedFeature::Side))
                .map(|l| l.side()),
        )
        .await;
    let (thermal, thresholds, fan_duties, throttle, fan_control) =
        thermal_column(&mut extras, controls).await;
    let reading = Reading {
        info,
        condition,
        charge_limiter,
        ports,
        chassis,
        deck,
        privacy_switches,
        extender,
        usb,
        charging_led_side,
        thermal,
        thresholds,
        fan_duties,
        throttle,
        fan_control,
    };
    (reading, extras.failures)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use frameguin_contract::{ChargeFlow, ChargeLimiter, DeviceError, FanControl};

    use super::{Extra, Request, read};
    use crate::control::Controls;
    use crate::testing::{Machine, ready};

    fn detected() -> (Rc<Machine>, Controls<Machine>) {
        let machine = Machine::new();
        let controls = ready(Controls::detect(&machine)).unwrap();
        (machine, controls)
    }

    #[test]
    fn merging_requests_preserves_each_extra_independently() {
        let empty = Request::EMPTY;
        let requests = [
            Request::BATTERY,
            Request::CONDITION,
            Request::PORTS,
            Request::CHASSIS,
            Request::DECK,
            Request::PRIVACY_SWITCHES,
            Request::EXTENDER,
            Request::USB,
            Request::CHARGING_LED_SIDE,
            Request::THERMAL,
            Request::THRESHOLDS,
            Request::FAN_DUTY,
            Request::THROTTLE,
            Request::CHARGE_LIMITER,
            Request::FAN_CONTROL,
        ];
        assert_eq!(empty.with(empty), empty);
        for request in requests {
            assert_eq!(empty.with(request), request);
            assert_eq!(request.with(empty), request);
            assert_eq!(request.with(request), request);
        }
    }

    #[test]
    fn merging_requests_keeps_the_extras_from_both_views() {
        let left = Request::BATTERY
            .with(Request::PORTS)
            .with(Request::DECK)
            .with(Request::EXTENDER)
            .with(Request::CHARGING_LED_SIDE)
            .with(Request::THRESHOLDS);
        let right = Request::CONDITION
            .with(Request::CHASSIS)
            .with(Request::PRIVACY_SWITCHES)
            .with(Request::USB)
            .with(Request::THERMAL)
            .with(Request::FAN_DUTY)
            .with(Request::THROTTLE)
            .with(Request::CHARGE_LIMITER)
            .with(Request::FAN_CONTROL);
        let both = left.with(right);
        assert_eq!(right.with(left), both);
        assert!(both.contains(left));
        assert!(both.contains(right));
    }

    #[test]
    fn nothing_requested_reads_nothing() {
        let (_, controls) = detected();
        let (reading, failures) = ready(read(&controls, Request::EMPTY));
        assert!(reading.info.is_none());
        assert!(reading.ports.is_none());
        assert!(reading.chassis.is_none());
        assert!(failures.is_empty());
    }

    #[test]
    fn a_requested_extra_arrives_and_the_rest_do_not() {
        let (_, controls) = detected();
        let (reading, failures) = ready(read(&controls, Request::BATTERY));
        assert!(reading.info.is_some());
        assert!(reading.charge_speeds().is_some());
        assert!(reading.chassis.is_none());
        assert!(failures.is_empty());
    }

    #[test]
    fn a_failed_extra_is_reported_and_arrives_as_none() {
        let (machine, controls) = detected();
        machine.chassis.fail(DeviceError::Failed("no reply".into()));
        let (reading, failures) = ready(read(&controls, Request::BATTERY.with(Request::CHASSIS)));
        assert!(reading.info.is_some());
        assert!(reading.chassis.is_none());
        let failed: Vec<Extra> = failures.iter().map(|f| f.extra).collect();
        assert_eq!(failed, [Extra::Chassis]);
    }

    #[test]
    fn an_unreachable_daemon_stops_the_reads_after_it() {
        let (machine, controls) = detected();
        machine
            .battery
            .fail(DeviceError::Unreachable("gone".into()));
        let request = Request::BATTERY
            .with(Request::CHASSIS)
            .with(Request::PRIVACY_SWITCHES);
        let (reading, failures) = ready(read(&controls, request));
        assert!(reading.chassis.is_none());
        assert!(reading.privacy_switches.is_none());
        let failed: Vec<Extra> = failures.iter().map(|f| f.extra).collect();
        assert_eq!(failed, [Extra::Battery]);
    }

    #[test]
    fn an_extra_the_device_does_not_offer_is_not_read() {
        let (_, controls) = detected();
        let request = Request::BATTERY
            .with(Request::CONDITION)
            .with(Request::EXTENDER);
        let (reading, failures) = ready(read(&controls, request));
        assert!(reading.info.is_some());
        assert!(reading.condition.is_none());
        assert!(reading.extender.is_none());
        assert!(failures.is_empty());
    }

    #[test]
    fn the_charge_limiter_is_unclear_where_the_battery_does_not_offer_it() {
        let (_, controls) = detected();
        let (reading, failures) = ready(read(&controls, Request::CHARGE_LIMITER));
        assert_eq!(reading.charge_limiter, Some(ChargeLimiter::Unclear));
        assert!(failures.is_empty());

        let machine = Machine::new();
        machine.limiter.set(Some(ChargeLimiter::Charger));
        machine.flow.set(ChargeFlow::Charging);
        let controls = ready(Controls::detect(&machine)).unwrap();
        let (reading, failures) = ready(read(&controls, Request::CHARGE_LIMITER));
        assert_eq!(reading.charge_limiter, Some(ChargeLimiter::Charger));
        assert!(failures.is_empty());
    }

    #[test]
    fn the_charge_limiter_is_not_read_while_the_pack_is_not_charging() {
        let machine = Machine::new();
        machine.limiter.set(Some(ChargeLimiter::Charger));
        let controls = ready(Controls::detect(&machine)).unwrap();
        for flow in [ChargeFlow::Idle, ChargeFlow::Discharging] {
            machine.flow.set(flow);
            let (reading, _) = ready(read(&controls, Request::CHARGE_LIMITER));
            assert_eq!(reading.charge_limiter, None);
        }
    }

    #[test]
    fn an_extender_is_read_only_with_the_charge_limit_it_is_weighed_against() {
        let machine = Machine::new();
        machine.extender.set(true);
        let controls = ready(Controls::detect(&machine)).unwrap();
        let (reading, failures) = ready(read(&controls, Request::EXTENDER));
        assert_eq!(
            reading.extender.map(|extender| extender.charge_limit),
            Some(100)
        );
        assert!(failures.is_empty());

        machine
            .charge_limit
            .fail(DeviceError::Failed("no reply".into()));
        let (reading, failures) = ready(read(&controls, Request::EXTENDER));
        assert!(reading.extender.is_none());
        let failed: Vec<Extra> = failures.iter().map(|f| f.extra).collect();
        assert_eq!(failed, [Extra::ChargeLimit]);
    }

    #[test]
    fn the_extender_brings_the_battery_block() {
        let (_, controls) = detected();
        let (reading, _) = ready(read(&controls, Request::EXTENDER));
        assert!(reading.info.is_some());
    }

    #[test]
    fn the_temperatures_are_read_without_the_thresholds_unless_asked() {
        let (_, controls) = detected();
        let (reading, failures) = ready(read(&controls, Request::THERMAL));
        assert_eq!(reading.thermal.unwrap().fans[0].rpm, 2400);
        assert!(reading.thresholds.is_none());
        assert!(failures.is_empty());
    }

    #[test]
    fn the_thresholds_arrive_when_asked() {
        let (_, controls) = detected();
        let (reading, _) = ready(read(&controls, Request::THRESHOLDS));
        assert_eq!(reading.thresholds.unwrap()[0].high, Some(361));
        assert!(reading.thermal.is_none());
    }

    #[test]
    fn the_fan_duties_arrive_when_asked() {
        let (_, controls) = detected();
        let (reading, _) = ready(read(&controls, Request::FAN_DUTY));
        assert_eq!(reading.fan_duties.unwrap()[0].percent, 45);
        assert!(reading.thermal.is_none());
    }

    #[test]
    fn the_fan_setting_in_force_arrives_when_asked() {
        let (machine, controls) = detected();
        machine.fan_control.replace(FanControl::Fixed(60));
        let (reading, _) = ready(read(&controls, Request::FAN_CONTROL));
        assert_eq!(reading.fan_control, Some(FanControl::Fixed(60)));
        assert!(reading.thermal.is_none());
        machine.fan_control.replace(FanControl::Auto);
        let (reading, _) = ready(read(&controls, Request::FAN_CONTROL));
        assert_eq!(reading.fan_control, Some(FanControl::Auto));
    }

    #[test]
    fn fans_that_cannot_be_set_are_not_asked_who_drives_them() {
        let machine = Machine::new();
        machine.fan_control_offered.set(false);
        let controls = ready(Controls::detect(&machine)).unwrap();
        let (reading, failures) = ready(read(&controls, Request::FAN_CONTROL));
        assert!(reading.fan_control.is_none());
        assert!(failures.is_empty());
    }

    #[test]
    fn a_device_without_the_fan_duty_feature_is_not_asked_for_it() {
        let machine = Machine::new();
        machine.fan_duty.set(false);
        let controls = ready(Controls::detect(&machine)).unwrap();
        let (reading, failures) = ready(read(&controls, Request::THERMAL.with(Request::FAN_DUTY)));
        assert!(reading.thermal.is_some());
        assert!(reading.fan_duties.is_none());
        assert!(failures.is_empty());
    }

    #[test]
    fn a_device_without_the_thresholds_feature_is_not_asked_for_them() {
        let machine = Machine::new();
        machine.thresholds.set(false);
        let controls = ready(Controls::detect(&machine)).unwrap();
        let (reading, failures) =
            ready(read(&controls, Request::THERMAL.with(Request::THRESHOLDS)));
        assert!(reading.thermal.is_some());
        assert!(reading.thresholds.is_none());
        assert!(failures.is_empty());
    }
}
