//! Every control trait answered by a call on the daemon — a device's on the
//! interface for that device, the board's on the root interface — over one
//! connection the caller dialled.

use frameguin_contract::{
    Attached, BatteryCondition, BatteryControl, BatteryFeature, BatteryInfo, Board, BoardControl,
    ChargeCurrentLimit, ChargeLimiter, ChargingLedControl, ChargingLedFeature, ChargingLedSide,
    ChassisControl, ChassisFeature, ChassisState, ClickForce, CurveSetting, DeckMode, DeckState,
    DeviceResult, EcLog, EcLogControl, ExtenderState, FanCurve, FanDuty, PortSet, PortState,
    PortsControl, PowerLedControl, PowerLedFeature, PowerLedLevel, PrivacyState,
    PrivacySwitchesControl, ThermalControl, ThermalFeature, ThermalLayout, ThermalState,
    Thresholds, Throttle, TouchpadControl, TouchscreenControl, UsbControl,
};

use crate::{FrameguinProxy, Proxies, from_bus_error, proxy};

async fn call<T>(reply: impl Future<Output = zbus::Result<T>>) -> DeviceResult<T> {
    reply.await.map_err(from_bus_error)
}

pub struct Bus {
    /// The root interface, for what belongs to no device: the board, the
    /// inventory, the daemon's build, and the restore switch.
    pub frameguin: FrameguinProxy<'static>,
    devices: Proxies,
}

impl Bus {
    /// Dials the system bus. Building a proxy is free of I/O, so a device the
    /// daemon did not register costs nothing until something calls it.
    ///
    /// # Errors
    ///
    /// Where the system bus cannot be reached.
    pub async fn connect() -> zbus::Result<Self> {
        let conn = zbus::Connection::system().await?;
        Ok(Self {
            frameguin: proxy(&conn).await?,
            devices: Proxies::dial(&conn).await?,
        })
    }
}

impl BoardControl for Bus {
    async fn board(&self) -> DeviceResult<Board> {
        call(self.frameguin.get_board()).await
    }
}

impl BatteryControl for Bus {
    async fn info(&self) -> DeviceResult<BatteryInfo> {
        call(self.devices.battery.get_info()).await
    }

    async fn condition(&self) -> DeviceResult<BatteryCondition> {
        call(self.devices.battery.get_condition()).await
    }

    async fn features(&self) -> DeviceResult<Vec<BatteryFeature>> {
        call(self.devices.battery.get_features()).await
    }

    async fn charge_limit(&self) -> DeviceResult<u8> {
        call(self.devices.battery.get_charge_limit()).await
    }

    async fn set_charge_limit(&self, percent: u8) -> DeviceResult<bool> {
        call(self.devices.battery.set_charge_limit(percent)).await
    }

    async fn charge_current_limit(&self) -> DeviceResult<ChargeCurrentLimit> {
        call(self.devices.battery.get_charge_current_limit()).await
    }

    async fn set_charge_current_limit(&self, limit: ChargeCurrentLimit) -> DeviceResult<bool> {
        call(self.devices.battery.set_charge_current_limit(limit)).await
    }

    async fn extender(&self) -> DeviceResult<ExtenderState> {
        call(self.devices.battery.get_extender()).await
    }

    async fn charge_limiter(&self) -> DeviceResult<ChargeLimiter> {
        call(self.devices.battery.get_charge_limiter()).await
    }
}

impl TouchpadControl for Bus {
    async fn haptic_intensity(&self) -> DeviceResult<u8> {
        call(self.devices.touchpad.get_haptic_intensity()).await
    }

    async fn set_haptic_intensity(&self, percent: u8) -> DeviceResult<()> {
        call(self.devices.touchpad.set_haptic_intensity(percent)).await
    }

    async fn click_force(&self) -> DeviceResult<ClickForce> {
        call(self.devices.touchpad.get_click_force()).await
    }

    async fn set_click_force(&self, force: ClickForce) -> DeviceResult<()> {
        call(self.devices.touchpad.set_click_force(force)).await
    }
}

impl TouchscreenControl for Bus {
    async fn enabled(&self) -> DeviceResult<bool> {
        call(self.devices.touchscreen.get_enabled()).await
    }

    async fn set_enabled(&self, enabled: bool) -> DeviceResult<()> {
        call(self.devices.touchscreen.set_enabled(enabled)).await
    }
}

impl ChargingLedControl for Bus {
    async fn enabled(&self) -> DeviceResult<bool> {
        call(self.devices.charging_led.get_enabled()).await
    }

    async fn set_enabled(&self, enabled: bool) -> DeviceResult<()> {
        call(self.devices.charging_led.set_enabled(enabled)).await
    }

    async fn features(&self) -> DeviceResult<Vec<ChargingLedFeature>> {
        call(self.devices.charging_led.get_features()).await
    }

    async fn side(&self) -> DeviceResult<ChargingLedSide> {
        call(self.devices.charging_led.get_side()).await
    }
}

impl PortsControl for Bus {
    async fn ports(&self) -> DeviceResult<Vec<PortState>> {
        call(self.devices.ports.get_ports()).await
    }

    async fn switchable(&self) -> DeviceResult<PortSet> {
        call(self.devices.ports.get_switchable()).await
    }

    async fn set_enabled(&self, port: u8, enabled: bool) -> DeviceResult<()> {
        call(self.devices.ports.set_enabled(port, enabled)).await
    }
}

impl ChassisControl for Bus {
    async fn state(&self) -> DeviceResult<ChassisState> {
        call(self.devices.chassis.get_state()).await
    }

    async fn features(&self) -> DeviceResult<Vec<ChassisFeature>> {
        call(self.devices.chassis.get_features()).await
    }

    async fn deck_state(&self) -> DeviceResult<DeckState> {
        call(self.devices.chassis.get_deck_state()).await
    }

    async fn set_deck_mode(&self, mode: DeckMode) -> DeviceResult<()> {
        call(self.devices.chassis.set_deck_mode(mode)).await
    }

    async fn reset_deck(&self) -> DeviceResult<()> {
        call(self.devices.chassis.reset_deck()).await
    }
}

impl PrivacySwitchesControl for Bus {
    async fn switches(&self) -> DeviceResult<PrivacyState> {
        call(self.devices.privacy_switches.get_switches()).await
    }
}

impl EcLogControl for Bus {
    async fn log(&self) -> DeviceResult<EcLog> {
        call(self.devices.ec_log.get_log()).await
    }
}

impl ThermalControl for Bus {
    async fn features(&self) -> DeviceResult<Vec<ThermalFeature>> {
        call(self.devices.thermal.get_features()).await
    }

    async fn layout(&self) -> DeviceResult<ThermalLayout> {
        call(self.devices.thermal.get_layout()).await
    }

    async fn state(&self) -> DeviceResult<ThermalState> {
        call(self.devices.thermal.get_state()).await
    }

    async fn thresholds(&self) -> DeviceResult<Vec<Thresholds>> {
        call(self.devices.thermal.get_thresholds()).await
    }

    async fn fan_duties(&self) -> DeviceResult<Vec<FanDuty>> {
        call(self.devices.thermal.get_fan_duties()).await
    }

    async fn throttle(&self) -> DeviceResult<Throttle> {
        call(self.devices.thermal.get_throttle()).await
    }

    async fn fan_shift(&self) -> DeviceResult<Option<i16>> {
        call(self.devices.thermal.get_fan_shift()).await
    }

    async fn set_fan_shift(&self, degrees: i16) -> DeviceResult<()> {
        call(self.devices.thermal.set_fan_shift(degrees)).await
    }

    async fn fan_curve(&self) -> DeviceResult<CurveSetting> {
        call(self.devices.thermal.get_fan_curve()).await
    }

    async fn set_fan_curve(&self, curve: Option<FanCurve>) -> DeviceResult<()> {
        call(self.devices.thermal.set_fan_curve(curve)).await
    }
}

impl UsbControl for Bus {
    async fn attached(&self) -> DeviceResult<Vec<Attached>> {
        call(self.devices.usb.get_attached()).await
    }
}

impl PowerLedControl for Bus {
    async fn brightness(&self) -> DeviceResult<(u8, PowerLedLevel)> {
        call(self.devices.power_led.get_brightness()).await
    }

    async fn levels(&self) -> DeviceResult<Vec<PowerLedLevel>> {
        call(self.devices.power_led.get_levels()).await
    }

    async fn set_level(&self, level: PowerLedLevel) -> DeviceResult<()> {
        call(self.devices.power_led.set_level(level)).await
    }

    async fn set_brightness(&self, percent: u8) -> DeviceResult<()> {
        call(self.devices.power_led.set_brightness(percent)).await
    }

    async fn features(&self) -> DeviceResult<Vec<PowerLedFeature>> {
        call(self.devices.power_led.get_features()).await
    }

    async fn fingerprint_blink(&self) -> DeviceResult<bool> {
        call(self.devices.power_led.get_fingerprint_blink()).await
    }

    async fn set_fingerprint_blink(&self, enabled: bool) -> DeviceResult<()> {
        call(self.devices.power_led.set_fingerprint_blink(enabled)).await
    }
}
