//! The devices, one module each: what detects it, the mirror it keeps, and
//! the facets it offers — its control trait from `frameguin_contract`, the
//! [`Identity`] it is listed by as a part, or both. A part and no control is
//! a module whose `detect` answers that identity alone.
//!
//! A device holds only the roles it needs — a `dyn` transport, and a
//! `Mirror` for what it cannot read back — so its logic runs against stubs
//! in tests, and nothing of the bus: authorization is the bus's business,
//! and a caller linking this crate directly has already got past it.

pub mod battery;
pub(crate) mod camera;
pub mod charging_led;
pub mod chassis;
pub(crate) mod display;
pub mod ec_log;
pub(crate) mod fingerprint;
pub(crate) mod mainboard;
pub(crate) mod memory;
pub mod ports;
pub mod power_led;
pub mod privacy_switches;
pub(crate) mod storage;
pub mod thermal;
pub mod touchpad;
pub mod touchscreen;
pub mod usb;
pub(crate) mod wifi;

use std::sync::Arc;

use frameguin_contract::Board;

use crate::device::battery::Battery;
use crate::device::charging_led::ChargingLed;
use crate::device::chassis::Chassis;
use crate::device::ec_log::EcLogDevice;
use crate::device::ports::Ports;
use crate::device::power_led::PowerLed;
use crate::device::privacy_switches::PrivacySwitches;
use crate::device::thermal::Thermal;
use crate::device::touchpad::Touchpad;
use crate::device::touchscreen::Touchscreen;
use crate::device::usb::Usb;
use crate::dmi;
use crate::ec::Ec;
use crate::lifetime::{self, Holders};
use crate::mirror::Mirrors;
use crate::part::Identity;
use crate::restore::Restore;
use crate::state::{StateFile, Store};
use crate::usb::devices as bus_devices;

/// Every device that is a control, None where detection found none.
pub struct Devices {
    pub battery: Option<Battery>,
    pub touchpad: Option<Touchpad>,
    pub touchscreen: Option<Touchscreen>,
    pub power_led: Option<PowerLed>,
    pub charging_led: Option<ChargingLed>,
    pub ports: Option<Ports>,
    pub chassis: Option<Chassis>,
    pub privacy_switches: Option<PrivacySwitches>,
    pub thermal: Option<Thermal>,
    pub usb: Option<Usb>,
    pub ec_log: Option<EcLogDevice>,
}

pub struct Detected {
    pub board: Board,
    pub devices: Devices,
    /// Every part found, whether or not it is also a control.
    pub parts: Vec<Identity>,
    pub restore: Restore,
}

/// What the daemon's service runs once the daemon has stopped, however it
/// ended: the fans handed back to the EC where the switch says a curve ran
/// them, a curve being followed only while a daemon runs. Answers whether
/// there was a curve to hand back from, and reaches the EC only then.
///
/// # Errors
///
/// Where the EC refused a fan or could not be reached.
pub fn hand_back_fans() -> frameguin_contract::DeviceResult<bool> {
    let store: Arc<dyn Store> = Arc::new(StateFile::load());
    if !thermal::followed(store) {
        return Ok(false);
    }
    let ec = Ec::open(&dmi::board())
        .ok_or_else(|| frameguin_contract::DeviceError::NotSupported("no Framework EC".into()))?;
    thermal::hand_back_every_fan(&ec).map(|()| true)
}

/// Opens every transport: the board, the devices that are controls, the
/// parts, and the switch their mirrors share.
pub fn detect() -> Detected {
    let board = dmi::board();
    let store: Arc<dyn Store> = Arc::new(StateFile::load());
    let ec = Ec::open(&board).map(Arc::new);
    let holders = Holders::new(
        ec.as_ref().and_then(|ec| ec.boot().ok()),
        lifetime::host_boot(),
    );
    let mirrors = Mirrors::new(store, holders);
    // One walk of the HID bus for every device asked about: building an
    // `HidApi` enumerates the lot.
    let hid = hidapi::HidApi::new().ok();
    let touchpad = hid.as_ref().and_then(|hid| Touchpad::detect(hid, &mirrors));
    let (touchscreen, controller_firmware) = hid.as_ref().map_or((None, None), |hid| {
        Touchscreen::detect(hid, &board, &mirrors)
    });
    // One walk of the USB bus for every part read off it, as the HID bus
    // above.
    let bus = bus_devices();
    let camera = camera::detect(&bus);
    let fingerprint = fingerprint::detect(&bus);
    let power_led = ec
        .as_ref()
        .and_then(|ec| PowerLed::detect(ec, fingerprint.is_some(), &mirrors));
    let battery = ec.as_ref().and_then(|ec| Battery::detect(ec, &mirrors));
    let mainboard = mainboard::detect(&board, ec.as_deref());
    let memory = memory::detect();
    let drives = storage::detect();
    let radios = wifi::detect();
    let displays = display::detect(controller_firmware);
    let parts = mainboard
        .into_iter()
        .chain(battery.iter().map(Battery::identity).cloned())
        .chain(touchpad.iter().map(Touchpad::identity).cloned())
        .chain(memory)
        .chain(drives)
        .chain(radios)
        .chain(displays)
        .chain(camera)
        .chain(fingerprint)
        .collect();
    Detected {
        devices: Devices {
            battery,
            touchpad,
            touchscreen,
            power_led,
            charging_led: ec.as_ref().and_then(ChargingLed::detect),
            ports: ec.as_ref().and_then(|ec| Ports::detect(ec, &board)),
            chassis: ec.as_ref().and_then(Chassis::detect),
            privacy_switches: ec.as_ref().and_then(PrivacySwitches::detect),
            thermal: ec
                .as_ref()
                .and_then(|ec| Thermal::detect(ec, &mirrors, &board)),
            usb: Usb::detect(&board),
            ec_log: ec.as_ref().and_then(EcLogDevice::detect),
        },
        parts,
        restore: mirrors.restore(),
        board,
    }
}
