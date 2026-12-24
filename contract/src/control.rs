//! One trait per device, one async fn per operation: what a device asks of
//! the hardware, and what three implementations answer — `frameguin_hardware`'s
//! device, which touches the machine; `frameguin_wire`'s `Bus`, which calls
//! the daemon over the bus; and a test's stub. A device holds only its own trait, so a stub
//! implements one and a device cannot reach past its column. `BoardControl`
//! is no device's: it answers which machine the devices are on.
//!
//! `async` for the bus, where every call is; the direct implementation never
//! pends. No `Send` bound — the app's implementor lives on one thread — and
//! a server awaiting the direct one checks its future's `Send` from the
//! concrete type.

use crate::error::DeviceResult;
use crate::fan_curve::{CurveSetting, FanCurve};
use crate::vocabulary::{
    Attached, BatteryCondition, BatteryFeature, BatteryInfo, Board, ChargeCurrentLimit,
    ChargeLimiter, ChargingLedFeature, ChargingLedSide, ChassisFeature, ChassisState, ClickForce,
    DeckMode, DeckState, EcLog, ExtenderState, FanDuty, PortSet, PortState, PowerLedFeature,
    PowerLedLevel, PrivacyState, ThermalFeature, ThermalLayout, ThermalState, Thresholds, Throttle,
};

/// The machine every device is on; fixed for the implementor's run.
pub trait BoardControl {
    async fn board(&self) -> DeviceResult<Board>;
}

pub trait TouchpadControl {
    async fn haptic_intensity(&self) -> DeviceResult<u8>;
    async fn set_haptic_intensity(&self, percent: u8) -> DeviceResult<()>;
    async fn click_force(&self) -> DeviceResult<ClickForce>;
    async fn set_click_force(&self, force: ClickForce) -> DeviceResult<()>;
}

/// The touch panel, named for the panel rather than for the way it is
/// reached, which differs by machine and is the device's business alone:
/// this end asks whether touch is on, never how it is switched.
pub trait TouchscreenControl {
    /// Whether the panel is reporting: the hardware's own account where the
    /// route keeps one, the device's record of its last write where not — so
    /// a value some other writer, or a boot, put there arrives the same way.
    async fn enabled(&self) -> DeviceResult<bool>;
    async fn set_enabled(&self, enabled: bool) -> DeviceResult<()>;
}

/// The power button LED: a level, and the percentage the EC holds for it.
pub trait PowerLedControl {
    /// The percentage and the level it belongs to. The level can be `Custom`,
    /// which the EC reports after any raw percentage write, or `Off`, which
    /// the EC cannot report at all — it is the host holding the LED, and
    /// the percentage beside it is what the EC will light it at when the
    /// host lets go. The percentage is 0 beside `High` where no level was
    /// ever written.
    async fn brightness(&self) -> DeviceResult<(u8, PowerLedLevel)>;
    /// Every level this board has, `Custom` included where a percentage
    /// can be written; fixed for the device's run.
    async fn levels(&self) -> DeviceResult<Vec<PowerLedLevel>>;
    async fn set_level(&self, level: PowerLedLevel) -> DeviceResult<()>;
    async fn set_brightness(&self, percent: u8) -> DeviceResult<()>;
    /// What this LED offers past its levels; fixed for the device's run.
    async fn features(&self) -> DeviceResult<Vec<PowerLedFeature>>;
    /// Offered only under [`PowerLedFeature::FingerprintBlink`]: whether
    /// the LED blinks while a fingerprint reader waits for a finger. A
    /// policy the daemon carries out while it runs, kept across its
    /// restarts; a blink never changes what [`Self::brightness`] answers.
    async fn fingerprint_blink(&self) -> DeviceResult<bool>;
    /// Offered only under [`PowerLedFeature::FingerprintBlink`]. Off ends
    /// a blink in progress, handing the LED back as it was.
    async fn set_fingerprint_blink(&self, enabled: bool) -> DeviceResult<()>;
}

/// The charge indicator: on while the EC's policy drives it, off while the
/// host holds it dark.
pub trait ChargingLedControl {
    async fn enabled(&self) -> DeviceResult<bool>;
    /// Off also silences every fault the EC signals on this LED.
    async fn set_enabled(&self, enabled: bool) -> DeviceResult<()>;
    /// What this LED offers past its switch; fixed for the device's run.
    async fn features(&self) -> DeviceResult<Vec<ChargingLedFeature>>;
    /// Offered only under [`ChargingLedFeature::Side`]. `Neither` while the
    /// LED is held dark, whatever the sides' enables say.
    async fn side(&self) -> DeviceResult<ChargingLedSide>;
}

/// The machine's USB-C ports: one device answering for all of them, since
/// what a caller wants is the set — which port is charging is a fact about
/// the set and not about any one port.
///
/// What a port does is negotiated between its controller and whatever is
/// plugged in; whether the controller has the port enabled at all is the one
/// thing here this app sets.
pub trait PortsControl {
    /// Every port the EC answers for, in its own port order. Their number is
    /// fixed for the device's run.
    async fn ports(&self) -> DeviceResult<Vec<PortState>>;
    /// The ports [`PortsControl::set_enabled`] is offered for; fixed for the
    /// device's run.
    async fn switchable(&self) -> DeviceResult<PortSet>;
    /// Refuses turning a port off wherever its [`PortMask::refusal`] is
    /// set, weighed afresh at the write. A port turned off stays off through
    /// a host reboot.
    ///
    /// [`PortMask::refusal`]: crate::PortMask::refusal
    async fn set_enabled(&self, port: u8, enabled: bool) -> DeviceResult<()>;
}

pub trait ChassisControl {
    async fn state(&self) -> DeviceResult<ChassisState>;
    /// What this chassis offers past its switch; fixed for the device's run.
    async fn features(&self) -> DeviceResult<Vec<ChassisFeature>>;
    /// Offered only under [`ChassisFeature::Deck`].
    async fn deck_state(&self) -> DeviceResult<DeckState>;
    /// Offered only under [`ChassisFeature::Deck`]. Writes nothing where
    /// the deck's state already answers for `mode`.
    async fn set_deck_mode(&self, mode: DeckMode) -> DeviceResult<()>;
    /// Offered only under [`ChassisFeature::Deck`]. Cuts the deck's power
    /// and leaves it in [`DeckMode::Automatic`], whatever mode it was in.
    async fn reset_deck(&self) -> DeviceResult<()>;
}

pub trait PrivacySwitchesControl {
    async fn switches(&self) -> DeviceResult<PrivacyState>;
}

/// Read-only, and fixed for as long as the host is up.
pub trait EcLogControl {
    async fn log(&self) -> DeviceResult<EcLog>;
}

/// The fan follows the EC's own curve, of which only the start can be set.
pub trait ThermalControl {
    /// What this device offers past its sensors and fans; fixed for the
    /// device's run.
    async fn features(&self) -> DeviceResult<Vec<ThermalFeature>>;
    /// Every sensor and fan present at detection; fixed for the device's run.
    async fn layout(&self) -> DeviceResult<ThermalLayout>;
    async fn state(&self) -> DeviceResult<ThermalState>;
    /// Offered only under [`ThermalFeature::Thresholds`]: a host command per
    /// sensor, re-read on each call since `framework_tool` can rewrite them.
    async fn thresholds(&self) -> DeviceResult<Vec<Thresholds>>;
    /// Offered only under [`ThermalFeature::FanDuty`]: a host command per
    /// fan.
    async fn fan_duties(&self) -> DeviceResult<Vec<FanDuty>>;
    /// Offered only under [`ThermalFeature::Throttle`]: one host command.
    async fn throttle(&self) -> DeviceResult<Throttle>;
    /// Offered only under [`ThermalFeature::FanStart`]: how many degrees later
    /// the fan starts than the firmware has it, and None where the EC holds
    /// starts no shift gives, as another tool or a write that failed midway
    /// leaves them.
    async fn fan_shift(&self) -> DeviceResult<Option<i16>>;
    async fn set_fan_shift(&self, degrees: i16) -> DeviceResult<()>;
    /// Offered only under [`ThermalFeature::FanCurve`]: whether the daemon
    /// runs the fan along a curve, and the curve last set. The fan start
    /// stays in the EC either way, for the EC to run the fan by whenever the
    /// daemon does not.
    async fn fan_curve(&self) -> DeviceResult<CurveSetting>;
    /// A curve has the daemon run the fan along it from now on, refused where
    /// [`FanCurve::check`] refuses it; None hands the fan back to the EC and
    /// keeps the curve. The EC still throttles and shuts down on its own
    /// thresholds while a curve runs.
    async fn set_fan_curve(&self, curve: Option<FanCurve>) -> DeviceResult<()>;
}

/// What is plugged straight into the machine's USB root ports. Read-only,
/// and no board's layout: which socket a root port reaches is the reader's.
pub trait UsbControl {
    async fn attached(&self) -> DeviceResult<Vec<Attached>>;
}

/// The battery: the pack the EC's block answers for, and the charger that
/// shapes what goes into it.
pub trait BatteryControl {
    /// One walk of the EC's block. The charge is the one value here that
    /// changes without anyone setting it, so a caller showing it re-reads.
    async fn info(&self) -> DeviceResult<BatteryInfo>;
    /// What the pack says about itself, offered only under
    /// [`BatteryFeature::Condition`]: a transfer per cell plus two, to a
    /// device the EC is also driving.
    async fn condition(&self) -> DeviceResult<BatteryCondition>;
    /// What this battery offers past its block; fixed for the device's run.
    async fn features(&self) -> DeviceResult<Vec<BatteryFeature>>;
    async fn charge_limit(&self) -> DeviceResult<u8>;
    /// True when the hardware was written; false when the value was found
    /// already in place and left alone.
    async fn set_charge_limit(&self, percent: u8) -> DeviceResult<bool>;
    /// The EC cannot be asked what it holds, so this is what was last
    /// written, and reports no limit once the EC has restarted and dropped
    /// the value — or will not say whether it has.
    async fn charge_current_limit(&self) -> DeviceResult<ChargeCurrentLimit>;
    /// Returns whether the hardware was written, as `set_charge_limit` does.
    async fn set_charge_current_limit(&self, limit: ChargeCurrentLimit) -> DeviceResult<bool>;
    /// Offered only under [`BatteryFeature::Extender`].
    async fn extender(&self) -> DeviceResult<ExtenderState>;
    /// Offered only under [`BatteryFeature::ChargeLimiter`].
    async fn charge_limiter(&self) -> DeviceResult<ChargeLimiter>;
}
