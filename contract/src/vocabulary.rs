//! The numbers and records both ends spell.
//!
//! A *string* the two ends disagree about — a feature, a level, a click
//! force — reaches the receiver as a value that is well-formed and
//! meaningless, and naming those strings as types moves that drift to
//! compile time. A number both ends must simply agree on belongs here for
//! the same reason, and fails more quietly still: the receiver accepts it
//! and acts on it.
//!
//! An enum whose variants carry nothing serializes as `s`, so the wire format
//! is the plain string the variant is named after. zvariant encodes an enum's
//! fields only where every variant carries the same ones.

use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};
use zvariant::{Type, Value};

use crate::error::DeviceError;

/// The DMI `sys_vendor` of the hardware this is for.
pub const VENDOR: &str = "Framework";

/// What the EC clamps every requested charge current against. A limit is
/// never zero, which would stop charging altogether.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "au")]
#[serde(from = "Option<NonZeroU32>", into = "Option<NonZeroU32>")]
pub enum ChargeCurrentLimit {
    NoLimit,
    /// In mA.
    Limit(NonZeroU32),
}

impl From<Option<NonZeroU32>> for ChargeCurrentLimit {
    fn from(milliamps: Option<NonZeroU32>) -> Self {
        milliamps.map_or(Self::NoLimit, Self::Limit)
    }
}

impl ChargeCurrentLimit {
    #[must_use]
    pub const fn milliamps(self) -> Option<NonZeroU32> {
        match self {
            Self::NoLimit => None,
            Self::Limit(milliamps) => Some(milliamps),
        }
    }
}

impl From<ChargeCurrentLimit> for Option<NonZeroU32> {
    fn from(limit: ChargeCurrentLimit) -> Self {
        limit.milliamps()
    }
}

/// The lowest charge limit `SetChargeLimit` accepts, and so a slider's
/// floor. Spelled here because both ends must agree on it and neither can
/// see the other's copy.
pub const MIN_CHARGE_LIMIT: u8 = 20;

/// The highest charge limit `SetChargeLimit` accepts, and the one the EC
/// treats as no ceiling. Spelled here because both ends must agree on it.
pub const NO_CHARGE_LIMIT: u8 = 100;

/// The lowest power LED brightness `SetBrightness` accepts, and so a slider's
/// floor: the EC refuses 0, which would let the host put the indicator out.
pub const MIN_POWER_LED_BRIGHTNESS: u8 = 1;

/// Every intensity `SetHapticIntensity` accepts. The touchpad firmware
/// implements five steps rather than the 0-100 its HID descriptor advertises,
/// and this is the one control whose legal arguments the app cannot look up
/// for itself — the crate that knows them is the one it must not link.
pub const HAPTIC_INTENSITY_LEVELS: [u8; 5] = [0, 25, 50, 75, 100];

/// Which Framework board a machine is, as `hardware` settles it from the
/// DMI strings.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum Platform {
    Laptop13Gen11,
    Laptop13Gen12,
    Laptop13Gen13,
    Laptop13Ultra1,
    Laptop13Amd7040,
    Laptop13AmdAi300,
    Laptop13ProUltra3,
    Laptop12Gen13,
    Laptop12Core3,
    Laptop16Amd7040,
    Laptop16AmdAi300,
    DesktopAmdAiMax300,
    DesktopAmdAiMax400,
    /// Any machine that is not this hardware, and any Framework board this
    /// build does not list.
    #[default]
    Unknown,
}

/// The machine a board is a generation of, derived from a [`Platform`] and
/// never carried over the bus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Series {
    Laptop13,
    Laptop12,
    Laptop16,
    Desktop,
}

impl Platform {
    /// The set as `hardware` scans it to turn a DMI product name back into
    /// a board.
    pub const ALL: [Self; 14] = [
        Self::Laptop13Gen11,
        Self::Laptop13Gen12,
        Self::Laptop13Gen13,
        Self::Laptop13Ultra1,
        Self::Laptop13Amd7040,
        Self::Laptop13AmdAi300,
        Self::Laptop13ProUltra3,
        Self::Laptop12Gen13,
        Self::Laptop12Core3,
        Self::Laptop16Amd7040,
        Self::Laptop16AmdAi300,
        Self::DesktopAmdAiMax300,
        Self::DesktopAmdAiMax400,
        Self::Unknown,
    ];

    /// None for [`Platform::Unknown`], which belongs to no machine.
    #[must_use]
    pub const fn series(self) -> Option<Series> {
        match self {
            Self::Laptop13Gen11
            | Self::Laptop13Gen12
            | Self::Laptop13Gen13
            | Self::Laptop13Ultra1
            | Self::Laptop13Amd7040
            | Self::Laptop13AmdAi300
            | Self::Laptop13ProUltra3 => Some(Series::Laptop13),
            Self::Laptop12Gen13 | Self::Laptop12Core3 => Some(Series::Laptop12),
            Self::Laptop16Amd7040 | Self::Laptop16AmdAi300 => Some(Series::Laptop16),
            Self::DesktopAmdAiMax300 | Self::DesktopAmdAiMax400 => Some(Series::Desktop),
            Self::Unknown => None,
        }
    }
}

/// What a battery offers past the block every pack answers with, each a
/// separate question of the hardware: the pack's own report over the EC's
/// passthrough, the two limits the charger takes, the extender's state, and
/// what limits the charge rate.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum BatteryFeature {
    /// What the pack says about itself past the EC's summary of it — its
    /// temperature, its cell voltages, and the alarms it is raising. One name
    /// for all three: they are the same device over the same transport,
    /// reached by the same passthrough, so a pack answering for one answers
    /// for the others.
    Condition,
    ChargeLimit,
    ChargeCurrentLimit,
    Extender,
    ChargeLimiter,
}

/// What holds the charge rate where it is.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ChargeLimiter {
    /// The supply gives no more, the machine drawing from it first.
    Charger,
    /// The charge current limit, below what the pack asks for.
    ChargeSpeed,
    /// The pack takes no more.
    Battery,
    /// The pack is not charging, or nothing read explains its rate.
    Unclear,
}

/// How far the EC's battery extender has lowered the window it holds a
/// charged pack in.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ExtenderStage {
    /// Stage 0: before the first stage, from the EC's start or after a reset.
    Inactive,
    First,
    Second,
}

/// Framework's battery extender as the EC reports it.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct ExtenderState {
    pub enabled: bool,
    pub stage: ExtenderStage,
    /// Days from the EC's start or the last reset to the first stage.
    pub trigger_days: u16,
    /// Seconds left until the first stage, and None where no countdown runs.
    pub first_stage_seconds: Option<u32>,
    /// Minutes continuously off the charger that return the extender to
    /// [`ExtenderStage::Inactive`] and restart its countdown.
    pub reset_minutes: u16,
    /// Seconds left until a reset, and None where none is pending. A charger
    /// attached holds it at the whole of `reset_minutes`, the EC setting it
    /// back every second.
    pub reset_seconds: Option<u32>,
    /// The state-of-charge window the EC's sustainer holds the pack in, and
    /// None while it is off.
    pub held: Option<(u8, u8)>,
}

/// Something wrong with the pack, as the pack itself judges it — named rather
/// than left as the bit it is decoded from, the same reason [`ChargeFlow`] is
/// a name.
///
/// Only the two the gauge raises for a fault. Its status word carries four
/// more that read like warnings and are not: the terminate-charge and
/// terminate-discharge alarms are how a pack asks for charging or discharging
/// to end, which it does at every full charge and every empty one — the
/// datasheet counts "valid charge terminations" as a lifetime statistic. The
/// remaining-time and remaining-capacity alarms fire against thresholds the
/// host sets, which on a laptop is the desktop's job and not this app's. And
/// the fully-charged, fully-discharged, discharging and initialized bits are
/// states rather than alarms — the EC's own console prints them as a separate
/// group, and the charge percentage says all four better.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum BatteryAlarm {
    /// Charged past what the pack considers safe.
    OverCharged,
    OverTemperature,
    /// The pack asking that charging *and* discharging both stop, which it
    /// does for a safety alert, a permanent failure, or a pack reporting
    /// itself absent.
    ///
    /// Derived from two bits rather than read from one, and sound because the
    /// two cannot both be raised by ordinary operation: each is set routinely
    /// only from the gauge's own termination logic, one of which requires the
    /// pack to be charging and the other to be discharging. Together they
    /// leave no reading but a fault — and they are the only sight this
    /// interface has of the over-current and under-voltage faults, which the
    /// two alarms above do not cover.
    SafetyFault,
}

/// What the pack reports about itself that the EC's block does not carry.
///
/// Every part of it comes from the pack over the EC's I2C passthrough, in one
/// call because one reader wants them together and each transfer is a message
/// to a device the EC is also driving.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct BatteryCondition {
    /// Each cell's terminal voltage in mV, in the order the pack numbers them.
    /// What these are worth is the spread between them: the EC publishes only
    /// the pack total, which stays healthy-looking while one cell drifts.
    pub cell_millivolts: Vec<u32>,
    /// Empty on a pack raising none, which is the ordinary case.
    pub alarms: Vec<BatteryAlarm>,
    /// The pack's own temperature in tenths of a degree Celsius, which is the
    /// resolution its sensor works in — whole degrees would be this end
    /// rounding away what the pack measured. The EC polls this same sensor and
    /// republishes it whole into its thermal array; read here first-hand, it
    /// is current rather than last-polled, and answers on boards whose EC does
    /// not relay it.
    pub decicelsius: i16,
}

/// What the pack is doing, which is not the same question as what the EC's
/// battery flags answer: the EC's discharging flag is set whenever the pack
/// is not being charged, a full battery on a connected charger included.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ChargeFlow {
    Charging,
    /// Running the machine, which is what a pack does with no charger
    /// attached.
    Discharging,
    /// A charger attached and nothing going into the pack — where one held
    /// at its ceiling, or simply full, rests.
    Idle,
}

/// What the EC says about the pack right now. The direction arrives as a
/// name rather than as the flag byte it is decoded from, for the reason
/// every other vocabulary here is a name: the process that must not link the
/// EC library has no business knowing its bit layout.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct BatteryState {
    /// Charge as a share of the pack's last full charge, which is what the
    /// EC measures it against — so it reaches 100% on a pack whose capacity
    /// has faded well below its design one.
    pub percent: u8,
    pub flow: ChargeFlow,
    /// How fast charge is moving, in mA, and 0 when nothing is. Unsigned in
    /// both directions — `flow` is what gives it a sign.
    pub milliamps: u32,
    /// The pack's terminal voltage in mV, as read in the same moment as the
    /// rate. It sags under load and rises towards the end of a charge, so the
    /// power a rate carries has to be taken against this reading rather than
    /// against the pack's nominal voltage.
    pub millivolts: u32,
}

/// What the EC's memmap battery block says about the pack's charge and wear,
/// for a reader looking at the pack itself rather than at the controls that
/// shape it; what names and rates the pack is fixed for the run, and is its
/// part's [`Identity`] instead.
/// The block is fetched whole or not at all, and [`BatteryState`] — its moving
/// part — is what a caller showing only a charge takes out of it. Carried as
/// that struct rather than restated as fields, so a report and the row above
/// it cannot come from two different moments.
///
/// What the pack says about *itself* is deliberately absent — its temperature,
/// its cells, its alarms. Those are reached over the EC's I2C passthrough
/// rather than read from this block, cost a transfer apiece, and are asked for
/// separately under [`BatteryFeature::Condition`].
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct BatteryInfo {
    pub state: BatteryState,
    /// What the pack holds now, in mAh.
    pub remaining_capacity: u32,
    /// What it last charged to in full, in mAh, and the denominator behind
    /// `state.percent`. It falls as the pack ages, which is what lets a pack
    /// read 100% while holding less than it once did.
    pub last_full_capacity: u32,
    /// What it was built to hold, in mAh. Taken against `last_full_capacity`
    /// it is the pack's wear.
    pub design_capacity: u32,
    /// The pack's nominal voltage in mV — what it is rated at, where
    /// `state.millivolts` is what it reads now.
    pub design_millivolts: u32,
    /// The pack's own count where it answers, and the EC's published copy
    /// otherwise — which is a floor rather than a reading, being frozen at
    /// whenever the EC last initialized the battery.
    pub cycle_count: u32,
    /// Whether a charger is attached, which `state.flow` does not settle: one
    /// too weak to cover the machine leaves the pack making up the
    /// difference, and that reads as discharging with a charger plugged in.
    pub charger_connected: bool,
    /// The EC's own low-charge alarm — its threshold, not one this app picks.
    pub critical: bool,
}

/// Power button LED levels.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum PowerLedLevel {
    Auto,
    High,
    Medium,
    Low,
    UltraLow,
    /// Dark, and the only level the EC is not driving — the LED belongs to
    /// the host while it holds. Setting any other level is what gives it
    /// back, so there is no separate way to switch the LED on.
    Off,
    /// Get-only. The EC reports it after a raw percentage write and rejects
    /// it as a setting, so a caller reaches it by writing a percentage.
    Custom,
}

impl PowerLedLevel {
    /// Every level, in no order worth reading. Auto, Off and Custom sit on no
    /// scale of brightness, so any run through them is a display choice: what
    /// a level means is this crate's business, where its row sits is the
    /// front-end's.
    pub const ALL: [Self; 7] = [
        Self::Auto,
        Self::High,
        Self::Medium,
        Self::Low,
        Self::UltraLow,
        Self::Off,
        Self::Custom,
    ];

    /// Whether a setter takes this level: Custom is the EC's name for a
    /// percentage no other level matches, never a level it can be sent.
    #[must_use]
    pub const fn is_settable(self) -> bool {
        !matches!(self, Self::Custom)
    }

    /// The level's name, spelled as it travels on the wire.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
            Self::UltraLow => "ultra-low",
            Self::Off => "off",
            Self::Custom => "custom",
        }
    }

    /// The inverse of [`Self::name`].
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.name() == name)
    }
}

/// What the power button LED offers past its levels.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum PowerLedFeature {
    /// Blinking while the fingerprint reader in the button waits for a
    /// finger.
    FingerprintBlink,
}

/// What is on the other end of a USB-C port, as the controller's Type-C
/// state machine has it. `Nothing` is an empty port, and the only value that
/// says so — a port with nothing in it still reports roles, which mean
/// nothing until something is attached.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum PortPartner {
    Nothing,
    Sink,
    Source,
    Debug,
    Audio,
    PoweredAccessory,
    Unsupported,
    Invalid,
}

/// Which end supplies the power. The machine reads `Sink` on a port it is
/// charging from and `Source` on one feeding a peripheral.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum PowerRole {
    Sink,
    Source,
    Unknown,
}

/// Which end drives the data link — upstream-facing is the machine being
/// the peripheral.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum DataRole {
    UpstreamFacing,
    DownstreamFacing,
    Disconnected,
    Unknown,
}

/// Which configuration channel the cable settled on, which is the plug's
/// orientation.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum CcPolarity {
    Cc1,
    Cc2,
    Cc1Debug,
    Cc2Debug,
    Unknown,
}

/// Extended power range, which is what carries a supply past 100 W. One
/// value rather than a supported flag and an active one, active implying
/// supported and the pair having no other order.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum Epr {
    Unsupported,
    Supported,
    Active,
}

#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChassisState {
    pub open: bool,
    /// Times the switch opened while the EC was running.
    pub opened: u8,
    /// Times the EC started with the chassis already open.
    pub found_open: u8,
}

/// What a chassis offers past its switch, each a separate question of the
/// hardware.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ChassisFeature {
    Deck,
}

/// The EC's power state for the input deck.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum DeckState {
    /// The host is off.
    Off,
    /// Powered host, no deck detected.
    Disconnected,
    TurningOn,
    On,
    ForceOff,
    ForceOn,
    /// Powered with the host, no presence check.
    NoDetection,
}

impl DeckState {
    /// None for a state no mode puts the deck in.
    #[must_use]
    pub const fn mode(self) -> Option<DeckMode> {
        match self {
            Self::Off | Self::Disconnected | Self::TurningOn | Self::On => {
                Some(DeckMode::Automatic)
            }
            Self::ForceOn => Some(DeckMode::ForceOn),
            Self::ForceOff => Some(DeckMode::ForceOff),
            Self::NoDetection => None,
        }
    }
}

/// How the EC decides whether the input deck is powered.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum DeckMode {
    /// Powered while the EC detects the deck.
    Automatic,
    ForceOn,
    ForceOff,
}

/// What a charging LED offers past its switch.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ChargingLedFeature {
    /// Which of the chassis's indicators is lit.
    Side,
}

/// Which of the charge indicators on the chassis's two sides is lit.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ChargingLedSide {
    Neither,
    Left,
    Right,
    Both,
}

/// True where a switch leaves its device connected.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct PrivacyState {
    pub camera: bool,
    pub microphone: bool,
}

#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ThermalFeature {
    /// Each sensor's fan range and trip points.
    Thresholds,
    /// How hard the EC is driving each fan.
    FanDuty,
    /// Whether the EC is throttling the processor, and on whose account.
    Throttle,
    /// Setting the fans' duty, fixed or along a curve, in place of the EC's
    /// own.
    FanControl,
}

/// What the EC throttles the processor on account of.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ThrottleSource {
    /// A sensor past its warn threshold for a requested throttle, its high
    /// one for a forced.
    Temperature,
    BatteryDischargeCurrent,
    BatteryVoltage,
    Charger,
    /// The EC holds the processor while it writes new power limits.
    PowerLimitUpdate,
    /// A source this vocabulary has no name for.
    Other,
}

/// The EC's two throttles, each empty while nothing asks for it.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug, Default)]
pub struct Throttle {
    /// The EC's soft throttle: it has sent the host an event asking it to
    /// slow the processor.
    pub requested: Vec<ThrottleSource>,
    /// The EC's hard throttle: it is asserting the processor's PROCHOT line.
    pub forced: Vec<ThrottleSource>,
}

/// Why the EC last restarted.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ResetReason {
    Watchdog,
    Brownout,
    Hibernate,
    ResetPin,
    Hard,
    Soft,
    PowerOn,
    /// A flag this vocabulary has no name for.
    Other,
}

/// Why the EC cut the host's power or reset it.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum PowerOffCause {
    Overheating,
    CriticalBattery,
    /// A power button held, the machine's own or a USB-C peripheral's.
    Forced,
    /// A supply rail that failed or never came up.
    PowerFault,
    /// The host was not up seconds after its power came on, and the EC starts
    /// it again.
    FailedStart,
    /// A cause this vocabulary has no name for.
    Other,
}

#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct PowerOff {
    pub cause: PowerOffCause,
    /// In Unix seconds, off by the EC clock's drift since, and late by 49.7
    /// days for each full 49.7 days of the entry's age.
    pub at: u64,
}

/// What the EC holds of its own last restart and of the power-offs it has
/// forced since.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct EcLog {
    /// In Unix seconds, off by the EC clock's drift since, and late once the
    /// EC has run 49.7 days, where its counter wraps.
    pub started: u64,
    /// The most specific of the flags one restart set, and None where the EC
    /// holds none.
    pub reset: Option<ResetReason>,
    /// None where the EC refused the read.
    pub crashed: Option<bool>,
    /// Newest first.
    pub power_offs: Vec<PowerOff>,
}

/// A temperature sensor the EC reported present.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct Sensor {
    /// The EC's own number for it, which its thresholds are asked by.
    pub index: u8,
    /// The EC's name for it, None where the EC would not give one.
    pub name: Option<String>,
}

/// Every sensor and fan the EC reported present, in the EC's order.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct ThermalLayout {
    pub sensors: Vec<Sensor>,
    /// The EC's slot number of each fan.
    pub fans: Vec<u8>,
}

/// What the EC holds for one sensor.
///
/// A temperature crosses the bus as its status and the kelvin, zero for a
/// status that has none.
#[derive(Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "(sq)")]
pub enum Temperature {
    /// Whole kelvin, the resolution the EC publishes.
    Kelvin(u16),
    Failed,
    Unpowered,
    Uncalibrated,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum SensorStatus {
    Reading,
    Failed,
    Unpowered,
    Uncalibrated,
}

impl Serialize for Temperature {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Kelvin(kelvin) => (SensorStatus::Reading, kelvin),
            Self::Failed => (SensorStatus::Failed, 0u16),
            Self::Unpowered => (SensorStatus::Unpowered, 0),
            Self::Uncalibrated => (SensorStatus::Uncalibrated, 0),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Temperature {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (status, kelvin) = <(SensorStatus, u16)>::deserialize(deserializer)?;
        Ok(match status {
            SensorStatus::Reading => Self::Kelvin(kelvin),
            SensorStatus::Failed => Self::Failed,
            SensorStatus::Unpowered => Self::Unpowered,
            SensorStatus::Uncalibrated => Self::Uncalibrated,
        })
    }
}

#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct SensorReading {
    pub index: u8,
    pub temperature: Temperature,
}

#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fan {
    pub index: u8,
    /// 0 for a stopped fan, which is also how the EC reports a stalled one.
    pub rpm: u16,
}

/// Apart from [`Fan`]: a fan's speed comes with the memmap pass, its duty by
/// a host command.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct FanDuty {
    pub index: u8,
    pub percent: u8,
}

/// Every sensor and fan from the same pass over the EC's memmap.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct ThermalState {
    pub sensors: Vec<SensorReading>,
    pub fans: Vec<Fan>,
}

/// One sensor's thresholds in kelvin, each None where the EC holds 0, which
/// disables it.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Thresholds {
    pub index: u8,
    /// Where the EC asks the host to throttle.
    pub warn: Option<u16>,
    /// Where the EC throttles the processor itself.
    pub high: Option<u16>,
    /// Where the EC shuts the machine down.
    pub halt: Option<u16>,
    /// Below this the sensor asks for no cooling.
    pub fan_off: Option<u16>,
    /// From this the sensor asks for the fan at full speed.
    pub fan_max: Option<u16>,
}

/// The fewest points a [`FanCurve`] takes.
pub const MIN_CURVE_POINTS: usize = 2;

/// The most points a [`FanCurve`] takes.
pub const MAX_CURVE_POINTS: usize = 8;

/// The hottest a [`CurvePoint`] may sit at, in °C.
pub const MAX_CURVE_CELSIUS: u8 = 110;

/// The highest duty a fan takes.
pub const MAX_FAN_PERCENT: u8 = 100;

/// One point of a [`FanCurve`]: the duty the fans run at this temperature.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct CurvePoint {
    pub celsius: u8,
    pub percent: u8,
}

/// The duty the fans follow by temperature, interpolated between its points
/// and held at the first below it and at the last above it.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct FanCurve {
    pub points: Vec<CurvePoint>,
}

impl FanCurve {
    /// The duty at `celsius`: interpolated between the two points around
    /// it, rounded to the nearest percent, and the first or last point's
    /// own below or above the curve — the points are the whole curve, with
    /// nothing implied past either end. 0 for a curve with no points, which
    /// [`FanControl::check`] refuses. One function rather than one per end,
    /// so what the app draws is what the daemon writes.
    ///
    /// Adapted from framework-control's `calculate_duty_from_curve`,
    /// Copyright (c) 2025 Kemal Ozturk, used under the MIT License.
    #[must_use]
    pub fn duty_at(&self, celsius: i32) -> u8 {
        let Some(first) = self.points.first() else {
            return 0;
        };
        if celsius <= i32::from(first.celsius) {
            return first.percent;
        }
        for pair in self.points.windows(2) {
            let (low, high) = (pair[0], pair[1]);
            let (x1, x2) = (i32::from(low.celsius), i32::from(high.celsius));
            if celsius <= x2 {
                let (y1, y2) = (i32::from(low.percent), i32::from(high.percent));
                let span = x2 - x1;
                let rise = (celsius - x1) * (y2 - y1);
                let duty = y1 + (2 * rise + span) / (2 * span);
                return u8::try_from(duty).unwrap_or(high.percent);
            }
        }
        self.points.last().map_or(0, |last| last.percent)
    }
}

/// Kelvin at 0 °C, to the EC's whole-kelvin resolution.
const KELVIN_AT_ZERO_CELSIUS: i32 = 273;

/// A [`Temperature::Kelvin`] reading in whole °C, which is what a
/// [`CurvePoint`] is placed by.
#[must_use]
pub fn kelvin_to_celsius(kelvin: u16) -> i32 {
    i32::from(kelvin) - KELVIN_AT_ZERO_CELSIUS
}

/// Who drives every fan: the EC's own curve, one duty, or a curve of the
/// caller's.
///
/// Crosses the bus as its mode, the percent and the points, the last two
/// zero and empty where the mode carries neither.
#[derive(Type, Clone, PartialEq, Eq, Debug)]
#[zvariant(signature = "(sya(yy))")]
pub enum FanControl {
    Auto,
    Fixed(u8),
    Curve(FanCurve),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FanMode {
    Auto,
    Fixed,
    Curve,
}

impl Serialize for FanControl {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => (FanMode::Auto, 0u8, &[][..]),
            Self::Fixed(percent) => (FanMode::Fixed, *percent, &[][..]),
            Self::Curve(curve) => (FanMode::Curve, 0, curve.points.as_slice()),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FanControl {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (mode, percent, points) = <(FanMode, u8, Vec<CurvePoint>)>::deserialize(deserializer)?;
        Ok(match mode {
            FanMode::Auto => Self::Auto,
            FanMode::Fixed => Self::Fixed(percent),
            FanMode::Curve => Self::Curve(FanCurve { points }),
        })
    }
}

impl FanControl {
    /// Whether the daemon takes this: a percentage is at most
    /// [`MAX_FAN_PERCENT`], and a curve has [`MIN_CURVE_POINTS`] to
    /// [`MAX_CURVE_POINTS`] points rising in temperature up to
    /// [`MAX_CURVE_CELSIUS`], never falling in duty, and ending at
    /// [`MAX_FAN_PERCENT`] — however a curve is drawn, its hottest end runs
    /// the fans flat out.
    ///
    /// # Errors
    ///
    /// [`DeviceError::InvalidArgs`], naming the first rule broken.
    pub fn check(&self) -> Result<(), DeviceError> {
        let invalid = |message: &str| Err(DeviceError::InvalidArgs(message.to_owned()));
        match self {
            Self::Fixed(percent) if *percent > MAX_FAN_PERCENT => {
                invalid(&format!("a fan duty is at most {MAX_FAN_PERCENT}%"))
            }
            Self::Auto | Self::Fixed(_) => Ok(()),
            Self::Curve(curve) => {
                let points = &curve.points;
                if !(MIN_CURVE_POINTS..=MAX_CURVE_POINTS).contains(&points.len()) {
                    return invalid(&format!(
                        "a fan curve has {MIN_CURVE_POINTS} to {MAX_CURVE_POINTS} points"
                    ));
                }
                if points.iter().any(|point| point.percent > MAX_FAN_PERCENT) {
                    return invalid(&format!("a fan duty is at most {MAX_FAN_PERCENT}%"));
                }
                if points.iter().any(|point| point.celsius > MAX_CURVE_CELSIUS) {
                    return invalid(&format!(
                        "a fan curve reaches at most {MAX_CURVE_CELSIUS} °C"
                    ));
                }
                if points
                    .windows(2)
                    .any(|pair| pair[1].celsius <= pair[0].celsius)
                {
                    return invalid("a fan curve's temperatures rise from point to point");
                }
                if points
                    .windows(2)
                    .any(|pair| pair[1].percent < pair[0].percent)
                {
                    return invalid("a fan curve's duty never falls as it gets hotter");
                }
                if points.last().map(|point| point.percent) != Some(MAX_FAN_PERCENT) {
                    return invalid(&format!("a fan curve ends at {MAX_FAN_PERCENT}%"));
                }
                Ok(())
            }
        }
    }
}

/// The temperature a fan curve is followed by, in kelvin: the hottest
/// reading among the sensors the EC's own curve listens to — those whose
/// thresholds hold both a fan-off and a fan-max — and where none does, the
/// hottest reading of all. None where no sensor that counts is reading.
///
/// One function rather than a rule each end restates, so what the app marks
/// on a curve is what the daemon steers by.
#[must_use]
pub fn curve_input(state: &ThermalState, thresholds: &[Thresholds]) -> Option<u16> {
    curve_sensor(state, thresholds).map(|(_, kelvin)| kelvin)
}

/// The sensor [`curve_input`] reads, by its index, with its reading in
/// kelvin.
#[must_use]
pub fn curve_sensor(state: &ThermalState, thresholds: &[Thresholds]) -> Option<(u8, u16)> {
    let listened_to =
        |thresholds: &&Thresholds| thresholds.fan_off.is_some() && thresholds.fan_max.is_some();
    let any_listened_to = thresholds.iter().any(|t| listened_to(&t));
    let drives_fan = |index: u8| {
        thresholds
            .iter()
            .filter(listened_to)
            .any(|thresholds| thresholds.index == index)
    };
    state
        .sensors
        .iter()
        .filter(|reading| !any_listened_to || drives_fan(reading.index))
        .filter_map(|reading| match reading.temperature {
            Temperature::Kelvin(kelvin) => Some((reading.index, kelvin)),
            _ => None,
        })
        .max_by_key(|&(_, kelvin)| kelvin)
}

/// The rate a USB link negotiated, as the kernel's `speed` attribute names
/// it. `Unknown` is the arm for a `speed` string this vocabulary does not
/// name.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum UsbSpeed {
    Low,
    Full,
    High,
    Super,
    SuperPlus,
    SuperPlus2x2,
    Unknown,
}

/// A USB device plugged straight into a root port.
///
/// `controller` and `root_port` are what places it: the USB bus number is
/// handed out in enumeration order and names no controller.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct Attached {
    /// The host controller's PCI address, `0000:00:14.0`.
    pub controller: String,
    pub root_port: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    /// Empty where the device announces none.
    pub manufacturer: String,
    /// Empty where the device announces none.
    pub product: String,
    pub speed: UsbSpeed,
    /// The running firmware of a card whose version can be read without
    /// writing to it, and empty for every other device.
    pub firmware: String,
    pub network: Vec<NetworkLink>,
    /// In bytes, one per disk.
    pub storage: Vec<u64>,
}

/// Whether a network interface carries a link, as the kernel's net class
/// reports it.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum LinkState {
    /// The interface is administratively down.
    Down,
    NoCarrier,
    Up,
}

#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct NetworkLink {
    /// The kernel's name for it, `enp0s13f0u2`.
    pub interface: String,
    /// `00:e0:4c:68:02:00`; empty where it did not read.
    pub mac: String,
    pub state: LinkState,
    /// Zero unless the link is `Up` and the driver reports a rate.
    pub megabits: u32,
}

/// The fastest USB signaling a cable's e-marker declares.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum CableSpeed {
    Usb2,
    Gen1,
    Gen2,
    Gen3,
    Gen4,
}

/// A signal latency class both kinds of cable share, which the PD
/// specification ties to a length of up to 7 m.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CableLatency {
    Under10Ns,
    Under20Ns,
    Under30Ns,
    Under40Ns,
    Under50Ns,
    Under60Ns,
    Under70Ns,
}

/// A passive cable's latency class, by the passive cable VDO's table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PassiveLatency {
    Within(CableLatency),
    Over70Ns,
}

/// An active cable's latency class, its electronics included, by the active
/// cable VDO's table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveLatency {
    Within(CableLatency),
    About1000Ns,
    About2000Ns,
    About3000Ns,
}

/// What a cable is rated to carry on VBUS, of the ratings both kinds of
/// cable can declare: 3 A or 5 A within standard power range, or 5 A under
/// extended power range.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CableRating {
    ThreeAmps,
    FiveAmps,
    FiveAmpsEpr,
}

/// Whether an active cable carries VBUS through, and at what rating.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveVbus {
    NotCarried,
    /// The USB Type-C default current, which depends on the USB version of
    /// the link; PD 3.0 defines it for an active cable and PD 3.2 does not.
    DefaultCurrent,
    Rated(CableRating),
}

/// Whether a cable carries its own signal electronics, by the controller's
/// active-cable bit, with what that kind's VDO layout gives: an optional field
/// is None for a code its table reserves or marks invalid.
///
/// A kind crosses the bus as its name, its latency class and what it carries
/// on VBUS, each of the last two an empty array where None.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CableKind {
    Passive {
        latency: Option<PassiveLatency>,
        rating: CableRating,
    },
    Active {
        latency: Option<ActiveLatency>,
        vbus: Option<ActiveVbus>,
    },
}

#[derive(Serialize, Deserialize, Type)]
#[serde(rename_all = "kebab-case")]
#[zvariant(signature = "s")]
enum Construction {
    Passive,
    Active,
}

#[derive(Serialize, Deserialize, Type, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
#[zvariant(signature = "s")]
enum Vbus {
    NotCarried,
    DefaultCurrent,
    ThreeAmps,
    FiveAmps,
    FiveAmpsEpr,
}

impl From<CableRating> for Vbus {
    fn from(rating: CableRating) -> Self {
        match rating {
            CableRating::ThreeAmps => Self::ThreeAmps,
            CableRating::FiveAmps => Self::FiveAmps,
            CableRating::FiveAmpsEpr => Self::FiveAmpsEpr,
        }
    }
}

impl From<ActiveVbus> for Vbus {
    fn from(vbus: ActiveVbus) -> Self {
        match vbus {
            ActiveVbus::NotCarried => Self::NotCarried,
            ActiveVbus::DefaultCurrent => Self::DefaultCurrent,
            ActiveVbus::Rated(rating) => rating.into(),
        }
    }
}

impl Vbus {
    fn active(self) -> ActiveVbus {
        match self {
            Self::NotCarried => ActiveVbus::NotCarried,
            Self::DefaultCurrent => ActiveVbus::DefaultCurrent,
            Self::ThreeAmps => ActiveVbus::Rated(CableRating::ThreeAmps),
            Self::FiveAmps => ActiveVbus::Rated(CableRating::FiveAmps),
            Self::FiveAmpsEpr => ActiveVbus::Rated(CableRating::FiveAmpsEpr),
        }
    }

    fn rated(self) -> Option<CableRating> {
        match self.active() {
            ActiveVbus::Rated(rating) => Some(rating),
            ActiveVbus::NotCarried | ActiveVbus::DefaultCurrent => None,
        }
    }
}

#[derive(Serialize, Deserialize, Type, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
#[zvariant(signature = "s")]
enum Nanoseconds {
    Under10,
    Under20,
    Under30,
    Under40,
    Under50,
    Under60,
    Under70,
    Over70,
    About1000,
    About2000,
    About3000,
}

impl From<CableLatency> for Nanoseconds {
    fn from(latency: CableLatency) -> Self {
        match latency {
            CableLatency::Under10Ns => Self::Under10,
            CableLatency::Under20Ns => Self::Under20,
            CableLatency::Under30Ns => Self::Under30,
            CableLatency::Under40Ns => Self::Under40,
            CableLatency::Under50Ns => Self::Under50,
            CableLatency::Under60Ns => Self::Under60,
            CableLatency::Under70Ns => Self::Under70,
        }
    }
}

impl From<PassiveLatency> for Nanoseconds {
    fn from(latency: PassiveLatency) -> Self {
        match latency {
            PassiveLatency::Within(latency) => latency.into(),
            PassiveLatency::Over70Ns => Self::Over70,
        }
    }
}

impl From<ActiveLatency> for Nanoseconds {
    fn from(latency: ActiveLatency) -> Self {
        match latency {
            ActiveLatency::Within(latency) => latency.into(),
            ActiveLatency::About1000Ns => Self::About1000,
            ActiveLatency::About2000Ns => Self::About2000,
            ActiveLatency::About3000Ns => Self::About3000,
        }
    }
}

impl Nanoseconds {
    fn shared(self) -> Option<CableLatency> {
        match self {
            Self::Under10 => Some(CableLatency::Under10Ns),
            Self::Under20 => Some(CableLatency::Under20Ns),
            Self::Under30 => Some(CableLatency::Under30Ns),
            Self::Under40 => Some(CableLatency::Under40Ns),
            Self::Under50 => Some(CableLatency::Under50Ns),
            Self::Under60 => Some(CableLatency::Under60Ns),
            Self::Under70 => Some(CableLatency::Under70Ns),
            Self::Over70 | Self::About1000 | Self::About2000 | Self::About3000 => None,
        }
    }

    fn passive(self) -> Option<PassiveLatency> {
        match self {
            Self::Over70 => Some(PassiveLatency::Over70Ns),
            Self::About1000 | Self::About2000 | Self::About3000 => None,
            Self::Under10
            | Self::Under20
            | Self::Under30
            | Self::Under40
            | Self::Under50
            | Self::Under60
            | Self::Under70 => self.shared().map(PassiveLatency::Within),
        }
    }

    fn active(self) -> Option<ActiveLatency> {
        match self {
            Self::About1000 => Some(ActiveLatency::About1000Ns),
            Self::About2000 => Some(ActiveLatency::About2000Ns),
            Self::About3000 => Some(ActiveLatency::About3000Ns),
            Self::Over70 => None,
            Self::Under10
            | Self::Under20
            | Self::Under30
            | Self::Under40
            | Self::Under50
            | Self::Under60
            | Self::Under70 => self.shared().map(ActiveLatency::Within),
        }
    }
}

type Kind = (Construction, Option<Nanoseconds>, Option<Vbus>);

impl Type for CableKind {
    const SIGNATURE: &'static zvariant::Signature = <Kind>::SIGNATURE;
}

impl Serialize for CableKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Passive { latency, rating } => (
                Construction::Passive,
                latency.map(Nanoseconds::from),
                Some(Vbus::from(rating)),
            ),
            Self::Active { latency, vbus } => (
                Construction::Active,
                latency.map(Nanoseconds::from),
                vbus.map(Vbus::from),
            ),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CableKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (construction, class, power) = Kind::deserialize(deserializer)?;
        Ok(match construction {
            Construction::Passive => Self::Passive {
                latency: latency(class, Nanoseconds::passive)?,
                rating: power
                    .and_then(Vbus::rated)
                    .ok_or_else(|| serde::de::Error::custom("a passive cable without a rating"))?,
            },
            Construction::Active => Self::Active {
                latency: latency(class, Nanoseconds::active)?,
                vbus: power.map(Vbus::active),
            },
        })
    }
}

fn latency<L, E: serde::de::Error>(
    class: Option<Nanoseconds>,
    decode: fn(Nanoseconds) -> Option<L>,
) -> Result<Option<L>, E> {
    class
        .map(|class| {
            decode(class)
                .ok_or_else(|| E::custom("a latency class this kind of cable does not have"))
        })
        .transpose()
}

/// What a port's cable reported of itself through its e-marker.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cable {
    /// None for a code the PD specification reserves.
    pub speed: Option<CableSpeed>,
    pub kind: CableKind,
}

/// Which kind of supply a power delivery offer is, by its PDO's type bits.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum SupplyKind {
    Fixed,
    Battery,
    Variable,
    /// A programmable supply, stepping its voltage at the sink's request.
    Pps,
    /// An adjustable supply within standard power range.
    SprAvs,
    /// An adjustable supply within extended power range.
    EprAvs,
    /// A type code the PD specification reserves.
    Reserved,
}

/// How far past its rated current a supply lets a sink draw for a moment,
/// by the PD specification's peak current code.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum PeakCurrent {
    /// 150% for 1 ms, 125% for 2 ms, 110% for 10 ms.
    Overload150,
    /// 200% for 1 ms, 150% for 2 ms, 125% for 10 ms.
    Overload200,
    /// 200% for 1 ms, 175% for 2 ms, 150% for 10 ms.
    Overload200Sustained,
}

/// The power delivery contract as the port's controller holds it: the
/// source's offer it stands on and the sink's request against it.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct PdContract {
    pub kind: SupplyKind,
    /// None where the supply declares no draw past its rating, and for a
    /// kind whose offer carries no peak at all.
    pub peak: Option<PeakCurrent>,
    /// Whether a programmable supply cannot give its full current across its
    /// whole range; None for any other kind.
    pub power_limited: Option<bool>,
    /// The sink wanted more than any offer gave.
    pub capability_mismatch: bool,
}

#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct PortState {
    /// The EC's own port number: which controller, and which of its two
    /// connectors. It says nothing about where the socket is on the
    /// chassis, that mapping being per board — `model::port` is what puts a
    /// position to it, and only for a board it was measured on.
    pub index: u8,
    pub mask: PortMask,
}

/// Whether the port's controller has it enabled, and what the port reads
/// where it may be.
///
/// The reading is the EC's cache rather than the port itself: a controller
/// stops updating it for a port it has disabled, and the entry then stands
/// at whatever it last saw. `docs/hardware/usb-c.md` has the reading.
///
/// A port that is not off carries why turning it off is refused, None where
/// it is not.
///
/// A mask crosses the bus as its name, an array of zero or one reading and
/// an array of zero or one refusal.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PortMask {
    Off,
    On(PortReading, Option<OffRefusal>),
    /// The mask could not be read, so nothing vouches that the reading is
    /// live.
    Unchecked(PortReading, Option<OffRefusal>),
}

impl PortMask {
    #[must_use]
    pub fn refusal(&self) -> Option<OffRefusal> {
        match self {
            Self::Off => None,
            Self::On(_, refusal) | Self::Unchecked(_, refusal) => *refusal,
        }
    }
}

#[derive(Serialize, Deserialize, Type)]
#[serde(rename_all = "kebab-case")]
#[zvariant(signature = "s")]
enum Enable {
    Off,
    On,
    Unchecked,
}

type Mask<R> = (Enable, Option<R>, Option<OffRefusal>);

impl Type for PortMask {
    const SIGNATURE: &'static zvariant::Signature = <Mask<PortReading>>::SIGNATURE;
}

impl Serialize for PortMask {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => (Enable::Off, None, None),
            Self::On(reading, refusal) => (Enable::On, Some(reading), *refusal),
            Self::Unchecked(reading, refusal) => (Enable::Unchecked, Some(reading), *refusal),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PortMask {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (enable, reading, refusal) = <Mask<PortReading>>::deserialize(deserializer)?;
        match (enable, reading, refusal) {
            (Enable::Off, None, None) => Ok(Self::Off),
            (Enable::On, Some(reading), refusal) => Ok(Self::On(reading, refusal)),
            (Enable::Unchecked, Some(reading), refusal) => Ok(Self::Unchecked(reading, refusal)),
            _ => Err(serde::de::Error::custom(
                "a port carries a reading, and may carry a refusal, exactly where it is not off",
            )),
        }
    }
}

/// Why a port may not be turned off.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum OffRefusal {
    /// No other port would be left enabled.
    LastPort,
    /// A controller's mask, or the port's own state, could not be read, so
    /// whether turning the port off is safe is unknown.
    Unchecked,
    /// The port carries video and no other display is lit.
    LastDisplay,
}

#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an independent thing the EC reports about a port; the one pair with an impossible combination is Epr"
)]
pub struct PortReading {
    pub partner: PortPartner,
    /// Whether a power delivery contract stands. False on a Type-C
    /// connection that negotiated none, which still carries power.
    pub contract: bool,
    pub power_role: PowerRole,
    pub data_role: DataRole,
    /// What was negotiated, in mV and mA; both zero where nothing was.
    pub millivolts: u16,
    pub milliamps: u16,
    /// Whether this is the port the machine is drawing its power through.
    /// At most one port answers true, the EC picking among those offering.
    pub charging: bool,
    /// Whether the controller reports a `DisplayPort` alternate-mode partner
    /// on the port, by either connected bit of its `DP_ALT_MODE_CONFIG`
    /// register.
    pub video: bool,
    pub vconn: bool,
    pub cc: CcPolarity,
    pub epr: Epr,
    /// The controller's own registers rather than the EC's cache, and None
    /// where nothing is attached, the controller is not read directly, or the
    /// read failed.
    pub registers: Option<PortRegisters>,
}

/// USB-C ports by the EC's port number.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[zvariant(signature = "y")]
#[serde(transparent)]
pub struct PortSet(u8);

impl PortSet {
    pub const ALL: Self = Self(u8::MAX);

    /// Port `index` alone; empty past the eight ports a set holds.
    #[must_use]
    pub fn of(index: u8) -> Self {
        Self(1u8.checked_shl(u32::from(index)).unwrap_or(0))
    }

    #[must_use]
    pub fn contains(self, index: u8) -> bool {
        self.0 & Self::of(index).0 != 0
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The ports in the set, lowest first.
    pub fn indices(self) -> impl Iterator<Item = u8> {
        (0..8).filter(move |&index| self.contains(index))
    }
}

impl FromIterator<u8> for PortSet {
    fn from_iter<I: IntoIterator<Item = u8>>(ports: I) -> Self {
        Self(
            ports
                .into_iter()
                .fold(0, |set, port| set | Self::of(port).0),
        )
    }
}

/// What a port's PD controller answers from its own registers, rather than
/// the EC's cache of it.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
pub struct PortRegisters {
    /// None where the controller read no e-marker: its bit is clear for a
    /// marked cable on some partners and for a card with no cable at all,
    /// and the controller stores no VDO until it has one.
    pub cable: Option<Cable>,
    /// None where no power delivery contract stands.
    pub pd: Option<PdContract>,
    /// The bus voltage the controller measures, in mV.
    pub measured_millivolts: u16,
}

/// What kind of part a device is, named for the thing a person would buy.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum PartKind {
    Mainboard,
    Battery,
    Memory,
    Storage,
    Wifi,
    Display,
    Camera,
    Touchpad,
    Fingerprint,
}

/// Something else a part announced about itself, each fact in its own unit.
///
/// A detail crosses the bus as the fact's name and its value.
#[derive(Type, Clone, PartialEq, Eq, Debug)]
#[zvariant(signature = "(sv)")]
pub enum Detail {
    /// In bytes; a module is sold in binary units.
    MemoryCapacity(u64),
    /// In bytes; a drive is sold in decimal units.
    StorageCapacity(u64),
    /// What a pack was built to hold, in mAh, beside its nominal voltage in
    /// mV — a pack is sold by the energy the two make.
    DesignCapacity {
        milliamp_hours: u32,
        millivolts: u32,
    },
    /// What a pack is rated at, in mV.
    NominalVoltage(u32),
    /// As `YYYY-MM-DD`. A date has no D-Bus type of its own, and ISO-8601 is
    /// the value's own written form rather than either end's convenience.
    ManufactureDate(String),
    /// The active pixels of the timing the panel prefers.
    Resolution {
        across: u16,
        down: u16,
    },
    /// In millimeters.
    PanelSize {
        across: u16,
        down: u16,
    },
    /// Bits per color.
    ColorDepth(u8),
    /// The vertical rates a panel accepts, in whole Hz — both ends the same
    /// on a panel of one rate.
    RefreshRate {
        slowest: u16,
        fastest: u16,
    },
    ManufactureYear(u16),
    ModelYear(u16),
    /// As the SMBIOS specification names the byte, or the byte in hex where
    /// it names none.
    MemoryType(String),
    /// As [`Detail::MemoryType`].
    FormFactor(String),
    /// In MT/s.
    Speed(u32),
    /// In MT/s.
    ConfiguredSpeed(u32),
    /// `e0:c9:32:00:00:00`, the address a radio answers to.
    MacAddress(String),
    /// The DMI `product_sku`. How it relates to the board's part number and
    /// to a marketplace variant code is unconfirmed, so nothing is derived
    /// from it.
    Sku(String),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Fact {
    MemoryCapacity,
    StorageCapacity,
    DesignCapacity,
    NominalVoltage,
    ManufactureDate,
    Resolution,
    PanelSize,
    ColorDepth,
    RefreshRate,
    ManufactureYear,
    ModelYear,
    MemoryType,
    FormFactor,
    Speed,
    ConfiguredSpeed,
    MacAddress,
    Sku,
}

impl Serialize for Detail {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (fact, value) = match self {
            Self::MemoryCapacity(bytes) => (Fact::MemoryCapacity, Value::from(*bytes)),
            Self::StorageCapacity(bytes) => (Fact::StorageCapacity, Value::from(*bytes)),
            Self::DesignCapacity {
                milliamp_hours,
                millivolts,
            } => (
                Fact::DesignCapacity,
                Value::from((*milliamp_hours, *millivolts)),
            ),
            Self::NominalVoltage(millivolts) => (Fact::NominalVoltage, Value::from(*millivolts)),
            Self::ManufactureDate(date) => (Fact::ManufactureDate, Value::from(date.as_str())),
            Self::Resolution { across, down } => (Fact::Resolution, Value::from((*across, *down))),
            Self::PanelSize { across, down } => (Fact::PanelSize, Value::from((*across, *down))),
            Self::ColorDepth(bits) => (Fact::ColorDepth, Value::from(*bits)),
            Self::RefreshRate { slowest, fastest } => {
                (Fact::RefreshRate, Value::from((*slowest, *fastest)))
            }
            Self::ManufactureYear(year) => (Fact::ManufactureYear, Value::from(*year)),
            Self::ModelYear(year) => (Fact::ModelYear, Value::from(*year)),
            Self::MemoryType(name) => (Fact::MemoryType, Value::from(name.as_str())),
            Self::FormFactor(name) => (Fact::FormFactor, Value::from(name.as_str())),
            Self::Speed(rate) => (Fact::Speed, Value::from(*rate)),
            Self::ConfiguredSpeed(rate) => (Fact::ConfiguredSpeed, Value::from(*rate)),
            Self::MacAddress(address) => (Fact::MacAddress, Value::from(address.as_str())),
            Self::Sku(sku) => (Fact::Sku, Value::from(sku.as_str())),
        };
        (fact, value).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Detail {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (fact, value) = <(Fact, Value<'de>)>::deserialize(deserializer)?;
        let detail = match fact {
            Fact::MemoryCapacity => u64::try_from(value).map(Self::MemoryCapacity),
            Fact::StorageCapacity => u64::try_from(value).map(Self::StorageCapacity),
            Fact::DesignCapacity => {
                <(u32, u32)>::try_from(value).map(|(milliamp_hours, millivolts)| {
                    Self::DesignCapacity {
                        milliamp_hours,
                        millivolts,
                    }
                })
            }
            Fact::NominalVoltage => u32::try_from(value).map(Self::NominalVoltage),
            Fact::ManufactureDate => String::try_from(value).map(Self::ManufactureDate),
            Fact::Resolution => <(u16, u16)>::try_from(value)
                .map(|(across, down)| Self::Resolution { across, down }),
            Fact::PanelSize => {
                <(u16, u16)>::try_from(value).map(|(across, down)| Self::PanelSize { across, down })
            }
            Fact::ColorDepth => u8::try_from(value).map(Self::ColorDepth),
            Fact::RefreshRate => <(u16, u16)>::try_from(value)
                .map(|(slowest, fastest)| Self::RefreshRate { slowest, fastest }),
            Fact::ManufactureYear => u16::try_from(value).map(Self::ManufactureYear),
            Fact::ModelYear => u16::try_from(value).map(Self::ModelYear),
            Fact::MemoryType => String::try_from(value).map(Self::MemoryType),
            Fact::FormFactor => String::try_from(value).map(Self::FormFactor),
            Fact::Speed => u32::try_from(value).map(Self::Speed),
            Fact::ConfiguredSpeed => u32::try_from(value).map(Self::ConfiguredSpeed),
            Fact::MacAddress => String::try_from(value).map(Self::MacAddress),
            Fact::Sku => String::try_from(value).map(Self::Sku),
        };
        detail.map_err(serde::de::Error::custom)
    }
}

/// What carries a firmware.
///
/// A kind crosses the bus as its name and the controller number, zero for a
/// kind that has none.
#[derive(Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "(sy)")]
pub enum FirmwareKind {
    Bios,
    Ec,
    /// A USB-C power delivery controller, by the EC's controller number.
    PowerDelivery(u8),
    /// A USB4 retimer, by the number of the PD controller whose ports it
    /// serves.
    Retimer(u8),
    ManagementEngine,
    /// The part's own, on a part carrying no other firmware to tell it
    /// apart from.
    Own,
    TouchController,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Carrier {
    Bios,
    Ec,
    PowerDelivery,
    Retimer,
    ManagementEngine,
    Own,
    TouchController,
}

impl Serialize for FirmwareKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Bios => (Carrier::Bios, 0u8),
            Self::Ec => (Carrier::Ec, 0),
            Self::PowerDelivery(controller) => (Carrier::PowerDelivery, controller),
            Self::Retimer(controller) => (Carrier::Retimer, controller),
            Self::ManagementEngine => (Carrier::ManagementEngine, 0),
            Self::Own => (Carrier::Own, 0),
            Self::TouchController => (Carrier::TouchController, 0),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FirmwareKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (carrier, controller) = <(Carrier, u8)>::deserialize(deserializer)?;
        Ok(match carrier {
            Carrier::Bios => Self::Bios,
            Carrier::Ec => Self::Ec,
            Carrier::PowerDelivery => Self::PowerDelivery(controller),
            Carrier::Retimer => Self::Retimer(controller),
            Carrier::ManagementEngine => Self::ManagementEngine,
            Carrier::Own => Self::Own,
            Carrier::TouchController => Self::TouchController,
        })
    }
}

#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct Firmware {
    pub kind: FirmwareKind,
    /// As the vendor spells it.
    pub version: String,
    /// When the firmware was built: an ISO date, with the time where the
    /// source carries one, and whatever it stamped instead where that is not
    /// a date at all. Empty where it announced a version and nothing more.
    pub built: String,
    /// Whoever built it, and empty where the firmware announced no builder.
    pub builder: String,
}

impl Firmware {
    #[must_use]
    pub fn new(kind: FirmwareKind, version: &str) -> Self {
        Self {
            kind,
            version: version.to_owned(),
            built: String::new(),
            builder: String::new(),
        }
    }
}

/// The machine as its firmware names it: the DMI `sys_vendor` and
/// `product_name`, each empty where the firmware left it out, beside the
/// board those two settle.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug, Default)]
pub struct Board {
    vendor: String,
    /// What the firmware calls the machine, for a reader and for a bug
    /// report. Nothing branches on it: [`Board::platform`] is which board
    /// this is.
    product: String,
    platform: Platform,
}

impl Board {
    /// Another vendor's machine is [`Platform::Unknown`] whatever product
    /// name its firmware reports, so the two cannot be paired wrongly.
    #[must_use]
    pub fn new(vendor: String, product: String, platform: Platform) -> Self {
        let platform = if vendor == VENDOR {
            platform
        } else {
            Platform::Unknown
        };
        Self {
            vendor,
            product,
            platform,
        }
    }

    /// [`Platform::Unknown`] covers a Framework board newer than this build
    /// as well as a foreign machine, so the platform cannot answer this.
    #[must_use]
    pub fn is_framework(&self) -> bool {
        self.vendor == VENDOR
    }

    #[must_use]
    pub fn vendor(&self) -> &str {
        &self.vendor
    }

    #[must_use]
    pub fn product(&self) -> &str {
        &self.product
    }

    #[must_use]
    pub const fn platform(&self) -> Platform {
        self.platform
    }
}

/// What detection found of a part: the hardware's own words but for the
/// vendor name a registry supplies, and never the name a person buys it
/// under, which is `modelview`'s catalog to say.
#[derive(Serialize, Deserialize, Type, Clone, PartialEq, Eq, Debug)]
pub struct Identity {
    pub kind: PartKind,
    pub vendor: String,
    /// What a registry calls the vendor, and empty where nothing names it.
    pub vendor_name: String,
    pub model: String,
    /// Empty where the model is already the part's own number.
    pub part_number: String,
    /// Empty where the part announces none, as some descriptors do.
    pub serial: String,
    /// The identifier the part announces itself by, prefixed with the space
    /// it is drawn from — `hid:093a:1343`, `dmi-slot:LPCAMM2_0`,
    /// `dmi-board:FRANMJCP07`.
    pub id: String,
    /// Every firmware the part would report — a version is never worth a
    /// failed detection, so one it would not say is left out.
    pub firmware: Vec<Firmware>,
    /// What the part announced beyond its identity, empty for one that
    /// announced nothing.
    pub details: Vec<Detail>,
}

/// How hard the haptic touchpad has to be pressed to register a click.
#[derive(Serialize, Deserialize, Type, Clone, Copy, PartialEq, Eq, Debug)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ClickForce {
    Low,
    Medium,
    High,
}

impl ClickForce {
    /// Lightest press to firmest, which is a fact about the forces rather
    /// than a layout — so unlike [`PowerLedLevel::ALL`] a front-end can draw
    /// them in this order, and reordering here would move its rows.
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];
}

#[cfg(test)]
mod tests {
    use zvariant::serialized::Context;
    use zvariant::{LE, to_bytes};

    use std::num::NonZeroU32;

    use super::{
        ActiveLatency, ActiveVbus, Attached, CableKind, CableLatency, CableRating,
        ChargeCurrentLimit, CurvePoint, Detail, FanControl, FanCurve, FirmwareKind, LinkState,
        NetworkLink, PassiveLatency, Platform, SensorReading, Series, Temperature, ThermalState,
        Thresholds, UsbSpeed, curve_input, curve_sensor, kelvin_to_celsius,
    };
    use crate::DeviceError;

    #[test]
    fn all_lists_every_platform_in_declaration_order() {
        for (index, platform) in Platform::ALL.into_iter().enumerate() {
            assert_eq!(platform as usize, index, "{platform:?}");
        }
        assert_eq!(Platform::ALL.len(), Platform::Unknown as usize + 1);
    }

    #[test]
    fn a_platform_is_in_a_series_unless_it_is_unknown() {
        assert_eq!(Platform::Laptop13ProUltra3.series(), Some(Series::Laptop13));
        assert_eq!(Platform::Laptop12Core3.series(), Some(Series::Laptop12));
        assert_eq!(Platform::Laptop16AmdAi300.series(), Some(Series::Laptop16));
        assert_eq!(Platform::DesktopAmdAiMax300.series(), Some(Series::Desktop));
        assert_eq!(Platform::DesktopAmdAiMax400.series(), Some(Series::Desktop));
        assert_eq!(Platform::Unknown.series(), None);
    }

    #[test]
    fn every_detail_crosses_the_bus_as_itself() {
        let details = vec![
            Detail::MemoryCapacity(32 << 30),
            Detail::StorageCapacity(1_024_209_543_168),
            Detail::DesignCapacity {
                milliamp_hours: 4_800,
                millivolts: 15_400,
            },
            Detail::NominalVoltage(15_400),
            Detail::ManufactureDate("2025-03-14".to_owned()),
            Detail::Resolution {
                across: 2880,
                down: 1920,
            },
            Detail::PanelSize {
                across: 285,
                down: 190,
            },
            Detail::ColorDepth(10),
            Detail::RefreshRate {
                slowest: 30,
                fastest: 120,
            },
            Detail::ManufactureYear(2025),
            Detail::ModelYear(2024),
            Detail::MemoryType("LPDDR5".to_owned()),
            Detail::FormFactor("CAMM".to_owned()),
            Detail::Speed(8533),
            Detail::ConfiguredSpeed(7467),
            Detail::MacAddress("9c:2f:9d:00:11:22".to_owned()),
            Detail::Sku("FRANVXCP07".to_owned()),
        ];
        let encoded = to_bytes(Context::new_dbus(LE, 0), &details).unwrap();
        let decoded: Vec<Detail> = encoded.deserialize().unwrap().0;
        assert_eq!(decoded, details);
    }

    #[test]
    fn a_charge_current_limit_crosses_the_bus_as_itself() {
        let limits = vec![
            ChargeCurrentLimit::NoLimit,
            ChargeCurrentLimit::Limit(NonZeroU32::new(1_500).unwrap()),
        ];
        let encoded = to_bytes(Context::new_dbus(LE, 0), &limits).unwrap();
        let decoded: Vec<ChargeCurrentLimit> = encoded.deserialize().unwrap().0;
        assert_eq!(decoded, limits);
    }

    #[test]
    fn a_zero_charge_current_limit_does_not_decode() {
        let encoded = to_bytes(Context::new_dbus(LE, 0), &vec![0_u32]).unwrap();
        assert!(encoded.deserialize::<ChargeCurrentLimit>().is_err());
    }

    #[test]
    fn every_cable_kind_crosses_the_bus_as_itself() {
        let shared = [
            CableLatency::Under10Ns,
            CableLatency::Under20Ns,
            CableLatency::Under30Ns,
            CableLatency::Under40Ns,
            CableLatency::Under50Ns,
            CableLatency::Under60Ns,
            CableLatency::Under70Ns,
        ];
        let passive_latencies = [None, Some(PassiveLatency::Over70Ns)]
            .into_iter()
            .chain(shared.map(|latency| Some(PassiveLatency::Within(latency))));
        let active_latencies = [
            None,
            Some(ActiveLatency::About1000Ns),
            Some(ActiveLatency::About2000Ns),
            Some(ActiveLatency::About3000Ns),
        ]
        .into_iter()
        .chain(shared.map(|latency| Some(ActiveLatency::Within(latency))));
        let ratings = [
            CableRating::ThreeAmps,
            CableRating::FiveAmps,
            CableRating::FiveAmpsEpr,
        ];
        let vbuses = [
            None,
            Some(ActiveVbus::NotCarried),
            Some(ActiveVbus::DefaultCurrent),
            Some(ActiveVbus::Rated(CableRating::ThreeAmps)),
            Some(ActiveVbus::Rated(CableRating::FiveAmps)),
            Some(ActiveVbus::Rated(CableRating::FiveAmpsEpr)),
        ];
        let kinds: Vec<CableKind> = passive_latencies
            .flat_map(|latency| ratings.map(|rating| CableKind::Passive { latency, rating }))
            .chain(
                active_latencies
                    .flat_map(|latency| vbuses.map(|vbus| CableKind::Active { latency, vbus })),
            )
            .collect();
        let encoded = to_bytes(Context::new_dbus(LE, 0), &kinds).unwrap();
        let decoded: Vec<CableKind> = encoded.deserialize().unwrap().0;
        assert_eq!(decoded, kinds);
    }

    fn cable_kind(construction: &str, class: &[&str], power: &[&str]) -> Option<CableKind> {
        let encoded = to_bytes(Context::new_dbus(LE, 0), &(construction, class, power)).unwrap();
        encoded.deserialize().ok().map(|(kind, _)| kind)
    }

    #[test]
    fn a_latency_class_only_the_other_kind_of_cable_has_does_not_decode() {
        assert_eq!(
            cable_kind("active", &["about1000"], &[]),
            Some(CableKind::Active {
                latency: Some(ActiveLatency::About1000Ns),
                vbus: None
            })
        );
        assert_eq!(cable_kind("passive", &["about1000"], &["three-amps"]), None);
        assert_eq!(
            cable_kind("passive", &["over70"], &["three-amps"]),
            Some(CableKind::Passive {
                latency: Some(PassiveLatency::Over70Ns),
                rating: CableRating::ThreeAmps
            })
        );
        assert_eq!(cable_kind("active", &["over70"], &[]), None);
    }

    #[test]
    fn a_vbus_state_only_an_active_cable_has_does_not_decode() {
        assert_eq!(
            cable_kind("active", &[], &["not-carried"]),
            Some(CableKind::Active {
                latency: None,
                vbus: Some(ActiveVbus::NotCarried)
            })
        );
        assert_eq!(cable_kind("passive", &[], &["not-carried"]), None);
        assert_eq!(cable_kind("passive", &[], &["default-current"]), None);
        assert_eq!(
            cable_kind("passive", &[], &["five-amps"]),
            Some(CableKind::Passive {
                latency: None,
                rating: CableRating::FiveAmps
            })
        );
    }

    #[test]
    fn a_passive_cable_without_a_rating_does_not_decode() {
        assert_eq!(cable_kind("passive", &["over70"], &[]), None);
    }

    #[test]
    fn every_firmware_kind_crosses_the_bus_as_itself() {
        let kinds = vec![
            FirmwareKind::Bios,
            FirmwareKind::Ec,
            FirmwareKind::PowerDelivery(2),
            FirmwareKind::Retimer(1),
            FirmwareKind::ManagementEngine,
            FirmwareKind::Own,
            FirmwareKind::TouchController,
        ];
        let encoded = to_bytes(Context::new_dbus(LE, 0), &kinds).unwrap();
        let decoded: Vec<FirmwareKind> = encoded.deserialize().unwrap().0;
        assert_eq!(decoded, kinds);
    }

    #[test]
    fn an_attached_device_crosses_the_bus_as_itself() {
        let attached = vec![Attached {
            controller: "0000:00:14.0".to_owned(),
            root_port: 5,
            vendor_id: 0x32ac,
            product_id: 0x0002,
            manufacturer: "Framework".to_owned(),
            product: "HDMI Expansion Card".to_owned(),
            speed: UsbSpeed::Full,
            firmware: String::new(),
            network: vec![NetworkLink {
                interface: "enp0s13f0u2".to_owned(),
                mac: "00:e0:4c:68:02:00".to_owned(),
                state: LinkState::Up,
                megabits: 1000,
            }],
            storage: vec![2_000_398_934_016],
        }];
        let ctxt = Context::new_dbus(LE, 0);
        let bytes = to_bytes(ctxt, &attached).unwrap();
        let (back, _): (Vec<Attached>, _) = bytes.deserialize().unwrap();
        assert_eq!(back, attached);
    }

    fn curve(points: &[(u8, u8)]) -> FanControl {
        FanControl::Curve(FanCurve {
            points: points
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        })
    }

    fn refused(control: &FanControl) -> bool {
        matches!(control.check(), Err(DeviceError::InvalidArgs(_)))
    }

    #[test]
    fn a_duty_is_taken_up_to_100() {
        assert_eq!(FanControl::Auto.check(), Ok(()));
        assert_eq!(FanControl::Fixed(0).check(), Ok(()));
        assert_eq!(FanControl::Fixed(100).check(), Ok(()));
        assert!(refused(&FanControl::Fixed(101)));
    }

    #[test]
    fn a_curve_rising_in_both_is_taken() {
        assert_eq!(curve(&[(40, 0), (60, 100)]).check(), Ok(()));
        assert_eq!(curve(&[(40, 30), (60, 30), (110, 100)]).check(), Ok(()));
        assert_eq!(
            curve(&[
                (10, 0),
                (20, 10),
                (30, 20),
                (40, 30),
                (50, 40),
                (60, 50),
                (70, 60),
                (80, 100)
            ])
            .check(),
            Ok(())
        );
    }

    #[test]
    fn a_curve_ending_short_of_full_duty_is_refused() {
        assert!(refused(&curve(&[(40, 0), (60, 40)])));
        assert!(refused(&curve(&[(40, 0), (60, 99)])));
    }

    fn points(pairs: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    #[test]
    fn a_duty_is_interpolated_between_the_points_around_it() {
        let curve = points(&[(40, 20), (60, 40), (75, 80)]);
        assert_eq!(curve.duty_at(40), 20);
        assert_eq!(curve.duty_at(50), 30);
        assert_eq!(curve.duty_at(60), 40);
        assert_eq!(curve.duty_at(70), 67);
        assert_eq!(curve.duty_at(75), 80);
    }

    #[test]
    fn past_either_end_the_curve_holds_that_ends_duty() {
        let curve = points(&[(40, 20), (60, 40), (75, 80)]);
        assert_eq!(curve.duty_at(-10), 20);
        assert_eq!(curve.duty_at(0), 20);
        assert_eq!(curve.duty_at(87), 80);
        assert_eq!(curve.duty_at(200), 80);
        assert_eq!(points(&[]).duty_at(50), 0);
    }

    #[test]
    fn a_flat_stretch_holds_its_duty() {
        let curve = points(&[(40, 30), (60, 30), (80, 100)]);
        assert_eq!(curve.duty_at(50), 30);
        assert_eq!(curve.duty_at(70), 65);
    }

    #[test]
    fn a_reading_is_whole_degrees_past_freezing() {
        assert_eq!(kelvin_to_celsius(340), 67);
        assert_eq!(kelvin_to_celsius(273), 0);
        assert_eq!(kelvin_to_celsius(200), -73);
    }

    #[test]
    fn a_curve_of_too_few_or_too_many_points_is_refused() {
        assert!(refused(&curve(&[])));
        assert!(refused(&curve(&[(50, 100)])));
        assert!(refused(&curve(&[
            (10, 0),
            (20, 10),
            (30, 20),
            (40, 30),
            (50, 40),
            (60, 50),
            (70, 60),
            (80, 70),
            (90, 100)
        ])));
    }

    #[test]
    fn a_curve_out_of_range_or_out_of_order_is_refused() {
        assert!(refused(&curve(&[(40, 0), (60, 101)])));
        assert!(refused(&curve(&[(40, 0), (111, 100)])));
        assert!(refused(&curve(&[(60, 0), (40, 100)])));
        assert!(refused(&curve(&[(40, 0), (40, 100)])));
        assert!(refused(&curve(&[(40, 50), (60, 40), (80, 100)])));
    }

    fn reading(index: u8, temperature: Temperature) -> SensorReading {
        SensorReading { index, temperature }
    }

    fn thresholds(index: u8, fan_off: Option<u16>, fan_max: Option<u16>) -> Thresholds {
        Thresholds {
            index,
            warn: None,
            high: None,
            halt: None,
            fan_off,
            fan_max,
        }
    }

    fn state() -> ThermalState {
        ThermalState {
            sensors: vec![
                reading(0, Temperature::Kelvin(330)),
                reading(1, Temperature::Kelvin(350)),
                reading(2, Temperature::Kelvin(320)),
                reading(3, Temperature::Unpowered),
            ],
            fans: Vec::new(),
        }
    }

    #[test]
    fn a_curve_follows_the_hottest_sensor_the_ec_listens_to() {
        let held = [
            thresholds(0, Some(313), Some(348)),
            thresholds(1, None, Some(360)),
            thresholds(2, Some(313), Some(348)),
        ];
        assert_eq!(curve_input(&state(), &held), Some(330));
    }

    #[test]
    fn a_curve_follows_the_hottest_of_all_where_the_ec_listens_to_none() {
        assert_eq!(curve_input(&state(), &[]), Some(350));
        assert_eq!(
            curve_input(&state(), &[thresholds(0, None, None)]),
            Some(350)
        );
    }

    #[test]
    fn no_reading_among_the_sensors_listened_to_is_no_input() {
        let held = [thresholds(3, Some(313), Some(348))];
        assert_eq!(curve_input(&state(), &held), None);
    }

    #[test]
    fn the_die_is_followed_where_its_ramp_sits_above_what_it_reads() {
        let held = [
            thresholds(0, Some(313), Some(348)),
            thresholds(1, Some(313), Some(351)),
            thresholds(2, Some(313), Some(323)),
            thresholds(3, Some(313), Some(323)),
            thresholds(4, Some(376), Some(378)),
        ];
        let sakura = ThermalState {
            sensors: vec![
                reading(0, Temperature::Kelvin(334)),
                reading(1, Temperature::Kelvin(346)),
                reading(2, Temperature::Kelvin(312)),
                reading(3, Temperature::Kelvin(326)),
                reading(4, Temperature::Kelvin(371)),
            ],
            fans: Vec::new(),
        };
        assert_eq!(curve_sensor(&sakura, &held), Some((4, 371)));
        assert_eq!(curve_input(&sakura, &held).map(kelvin_to_celsius), Some(98));
    }
}
