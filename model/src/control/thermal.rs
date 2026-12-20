//! The EC's temperature sensors and fans: their reads, and who drives the
//! fans.

use std::rc::Rc;

use frameguin_contract::{
    DeviceResult as Result, FanControl, FanDuty, ThermalControl, ThermalFeature, ThermalLayout,
    ThermalState, Thresholds, Throttle,
};

use super::present;

pub use frameguin_contract::{MAX_CURVE_CELSIUS, MAX_FAN_PERCENT};

pub struct Thermal<C> {
    control: Rc<C>,
    features: Vec<ThermalFeature>,
    layout: ThermalLayout,
}

impl<C: ThermalControl> Thermal<C> {
    pub async fn detect(control: &Rc<C>) -> Result<Option<Self>> {
        let Some(features) = present(control.features().await)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            control: control.clone(),
            features,
            layout: control.layout().await?,
        }))
    }

    #[must_use]
    pub fn has(&self, feature: ThermalFeature) -> bool {
        self.features.contains(&feature)
    }

    #[must_use]
    pub fn layout(&self) -> &ThermalLayout {
        &self.layout
    }

    pub async fn read(&self) -> Result<ThermalState> {
        self.control.state().await
    }

    pub async fn thresholds(&self) -> Result<Vec<Thresholds>> {
        self.control.thresholds().await
    }

    pub async fn fan_duties(&self) -> Result<Vec<FanDuty>> {
        self.control.fan_duties().await
    }

    pub async fn throttle(&self) -> Result<Throttle> {
        self.control.throttle().await
    }

    pub async fn fan_control(&self) -> Result<FanControl> {
        self.control.fan_control().await
    }

    pub async fn set_fan_control(&self, control: &FanControl) -> Result<()> {
        self.control.set_fan_control(control.clone()).await
    }
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{DeviceError, FanControl, ThermalFeature};

    use super::Thermal;
    use crate::testing::{Machine, absent, ready};

    #[test]
    fn a_thermal_device_is_detected_with_its_features_and_layout() {
        let thermal = ready(Thermal::detect(&Machine::new())).unwrap().unwrap();
        assert!(thermal.has(ThermalFeature::Thresholds));
        assert_eq!(thermal.layout().fans, [0]);
        assert_eq!(ready(thermal.read()).unwrap().fans[0].rpm, 2400);
    }

    #[test]
    fn a_board_the_hardware_serves_no_thermal_device_for_is_absent() {
        let machine = Machine::failing(absent());
        assert!(ready(Thermal::detect(&machine)).unwrap().is_none());
    }

    #[test]
    fn hardware_that_cannot_be_asked_is_not_an_absent_thermal_device() {
        let error = DeviceError::Failed("no reply".into());
        let machine = Machine::failing(error.clone());
        assert_eq!(ready(Thermal::detect(&machine)).err(), Some(error));
    }

    #[test]
    fn a_taken_fan_setting_reads_back() {
        let machine = Machine::new();
        let thermal = ready(Thermal::detect(&machine)).unwrap().unwrap();
        assert!(thermal.has(ThermalFeature::FanControl));
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
        ready(thermal.set_fan_control(&FanControl::Fixed(40))).unwrap();
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Fixed(40)));
    }

    #[test]
    fn a_refused_fan_setting_leaves_the_one_in_force() {
        let machine = Machine::new();
        let thermal = ready(Thermal::detect(&machine)).unwrap().unwrap();
        machine.thermal.refuse();
        assert_eq!(
            ready(thermal.set_fan_control(&FanControl::Fixed(40))),
            Err(DeviceError::AccessDenied("not authorized".into()))
        );
        assert_eq!(*machine.fan_control.borrow(), FanControl::Auto);
    }

    #[test]
    fn fans_the_device_does_not_let_be_set_are_not_offered() {
        let machine = Machine::new();
        machine.fan_control_offered.set(false);
        let thermal = ready(Thermal::detect(&machine)).unwrap().unwrap();
        assert!(!thermal.has(ThermalFeature::FanControl));
    }
}
