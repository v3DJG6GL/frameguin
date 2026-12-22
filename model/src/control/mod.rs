//! One module per control: its detection, its read, its commands.

pub mod battery;
pub mod charging_led;
pub mod chassis;
pub mod ec_log;
pub mod ports;
pub mod power_led;
pub mod privacy_switches;
pub mod thermal;
pub mod touchpad;
pub mod touchscreen;
pub mod usb;

use std::rc::Rc;

use frameguin_contract::{
    BatteryControl, Board, BoardControl, ChargingLedControl, ChassisControl, DeviceError,
    DeviceResult, EcLogControl, PortsControl, PowerLedControl, PrivacySwitchesControl,
    ThermalControl, TouchpadControl, TouchscreenControl, UsbControl,
};

/// Whether a device is there, decided by the device's own path: a read the
/// control answers is the device, one it answers `Absent` is no device, and
/// anything else is the device being unreachable, which says nothing about
/// presence and is passed up as the error it is.
fn present<T>(probe: DeviceResult<T>) -> DeviceResult<Option<T>> {
    match probe {
        Ok(answer) => Ok(Some(answer)),
        Err(DeviceError::Absent(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The controls this board has, each behind the one implementation of the
/// control traits. `None` is a control whose device answered for itself as
/// absent, and the front-ends gate on that.
pub struct Controls<C> {
    pub board: Board,
    pub battery: Option<Rc<battery::Battery<C>>>,
    pub touchpad: Option<Rc<touchpad::Touchpad<C>>>,
    pub touchscreen: Option<Rc<touchscreen::Touchscreen<C>>>,
    pub power_led: Option<Rc<power_led::PowerLed<C>>>,
    pub charging_led: Option<Rc<charging_led::ChargingLed<C>>>,
    pub ports: Option<Rc<ports::Ports<C>>>,
    pub chassis: Option<Rc<chassis::Chassis<C>>>,
    pub privacy_switches: Option<Rc<privacy_switches::PrivacySwitches<C>>>,
    pub thermal: Option<Rc<thermal::Thermal<C>>>,
    pub usb: Option<Rc<usb::Usb<C>>>,
    pub ec_log: Option<Rc<ec_log::EcLog<C>>>,
}

impl<
    C: BoardControl
        + BatteryControl
        + TouchpadControl
        + TouchscreenControl
        + PowerLedControl
        + ChargingLedControl
        + PortsControl
        + ChassisControl
        + PrivacySwitchesControl
        + ThermalControl
        + UsbControl
        + EcLogControl,
> Controls<C>
{
    /// Asks each control's device to detect itself. Fails only where the
    /// device could not be asked at all — an absent device is an answer, not
    /// a failure. The ports' device does not know where its sockets are, and
    /// nothing it reads says so.
    pub async fn detect(control: &Rc<C>) -> DeviceResult<Self> {
        let board = control.board().await?;
        Ok(Self {
            battery: battery::Battery::detect(control).await?.map(Rc::new),
            touchpad: touchpad::Touchpad::detect(control).await?.map(Rc::new),
            touchscreen: touchscreen::Touchscreen::detect(control)
                .await?
                .map(Rc::new),
            power_led: power_led::PowerLed::detect(control).await?.map(Rc::new),
            charging_led: charging_led::ChargingLed::detect(control)
                .await?
                .map(Rc::new),
            ports: ports::Ports::detect(control, board.platform())
                .await?
                .map(Rc::new),
            chassis: chassis::Chassis::detect(control).await?.map(Rc::new),
            privacy_switches: privacy_switches::PrivacySwitches::detect(control)
                .await?
                .map(Rc::new),
            thermal: thermal::Thermal::detect(control).await?.map(Rc::new),
            usb: usb::Usb::detect(control).await?.map(Rc::new),
            ec_log: ec_log::EcLog::detect(control).await?.map(Rc::new),
            board,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use frameguin_contract::DeviceError;

    use super::Controls;
    use crate::testing::{Fault, Machine, absent, ready};

    fn detect(machine: &Rc<Machine>) -> frameguin_contract::DeviceResult<Controls<Machine>> {
        ready(Controls::detect(machine))
    }

    #[test]
    fn every_control_its_device_answered_for_is_there() {
        let controls = detect(&Machine::new()).unwrap();
        assert!(controls.battery.is_some());
        assert!(controls.touchpad.is_some());
        assert!(controls.touchscreen.is_some());
        assert!(controls.power_led.is_some());
        assert!(controls.charging_led.is_some());
        assert!(controls.ports.is_some());
        assert!(controls.chassis.is_some());
        assert!(controls.privacy_switches.is_some());
        assert!(controls.thermal.is_some());
        assert!(controls.usb.is_some());
        assert!(controls.ec_log.is_some());
    }

    #[test]
    fn a_board_whose_devices_all_answer_absent_has_no_controls() {
        let controls = detect(&Machine::failing(absent())).unwrap();
        assert!(controls.battery.is_none());
        assert!(controls.touchpad.is_none());
        assert!(controls.touchscreen.is_none());
        assert!(controls.power_led.is_none());
        assert!(controls.charging_led.is_none());
        assert!(controls.ports.is_none());
        assert!(controls.chassis.is_none());
        assert!(controls.privacy_switches.is_none());
        assert!(controls.thermal.is_none());
        assert!(controls.usb.is_none());
        assert!(controls.ec_log.is_none());
    }

    #[test]
    fn an_absent_device_takes_only_its_own_control() {
        let machine = Machine {
            touchpad: Fault::failing(absent()),
            ..Machine::default()
        };
        let controls = detect(&Rc::new(machine)).unwrap();
        assert!(controls.touchpad.is_none());
        assert!(controls.battery.is_some());
        assert!(controls.touchscreen.is_some());
        assert!(controls.power_led.is_some());
        assert!(controls.chassis.is_some());
        assert!(controls.privacy_switches.is_some());
        assert!(controls.thermal.is_some());
        assert!(controls.usb.is_some());
        assert!(controls.ec_log.is_some());
    }

    #[test]
    fn a_board_that_cannot_be_read_fails_the_whole_detection() {
        let error = DeviceError::Failed("no reply".into());
        let machine = Machine {
            board: Fault::failing(error.clone()),
            ..Machine::default()
        };
        assert_eq!(detect(&Rc::new(machine)).err(), Some(error));
    }

    #[test]
    fn hardware_that_cannot_be_asked_fails_the_whole_detection() {
        let error = DeviceError::Failed("no reply".into());
        let machine = Machine::failing(error.clone());
        assert_eq!(detect(&machine).err(), Some(error));
    }
}
