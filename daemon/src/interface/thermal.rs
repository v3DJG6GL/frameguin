//! `io.github.valeronm.Frameguin1.Thermal`.

use frameguin_contract::{
    CurveSetting, FanCurve, FanDuty, ThermalControl, ThermalFeature, ThermalLayout, ThermalState,
    Thresholds, Throttle,
};
use frameguin_hardware::device::thermal::Thermal;
use frameguin_wire::fdo_error;
use zbus::fdo;
use zbus::interface;
use zbus::message::Header;

use crate::served::Served;

#[interface(name = "io.github.valeronm.Frameguin1.Thermal")]
impl Served<Thermal> {
    /// No polkit check: reading a sensor sets nothing.
    async fn get_features(&self) -> fdo::Result<Vec<ThermalFeature>> {
        self.device().features().await.map_err(fdo_error)
    }

    async fn get_layout(&self) -> fdo::Result<ThermalLayout> {
        self.device().layout().await.map_err(fdo_error)
    }

    async fn get_state(&self) -> fdo::Result<ThermalState> {
        self.device().state().await.map_err(fdo_error)
    }

    async fn get_thresholds(&self) -> fdo::Result<Vec<Thresholds>> {
        self.device().thresholds().await.map_err(fdo_error)
    }

    async fn get_fan_duties(&self) -> fdo::Result<Vec<FanDuty>> {
        self.device().fan_duties().await.map_err(fdo_error)
    }

    async fn get_throttle(&self) -> fdo::Result<Throttle> {
        self.device().throttle().await.map_err(fdo_error)
    }

    async fn get_fan_shift(&self) -> fdo::Result<Option<i16>> {
        self.device().fan_shift().await.map_err(fdo_error)
    }

    async fn set_fan_shift(
        &self,
        degrees: i16,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.authorized(&header)
            .await?
            .set_fan_shift(degrees)
            .await
            .map_err(fdo_error)
    }

    async fn get_fan_curve(&self) -> fdo::Result<CurveSetting> {
        self.device().fan_curve().await.map_err(fdo_error)
    }

    async fn set_fan_curve(
        &self,
        curve: Option<FanCurve>,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.authorized(&header)
            .await?
            .set_fan_curve(curve)
            .await
            .map_err(fdo_error)
    }
}
