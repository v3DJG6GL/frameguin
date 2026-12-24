//! The embedded controller: one method per operation the daemon performs on
//! it.
//!
//! `Ec` is the only holder of the `CrosEc`. Every method takes the lock and
//! releases it before returning, and none calls another through the handle —
//! `Mutex` does not re-enter, so a method that wants two commands under one
//! lock issues both against the guard it already holds, as
//! `Ec::side_enables` does.
//!
//! Deliberately absent: the LEDs' off, which the kernel arbitrates
//! ([`crate::led`]), and the haptic touchpad, which `framework_lib` drives
//! over HID ([`crate::touchpad`]).

use std::num::NonZeroU32;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use frameguin_contract::{self as contract, Board, DeviceError, DeviceResult, Platform};
use framework_lib::chromium_ec::command::{EcCommands, EcRequestRaw};
use framework_lib::chromium_ec::commands::{
    DeckStateMode, EcRequestDeckState, EcRequestGetPdPortState, EcRequestGetUptimeInfo,
    EcRequestReadPdVersionV0, EcRequestReadPdVersionV1, FpLedBrightnessLevel,
};
use framework_lib::chromium_ec::i2c_passthrough::{
    MAX_I2C_CHUNK, i2c_read, i2c_read_16bit_addr, i2c_write,
};
use framework_lib::chromium_ec::{CrosEc, CrosEcDriver, EcError, EcResponseStatus, EcResult};
use framework_lib::power;

use crate::charger;
use crate::ec_log::RawUptime;
use crate::extender;
use crate::lifetime::EcBoot;
use crate::part::{self, Identity};
use crate::pd;
use crate::pd_controller;
use crate::sbs;
use crate::thermal;

/// What the power LED's device needs of the EC: the level it holds, the two
/// writes that move it, and whether the firmware has the levels that came
/// with command v1.
pub trait PowerLedEc: Send + Sync {
    /// The brightness percentage and the level the EC reports it as.
    /// `Custom` is what it answers after any raw percentage write, and on
    /// firmware that names no level, for a percentage no level stands for.
    fn power_led_level(&self) -> DeviceResult<(u8, contract::PowerLedLevel)>;
    /// Refuses `Custom` and `Off`, the two levels the EC has no setting for.
    fn set_power_led_level(&self, level: contract::PowerLedLevel) -> DeviceResult<()>;
    fn set_power_led_percentage(&self, percent: u8) -> DeviceResult<()>;
    /// Whether the firmware takes a raw percentage, and with it the
    /// ultra-low level.
    fn custom_power_led_levels(&self) -> bool;
    fn power_led_auto(&self) -> bool;
}

/// What the battery's device needs of the pack: whether one answers in the
/// EC's block and what it is, the block itself, and what the pack says past
/// it.
pub trait Pack: Send + Sync {
    /// The pack as a part, and None where none answers in the block. This is
    /// the presence check, and it rests on the block alone: the manufacturing
    /// date is a transfer to the pack, and a pack that will not give one is
    /// still a pack.
    fn identity(&self) -> Option<Identity>;
    fn info(&self) -> Option<contract::BatteryInfo>;
    fn condition(&self) -> Option<contract::BatteryCondition>;
}

/// What the ports' device needs of the EC: how many PD controllers answered,
/// one port's state, what that port's controller reads of its state, cable
/// and bus, and which of its ports the controller has enabled.
pub trait PdPorts: Send + Sync {
    /// How many controllers the EC reports a version for. Each drives at
    /// most two ports, which is what bounds the walk — the EC cannot be
    /// asked how many ports a board has, and asking it past the last one is
    /// not safe (see `docs/hardware/usb-c.md`).
    fn pd_controllers(&self) -> u8;
    /// None where the EC refuses the number as out of range. A second bound
    /// rather than the only one, since a board has been seen to answer past
    /// its last port instead of refusing.
    fn port_state(&self, port: u8) -> DeviceResult<Option<contract::PortReading>>;
    /// Read from `controller` — its (EC I2C port, 7-bit address) — over I2C
    /// passthrough.
    fn port_controller(
        &self,
        port: u8,
        controller: (u8, u16),
    ) -> DeviceResult<pd_controller::ControllerRead>;
    /// `controller`'s port mask over I2C passthrough, a bit per connector set
    /// where it is enabled.
    fn port_enable(&self, controller: (u8, u16)) -> DeviceResult<u8>;
    fn set_port_enable(&self, controller: (u8, u16), mask: u8) -> DeviceResult<()>;
    /// `len` bytes from `offset` of the EEPROM at `address` on `bus`, which
    /// takes 16-bit offsets.
    fn eeprom(&self, bus: u8, address: u16, offset: usize, len: usize) -> DeviceResult<Vec<u8>>;
}

pub trait ChassisEc: Send + Sync {
    fn chassis(&self) -> DeviceResult<contract::ChassisState>;
    fn deck_state(&self) -> DeviceResult<contract::DeckState>;
    /// The EC ignores a mode equal to the last one it was sent.
    fn set_deck_mode(&self, mode: contract::DeckMode) -> DeviceResult<()>;
}

pub trait PrivacyEc: Send + Sync {
    fn privacy_switches(&self) -> DeviceResult<contract::PrivacyState>;
}

/// What the EC keeps of its own restarts and of the power-offs it forced.
pub trait EcLogEc: Send + Sync {
    fn uptime(&self) -> DeviceResult<RawUptime>;
    /// Whether the EC holds a record of a crash. On firmware with version 0
    /// of the command alone, asking marks the record as read by the host.
    fn panic_recorded(&self) -> DeviceResult<bool>;
}

/// What the thermal device needs of the EC: the memmap's thermal bytes, a
/// sensor's name, its thresholds and the write of its fan range, a fan's duty,
/// the throttle status, and the firmware's build.
pub trait ThermalEc: Send + Sync {
    /// The memmap's sensor bytes in the EC's sensor order — the second range
    /// appended where the memmap's thermal version carries it — and its fan
    /// words.
    fn thermal_memmap(&self) -> DeviceResult<(Vec<u8>, Vec<u16>)>;
    fn sensor_name(&self, index: u8) -> DeviceResult<String>;
    fn thresholds(&self, index: u8) -> DeviceResult<thermal::RawThresholds>;
    /// A percentage.
    fn fan_duty(&self, index: u8) -> DeviceResult<u8>;
    /// The soft byte, then the hard one, of `EC_CMD_GET_AP_THROTTLE_STATUS`.
    fn throttle(&self) -> DeviceResult<(u8, u8)>;
    fn sets_thresholds(&self) -> bool;
    /// The whole build string: its time and builder tell apart two builds of
    /// one version.
    fn build(&self) -> DeviceResult<String>;
    /// Writes one sensor's `temp_fan_off` and `temp_fan_max`, in kelvin, and
    /// the rest of its thresholds back as read.
    fn set_fan_ramp(&self, index: u8, start: u32, full: u32) -> DeviceResult<()>;
    /// Takes the fan from the EC's own fan logic and has the EC hold it at
    /// `rpm`, 0 stopping it, until it is handed back or the host resumes,
    /// reboots or shuts down.
    fn set_fan_rpm(&self, index: u8, rpm: u32) -> DeviceResult<()>;
    /// Hands the fan back to the EC's own fan logic.
    fn set_fan_auto(&self, index: u8) -> DeviceResult<()>;
    /// Whether the firmware takes both writes per fan, there being no
    /// readback of either to probe them by.
    fn drives_fans(&self) -> bool;
}

/// The enables of the two indicators behind the charging LED's one id, left
/// then right.
pub trait SideEnables: Send + Sync {
    fn side_enables(&self) -> DeviceResult<(bool, bool)>;
}

/// The charge current limit command has no "none": the EC clamps every
/// requested current against its value, so the largest imposes none.
pub(crate) const NO_CURRENT_LIMIT_MA: u32 = u32::MAX;

/// What the battery's device needs of the charger: the ceiling, the current
/// cap, the extender that lowers where a charged pack is held, and what
/// limits the charge rate.
pub trait Charger: Send + Sync {
    fn charge_limit(&self) -> DeviceResult<u8>;
    fn set_charge_limit(&self, percent: u8) -> DeviceResult<()>;
    fn set_charge_current_limit(&self, limit: contract::ChargeCurrentLimit) -> DeviceResult<()>;
    /// Whether the firmware implements the current cap at all, there being
    /// no readback to probe it by.
    fn charge_current_limit_supported(&self) -> bool;
    /// Whether the cap ends when the host sleeps or shuts down, rather than
    /// only with the EC.
    fn current_limit_lifted_on_sleep(&self) -> bool;
    fn extender(&self) -> DeviceResult<contract::ExtenderState>;
    /// Whether the charger is one whose registers [`charger`] decodes.
    fn charge_limiter_supported(&self) -> bool;
    fn charge_limiter(&self) -> DeviceResult<contract::ChargeLimiter>;
}

/// An EC failure as a device raises it.
fn device_error(e: impl std::fmt::Debug) -> DeviceError {
    DeviceError::Failed(format!("EC error: {e:?}"))
}

/// A read shorter than the `N` bytes asked for fails here rather than
/// leaving a decoder to tell a truncated answer from a reading.
fn i2c_block<const N: usize>(
    ec: &CrosEc,
    bus: u8,
    address: u16,
    register: u16,
) -> DeviceResult<[u8; N]> {
    let len = u16::try_from(N).map_err(device_error)?;
    let response = i2c_read(ec, bus, address, register, len).map_err(device_error)?;
    response.is_successful().map_err(device_error)?;
    response
        .data
        .try_into()
        .map_err(|_| DeviceError::Failed(format!("I2C read of {len} bytes came back short")))
}

/// The daemon's one way of asking the embedded controller anything.
///
/// Where an answer comes from is this type's business and no caller's: most
/// are read on the spot, a few are remembered, and nothing outside this module
/// can tell which — that is what makes remembering more of them later a change
/// here rather than everywhere. A value is remembered only where asking again
/// could not change what the answer settles, and for no longer than that holds.
pub(crate) struct Ec {
    driver: Mutex<CrosEc>,
    memo: Memo,
    platform: Platform,
}

/// How long a pack's cycle count stands before it is asked again: a cycle
/// takes hours to accumulate, and a followed fan curve can keep a run up for
/// weeks.
const CYCLE_COUNT_AGE: Duration = Duration::from_hours(1);

/// What this run has already learned from the EC and will not ask for again,
/// or not yet.
///
/// Private, so a remembered answer can never become part of a caller's
/// vocabulary: everything here is reached through the method that would
/// otherwise have done the reading.
#[derive(Default)]
struct Memo {
    /// The one value here that can change while it is held, so it is held with
    /// when it was read — see [`Ec::cycle_count`].
    cycle_count: Mutex<Option<(Instant, Option<u32>)>>,
    /// The PD controllers' versions, which the EC caches at controller
    /// bring-up and which two devices ask for at detection — the mainboard
    /// for the firmware it runs, the ports for how many controllers there
    /// are to bound their walk.
    pd_versions: OnceLock<Option<Vec<[u8; pd::VERSION_LEN]>>>,
}

/// Remembers what a read answered, absence included, and asks only once.
///
/// What has to be remembered is the *answer* rather than the success: a read
/// that cannot arrive — a pack that keeps no cycle count, a board whose
/// passthrough does not answer — would otherwise be asked again by every walk
/// that wants it.
fn remembered<T: Clone>(slot: &OnceLock<Option<T>>, read: impl FnOnce() -> Option<T>) -> Option<T> {
    slot.get_or_init(read).clone()
}

/// [`remembered`] for an answer that moves, asked again once the one held is
/// `age` old at `now`.
fn remembered_for<T: Clone>(
    slot: &Mutex<Option<(Instant, Option<T>)>>,
    age: Duration,
    now: Instant,
    read: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let mut held = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((read_at, answer)) = held.as_ref()
        && now.duration_since(*read_at) < age
    {
        return answer.clone();
    }
    let answer = read();
    *held = Some((now, answer.clone()));
    answer
}

impl Ec {
    /// The EC, and None on a `board` that is not this hardware. Without
    /// `/dev/cros_ec` `framework_lib` falls back to raw port I/O, where a
    /// non-Framework EC spin-waits every command to a timeout.
    pub(crate) fn open(board: &Board) -> Option<Self> {
        board.is_framework().then(|| Self {
            driver: Mutex::new(CrosEc::new()),
            memo: Memo::default(),
            platform: board.platform(),
        })
    }

    fn ec(&self) -> MutexGuard<'_, CrosEc> {
        // A panic inside `framework_lib` leaves nothing half-written here, the
        // guarded value being only the choice of driver, and a poisoned lock
        // would refuse the write that hands the fans back.
        self.driver.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The EC's whole memmap battery block.
    fn power(&self) -> Option<power::PowerInfo> {
        power::power_info(&self.ec())
    }

    /// How many cycles the pack counts, asked of the pack rather than read
    /// from the EC's memmap copy, and None where it will not answer.
    ///
    /// The memmap copy is part of the EC's *static* battery block, which
    /// `update_static_battery_info` fills only while its `need_static` flag is
    /// set — on a battery presence change, or on the paths that revive a pack
    /// that was unresponsive or deeply discharged — and which clears that flag
    /// as soon as one read succeeds. So the published count is the one taken
    /// when the EC last initialized the battery, and since the EC outlives
    /// host reboots that can be weeks ago. Everything else in the block is
    /// either genuinely fixed (design capacity, the strings) or lives in the
    /// dynamic half that every charger pass refreshes; the cycle count is the
    /// one value that both moves and is published as static.
    ///
    /// Asked at most once per [`CYCLE_COUNT_AGE`], "the pack will not say"
    /// included: the battery block is walked every couple of seconds while
    /// the window's charge row is on screen, and each ask is a transfer to
    /// the pack.
    fn cycle_count(&self) -> Option<u32> {
        remembered_for(
            &self.memo.cycle_count,
            CYCLE_COUNT_AGE,
            Instant::now(),
            || Some(u32::from(self.sb_word(sbs::CYCLE_COUNT)?)),
        )
    }

    /// When the pack was built, as `YYYY-MM-DD`, from the pack's own register:
    /// the EC's block has no room for a date and publishes none.
    fn manufacture_date(&self) -> Option<String> {
        sbs::manufactured_iso(self.sb_word(sbs::MANUFACTURE_DATE)?)
    }

    /// One word from the pack over the EC's I2C passthrough, which is how
    /// everything the EC does not publish for itself is reached. Every such
    /// read is a transfer to a device the EC is also driving, so callers ask
    /// for one only where the EC's own copy is absent or known stale.
    fn sb_word(&self, register: u16) -> Option<u16> {
        self.pack_bus_word(sbs::I2C_ADDR, register).ok()
    }

    fn charger_word(&self, register: u16) -> DeviceResult<u16> {
        self.pack_bus_word(charger::I2C_ADDR, register)
    }

    /// One word from a device on the pack's bus.
    fn pack_bus_word(&self, address: u16, register: u16) -> DeviceResult<u16> {
        let port = battery_i2c_port(self.platform);
        i2c_block(&self.ec(), port, address, register).map(u16::from_le_bytes)
    }

    pub(crate) fn version(&self) -> EcResult<String> {
        self.ec().version_info()
    }

    /// The version the EC holds for each PD controller, in the EC's own
    /// controller order, and empty where it will not answer.
    ///
    /// The EC caches these while bringing the controllers up, so this asks
    /// the EC rather than the controllers and needs neither an I2C transfer
    /// nor the per-board table of controller addresses one would be sent to.
    /// What it costs is the detail that table buys: the silicon id, which
    /// image is running, and the versions of the two that are not — this is
    /// the main firmware's version whichever image the controller booted.
    ///
    /// Command version 1 answers with a count and that many blobs, stopping
    /// at the first controller it has nothing for; version 0 answers for two
    /// and pads an absent one with zeros. Either way the blobs are chunked
    /// rather than counted, so a short answer costs the entries it truncated
    /// and not a misread of the ones before them.
    pub(crate) fn pd_versions(&self) -> Vec<[u8; pd::VERSION_LEN]> {
        remembered(&self.memo.pd_versions, || {
            let counted = self.offers(EcCommands::ReadPdVersion, 1);
            let ec = self.ec();
            let raw = if counted {
                EcRequestReadPdVersionV1 {}.send_command_vec(&ec)
            } else {
                EcRequestReadPdVersionV0 {}.send_command_vec(&ec)
            }
            .ok()?;
            // Version 1 leads with the count, which the chunking below makes
            // nothing of; version 0 leads with the first blob.
            let blobs = raw.get(usize::from(counted)..).unwrap_or_default();
            Some(blobs.as_chunks().0.to_vec())
        })
        .unwrap_or_default()
    }

    /// Whether a write-only command can be offered, asked of the firmware by
    /// `GET_CMD_VERSIONS`, which is side-effect-free and about the exact
    /// command a setter sends. An EC that won't answer is read as "no": a
    /// device settles its offer once per run, so offering on a silent read
    /// would keep offering a control that may not be there for the whole of
    /// it.
    fn offers(&self, command: EcCommands, version: u8) -> bool {
        self.ec()
            .cmd_version_supported(command as u32, version)
            .unwrap_or(false)
    }

    /// When the EC booted, from its uptime and the wall clock read together.
    pub(crate) fn boot(&self) -> DeviceResult<EcBoot> {
        let raw = uptime_info(&self.ec()).map_err(device_error)?;
        Ok(EcBoot::from_clocks(
            u64::from(raw.uptime_ms) / 1000,
            unix_now(),
        ))
    }
}

impl PowerLedEc for Ec {
    fn power_led_level(&self) -> DeviceResult<(u8, contract::PowerLedLevel)> {
        if !keeps_power_led_level(self.platform) {
            return Err(DeviceError::NotSupported(
                "the EC keeps no power LED level".into(),
            ));
        }
        let (percent, level) = self.ec().get_fp_led_level().map_err(device_error)?;
        Ok((percent, contract_power_led_level(level.as_ref(), percent)))
    }

    fn set_power_led_level(&self, level: contract::PowerLedLevel) -> DeviceResult<()> {
        let Some(level) = ec_power_led_level(level) else {
            return Err(DeviceError::InvalidArgs(format!(
                "{level:?} is not a level the EC takes"
            )));
        };
        self.ec().set_fp_led_level(level).map_err(device_error)
    }

    fn set_power_led_percentage(&self, percent: u8) -> DeviceResult<()> {
        self.ec()
            .set_fp_led_percentage(percent)
            .map_err(device_error)
    }

    /// Older EC firmware implements only command v0 of `FpLedLevelControl`:
    /// presets high/medium/low. V1 added the raw-percentage write, and the
    /// same firmware generation added the ultra-low and auto levels
    /// (framework-system issue #211) — so V1 support stands in for them.
    fn custom_power_led_levels(&self) -> bool {
        self.offers(EcCommands::FpLedLevelControl, 1)
    }

    fn power_led_auto(&self) -> bool {
        follows_power_led_auto(self.platform) && self.custom_power_led_levels()
    }
}

impl PdPorts for Ec {
    fn pd_controllers(&self) -> u8 {
        u8::try_from(self.pd_versions().len()).unwrap_or(u8::MAX)
    }

    fn port_state(&self, port: u8) -> DeviceResult<Option<contract::PortReading>> {
        let request = EcRequestGetPdPortState { port };
        match request.send_command(&self.ec()) {
            Ok(raw) => Ok(Some(pd::port_state(&raw))),
            Err(EcError::Response(EcResponseStatus::InvalidParameter)) => Ok(None),
            Err(e) => Err(device_error(e)),
        }
    }

    /// One read spans `PD_STATUS` through `CABLE_VDO`, so the status and the
    /// VDO it describes come from the same moment.
    fn port_controller(
        &self,
        port: u8,
        (bus, address): (u8, u16),
    ) -> DeviceResult<pd_controller::ControllerRead> {
        let span = i2c_block(
            &self.ec(),
            bus,
            address,
            pd_controller::block(port) + pd_controller::PD_STATUS,
        )?;
        Ok(pd_controller::read(&span))
    }

    fn port_enable(&self, (bus, address): (u8, u16)) -> DeviceResult<u8> {
        let [mask] = i2c_block(&self.ec(), bus, address, pd_controller::PDPORT_ENABLE)?;
        Ok(mask)
    }

    fn set_port_enable(&self, (bus, address): (u8, u16), mask: u8) -> DeviceResult<()> {
        i2c_write(
            &self.ec(),
            bus,
            address,
            pd_controller::PDPORT_ENABLE,
            &[mask],
        )
        .map_err(device_error)?
        .is_successful()
        .map_err(device_error)
    }

    fn eeprom(&self, bus: u8, address: u16, offset: usize, len: usize) -> DeviceResult<Vec<u8>> {
        let ec = self.ec();
        let mut data = Vec::with_capacity(len);
        while data.len() < len {
            let chunk = (len - data.len()).min(MAX_I2C_CHUNK);
            let at = u16::try_from(offset + data.len()).map_err(device_error)?;
            let size = u16::try_from(chunk).map_err(device_error)?;
            let response =
                i2c_read_16bit_addr(&ec, bus, address, at, size).map_err(device_error)?;
            response.is_successful().map_err(device_error)?;
            if response.data.len() != chunk {
                return Err(DeviceError::Failed(format!(
                    "EEPROM read of {chunk} bytes came back short"
                )));
            }
            data.extend(response.data);
        }
        Ok(data)
    }
}

impl ChassisEc for Ec {
    /// `get_intrusion_status` sends the intrusion command with both clear
    /// bytes zero, the one form of it that only reads.
    fn chassis(&self) -> DeviceResult<contract::ChassisState> {
        let status = self.ec().get_intrusion_status().map_err(device_error)?;
        Ok(contract::ChassisState {
            open: status.currently_open,
            opened: status.total_opened,
            found_open: status.vtr_open_count,
        })
    }

    /// Any mode but `ReadOnly` sets the deck's detection mode, and forcing it
    /// off cuts the deck's power.
    fn deck_state(&self) -> DeviceResult<contract::DeckState> {
        let request = EcRequestDeckState {
            mode: DeckStateMode::ReadOnly,
        };
        let raw = request.send_command(&self.ec()).map_err(device_error)?;
        contract_deck_state(raw.deck_state).ok_or_else(|| {
            DeviceError::Failed(format!("the EC answered deck state {}", raw.deck_state))
        })
    }

    fn set_deck_mode(&self, mode: contract::DeckMode) -> DeviceResult<()> {
        let request = EcRequestDeckState {
            mode: match mode {
                contract::DeckMode::Automatic => DeckStateMode::Required,
                contract::DeckMode::ForceOn => DeckStateMode::ForceOn,
                contract::DeckMode::ForceOff => DeckStateMode::ForceOff,
            },
        };
        request.send_command(&self.ec()).map_err(device_error)?;
        Ok(())
    }
}

impl PrivacyEc for Ec {
    fn privacy_switches(&self) -> DeviceResult<contract::PrivacyState> {
        let (microphone, camera) = self.ec().get_privacy_info().map_err(device_error)?;
        Ok(contract::PrivacyState { camera, microphone })
    }
}

impl EcLogEc for Ec {
    fn uptime(&self) -> DeviceResult<RawUptime> {
        uptime_info(&self.ec()).map_err(device_error)
    }

    fn panic_recorded(&self) -> DeviceResult<bool> {
        let record = self.ec().get_panic_info().map_err(device_error)?;
        Ok(!record.is_empty())
    }
}

impl ThermalEc for Ec {
    fn thermal_memmap(&self) -> DeviceResult<(Vec<u8>, Vec<u16>)> {
        let ec = self.ec();
        let read = |offset, length| {
            ec.read_memory(offset, length)
                .ok_or_else(|| DeviceError::Failed("the EC's memmap did not answer".into()))
        };
        let mut sensors = read(thermal::TEMP_SENSOR, thermal::TEMP_SENSOR_ENTRIES)?;
        let version = read(thermal::THERMAL_VERSION, 1)?;
        if version
            .first()
            .is_some_and(|version| *version >= thermal::SECOND_RANGE_VERSION)
        {
            sensors.extend(read(
                thermal::TEMP_SENSOR_B,
                thermal::TEMP_SENSOR_B_ENTRIES,
            )?);
        }
        let fans = read(thermal::FAN, thermal::FAN_ENTRIES * 2)?
            .as_chunks()
            .0
            .iter()
            .map(|word| u16::from_le_bytes(*word))
            .collect();
        Ok((sensors, fans))
    }

    fn sensor_name(&self, index: u8) -> DeviceResult<String> {
        self.ec().get_temp_sensor_name(index).map_err(device_error)
    }

    fn thresholds(&self, index: u8) -> DeviceResult<thermal::RawThresholds> {
        let config = self
            .ec()
            .get_thermal_threshold(u32::from(index))
            .map_err(device_error)?;
        Ok(thermal::RawThresholds {
            host: config.temp_host,
            fan_off: config.temp_fan_off,
            fan_max: config.temp_fan_max,
        })
    }

    fn fan_duty(&self, index: u8) -> DeviceResult<u8> {
        let raw = self
            .ec()
            .send_command(thermal::FAN_DUTY_COMMAND, 0, &[index])
            .map_err(device_error)?;
        thermal::fan_duty(&raw)
            .ok_or_else(|| DeviceError::Failed("the EC answered no fan duty".into()))
    }

    fn throttle(&self) -> DeviceResult<(u8, u8)> {
        let status = self.ec().get_ap_throttle_status().map_err(device_error)?;
        Ok((status.soft_ap_throttle, status.hard_ap_throttle))
    }

    fn sets_thresholds(&self) -> bool {
        self.offers(EcCommands::ThermalSetThreshold, 1)
    }

    fn build(&self) -> DeviceResult<String> {
        self.version().map_err(device_error)
    }

    fn set_fan_ramp(&self, index: u8, start: u32, full: u32) -> DeviceResult<()> {
        let ec = self.ec();
        let sensor = u32::from(index);
        let mut config = ec.get_thermal_threshold(sensor).map_err(device_error)?;
        config.temp_fan_off = start;
        config.temp_fan_max = full;
        ec.set_thermal_threshold(sensor, config)
            .map_err(device_error)
    }

    fn set_fan_rpm(&self, index: u8, rpm: u32) -> DeviceResult<()> {
        self.ec()
            .send_command(
                EcCommands::PwmSetFanTargetRpm as u16,
                1,
                &thermal::target_rpm_request(index, rpm),
            )
            .map(drop)
            .map_err(device_error)
    }

    fn set_fan_auto(&self, index: u8) -> DeviceResult<()> {
        self.ec().autofanctrl(Some(index)).map_err(device_error)
    }

    /// Version 1 of each is the one that names a fan; version 2 of the auto
    /// command, which alone can be read back, is on too few boards to lean
    /// on.
    fn drives_fans(&self) -> bool {
        self.offers(EcCommands::PwmSetFanTargetRpm, 1) && self.offers(EcCommands::AutoFanCtrl, 1)
    }
}

/// The pins as Framework's devicetrees name them; a board naming them
/// otherwise has the EC refuse the read.
const LEFT_SIDE_GPIO: &str = "left_side";
const RIGHT_SIDE_GPIO: &str = "right_side";

impl SideEnables for Ec {
    /// Reading a pin by name is allowed on a locked EC, where setting one is
    /// not.
    fn side_enables(&self) -> DeviceResult<(bool, bool)> {
        let ec = self.ec();
        let left = ec.get_gpio(LEFT_SIDE_GPIO).map_err(device_error)?;
        let right = ec.get_gpio(RIGHT_SIDE_GPIO).map_err(device_error)?;
        Ok((left, right))
    }
}

impl Pack for Ec {
    fn identity(&self) -> Option<Identity> {
        let info = self.power()?;
        let battery = info.battery.as_ref()?;
        Some(part::sbs(
            &battery.manufacturer,
            &battery.model_number,
            &battery.serial_number,
            battery.design_capacity,
            battery.design_voltage,
            self.manufacture_date(),
        ))
    }

    /// One walk, so the reading it carries is that walk's rather than a
    /// second one taken a moment later.
    fn info(&self) -> Option<contract::BatteryInfo> {
        let info = self.power()?;
        let battery = info.battery.as_ref()?;
        Some(contract::BatteryInfo {
            state: contract_battery_state(&info, battery),
            remaining_capacity: battery.remaining_capacity,
            last_full_capacity: battery.last_full_charge_capacity,
            design_capacity: battery.design_capacity,
            design_millivolts: battery.design_voltage,
            // The pack's own count where it answers, the EC's published copy
            // otherwise — that copy is frozen at the last battery init, so it
            // is a floor rather than a reading.
            cycle_count: self.cycle_count().unwrap_or(battery.cycle_count),
            charger_connected: info.ac_present,
            critical: battery.level_critical,
        })
    }

    /// Not memoized and not in the EC's block at all. The memmap publishes
    /// one voltage for the whole pack, no temperature of its own and none of
    /// the alarms, and all of these move, so they are read afresh — a
    /// transfer per cell plus two, which is why only a caller showing them
    /// asks.
    fn condition(&self) -> Option<contract::BatteryCondition> {
        let cells: Vec<u16> = sbs::CELL_VOLTAGES
            .iter()
            .map(|register| self.sb_word(*register))
            .collect::<Option<_>>()?;
        Some(contract::BatteryCondition {
            cell_millivolts: sbs::cell_millivolts(&cells),
            alarms: sbs::alarms(self.sb_word(sbs::BATTERY_STATUS)?),
            decicelsius: sbs::decicelsius(self.sb_word(sbs::TEMPERATURE)?),
        })
    }
}

impl Charger for Ec {
    /// The ceiling the EC holds. Its command answers with a floor as well,
    /// which nothing here sets or reports.
    fn charge_limit(&self) -> DeviceResult<u8> {
        let (_min, max) = self.ec().get_charge_limit().map_err(device_error)?;
        Ok(charge_ceiling(max))
    }

    fn set_charge_limit(&self, percent: u8) -> DeviceResult<()> {
        self.ec().set_charge_limit(0, percent).map_err(device_error)
    }

    /// Always the unconditional form. The command's state-of-charge variant
    /// latches inside the EC: once applied it is never re-evaluated, so a
    /// later threshold cannot lift it (framework-system issue #342).
    fn set_charge_current_limit(&self, limit: contract::ChargeCurrentLimit) -> DeviceResult<()> {
        let milliamps = limit
            .milliamps()
            .map_or(NO_CURRENT_LIMIT_MA, NonZeroU32::get);
        self.ec()
            .set_charge_current_limit(milliamps, None)
            .map_err(device_error)
    }

    /// No same-path probe exists: the charge current limit is write-only,
    /// with no readback in any command version (framework-system issue
    /// #180), so the firmware is asked about the command itself.
    fn charge_current_limit_supported(&self) -> bool {
        self.offers(EcCommands::ChargeCurrentLimit, 0)
    }

    fn current_limit_lifted_on_sleep(&self) -> bool {
        lifts_current_limit_on_sleep(self.platform)
    }

    fn extender(&self) -> DeviceResult<contract::ExtenderState> {
        let ec = self.ec();
        let sustainer = ec
            .send_command(
                extender::SUSTAINER_COMMAND,
                extender::SUSTAINER_VERSION,
                &extender::SUSTAINER_READ_REQUEST,
            )
            .map_err(device_error)?;
        let held = extender::held(&sustainer)?;
        let raw = ec
            .send_command(extender::COMMAND, 0, &extender::READ_REQUEST)
            .map_err(device_error)?;
        extender::state(&raw, held)
    }

    fn charge_limiter_supported(&self) -> bool {
        let (manufacturer, device) = charger::RAA489108;
        carries_raa489108(self.platform)
            && self.charger_word(charger::MANUFACTURER_ID) == Ok(manufacturer)
            && self.charger_word(charger::DEVICE_ID) == Ok(device)
    }

    fn charge_limiter(&self) -> DeviceResult<contract::ChargeLimiter> {
        Ok(charger::limiter(charger::Words {
            information_1: self.charger_word(charger::INFORMATION_1)?,
            information_2: self.charger_word(charger::INFORMATION_2)?,
            told: self.charger_word(charger::CURRENT_LIMIT)?,
            asked: self.pack_bus_word(sbs::I2C_ADDR, sbs::CHARGING_CURRENT)?,
            // Not the EC's copy, which is unsigned and older than the words above.
            current: self.pack_bus_word(sbs::I2C_ADDR, sbs::CURRENT)?,
        }))
    }
}

/// The boards whose charger is the RAA489108; every other carries a part
/// with a register map of its own.
pub(crate) const fn carries_raa489108(platform: Platform) -> bool {
    match platform {
        Platform::Laptop13ProUltra3 => true,
        Platform::Laptop13Gen11
        | Platform::Laptop13Gen12
        | Platform::Laptop13Gen13
        | Platform::Laptop13Ultra1
        | Platform::Laptop13Amd7040
        | Platform::Laptop13AmdAi300
        | Platform::Laptop12Gen13
        | Platform::Laptop12Core3
        | Platform::Laptop16Amd7040
        | Platform::Laptop16AmdAi300
        | Platform::DesktopAmdAiMax300
        | Platform::DesktopAmdAiMax400
        | Platform::Unknown => false,
    }
}

/// Whether a board's EC keeps the power LED level it is sent.
const fn keeps_power_led_level(platform: Platform) -> bool {
    match platform {
        // `dogwood` has no BBRAM region to keep the level in.
        Platform::DesktopAmdAiMax300 | Platform::DesktopAmdAiMax400 => false,
        Platform::Laptop13Gen11
        | Platform::Laptop13Gen12
        | Platform::Laptop13Gen13
        | Platform::Laptop13Ultra1
        | Platform::Laptop13Amd7040
        | Platform::Laptop13AmdAi300
        | Platform::Laptop13ProUltra3
        | Platform::Laptop12Gen13
        | Platform::Laptop12Core3
        | Platform::Laptop16Amd7040
        | Platform::Laptop16AmdAi300
        | Platform::Unknown => true,
    }
}

/// True as well for a board whose EC has no auto level.
pub(crate) const fn follows_power_led_auto(platform: Platform) -> bool {
    match platform {
        // `sunflower` and `dahlia` build without ambient light sensor support.
        Platform::Laptop12Gen13 | Platform::Laptop12Core3 => false,
        Platform::Laptop13Gen11
        | Platform::Laptop13Gen12
        | Platform::Laptop13Gen13
        | Platform::Laptop13Ultra1
        | Platform::Laptop13Amd7040
        | Platform::Laptop13AmdAi300
        | Platform::Laptop13ProUltra3
        | Platform::Laptop16Amd7040
        | Platform::Laptop16AmdAi300
        | Platform::DesktopAmdAiMax300
        | Platform::DesktopAmdAiMax400
        | Platform::Unknown => true,
    }
}

/// The `hx20` and `hx30` EC tree predates Zephyr.
const fn pre_zephyr(platform: Platform) -> bool {
    match platform {
        Platform::Laptop13Gen11 | Platform::Laptop13Gen12 | Platform::Laptop13Gen13 => true,
        Platform::Laptop13Ultra1
        | Platform::Laptop13Amd7040
        | Platform::Laptop13AmdAi300
        | Platform::Laptop13ProUltra3
        | Platform::Laptop12Gen13
        | Platform::Laptop12Core3
        | Platform::Laptop16Amd7040
        | Platform::Laptop16AmdAi300
        | Platform::DesktopAmdAiMax300
        | Platform::DesktopAmdAiMax400
        | Platform::Unknown => false,
    }
}

/// The EC I2C port a board's pack is on, as the passthrough numbers it.
const fn battery_i2c_port(platform: Platform) -> u8 {
    // `I2C_PORT_BATTERY` is `MCHP_I2C_PORT1` in the pre-Zephyr `board.h`.
    if pre_zephyr(platform) { 1 } else { 3 }
}

/// The pre-Zephyr EC's `reset_current_limit` runs at every chipset suspend
/// and shutdown.
pub(crate) const fn lifts_current_limit_on_sleep(platform: Platform) -> bool {
    pre_zephyr(platform)
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn uptime_info(ec: &CrosEc) -> EcResult<RawUptime> {
    let answer = EcRequestGetUptimeInfo {}.send_command(ec)?;
    Ok(RawUptime {
        uptime_ms: answer.time_since_ec_boot,
        reset_flags: answer.ec_reset_flags,
        resets: { answer.recent_ap_resets }.map(|entry| (entry.reset_cause, entry.reset_time_ms)),
    })
}

/// None for the levels the EC has no setting for: `Custom`, which it only
/// ever reports, and `Off`, which is not the EC's to give.
fn ec_power_led_level(level: contract::PowerLedLevel) -> Option<FpLedBrightnessLevel> {
    Some(match level {
        contract::PowerLedLevel::High => FpLedBrightnessLevel::High,
        contract::PowerLedLevel::Medium => FpLedBrightnessLevel::Medium,
        contract::PowerLedLevel::Low => FpLedBrightnessLevel::Low,
        contract::PowerLedLevel::UltraLow => FpLedBrightnessLevel::UltraLow,
        contract::PowerLedLevel::Auto => FpLedBrightnessLevel::Auto,
        contract::PowerLedLevel::Custom | contract::PowerLedLevel::Off => return None,
    })
}

/// The percentages the three levels every firmware has stand for.
const POWER_LED_HIGH: u8 = 55;
const POWER_LED_MEDIUM: u8 = 40;
const POWER_LED_LOW: u8 = 15;
/// The EC lights the LED at high while its level was never written.
const POWER_LED_UNSET: u8 = 0;

/// The EC stores 0 for no ceiling and runs its sustainer for it exactly as
/// for 100.
fn charge_ceiling(max: u8) -> u8 {
    if max == 0 {
        contract::NO_CHARGE_LIMIT
    } else {
        max
    }
}

/// The level the EC named, or the one its percentage stands for where it
/// named none, and `High` over `POWER_LED_UNSET` where it named `Custom` or
/// none.
fn contract_power_led_level(
    level: Option<&FpLedBrightnessLevel>,
    percent: u8,
) -> contract::PowerLedLevel {
    match level {
        Some(FpLedBrightnessLevel::High) => contract::PowerLedLevel::High,
        Some(FpLedBrightnessLevel::Medium) => contract::PowerLedLevel::Medium,
        Some(FpLedBrightnessLevel::Low) => contract::PowerLedLevel::Low,
        Some(FpLedBrightnessLevel::UltraLow) => contract::PowerLedLevel::UltraLow,
        Some(FpLedBrightnessLevel::Auto) => contract::PowerLedLevel::Auto,
        Some(FpLedBrightnessLevel::Custom) | None if percent == POWER_LED_UNSET => {
            contract::PowerLedLevel::High
        }
        Some(FpLedBrightnessLevel::Custom) => contract::PowerLedLevel::Custom,
        None => match percent {
            POWER_LED_HIGH => contract::PowerLedLevel::High,
            POWER_LED_MEDIUM => contract::PowerLedLevel::Medium,
            POWER_LED_LOW => contract::PowerLedLevel::Low,
            _ => contract::PowerLedLevel::Custom,
        },
    }
}

/// Not `framework_lib`'s `InputDeckState`, whose conversion panics on a state
/// it does not know.
fn contract_deck_state(raw: u8) -> Option<contract::DeckState> {
    Some(match raw {
        0 => contract::DeckState::Off,
        1 => contract::DeckState::Disconnected,
        2 => contract::DeckState::TurningOn,
        3 => contract::DeckState::On,
        4 => contract::DeckState::ForceOff,
        5 => contract::DeckState::ForceOn,
        6 => contract::DeckState::NoDetection,
        _ => return None,
    })
}

/// The moving part of the battery block in the contract's terms, taken from a
/// block the caller already holds rather than read for itself — so a report
/// and the reading inside it come from one walk.
fn contract_battery_state(
    info: &power::PowerInfo,
    battery: &power::BatteryInformation,
) -> contract::BatteryState {
    contract::BatteryState {
        percent: charge_percent(
            battery.remaining_capacity,
            battery.last_full_charge_capacity,
        ),
        flow: charge_flow(ChargeSignals {
            charging: battery.charging,
            discharging: battery.discharging,
            ac_present: info.ac_present,
            milliamps: battery.present_rate,
        }),
        milliamps: battery.present_rate,
        millivolts: battery.present_voltage,
    }
}

/// Rounded to the nearest percent as the kernel's ACPI battery `capacity` is,
/// where `framework_lib`'s `charge_percentage` truncates; a pack can report
/// more remaining than its last full charge.
fn charge_percent(remaining: u32, last_full: u32) -> u8 {
    // `last_full` is nonzero: `framework_lib` divides by it building the block.
    let rounded = div_round_closest(100 * u64::from(remaining), u64::from(last_full));
    u8::try_from(rounded.min(100)).unwrap_or(100)
}

/// Half rounds up.
fn div_round_closest(numerator: u64, denominator: u64) -> u64 {
    let remainder = numerator % denominator;
    numerator / denominator + u64::from(remainder >= denominator - remainder)
}

/// The readings a direction is decided from, carried together because
/// `charging`, `discharging` and `ac_present` are bare booleans: named fields
/// are what stops a caller permuting them into a well-formed call that
/// answers a different question.
#[derive(Clone, Copy, Default)]
struct ChargeSignals {
    charging: bool,
    discharging: bool,
    ac_present: bool,
    milliamps: u32,
}

/// What the pack is doing, from the EC's charging flag, its charger flag and
/// the rate.
///
/// Neither flag set is a state of its own, and the one the ceiling produces:
/// the EC clears both while its charge limiter holds the pack there, which is
/// what ACPI's charge-limiting convention asks of it so the host stops drawing
/// a direction. The charge current decays for as long as a minute after the
/// limiter engages, and taking that decay for the pack running the machine
/// names tens of watts leaving a battery that is losing none.
///
/// Set on its own, the discharging flag means "not being charged" rather than
/// "supplying the machine" — a pack sitting full on a charger sets it. The
/// rate is what separates that pack from one running the machine, and it
/// reads a clean 0 at rest. A charger attached does not by itself mean
/// nothing is draining, since too weak a one leaves the pack covering the
/// difference, and the EC does flag that as discharging.
fn charge_flow(
    ChargeSignals {
        charging,
        discharging,
        ac_present,
        milliamps,
    }: ChargeSignals,
) -> contract::ChargeFlow {
    let draining = discharging && milliamps > 0;
    if charging {
        contract::ChargeFlow::Charging
    } else if ac_present && !draining {
        contract::ChargeFlow::Idle
    } else {
        contract::ChargeFlow::Discharging
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::{
        CYCLE_COUNT_AGE, ChargeSignals, CrosEc, Ec, FpLedBrightnessLevel, Memo, charge_ceiling,
        charge_flow, charge_percent, contract, contract_deck_state, contract_power_led_level,
        div_round_closest, ec_power_led_level, remembered_for,
    };

    #[test]
    fn a_cycle_count_is_kept_for_an_hour_and_read_again_after_it() {
        let start = Instant::now();
        let within = start + Duration::from_mins(59);
        let past = start + CYCLE_COUNT_AGE;
        for first in [Some(12), None] {
            let slot = Mutex::new(None);
            let ask = |now, answer| remembered_for(&slot, CYCLE_COUNT_AGE, now, || answer);
            assert_eq!(ask(start, first), first);
            assert_eq!(ask(within, Some(13)), first);
            assert_eq!(ask(past, Some(13)), Some(13));
            assert_eq!(ask(past, Some(14)), Some(13));
        }
    }

    #[test]
    fn a_panic_under_the_lock_does_not_refuse_the_calls_after_it() {
        let ec = Ec {
            driver: Mutex::new(CrosEc::new()),
            memo: Memo::default(),
            platform: contract::Platform::Laptop13ProUltra3,
        };
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _held = ec.ec();
            panic!("a read inside framework_lib");
        }));
        assert!(panicked.is_err());
        assert!(ec.driver.is_poisoned());
        drop(ec.ec());
    }

    #[test]
    fn a_ceiling_the_ec_holds_as_zero_reads_as_full() {
        assert_eq!(charge_ceiling(0), 100);
        assert_eq!(charge_ceiling(60), 60);
    }

    #[test]
    fn every_deck_state_the_firmware_defines_is_named_and_no_other() {
        assert_eq!(contract_deck_state(3), Some(contract::DeckState::On));
        assert_eq!(contract_deck_state(5), Some(contract::DeckState::ForceOn));
        assert_eq!(
            contract_deck_state(6),
            Some(contract::DeckState::NoDetection)
        );
        assert_eq!(contract_deck_state(7), None);
    }

    /// A charger attached and the pack held at its ceiling: the EC claiming
    /// no direction, nothing moving. Each case below names only what it
    /// changes from that.
    fn at_the_ceiling() -> ChargeSignals {
        ChargeSignals {
            ac_present: true,
            ..ChargeSignals::default()
        }
    }

    /// The two tables are written out separately — `FpLedBrightnessLevel`
    /// derives no `PartialEq`, so neither can be derived from the other the
    /// way the touchpad's forces are. Swapping two arms in one direction
    /// alone would compile, and would report back a level nobody set.
    #[test]
    fn every_level_the_ec_has_a_setting_for_comes_back_as_itself() {
        for level in contract::PowerLedLevel::ALL {
            if let Some(ec_level) = ec_power_led_level(level) {
                assert_eq!(contract_power_led_level(Some(&ec_level), 0), level);
            }
        }
    }

    #[test]
    fn only_the_three_percentages_a_level_stands_for_are_named() {
        let named = |percent| contract_power_led_level(None, percent);
        assert_eq!(named(55), contract::PowerLedLevel::High);
        assert_eq!(named(40), contract::PowerLedLevel::Medium);
        assert_eq!(named(15), contract::PowerLedLevel::Low);
        assert_eq!(named(30), contract::PowerLedLevel::Custom);
    }

    #[test]
    fn a_level_never_written_reads_as_high() {
        let custom = FpLedBrightnessLevel::Custom;
        assert_eq!(
            contract_power_led_level(None, 0),
            contract::PowerLedLevel::High
        );
        assert_eq!(
            contract_power_led_level(Some(&custom), 0),
            contract::PowerLedLevel::High
        );
        assert_eq!(
            contract_power_led_level(Some(&custom), 30),
            contract::PowerLedLevel::Custom
        );
    }

    /// The state a full laptop sits in all day, and the one the EC's own
    /// flags describe as discharging. Reading that flag put "Discharging" on
    /// a machine that was plugged in and full.
    #[test]
    fn a_full_pack_on_its_charger_is_not_discharging() {
        let full = ChargeSignals {
            discharging: true,
            ..at_the_ceiling()
        };
        assert_eq!(charge_flow(full), contract::ChargeFlow::Idle);
    }

    /// The decaying window the function's own doc describes: 303 mA is well
    /// into the fall, not a pack running the machine.
    #[test]
    fn a_pack_held_at_its_ceiling_is_not_discharging_while_its_current_decays() {
        let decaying = ChargeSignals {
            milliamps: 303,
            ..at_the_ceiling()
        };
        assert_eq!(charge_flow(decaying), contract::ChargeFlow::Idle);
    }

    /// A charger too weak for the load leaves the pack covering the
    /// difference, which the EC flags as discharging.
    #[test]
    fn a_pack_draining_under_a_weak_charger_is_discharging() {
        let weak = ChargeSignals {
            discharging: true,
            milliamps: 900,
            ..at_the_ceiling()
        };
        assert_eq!(charge_flow(weak), contract::ChargeFlow::Discharging);
    }

    #[test]
    fn nothing_attached_leaves_the_pack_running_the_machine() {
        let unplugged = ChargeSignals {
            discharging: true,
            milliamps: 1400,
            ..ChargeSignals::default()
        };
        assert_eq!(charge_flow(unplugged), contract::ChargeFlow::Discharging);
        // Between two readings a pack can report no rate at all; with no
        // charger it is still the only thing powering the machine.
        let unplugged_at_rest = ChargeSignals {
            milliamps: 0,
            ..unplugged
        };
        assert_eq!(
            charge_flow(unplugged_at_rest),
            contract::ChargeFlow::Discharging
        );
        // The limiter's own state cannot arise off a charger, but a pack with
        // nothing attached is running the machine whatever the flags say.
        let unplugged_unflagged = ChargeSignals {
            discharging: false,
            ..unplugged
        };
        assert_eq!(
            charge_flow(unplugged_unflagged),
            contract::ChargeFlow::Discharging
        );
    }

    /// `framework_lib` leaves open whether both flags can stand at once.
    #[test]
    fn charge_arriving_outranks_the_rest() {
        let charging = ChargeSignals {
            charging: true,
            discharging: true,
            ac_present: true,
            milliamps: 2320,
        };
        assert_eq!(charge_flow(charging), contract::ChargeFlow::Charging);
    }

    #[test]
    fn a_charge_past_the_half_percent_rounds_up() {
        assert_eq!(charge_percent(2012, 4730), 43);
        assert_eq!(charge_percent(2000, 4730), 42);
    }

    #[test]
    fn a_quotient_rounds_to_the_closest_and_half_up() {
        assert_eq!(div_round_closest(7, 3), 2);
        assert_eq!(div_round_closest(8, 3), 3);
        assert_eq!(div_round_closest(3, 2), 2);
        assert_eq!(div_round_closest(6, 3), 2);
    }

    #[test]
    fn a_pack_reporting_more_than_full_reads_full() {
        assert_eq!(charge_percent(4800, 4730), 100);
    }
}
