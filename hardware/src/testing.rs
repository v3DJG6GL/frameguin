//! Stubs for the roles and the store, so a device's logic runs against them
//! in this crate's tests and from another crate. A stub's `Default` is the
//! machine that takes every write and answers every read; each knob names
//! one way of not doing so, and a stub's `on` sets the knobs a board
//! settles, from this crate's own tables.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};

use frameguin_contract::{
    Attached, BatteryCondition, BatteryInfo, BatteryState, CcPolarity, ChargeCurrentLimit,
    ChargeFlow, ChargeLimiter, ChassisState, ClickForce, DataRole, DeckMode, DeckState, Detail,
    DeviceError, DeviceResult, Epr, ExtenderStage, ExtenderState, Identity, LinkState, NetworkLink,
    PartKind, Platform, PortPartner, PortReading, PortRegisters, PowerLedLevel, PowerRole,
    PrivacyState, UsbSpeed,
};

use crate::bay;
use crate::drm::{Displays, Outputs};
use crate::ec::{
    self, Charger, ChassisEc, EcLogEc, Pack, PdPorts, PowerLedEc, PrivacyEc, SideEnables, ThermalEc,
};
use crate::ec_log::RawUptime;
use crate::led::LedClass;
use crate::lifetime::{EcBoot, Holders};
use crate::mirror::Mirrors;
use crate::part;
use crate::pd_controller::{self, ControllerRead};
use crate::platform;
use crate::state::{self, Store};
use crate::thermal::{FAN_ENTRIES, FAN_NOT_PRESENT, RawThresholds};
use crate::touchpad::HapticPad;
use crate::touchscreen::TouchSwitch;
use crate::usb::{BusDevice, RootDevice, UsbTree};

/// One PD controller's version blob, as a controller really answered: base
/// `3.8.50.00A`, application `1.0.0A`.
pub const PD_VERSION: [u8; crate::pd::VERSION_LEN] =
    [0x0a, 0x00, 0x50, 0x38, 0x62, 0x6e, 0x0a, 0x10];

/// An EC boot a mirror's evidence can name and a later reading can match.
pub const EC_BOOT: EcBoot = EcBoot::from_clocks(500_000, 1_000_000);

/// The EC an hour after [`EC_BOOT`], having restarted a minute ago.
pub const EC_RESTARTED: EcBoot = EcBoot::from_clocks(60, 1_003_600);

/// The host's boot id, and the id of the boot before it.
pub const HOST_BOOT: &str = "00000000-0000-4000-8000-000000000001";
pub const HOST_EARLIER: &str = "00000000-0000-4000-8000-000000000002";

/// What a board's firmware calls it, empty for [`Platform::Unknown`].
pub fn product(platform: Platform) -> &'static str {
    platform::spellings(platform)
        .first()
        .copied()
        .unwrap_or_default()
}

/// The haptic touchpad as detection would identify it, the descriptor
/// naming no maker and the vendor list naming one.
pub fn touchpad_identity() -> Identity {
    part::hid(
        PartKind::Touchpad,
        0x093a,
        0x1343,
        "Pixart Imaging, Inc.",
        "Haptic touchpad",
        "",
    )
}

/// The panel as its EDID identifies it, with the maker the vendor list
/// resolved.
pub fn display_identity() -> Identity {
    Identity {
        details: vec![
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
        ],
        ..part::edid(
            "CSW",
            "China Star Optoelectronics Technology Co., Ltd",
            4898,
            "MND508ZB1-1",
            "",
        )
    }
}

/// The pack as its own registers identify it.
pub fn battery_identity() -> Identity {
    part::sbs(
        "NVT",
        "FRANGWA",
        "0001",
        3_900,
        15_400,
        Some("2026-01-01".to_owned()),
    )
}

/// A store that never touches disk.
#[derive(Default)]
pub struct Memory {
    entries: Mutex<BTreeMap<String, String>>,
    refusing_saves: AtomicBool,
}

impl Memory {
    /// A disk that takes no more writes.
    pub fn refuse_saves(&self) {
        self.refusing_saves.store(true, Ordering::Relaxed);
    }
}

impl Store for Memory {
    fn get(&self, key: &str) -> Option<String> {
        self.entries.lock().unwrap().get(key).cloned()
    }

    fn set(&self, key: &str, value: Option<String>) {
        state::apply(&mut self.entries.lock().unwrap(), key, value);
    }

    fn save(&self, key: &str, value: String) -> DeviceResult<()> {
        if self.refusing_saves.load(Ordering::Relaxed) {
            return Err(DeviceError::Failed("the disk is full".into()));
        }
        self.set(key, Some(value));
        Ok(())
    }

    fn drop_prefix(&self, prefix: &str) {
        state::drop_prefix(&mut self.entries.lock().unwrap(), prefix);
    }
}

/// Mirrors over a store in memory, on a machine whose holders answer as
/// named.
pub fn mirrors(store: &Arc<Memory>, ec: Option<EcBoot>, host: Option<&str>) -> Mirrors {
    Mirrors::new(store.clone(), Holders::new(ec, host.map(str::to_owned)))
}

/// Polls once: the direct implementation never pends.
pub fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => unreachable!("the direct implementation never pends"),
    }
}

/// The block [`Gauge`] answers with.
pub fn block() -> BatteryInfo {
    BatteryInfo {
        state: BatteryState {
            percent: 80,
            flow: ChargeFlow::Idle,
            milliamps: 0,
            millivolts: 15_000,
        },
        remaining_capacity: 3_000,
        last_full_capacity: 3_600,
        design_capacity: 3_900,
        design_millivolts: 15_400,
        cycle_count: 12,
        charger_connected: true,
        critical: false,
    }
}

/// A pack that answers its block, and its condition unless told not to.
pub struct Gauge {
    pub answering: bool,
}

impl Default for Gauge {
    fn default() -> Self {
        Self { answering: true }
    }
}

impl Pack for Gauge {
    fn identity(&self) -> Option<Identity> {
        Some(battery_identity())
    }

    fn info(&self) -> Option<BatteryInfo> {
        Some(block())
    }

    fn condition(&self) -> Option<BatteryCondition> {
        self.answering.then(|| BatteryCondition {
            cell_millivolts: vec![3_750, 3_751, 3_749, 3_750],
            alarms: Vec::new(),
            decicelsius: 301,
        })
    }
}

/// An extender two days into its countdown.
pub const EXTENDER: ExtenderState = ExtenderState {
    enabled: true,
    stage: ExtenderStage::Inactive,
    trigger_days: 5,
    first_stage_seconds: Some(3 * 86_400),
    reset_minutes: 30,
    reset_seconds: Some(30 * 60),
    held: None,
};

pub const fn cap(milliamps: u32) -> ChargeCurrentLimit {
    ChargeCurrentLimit::Limit(NonZeroU32::new(milliamps).unwrap())
}

/// A charger holding one ceiling, taking every cap unless told to refuse
/// them, and logging what it took.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is one behavior the stub is told to have; every combination is a test case"
)]
pub struct EcCharger {
    pub limit: Mutex<u8>,
    pub caps: bool,
    pub lifted_on_sleep: bool,
    pub refusing: bool,
    pub written: Mutex<Vec<ChargeCurrentLimit>>,
    pub extender: bool,
    /// None on a charger whose registers nothing decodes.
    pub limiter: Option<ChargeLimiter>,
    /// Run as a charge limit is written, for what else happens meanwhile.
    pub on_limit: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl Default for EcCharger {
    fn default() -> Self {
        Self {
            limit: Mutex::new(100),
            caps: true,
            lifted_on_sleep: false,
            refusing: false,
            written: Mutex::default(),
            extender: true,
            limiter: Some(ChargeLimiter::Charger),
            on_limit: OnceLock::new(),
        }
    }
}

impl EcCharger {
    /// Sets only what the board settles of its EC's charger.
    pub fn on(platform: Platform) -> Self {
        Self {
            lifted_on_sleep: ec::lifts_current_limit_on_sleep(platform),
            limiter: ec::carries_raa489108(platform).then_some(ChargeLimiter::Charger),
            ..Self::default()
        }
    }
}

impl Charger for EcCharger {
    fn charge_limit(&self) -> DeviceResult<u8> {
        Ok(*self.limit.lock().unwrap())
    }

    fn set_charge_limit(&self, percent: u8) -> DeviceResult<()> {
        *self.limit.lock().unwrap() = percent;
        if let Some(meanwhile) = self.on_limit.get() {
            meanwhile();
        }
        Ok(())
    }

    fn set_charge_current_limit(&self, limit: ChargeCurrentLimit) -> DeviceResult<()> {
        if self.refusing {
            return Err(DeviceError::Failed("no EC".into()));
        }
        self.written.lock().unwrap().push(limit);
        Ok(())
    }

    fn charge_current_limit_supported(&self) -> bool {
        self.caps
    }

    fn current_limit_lifted_on_sleep(&self) -> bool {
        self.lifted_on_sleep
    }

    fn extender(&self) -> DeviceResult<ExtenderState> {
        if self.extender {
            Ok(EXTENDER)
        } else {
            Err(DeviceError::Failed("invalid command".into()))
        }
    }

    fn charge_limiter_supported(&self) -> bool {
        self.limiter.is_some()
    }

    fn charge_limiter(&self) -> DeviceResult<ChargeLimiter> {
        self.limiter
            .ok_or_else(|| DeviceError::Failed("no such charger".into()))
    }
}

/// Every write the EC and the kernel took, in the order they took them.
pub type Log = Arc<Mutex<Vec<String>>>;

pub fn writes(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

/// An EC holding one level, logging every write, and refusing them all
/// once told to.
pub struct LedEc {
    pub level: Mutex<(u8, PowerLedLevel)>,
    pub custom: bool,
    pub auto: bool,
    pub refusing: bool,
    pub log: Log,
}

impl Default for LedEc {
    fn default() -> Self {
        Self {
            level: Mutex::new((55, PowerLedLevel::High)),
            custom: true,
            auto: true,
            refusing: false,
            log: Log::default(),
        }
    }
}

impl LedEc {
    /// The custom levels are the firmware's, which no board settles.
    pub fn on(platform: Platform, custom: bool) -> Self {
        Self {
            custom,
            auto: custom && ec::follows_power_led_auto(platform),
            ..Self::default()
        }
    }
}

impl PowerLedEc for LedEc {
    fn power_led_level(&self) -> DeviceResult<(u8, PowerLedLevel)> {
        Ok(*self.level.lock().unwrap())
    }

    fn set_power_led_level(&self, level: PowerLedLevel) -> DeviceResult<()> {
        if self.refusing {
            return Err(DeviceError::Failed("no EC".into()));
        }
        self.level.lock().unwrap().1 = level;
        self.log.lock().unwrap().push(format!("level {level:?}"));
        Ok(())
    }

    fn set_power_led_percentage(&self, percent: u8) -> DeviceResult<()> {
        if self.refusing {
            return Err(DeviceError::Failed("no EC".into()));
        }
        *self.level.lock().unwrap() = (percent, PowerLedLevel::Custom);
        self.log.lock().unwrap().push(format!("percent {percent}"));
        Ok(())
    }

    fn custom_power_led_levels(&self) -> bool {
        self.custom
    }

    fn power_led_auto(&self) -> bool {
        self.auto
    }
}

/// Which writes the kernel turns down, moved under a device that already
/// has the [`Leds`].
#[derive(Default)]
pub struct Refusals {
    pub darken: AtomicBool,
    pub flash: AtomicBool,
    pub release: AtomicBool,
}

fn refused(refusal: &AtomicBool) -> DeviceResult<()> {
    if refusal.load(Ordering::Relaxed) {
        return Err(DeviceError::Failed("trigger: permission denied".into()));
    }
    Ok(())
}

/// A LED class with one node, or none, keeping the kernel's account of
/// whether the LED is held dark or held lit.
pub struct Leds {
    pub controllable: bool,
    pub dark: Mutex<bool>,
    pub lit: Mutex<bool>,
    pub refusing: Arc<Refusals>,
    pub log: Log,
}

impl Default for Leds {
    fn default() -> Self {
        Self {
            controllable: true,
            dark: Mutex::new(false),
            lit: Mutex::new(false),
            refusing: Arc::default(),
            log: Log::default(),
        }
    }
}

impl LedClass for Leds {
    fn controllable(&self) -> bool {
        self.controllable
    }

    fn held_dark(&self) -> bool {
        self.controllable && *self.dark.lock().unwrap()
    }

    fn held(&self) -> bool {
        self.held_dark() || *self.lit.lock().unwrap()
    }

    fn darken(&self) -> DeviceResult<()> {
        if !self.controllable {
            return Err(DeviceError::NotSupported(
                "the kernel has no node to hold this LED with".into(),
            ));
        }
        refused(&self.refusing.darken)?;
        *self.dark.lock().unwrap() = true;
        *self.lit.lock().unwrap() = false;
        self.log.lock().unwrap().push("darken".into());
        Ok(())
    }

    fn flash(&self, lit: bool) -> DeviceResult<()> {
        if !self.controllable {
            return Err(DeviceError::NotSupported(
                "the kernel has no node to hold this LED with".into(),
            ));
        }
        refused(&self.refusing.flash)?;
        *self.dark.lock().unwrap() = !lit;
        *self.lit.lock().unwrap() = lit;
        let phase = if lit { "lit" } else { "dark" };
        self.log.lock().unwrap().push(phase.into());
        Ok(())
    }

    fn release(&self) -> DeviceResult<()> {
        if !self.held_dark() {
            return Ok(());
        }
        refused(&self.refusing.release)?;
        *self.dark.lock().unwrap() = false;
        self.log.lock().unwrap().push("release".into());
        Ok(())
    }
}

/// An EC answering for the charging LED's side enables, or refusing them
/// where they are None.
pub struct Sides {
    pub enables: Option<(bool, bool)>,
    /// How many reads fail before the EC answers them.
    pub failing_first: Mutex<u8>,
}

impl Default for Sides {
    fn default() -> Self {
        Self {
            enables: Some((true, false)),
            failing_first: Mutex::new(0),
        }
    }
}

impl SideEnables for Sides {
    fn side_enables(&self) -> DeviceResult<(bool, bool)> {
        let mut left = self.failing_first.lock().unwrap();
        let fails = *left > 0;
        *left = left.saturating_sub(1);
        self.enables
            .filter(|_| !fails)
            .ok_or_else(|| DeviceError::Failed("no such GPIO".into()))
    }
}

/// A pad that takes every write, or refuses every one, holding what it took.
#[derive(Default)]
pub struct Haptic {
    pub refusing: bool,
    pub haptic_intensity: Mutex<Option<u8>>,
    pub click_force: Mutex<Option<ClickForce>>,
}

/// What [`Haptic::sent_by_another_system`] leaves the pad holding.
pub const OTHER_SYSTEMS: (Option<u8>, Option<ClickForce>) = (Some(100), Some(ClickForce::Low));

impl Haptic {
    pub fn held(&self) -> (Option<u8>, Option<ClickForce>) {
        (
            *self.haptic_intensity.lock().unwrap(),
            *self.click_force.lock().unwrap(),
        )
    }

    pub fn sent_by_another_system(&self) {
        let (intensity, force) = OTHER_SYSTEMS;
        *self.haptic_intensity.lock().unwrap() = intensity;
        *self.click_force.lock().unwrap() = force;
    }

    fn answer(&self) -> DeviceResult<()> {
        if self.refusing {
            Err(DeviceError::Failed("no pad".into()))
        } else {
            Ok(())
        }
    }
}

impl HapticPad for Haptic {
    fn set_haptic_intensity(&self, percent: u8) -> DeviceResult<()> {
        self.answer()?;
        *self.haptic_intensity.lock().unwrap() = Some(percent);
        Ok(())
    }

    fn set_click_force(&self, force: ClickForce) -> DeviceResult<()> {
        self.answer()?;
        *self.click_force.lock().unwrap() = Some(force);
        Ok(())
    }
}

/// One port as a stub answers for it: the first is charging under a 100 W
/// contract, every other is empty.
pub fn port(index: u8) -> PortReading {
    let charging = index == 0;
    PortReading {
        partner: if charging {
            PortPartner::Source
        } else {
            PortPartner::Nothing
        },
        contract: charging,
        power_role: PowerRole::Sink,
        data_role: if charging {
            DataRole::DownstreamFacing
        } else {
            DataRole::UpstreamFacing
        },
        millivolts: if charging { 20_000 } else { 0 },
        milliamps: if charging { 5000 } else { 0 },
        charging,
        video: false,
        vconn: charging,
        cc: CcPolarity::Cc1,
        epr: Epr::Unsupported,
        registers: None,
    }
}

/// An EC answering for two controllers and `count` ports, refusing every
/// number past them — or answering past them anyway, the way a board has
/// been seen to.
pub struct Connectors {
    pub controllers: u8,
    pub count: u8,
    /// Answers for any port asked for rather than refusing one past the
    /// last, which is what a board does that reads past its own array.
    pub refusing_none: bool,
    /// A port with a device drawing power through it.
    pub sink: Option<u8>,
    /// Ports carrying video.
    pub video: Vec<u8>,
    /// Ports whose entry the EC refuses, set after detection, since its
    /// walk stops at the first refused entry.
    pub refusing_states: Mutex<Vec<u8>>,
    /// What every port's register span reads as.
    pub registers: PortRegisters,
    /// Ports whose controller answers other than the EC's entry for them.
    pub live: Vec<(u8, PortReading)>,
    /// Controllers that refuse the read of a port's registers.
    pub refusing_controllers: Vec<(u8, u16)>,
    /// Every port whose registers were read, with the controller they were
    /// read from, in order.
    pub controller_reads: Mutex<Vec<(u8, (u8, u16))>>,
    /// Controllers whose port mask is other than both ports enabled.
    pub masks: Mutex<BTreeMap<(u8, u16), u8>>,
    /// Controllers that refuse the port mask read.
    pub refusing_masks: Vec<(u8, u16)>,
    /// Every controller a port mask was asked of, in order.
    pub masks_read: Mutex<Vec<(u8, u16)>>,
    /// Every port mask written, with the controller it was written to, in
    /// order.
    pub masks_written: Mutex<Vec<((u8, u16), u8)>>,
    /// How many reads after a mask write still answer the mask before it.
    pub mask_lag: u32,
    pub pending: Mutex<Option<Pending>>,
    /// The bay module's EEPROM address and contents, and None for a bay
    /// where no EEPROM answers.
    pub bay: Option<(u16, Vec<u8>)>,
}

/// The last mask written, and how many reads of its controller go on
/// answering the mask before it.
pub struct Pending {
    controller: (u8, u16),
    mask: u8,
    left: u32,
}

impl Connectors {
    /// Port `index` turned off in its controller's mask, the controller
    /// placed from `platform`'s table.
    #[must_use]
    pub fn with_port_off(mut self, platform: Platform, index: u8) -> Self {
        let controller = pd_controller::controller_of(index);
        if let Some(&address) = pd_controller::controllers(platform).get(controller) {
            self.masks
                .get_mut()
                .unwrap()
                .insert(address, 0b11 & !pd_controller::enable_bit(index));
        }
        self
    }

    fn entry(&self, index: u8) -> PortReading {
        let mut reading = port(index);
        if self.sink == Some(index) {
            reading.partner = PortPartner::Sink;
        }
        reading.video = self.video.contains(&index);
        reading
    }

    fn mask(&self, controller: (u8, u16)) -> u8 {
        self.masks
            .lock()
            .unwrap()
            .get(&controller)
            .copied()
            .unwrap_or(0b11)
    }
}

impl Default for Connectors {
    fn default() -> Self {
        Self {
            controllers: 2,
            count: 4,
            refusing_none: false,
            sink: None,
            video: Vec::new(),
            refusing_states: Mutex::new(Vec::new()),
            registers: PortRegisters {
                cable: None,
                pd: None,
                measured_millivolts: 0,
            },
            refusing_controllers: Vec::new(),
            live: Vec::new(),
            controller_reads: Mutex::new(Vec::new()),
            masks: Mutex::default(),
            refusing_masks: Vec::new(),
            masks_read: Mutex::new(Vec::new()),
            masks_written: Mutex::new(Vec::new()),
            mask_lag: 0,
            pending: Mutex::new(None),
            bay: None,
        }
    }
}

/// A bay module's descriptor holding `blocks`, each a block type and its
/// data, under a header that checks.
pub fn module(blocks: &[(u8, &[u8])]) -> Vec<u8> {
    let body: Vec<u8> = blocks
        .iter()
        .flat_map(|(kind, data)| {
            let len = u8::try_from(data.len()).expect("a block fits a length byte");
            [*kind, len].into_iter().chain(data.iter().copied())
        })
        .collect();
    let mut header = vec![0; bay::HEADER_LEN];
    let body_len = u32::try_from(body.len()).expect("a descriptor fits a word");
    header[bay::DESCRIPTOR_LENGTH..bay::DESCRIPTOR_LENGTH + 4]
        .copy_from_slice(&body_len.to_le_bytes());
    let crc = bay::crc32(&header[..bay::HEADER_CRC]);
    header[bay::HEADER_CRC..bay::HEADER_CRC + 4].copy_from_slice(&crc.to_le_bytes());
    header.extend(body);
    header
}

pub fn ccg8s_module(address: u8) -> Vec<u8> {
    module(&[(bay::PD_BLOCK, &[bay::CCG8S, address])])
}

pub fn ej889i_module() -> Vec<u8> {
    let (ej889i, address) = (1, 0x60);
    module(&[(bay::PD_BLOCK, &[ej889i, address])])
}

impl PdPorts for Connectors {
    fn pd_controllers(&self) -> u8 {
        self.controllers
    }

    fn port_state(&self, index: u8) -> DeviceResult<Option<PortReading>> {
        if self.refusing_states.lock().unwrap().contains(&index) {
            return Err(DeviceError::NotSupported("port state refused".into()));
        }
        Ok((self.refusing_none || index < self.count).then(|| self.entry(index)))
    }

    fn port_controller(&self, port: u8, controller: (u8, u16)) -> DeviceResult<ControllerRead> {
        self.controller_reads
            .lock()
            .unwrap()
            .push((port, controller));
        if self.refusing_controllers.contains(&controller) {
            return Err(DeviceError::NotSupported("register read refused".into()));
        }
        let reading = self
            .live
            .iter()
            .find(|(index, _)| *index == port)
            .map_or_else(|| self.entry(port), |(_, reading)| reading.clone());
        Ok(ControllerRead {
            partner: reading.partner,
            contract: reading.contract,
            power_role: reading.power_role,
            data_role: reading.data_role,
            millivolts: reading.millivolts,
            milliamps: reading.milliamps,
            vconn: reading.vconn,
            cc: reading.cc,
            epr_active: reading.epr == Epr::Active,
            registers: self.registers,
        })
    }

    fn port_enable(&self, controller: (u8, u16)) -> DeviceResult<u8> {
        self.masks_read.lock().unwrap().push(controller);
        if self.refusing_masks.contains(&controller) {
            return Err(DeviceError::NotSupported("mask read refused".into()));
        }
        let mut pending = self.pending.lock().unwrap();
        if let Some(write) = pending.as_mut()
            && write.controller == controller
        {
            if write.left > 0 {
                write.left -= 1;
            } else {
                self.masks.lock().unwrap().insert(controller, write.mask);
                *pending = None;
            }
        }
        Ok(self.mask(controller))
    }

    fn set_port_enable(&self, controller: (u8, u16), mask: u8) -> DeviceResult<()> {
        if self.refusing_masks.contains(&controller) {
            return Err(DeviceError::NotSupported("mask write refused".into()));
        }
        self.masks_written.lock().unwrap().push((controller, mask));
        if self.mask_lag == 0 {
            self.masks.lock().unwrap().insert(controller, mask);
        } else {
            *self.pending.lock().unwrap() = Some(Pending {
                controller,
                mask,
                left: self.mask_lag,
            });
        }
        Ok(())
    }

    fn eeprom(&self, _bus: u8, address: u16, offset: usize, len: usize) -> DeviceResult<Vec<u8>> {
        self.bay
            .as_ref()
            .filter(|(at, _)| *at == address)
            .and_then(|(_, contents)| contents.get(offset..offset + len))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| DeviceError::NotSupported("EEPROM read refused".into()))
    }
}

/// The panel lit and nothing else.
pub const PANEL_ONLY: Option<Displays> = Some(Displays {
    internal: true,
    external: 0,
});

/// One monitor lit and the panel dark.
pub const ONE_MONITOR: Option<Displays> = Some(Displays {
    internal: false,
    external: 1,
});

/// The DRM class.
pub struct Screens {
    /// None for a class that does not read.
    pub displays: Option<Displays>,
    /// How many times the class was read.
    pub reads: Mutex<u32>,
}

impl Default for Screens {
    fn default() -> Self {
        Self {
            displays: PANEL_ONLY,
            reads: Mutex::new(0),
        }
    }
}

impl Outputs for Screens {
    fn displays(&self) -> Option<Displays> {
        *self.reads.lock().unwrap() += 1;
        self.displays
    }
}

pub struct Cover {
    pub state: ChassisState,
    /// Firmware without the chassis commands.
    pub refusing: bool,
    /// None for firmware without the deck state command.
    pub deck: Mutex<Option<DeckState>>,
    pub modes_written: Mutex<Vec<DeckMode>>,
    /// How many of the next writes of [`DeckMode::Automatic`] are refused.
    pub refusing_automatic: Mutex<u32>,
}

impl Default for Cover {
    fn default() -> Self {
        Self {
            state: ChassisState {
                open: false,
                opened: 2,
                found_open: 1,
            },
            refusing: false,
            deck: Mutex::new(Some(DeckState::On)),
            modes_written: Mutex::default(),
            refusing_automatic: Mutex::default(),
        }
    }
}

impl ChassisEc for Cover {
    fn chassis(&self) -> DeviceResult<ChassisState> {
        if self.refusing {
            return Err(DeviceError::Failed("invalid command".into()));
        }
        Ok(self.state)
    }

    fn deck_state(&self) -> DeviceResult<DeckState> {
        self.deck
            .lock()
            .unwrap()
            .ok_or_else(|| DeviceError::Failed("invalid command".into()))
    }

    fn set_deck_mode(&self, mode: DeckMode) -> DeviceResult<()> {
        let mut refusing = self.refusing_automatic.lock().unwrap();
        if mode == DeckMode::Automatic && *refusing > 0 {
            *refusing -= 1;
            return Err(DeviceError::Failed("the EC did not answer".into()));
        }
        self.modes_written.lock().unwrap().push(mode);
        *self.deck.lock().unwrap() = Some(match mode {
            DeckMode::Automatic => DeckState::On,
            DeckMode::ForceOn => DeckState::ForceOn,
            DeckMode::ForceOff => DeckState::ForceOff,
        });
        Ok(())
    }
}

pub struct Sliders {
    pub switches: PrivacyState,
    /// Firmware without the privacy switches command.
    pub refusing: bool,
}

impl Default for Sliders {
    fn default() -> Self {
        Self {
            switches: PrivacyState {
                camera: true,
                microphone: false,
            },
            refusing: false,
        }
    }
}

impl PrivacyEc for Sliders {
    fn privacy_switches(&self) -> DeviceResult<PrivacyState> {
        if self.refusing {
            return Err(DeviceError::Failed("invalid command".into()));
        }
        Ok(self.switches)
    }
}

/// An EC up ten minutes from hibernation that cut the power for heat five
/// minutes ago.
pub struct Uptime {
    /// None for an EC refusing the crash read.
    pub panic: Option<bool>,
    /// Firmware without the uptime command.
    pub refusing: bool,
}

impl Default for Uptime {
    fn default() -> Self {
        Self {
            panic: Some(false),
            refusing: false,
        }
    }
}

impl EcLogEc for Uptime {
    fn uptime(&self) -> DeviceResult<RawUptime> {
        if self.refusing {
            return Err(DeviceError::Failed("invalid command".into()));
        }
        Ok(RawUptime {
            uptime_ms: 600_000,
            reset_flags: 0x48,
            resets: [(0, 0), (0, 0), (0, 0), (0x8008, 300_000)],
        })
    }

    fn panic_recorded(&self) -> DeviceResult<bool> {
        self.panic
            .ok_or_else(|| DeviceError::Failed("invalid command".into()))
    }
}

/// A route holding a level it reports — the pad's, on by default — or
/// holding nothing, and failing every read or refusing every write once
/// told to.
pub struct Route {
    pub level: Mutex<Option<bool>>,
    pub unreadable: bool,
    pub refusing: bool,
}

impl Default for Route {
    fn default() -> Self {
        Self {
            level: Mutex::new(Some(true)),
            unreadable: false,
            refusing: false,
        }
    }
}

impl TouchSwitch for Route {
    fn reading(&self) -> DeviceResult<Option<bool>> {
        if self.unreadable {
            return Err(DeviceError::Failed("no line".into()));
        }
        Ok(*self.level.lock().unwrap())
    }

    fn set_enabled(&self, enabled: bool) -> DeviceResult<()> {
        if self.refusing {
            return Err(DeviceError::Failed("no panel".into()));
        }
        if let Some(level) = self.level.lock().unwrap().as_mut() {
            *level = enabled;
        }
        Ok(())
    }
}

pub struct Hub {
    pub devices: Vec<Attached>,
    /// A machine whose USB bus cannot be listed.
    pub refusing: bool,
    /// What every card's firmware report answers.
    pub firmware: Option<String>,
    /// The device directories firmware was asked of.
    pub asked: Mutex<Vec<PathBuf>>,
    /// Every device's `devnum`; raising it reconnects them all.
    pub connection: Mutex<u16>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            devices: vec![
                Attached {
                    controller: "0000:00:0d.0".to_owned(),
                    root_port: 2,
                    vendor_id: 0x04c5,
                    product_id: 0x2028,
                    manufacturer: "iODD".to_owned(),
                    product: "iodd_ST400".to_owned(),
                    speed: UsbSpeed::Super,
                    firmware: String::new(),
                    network: Vec::new(),
                    storage: vec![2_000_398_934_016],
                },
                Attached {
                    controller: "0000:00:0d.0".to_owned(),
                    root_port: 3,
                    vendor_id: 0x0bda,
                    product_id: 0x8153,
                    manufacturer: "Realtek".to_owned(),
                    product: "USB 10/100/1000 LAN".to_owned(),
                    speed: UsbSpeed::Super,
                    firmware: String::new(),
                    network: vec![NetworkLink {
                        interface: "enp0s13f0u3".to_owned(),
                        mac: "00:e0:4c:68:02:00".to_owned(),
                        state: LinkState::Up,
                        megabits: 1000,
                    }],
                    storage: Vec::new(),
                },
                Attached {
                    controller: "0000:00:14.0".to_owned(),
                    root_port: 5,
                    vendor_id: 0x32ac,
                    product_id: 0x0002,
                    manufacturer: "Framework".to_owned(),
                    product: "HDMI Expansion Card".to_owned(),
                    speed: UsbSpeed::Full,
                    firmware: "3.0.10.06A".to_owned(),
                    network: Vec::new(),
                    storage: Vec::new(),
                },
            ],
            refusing: false,
            firmware: Some("3.0.10.06A".to_owned()),
            asked: Mutex::default(),
            connection: Mutex::new(2),
        }
    }
}

/// The webcam module as the bus announces it.
pub fn webcam() -> BusDevice {
    BusDevice {
        vendor_id: 0x32ac,
        product_id: 0x001c,
        manufacturer: "Framework".to_owned(),
        product: "Laptop Webcam Module (2nd Gen)".to_owned(),
        serial: "FRANJBCHA00000000P".to_owned(),
        version: "1.1.1".to_owned(),
    }
}

/// The fingerprint reader as the bus announces it.
pub fn reader() -> BusDevice {
    BusDevice {
        vendor_id: 0x27c6,
        product_id: 0x609c,
        manufacturer: "Goodix Technology Co., Ltd.".to_owned(),
        product: "Goodix Fingerprint USB Device".to_owned(),
        serial: "UID00000000_0000_MOC_B0".to_owned(),
        version: "1.0.0".to_owned(),
    }
}

impl UsbTree for Hub {
    fn root_devices(&self) -> DeviceResult<Vec<RootDevice>> {
        if self.refusing {
            return Err(DeviceError::Failed("no USB bus".into()));
        }
        Ok(self
            .devices
            .iter()
            .map(|attached| RootDevice {
                attached: Attached {
                    firmware: String::new(),
                    network: Vec::new(),
                    storage: Vec::new(),
                    ..attached.clone()
                },
                path: hub_path(attached),
                connection: *self.connection.lock().unwrap(),
            })
            .collect())
    }

    fn card_firmware(&self, device: &Path) -> Option<String> {
        self.asked.lock().unwrap().push(device.to_owned());
        self.firmware.clone()
    }

    fn network(&self, device: &Path) -> Vec<NetworkLink> {
        self.at(device)
            .map_or_default(|attached| attached.network.clone())
    }

    fn storage(&self, device: &Path) -> Vec<u64> {
        self.at(device)
            .map_or_default(|attached| attached.storage.clone())
    }
}

impl Hub {
    fn at(&self, device: &Path) -> Option<&Attached> {
        self.devices
            .iter()
            .find(|attached| hub_path(attached) == device)
    }
}

fn hub_path(attached: &Attached) -> PathBuf {
    PathBuf::from(format!("{}-{}", attached.controller, attached.root_port))
}

/// The memmap's fan words: `spinning` first, no fan in the rest.
pub fn fans(spinning: &[u16]) -> Vec<u16> {
    let mut words = spinning.to_vec();
    words.resize(usize::from(FAN_ENTRIES), FAN_NOT_PRESENT);
    words
}

/// A write [`Vents`] took for one fan.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FanWrite {
    Rpm(u8, u32),
    Auto(u8),
}

/// An EC answering every thermal read, one of its sensors unpowered.
pub struct Vents {
    /// The memmap's sensor bytes, which a test can move between reads.
    pub sensors: Mutex<Vec<u8>>,
    pub fans: Vec<u16>,
    /// Firmware whose memmap does not answer.
    pub refusing: bool,
    /// None for firmware without the threshold read.
    pub thresholds: Option<RawThresholds>,
    /// None for firmware without the fan duty read.
    pub fan_duty: Option<u8>,
    /// None for firmware without the throttle read.
    pub throttle: Option<(u8, u8)>,
    /// A sensor not named here is `sensor` and its index.
    pub names: BTreeMap<u8, String>,
    /// The fan ranges the EC holds, over the one in `thresholds`.
    pub ramps: Mutex<BTreeMap<u8, (u32, u32)>>,
    /// None for an EC that does not answer for its build.
    pub build: Mutex<Option<String>>,
    /// Firmware with the threshold write.
    pub settable: bool,
    /// The sensors whose write the EC refuses.
    pub refusing_writes: Mutex<Vec<u8>>,
    /// How many threshold, fan duty and throttle reads fail before the EC
    /// answers them.
    pub failing_first: Mutex<u8>,
    /// False for firmware without the per-fan target and auto commands.
    pub drives: bool,
    /// The fan writes the firmware refuses, which a test can change between
    /// writes.
    pub refuses: Mutex<fn(&FanWrite) -> bool>,
    pub fan_writes: Mutex<Vec<FanWrite>>,
}

impl Vents {
    fn fan_write(&self, write: FanWrite) -> DeviceResult<()> {
        let refuses = *self.refuses.lock().unwrap();
        if refuses(&write) {
            return Err(DeviceError::Failed("invalid command".into()));
        }
        self.fan_writes.lock().unwrap().push(write);
        Ok(())
    }

    /// Every fan write taken since the last call.
    pub fn fan_writes(&self) -> Vec<FanWrite> {
        std::mem::take(&mut *self.fan_writes.lock().unwrap())
    }

    /// Sets every present sensor's reading.
    pub fn read_kelvin(&self, kelvin: u16) {
        let byte = u8::try_from(kelvin - 200).unwrap();
        for sensor in self.sensors.lock().unwrap().iter_mut() {
            if *sensor < 0xfc {
                *sensor = byte;
            }
        }
    }

    fn fails_this_read(&self) -> bool {
        let mut left = self.failing_first.lock().unwrap();
        let fails = *left > 0;
        *left = left.saturating_sub(1);
        fails
    }
}

impl Default for Vents {
    fn default() -> Self {
        Self {
            sensors: Mutex::new(vec![140, 0xff, 0xfd, 0xff]),
            fans: fans(&[2400]),
            refusing: false,
            thresholds: Some(RawThresholds {
                host: [0, 361, 371],
                fan_off: 313,
                fan_max: 348,
            }),
            fan_duty: Some(45),
            throttle: Some((0, 0)),
            names: BTreeMap::new(),
            ramps: Mutex::default(),
            build: Mutex::new(Some("sakura-3.0.4-34ebc93 2026-05-26 04:34:57 a@b".into())),
            settable: true,
            refusing_writes: Mutex::default(),
            failing_first: Mutex::new(0),
            drives: true,
            refuses: Mutex::new(|_| false),
            fan_writes: Mutex::default(),
        }
    }
}

impl ThermalEc for Vents {
    fn thermal_memmap(&self) -> DeviceResult<(Vec<u8>, Vec<u16>)> {
        if self.refusing {
            return Err(DeviceError::Failed("no memmap".into()));
        }
        Ok((self.sensors.lock().unwrap().clone(), self.fans.clone()))
    }

    fn sensor_name(&self, index: u8) -> DeviceResult<String> {
        Ok(self
            .names
            .get(&index)
            .cloned()
            .unwrap_or_else(|| format!("sensor{index}")))
    }

    fn thresholds(&self, index: u8) -> DeviceResult<RawThresholds> {
        let raw = self
            .thresholds
            .filter(|_| !self.fails_this_read())
            .ok_or_else(|| DeviceError::Failed("invalid command".into()))?;
        let (fan_off, fan_max) = self
            .ramps
            .lock()
            .unwrap()
            .get(&index)
            .copied()
            .unwrap_or((raw.fan_off, raw.fan_max));
        Ok(RawThresholds {
            fan_off,
            fan_max,
            ..raw
        })
    }

    fn sets_thresholds(&self) -> bool {
        self.settable
    }

    fn build(&self) -> DeviceResult<String> {
        self.build
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| DeviceError::Failed("no answer".into()))
    }

    fn set_fan_ramp(&self, index: u8, start: u32, full: u32) -> DeviceResult<()> {
        if self.refusing_writes.lock().unwrap().contains(&index) {
            return Err(DeviceError::Failed("the EC refused".into()));
        }
        self.ramps.lock().unwrap().insert(index, (start, full));
        Ok(())
    }

    fn fan_duty(&self, _index: u8) -> DeviceResult<u8> {
        self.fan_duty
            .filter(|_| !self.fails_this_read())
            .ok_or_else(|| DeviceError::Failed("invalid command".into()))
    }

    fn throttle(&self) -> DeviceResult<(u8, u8)> {
        self.throttle
            .filter(|_| !self.fails_this_read())
            .ok_or_else(|| DeviceError::Failed("invalid command".into()))
    }

    fn set_fan_rpm(&self, index: u8, rpm: u32) -> DeviceResult<()> {
        self.fan_write(FanWrite::Rpm(index, rpm))
    }

    fn set_fan_auto(&self, index: u8) -> DeviceResult<()> {
        self.fan_write(FanWrite::Auto(index))
    }

    fn drives_fans(&self) -> bool {
        self.drives
    }
}
