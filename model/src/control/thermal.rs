//! The EC's temperature sensors and fans: their reads, where the fan starts,
//! and the curve the daemon runs it along in place of the EC.

use std::rc::Rc;

use frameguin_contract::{
    CurveSetting, DeviceResult as Result, FanCurve, FanDuty, ThermalControl, ThermalFeature,
    ThermalLayout, ThermalState, Thresholds, Throttle,
};

use super::present;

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

    pub async fn fan_shift(&self) -> Result<Option<i16>> {
        self.control.fan_shift().await
    }

    pub async fn set_fan_shift(&self, degrees: i16) -> Result<()> {
        self.control.set_fan_shift(degrees).await
    }

    pub async fn fan_curve(&self) -> Result<CurveSetting> {
        self.control.fan_curve().await
    }

    /// None hands the fan back to the EC.
    pub async fn set_fan_curve(&self, curve: Option<&FanCurve>) -> Result<()> {
        self.control.set_fan_curve(curve.cloned()).await
    }
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, CurveSetting, DeviceError, FanCurve, ThermalFeature};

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
    fn a_shift_set_is_the_one_read_back() {
        let thermal = ready(Thermal::detect(&Machine::new())).unwrap().unwrap();
        ready(thermal.set_fan_shift(-5)).unwrap();
        assert_eq!(ready(thermal.fan_shift()), Ok(Some(-5)));
    }

    #[test]
    fn a_curve_set_is_the_one_read_back_and_kept_once_the_ec_runs_the_fan() {
        let thermal = ready(Thermal::detect(&Machine::new())).unwrap().unwrap();
        assert!(thermal.has(ThermalFeature::FanCurve));
        let curve = FanCurve {
            points: vec![
                CurvePoint {
                    celsius: 40,
                    percent: 0,
                },
                CurvePoint {
                    celsius: 80,
                    percent: 100,
                },
            ],
        };
        ready(thermal.set_fan_curve(Some(&curve))).unwrap();
        let following = ready(thermal.fan_curve()).unwrap();
        assert!(following.following);
        ready(thermal.set_fan_curve(None)).unwrap();
        assert_eq!(
            ready(thermal.fan_curve()),
            Ok(CurveSetting {
                following: false,
                curve: Some(curve)
            })
        );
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
}
