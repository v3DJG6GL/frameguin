//! The EC's temperature sensors and fans: read, and the fans driven at a
//! fixed duty or along a curve where the user takes them from the EC.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use frameguin_contract::{
    CurvePoint, DeviceError, DeviceResult, Fan, FanControl, FanCurve, FanDuty, Sensor,
    SensorReading, ThermalControl, ThermalFeature, ThermalLayout, ThermalState, Thresholds,
    Throttle, curve_input, kelvin_to_celsius,
};

use crate::ec::{Ec, ThermalEc};
use crate::fan_curve::CurveStepper;
use crate::lifetime::Lifetime;
use crate::mirror::{Mirror, Mirrors};
use crate::restore::{Restorable, Wanted};
use crate::state::Stored;
use crate::thermal;

const KEY_FAN_DUTY: &str = "fan_duty";
const KEY_FAN_CONTROL: &str = "fan_control";

/// How long a curve stays paused for a sleep that has not been followed by
/// a restore: long enough to cover the way down, short enough that a sleep
/// called off does not leave the curve stopped. Counted on the monotonic
/// clock, so time asleep does not run it down.
const SLEEP_PAUSE: Duration = Duration::from_secs(60);

/// `auto`, `fixed:40`, or `curve:40/0,60/40`; a value that fails its check
/// is not one the store names.
impl Stored for FanControl {
    fn from_stored(value: &str) -> Option<Self> {
        let control = match value.split_once(':') {
            None if value == "auto" => Self::Auto,
            Some(("fixed", percent)) => Self::Fixed(percent.parse().ok()?),
            Some(("curve", points)) => Self::Curve(FanCurve {
                points: points
                    .split(',')
                    .map(|point| {
                        let (celsius, percent) = point.split_once('/')?;
                        Some(CurvePoint {
                            celsius: celsius.parse().ok()?,
                            percent: percent.parse().ok()?,
                        })
                    })
                    .collect::<Option<_>>()?,
            }),
            _ => return None,
        };
        control.check().ok().map(|()| control)
    }

    fn stored(&self) -> String {
        match self {
            Self::Auto => "auto".to_owned(),
            Self::Fixed(percent) => format!("fixed:{percent}"),
            Self::Curve(curve) => {
                let points: Vec<String> = curve
                    .points
                    .iter()
                    .map(|point| format!("{}/{}", point.celsius, point.percent))
                    .collect();
                format!("curve:{}", points.join(","))
            }
        }
    }
}

pub struct Thermal {
    ec: Arc<dyn ThermalEc>,
    layout: ThermalLayout,
    features: Vec<ThermalFeature>,
    fans: Fans,
    /// What the fans were asked to be, and nothing for the EC's own curve,
    /// which is what every event that moves them leaves them on.
    wanted: Wanted<FanControl>,
}

impl Thermal {
    pub(crate) fn detect(ec: &Arc<Ec>, mirrors: &Mirrors) -> Option<Self> {
        Self::new(ec.clone(), mirrors)
    }

    /// None where the memmap does not answer or reports no sensor and no
    /// fan. The thresholds, the fan duty and the throttle are each probed by
    /// their getter's own read; the fan control, whose writes have no
    /// readback, by asking the firmware for both commands. The thresholds
    /// read here are also what a curve's input is chosen by, a sensor's fan
    /// range being fixed for the EC's run.
    pub fn new(ec: Arc<dyn ThermalEc>, mirrors: &Mirrors) -> Option<Self> {
        let (bytes, words) = ec.thermal_memmap().ok()?;
        let sensors: Vec<Sensor> = (0u8..)
            .zip(&bytes)
            .filter(|(_, byte)| thermal::temperature(**byte).is_some())
            .map(|(index, _)| Sensor {
                index,
                name: ec.sensor_name(index).ok().filter(|name| !name.is_empty()),
            })
            .collect();
        let fans: Vec<u8> = (0u8..)
            .zip(&words)
            .filter(|(_, word)| thermal::fan_rpm(**word).is_some())
            .map(|(index, _)| index)
            .collect();
        if sensors.is_empty() && fans.is_empty() {
            return None;
        }
        let layout = ThermalLayout { sensors, fans };
        let thresholds = read_thresholds(ec.as_ref(), &layout).unwrap_or_default();
        let mut features = Vec::new();
        if !thresholds.is_empty() {
            features.push(ThermalFeature::Thresholds);
        }
        if !layout.fans.is_empty() && layout.fans.iter().all(|index| ec.fan_duty(*index).is_ok()) {
            features.push(ThermalFeature::FanDuty);
        }
        if ec.throttle().is_ok() {
            features.push(ThermalFeature::Throttle);
        }
        // A curve has nothing to steer by without a sensor.
        if !layout.fans.is_empty() && !layout.sensors.is_empty() && ec.fan_control_offered() {
            features.push(ThermalFeature::FanControl);
        }
        let fans = Fans(Arc::new(Driver {
            ec: ec.clone(),
            layout: layout.clone(),
            thresholds,
            fixed: mirrors.value(KEY_FAN_DUTY, Lifetime::HostAwake),
            curve: Mutex::new(None),
            released: AtomicBool::new(false),
        }));
        Some(Self {
            ec,
            layout,
            features,
            fans,
            wanted: mirrors.wanted(KEY_FAN_CONTROL),
        })
    }

    /// The handle a curve is followed through, for whoever ticks it.
    pub fn fans(&self) -> Fans {
        self.fans.clone()
    }

    fn want(&self, control: &FanControl) {
        self.wanted
            .set(Some(control).filter(|control| **control != FanControl::Auto));
    }
}

/// Every sensor's, and an error where any will not answer.
fn read_thresholds(ec: &dyn ThermalEc, layout: &ThermalLayout) -> DeviceResult<Vec<Thresholds>> {
    layout
        .sensors
        .iter()
        .map(|sensor| {
            ec.thresholds(sensor.index)
                .map(|raw| thermal::thresholds(sensor.index, raw))
        })
        .collect()
}

/// One pass over the memmap. A slot present at detection that reads as
/// absent now is left out.
fn read_state(ec: &dyn ThermalEc, layout: &ThermalLayout) -> DeviceResult<ThermalState> {
    let (bytes, words) = ec.thermal_memmap()?;
    let sensors = layout
        .sensors
        .iter()
        .filter_map(|sensor| {
            let byte = *bytes.get(usize::from(sensor.index))?;
            Some(SensorReading {
                index: sensor.index,
                temperature: thermal::temperature(byte)?,
            })
        })
        .collect();
    let fans = layout
        .fans
        .iter()
        .filter_map(|index| {
            let word = *words.get(usize::from(*index))?;
            Some(Fan {
                index: *index,
                rpm: thermal::fan_rpm(word)?,
            })
        })
        .collect();
    Ok(ThermalState { sensors, fans })
}

/// Who drives the fans, shared by the device's setter and whoever ticks a
/// curve, under one lock so a tick cannot land after a setter took the fans
/// elsewhere.
#[derive(Clone)]
pub struct Fans(Arc<Driver>);

struct Driver {
    ec: Arc<dyn ThermalEc>,
    layout: ThermalLayout,
    thresholds: Vec<Thresholds>,
    /// The duty last written, and nothing while a curve or the EC drives
    /// the fans; the EC drops it on a resume or a reboot.
    fixed: Mirror<u8>,
    curve: Mutex<Option<Following>>,
    /// Set under the curve's lock by [`Fans::release`], after which every
    /// setter is refused: a write landing between the release and the
    /// daemon's exit would be left with nobody to follow or hand it back.
    released: AtomicBool,
}

struct Following {
    curve: FanCurve,
    stepper: CurveStepper,
    /// Until when a tick leaves the fans to the EC, set for a sleep.
    paused_until: Option<Instant>,
}

impl Fans {
    pub fn curve_active(&self) -> bool {
        self.following().is_some()
    }

    /// One step along the curve, where one is followed. Every fan is
    /// written every tick, the write being a state assertion: it is what
    /// takes the fans back after the EC handed them to its own curve on a
    /// resume.
    pub fn tick(&self) -> DeviceResult<()> {
        self.tick_at(Instant::now())
    }

    fn tick_at(&self, now: Instant) -> DeviceResult<()> {
        let mut held = self.following();
        match held.as_mut() {
            Some(following) if following.paused_until.is_some_and(|until| now < until) => Ok(()),
            Some(following) => {
                following.paused_until = None;
                self.0.follow_or_hand_back(following)
            }
            None => Ok(()),
        }
    }

    /// Hands every fan back to the EC for a sleep, whoever set it: on most
    /// boards the EC keeps a set duty through modern standby, so the fans
    /// would run on in a bag. A fixed duty's record ends here, the EC
    /// dropping the duty on the resume anyway; a curve is kept and its
    /// ticks paused until [`Fans::resume`], or for [`SLEEP_PAUSE`] where no
    /// resume comes. Both hold whether or not the EC takes the write.
    pub fn suspend(&self) -> DeviceResult<()> {
        self.suspend_at(Instant::now())
    }

    fn suspend_at(&self, now: Instant) -> DeviceResult<()> {
        let driver = &self.0;
        let mut held = self.following();
        if let Some(following) = held.as_mut() {
            following.paused_until = Some(now + SLEEP_PAUSE);
            following.stepper.reset();
        }
        driver.fixed.clear(|| Ok(()))?;
        driver.each_fan(|fan| driver.ec.set_fan_auto(fan))
    }

    /// Takes a paused curve's fans back at once, for the way up from a
    /// sleep.
    pub fn resume(&self) -> DeviceResult<()> {
        let mut held = self.following();
        match held.as_mut() {
            Some(following) if following.paused_until.is_some() => {
                following.paused_until = None;
                self.0.follow_or_hand_back(following)
            }
            _ => Ok(()),
        }
    }

    /// Hands the fans back to the EC where a curve was driving them, for a
    /// daemon about to stop following it; every setter is refused from
    /// here on. A fixed duty is left in place, the EC holding it and the
    /// mirror answering for it.
    pub fn release(&self) -> DeviceResult<()> {
        let mut held = self.following();
        self.0.released.store(true, Ordering::Relaxed);
        if held.take().is_some() {
            self.0.each_fan(|fan| self.0.ec.set_fan_auto(fan))?;
        }
        Ok(())
    }

    /// Hands a followed curve's fans back to the EC for now, keeping the
    /// curve: for a tick that failed in a way nothing here could report. A
    /// setter may have ended the curve since that tick, and what it set
    /// stands.
    pub fn hand_back(&self) -> DeviceResult<()> {
        let mut held = self.following();
        let Some(following) = held.as_mut() else {
            return Ok(());
        };
        following.stepper.reset();
        self.0.each_fan(|fan| self.0.ec.set_fan_auto(fan))
    }

    fn following(&self) -> std::sync::MutexGuard<'_, Option<Following>> {
        self.0.curve.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn control(&self) -> FanControl {
        if let Some(following) = self.following().as_ref() {
            return FanControl::Curve(following.curve.clone());
        }
        self.0
            .fixed
            .current()
            .map_or(FanControl::Auto, FanControl::Fixed)
    }

    /// A write the EC refuses leaves whatever drove the fans driving them.
    fn set(&self, control: &FanControl) -> DeviceResult<()> {
        let driver = &self.0;
        let mut held = self.following();
        if driver.released.load(Ordering::Relaxed) {
            return Err(DeviceError::Failed(
                "the fans have been handed back for the daemon's exit".into(),
            ));
        }
        let outcome = driver.take(&mut held, control);
        if outcome.is_err() {
            // Some fans may have taken the write another refused, so the
            // record is asserted again rather than left to disagree with
            // them. A curve still held takes the fans back on its next tick.
            if let Some(following) = held.as_mut() {
                following.stepper.reset();
            }
            let _ = match driver.fixed.current() {
                Some(percent) => driver.each_fan(|fan| driver.ec.set_fan_duty(fan, percent)),
                None => driver.each_fan(|fan| driver.ec.set_fan_auto(fan)),
            };
        }
        outcome
    }
}

impl Driver {
    /// Every fan is written whatever another refused, and the first refusal
    /// is returned.
    fn each_fan(&self, write: impl Fn(u8) -> DeviceResult<()>) -> DeviceResult<()> {
        self.layout
            .fans
            .iter()
            .map(|fan| write(*fan))
            .fold(Ok(()), Result::and)
    }

    /// Moves the fans to `control`, and `held` and the record with them once
    /// every fan has taken it.
    fn take(&self, held: &mut Option<Following>, control: &FanControl) -> DeviceResult<()> {
        match control {
            // Always written: the fans may have been taken by something
            // other than this device, which no record here would show.
            FanControl::Auto => {
                self.fixed
                    .clear(|| self.each_fan(|fan| self.ec.set_fan_auto(fan)))?;
                *held = None;
            }
            FanControl::Fixed(percent) => {
                if held.is_none() && self.fixed.current() == Some(*percent) {
                    return Ok(());
                }
                self.fixed.record(*percent, || {
                    self.each_fan(|fan| self.ec.set_fan_duty(fan, *percent))
                })?;
                *held = None;
            }
            FanControl::Curve(curve) => {
                if let Some(following) = held.as_mut().filter(|held| held.curve == *curve) {
                    following.paused_until = None;
                    return self.fixed.clear(|| self.follow(following));
                }
                let mut following = Following {
                    curve: curve.clone(),
                    stepper: CurveStepper::default(),
                    paused_until: None,
                };
                self.fixed.clear(|| self.follow(&mut following))?;
                *held = Some(following);
            }
        }
        Ok(())
    }

    /// A step along a curve already followed, which gives the fans to the
    /// EC where it cannot be made: the duty last written would otherwise
    /// hold for as long as the EC refuses.
    fn follow_or_hand_back(&self, following: &mut Following) -> DeviceResult<()> {
        let outcome = self.follow(following);
        if outcome.is_err() {
            following.stepper.reset();
            let _ = self.each_fan(|fan| self.ec.set_fan_auto(fan));
        }
        outcome
    }

    fn follow(&self, following: &mut Following) -> DeviceResult<()> {
        let state = read_state(self.ec.as_ref(), &self.layout)?;
        let Some(kelvin) = curve_input(&state, &self.thresholds) else {
            // With nothing to steer by, the EC's own curve is safer than a
            // duty held blind.
            following.stepper.reset();
            return self.each_fan(|fan| self.ec.set_fan_auto(fan));
        };
        let celsius = kelvin_to_celsius(kelvin);
        let duty = following.stepper.next(celsius, &following.curve);
        self.each_fan(|fan| self.ec.set_fan_duty(fan, duty))?;
        following.stepper.note_applied(duty);
        Ok(())
    }
}

impl Restorable for Thermal {
    async fn remember(&self) -> DeviceResult<()> {
        self.want(&self.fans.control());
        Ok(())
    }

    /// The EC's own curve is what every event that moves the fans leaves
    /// them on, so only a duty or a curve is ever written back.
    async fn restore(&self) -> DeviceResult<()> {
        match self.wanted.current() {
            Some(control) => self.set_fan_control(control).await,
            None => Ok(()),
        }
    }
}

impl ThermalControl for Thermal {
    async fn features(&self) -> DeviceResult<Vec<ThermalFeature>> {
        Ok(self.features.clone())
    }

    async fn layout(&self) -> DeviceResult<ThermalLayout> {
        Ok(self.layout.clone())
    }

    async fn state(&self) -> DeviceResult<ThermalState> {
        read_state(self.ec.as_ref(), &self.layout)
    }

    async fn thresholds(&self) -> DeviceResult<Vec<Thresholds>> {
        read_thresholds(self.ec.as_ref(), &self.layout)
    }

    async fn fan_duties(&self) -> DeviceResult<Vec<FanDuty>> {
        self.layout
            .fans
            .iter()
            .map(|&index| {
                self.ec
                    .fan_duty(index)
                    .map(|percent| FanDuty { index, percent })
            })
            .collect()
    }

    async fn throttle(&self) -> DeviceResult<Throttle> {
        let (soft, hard) = self.ec.throttle()?;
        Ok(Throttle {
            requested: thermal::throttle_sources(soft),
            forced: thermal::throttle_sources(hard),
        })
    }

    async fn fan_control(&self) -> DeviceResult<FanControl> {
        Ok(self.fans.control())
    }

    async fn set_fan_control(&self, control: FanControl) -> DeviceResult<()> {
        control.check()?;
        self.fans.set(&control)?;
        self.want(&control);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use frameguin_contract::{
        CurvePoint, DeviceError, Fan, FanControl, FanCurve, FanDuty, Sensor, SensorReading,
        Temperature, ThermalControl, ThermalFeature, ThermalLayout, Throttle, ThrottleSource,
    };

    use super::{KEY_FAN_CONTROL, KEY_FAN_DUTY, Restorable, Thermal};
    use crate::mirror::Mirrors;
    use crate::state::{Store, Stored};
    use crate::testing::{FanWrite, HOST_BOOT, HOST_EARLIER, Memory, Vents, fans, mirrors, ready};

    fn holding(store: &Arc<Memory>) -> Mirrors {
        mirrors(store, None, Some(HOST_BOOT))
    }

    fn over(vents: Vents) -> (Thermal, Arc<Vents>) {
        let vents = Arc::new(vents);
        let thermal = Thermal::new(vents.clone(), &holding(&Arc::new(Memory::default()))).unwrap();
        (thermal, vents)
    }

    fn curve(pairs: &[(u8, u8)]) -> FanControl {
        FanControl::Curve(FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        })
    }

    fn no_store() -> Mirrors {
        holding(&Arc::new(Memory::default()))
    }

    fn two_fans() -> Vents {
        Vents {
            fans: fans(&[2400, 2600]),
            ..Vents::default()
        }
    }

    #[test]
    fn detection_keeps_the_present_sensors_and_fans_with_their_names() {
        let thermal =
            Thermal::new(Arc::new(Vents::default()), &no_store()).expect("the memmap answered");
        assert_eq!(
            ready(thermal.layout()),
            Ok(ThermalLayout {
                sensors: vec![
                    Sensor {
                        index: 0,
                        name: Some("sensor0".into())
                    },
                    Sensor {
                        index: 2,
                        name: Some("sensor2".into())
                    },
                ],
                fans: vec![0],
            })
        );
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![
                ThermalFeature::Thresholds,
                ThermalFeature::FanDuty,
                ThermalFeature::Throttle,
                ThermalFeature::FanControl
            ])
        );
    }

    #[test]
    fn a_reading_carries_each_present_sensor_and_fan() {
        let thermal = Thermal::new(Arc::new(Vents::default()), &no_store()).unwrap();
        let state = ready(thermal.state()).unwrap();
        assert_eq!(
            state.sensors,
            [
                SensorReading {
                    index: 0,
                    temperature: Temperature::Kelvin(340)
                },
                SensorReading {
                    index: 2,
                    temperature: Temperature::Unpowered
                },
            ]
        );
        assert_eq!(
            state.fans,
            [Fan {
                index: 0,
                rpm: 2400
            }]
        );
    }

    #[test]
    fn thresholds_are_read_for_every_sensor() {
        let thermal = Thermal::new(Arc::new(Vents::default()), &no_store()).unwrap();
        let thresholds = ready(thermal.thresholds()).unwrap();
        assert_eq!(
            thresholds.iter().map(|t| t.index).collect::<Vec<_>>(),
            [0, 2]
        );
        assert_eq!(thresholds[0].high, Some(361));
    }

    #[test]
    fn firmware_without_the_threshold_read_offers_none() {
        let vents = Vents {
            thresholds: None,
            ..Vents::default()
        };
        let thermal = Thermal::new(Arc::new(vents), &no_store()).unwrap();
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![
                ThermalFeature::FanDuty,
                ThermalFeature::Throttle,
                ThermalFeature::FanControl
            ])
        );
        assert!(ready(thermal.thresholds()).is_err());
    }

    #[test]
    fn a_duty_is_read_for_every_fan() {
        let thermal = Thermal::new(Arc::new(Vents::default()), &no_store()).unwrap();
        assert_eq!(
            ready(thermal.fan_duties()),
            Ok(vec![FanDuty {
                index: 0,
                percent: 45
            }])
        );
    }

    #[test]
    fn firmware_without_the_fan_duty_read_offers_none() {
        let vents = Vents {
            fan_duty: None,
            ..Vents::default()
        };
        let thermal = Thermal::new(Arc::new(vents), &no_store()).unwrap();
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![
                ThermalFeature::Thresholds,
                ThermalFeature::Throttle,
                ThermalFeature::FanControl
            ])
        );
        assert!(ready(thermal.fan_duties()).is_err());
    }

    #[test]
    fn each_throttle_names_who_asks_for_it() {
        let vents = Vents {
            throttle: Some((0b0000_0001, 0b0001_0010)),
            ..Vents::default()
        };
        let thermal = Thermal::new(Arc::new(vents), &no_store()).unwrap();
        assert_eq!(
            ready(thermal.throttle()),
            Ok(Throttle {
                requested: vec![ThrottleSource::Temperature],
                forced: vec![
                    ThrottleSource::BatteryDischargeCurrent,
                    ThrottleSource::PowerLimitUpdate
                ],
            })
        );
    }

    #[test]
    fn firmware_without_the_throttle_read_offers_none() {
        let vents = Vents {
            throttle: None,
            ..Vents::default()
        };
        let thermal = Thermal::new(Arc::new(vents), &no_store()).unwrap();
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![
                ThermalFeature::Thresholds,
                ThermalFeature::FanDuty,
                ThermalFeature::FanControl
            ])
        );
        assert!(ready(thermal.throttle()).is_err());
    }

    #[test]
    fn a_read_refused_at_detection_is_answered_once_the_ec_does() {
        let vents = Vents {
            failing_first: Mutex::new(3),
            ..Vents::default()
        };
        let thermal = Thermal::new(Arc::new(vents), &no_store()).unwrap();
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![ThermalFeature::FanControl])
        );
        assert_eq!(ready(thermal.thresholds()).unwrap()[0].high, Some(361));
        assert_eq!(ready(thermal.fan_duties()).unwrap()[0].percent, 45);
        assert_eq!(ready(thermal.throttle()), Ok(Throttle::default()));
    }

    #[test]
    fn a_memmap_that_does_not_answer_is_no_device() {
        let vents = Vents {
            refusing: AtomicBool::new(true),
            ..Vents::default()
        };
        assert!(Thermal::new(Arc::new(vents), &no_store()).is_none());
    }

    #[test]
    fn a_memmap_reporting_nothing_present_is_no_device() {
        let vents = Vents {
            sensors: Mutex::new(vec![0xff; 16]),
            fans: fans(&[]),
            ..Vents::default()
        };
        assert!(Thermal::new(Arc::new(vents), &no_store()).is_none());
    }

    #[test]
    fn firmware_without_the_fan_commands_offers_no_fan_control() {
        let (thermal, _) = over(Vents {
            fan_control: false,
            ..Vents::default()
        });
        assert!(
            !ready(thermal.features())
                .unwrap()
                .contains(&ThermalFeature::FanControl)
        );
    }

    #[test]
    fn a_machine_with_no_fan_offers_no_fan_control() {
        let (thermal, _) = over(Vents {
            fans: fans(&[]),
            ..Vents::default()
        });
        assert!(
            !ready(thermal.features())
                .unwrap()
                .contains(&ThermalFeature::FanControl)
        );
    }

    #[test]
    fn the_ecs_own_curve_is_what_a_fresh_device_reports() {
        let (thermal, _) = over(Vents::default());
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
    }

    #[test]
    fn a_fixed_duty_is_written_to_every_fan_and_reported() {
        let (thermal, vents) = over(two_fans());
        ready(thermal.set_fan_control(FanControl::Fixed(60))).unwrap();
        assert_eq!(
            vents.fan_writes(),
            [FanWrite::Duty(0, 60), FanWrite::Duty(1, 60)]
        );
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Fixed(60)));
    }

    #[test]
    fn a_fixed_duty_already_in_place_is_not_written_again() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(FanControl::Fixed(60))).unwrap();
        vents.fan_writes();
        ready(thermal.set_fan_control(FanControl::Fixed(60))).unwrap();
        assert_eq!(vents.fan_writes(), []);
    }

    #[test]
    fn auto_is_written_to_every_fan_even_with_nothing_recorded() {
        let (thermal, vents) = over(two_fans());
        ready(thermal.set_fan_control(FanControl::Auto)).unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0), FanWrite::Auto(1)]);
        ready(thermal.set_fan_control(FanControl::Fixed(60))).unwrap();
        ready(thermal.set_fan_control(FanControl::Auto)).unwrap();
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
    }

    #[test]
    fn a_fixed_duty_from_before_a_sleep_or_a_reboot_reads_as_auto() {
        let store = Arc::new(Memory::default());
        store.set(KEY_FAN_DUTY, Some("60".into()));
        store.set(
            &crate::mirror::evidence_key(KEY_FAN_DUTY),
            Some(format!("{HOST_EARLIER}:0")),
        );
        let thermal = Thermal::new(Arc::new(Vents::default()), &holding(&store)).unwrap();
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
    }

    #[test]
    fn a_bad_argument_is_refused_before_anything_is_written() {
        let (thermal, vents) = over(Vents::default());
        assert!(matches!(
            ready(thermal.set_fan_control(FanControl::Fixed(101))),
            Err(DeviceError::InvalidArgs(_))
        ));
        assert!(matches!(
            ready(thermal.set_fan_control(curve(&[(60, 0), (40, 100)]))),
            Err(DeviceError::InvalidArgs(_))
        ));
        assert_eq!(vents.fan_writes(), []);
    }

    #[test]
    fn a_refused_write_leaves_what_drove_the_fans_in_place() {
        let (thermal, _) = over(Vents {
            refusing_fan_writes: true,
            ..Vents::default()
        });
        assert!(ready(thermal.set_fan_control(FanControl::Fixed(60))).is_err());
        assert!(ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).is_err());
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
        assert!(!thermal.fans().curve_active());
    }

    #[test]
    fn a_curve_that_cannot_be_read_for_leaves_the_fixed_duty_in_force() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(FanControl::Fixed(30))).unwrap();
        vents.fan_writes();
        vents.refusing.store(true, Ordering::Relaxed);
        assert!(ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).is_err());
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 30)]);
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Fixed(30)));
        assert!(!thermal.fans().curve_active());
    }

    #[test]
    fn a_duty_one_fan_refuses_leaves_no_fan_at_it() {
        let (thermal, vents) = over(two_fans());
        *vents.refuses.lock().unwrap() = |write| *write == FanWrite::Duty(1, 20);
        assert!(ready(thermal.set_fan_control(FanControl::Fixed(20))).is_err());
        assert_eq!(
            vents.fan_writes(),
            [FanWrite::Duty(0, 20), FanWrite::Auto(0), FanWrite::Auto(1)]
        );
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
    }

    #[test]
    fn auto_one_fan_refuses_puts_every_fan_back_to_the_duty_recorded() {
        let (thermal, vents) = over(two_fans());
        ready(thermal.set_fan_control(FanControl::Fixed(60))).unwrap();
        vents.fan_writes();
        *vents.refuses.lock().unwrap() = |write| *write == FanWrite::Auto(1);
        assert!(ready(thermal.set_fan_control(FanControl::Auto)).is_err());
        assert_eq!(
            vents.fan_writes(),
            [
                FanWrite::Auto(0),
                FanWrite::Duty(0, 60),
                FanWrite::Duty(1, 60)
            ]
        );
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Fixed(60)));
    }

    #[test]
    fn a_refused_change_from_a_curve_lets_it_take_its_duty_at_once_after() {
        let (thermal, vents) = over(two_fans());
        let control = curve(&[(40, 0), (80, 100)]);
        ready(thermal.set_fan_control(control.clone())).unwrap();
        vents.sensors.lock().unwrap()[0] = 120;
        *vents.refuses.lock().unwrap() = |write| *write == FanWrite::Duty(1, 20);
        assert!(ready(thermal.set_fan_control(FanControl::Fixed(20))).is_err());
        assert_eq!(ready(thermal.fan_control()), Ok(control));
        vents.fan_writes();
        thermal.fans().tick().unwrap();
        assert_eq!(
            vents.fan_writes(),
            [FanWrite::Duty(0, 18), FanWrite::Duty(1, 18)]
        );
    }

    #[test]
    fn a_refused_duty_hands_a_curves_fans_back_until_it_is_taken() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.fan_writes();
        *vents.refuses.lock().unwrap() = |write| matches!(write, FanWrite::Duty(..));
        assert!(thermal.fans().tick().is_err());
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0)]);
        assert!(thermal.fans().curve_active());
        *vents.refuses.lock().unwrap() = |_| false;
        thermal.fans().tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
    }

    #[test]
    fn a_curve_is_followed_at_once_by_the_sensors_the_ec_listens_to() {
        let (thermal, vents) = over(two_fans());
        let control = curve(&[(40, 0), (80, 100)]);
        ready(thermal.set_fan_control(control.clone())).unwrap();
        assert_eq!(
            vents.fan_writes(),
            [FanWrite::Duty(0, 68), FanWrite::Duty(1, 68)]
        );
        assert_eq!(ready(thermal.fan_control()), Ok(control));
        assert!(thermal.fans().curve_active());
    }

    #[test]
    fn every_tick_writes_the_duty_again_and_steps_toward_a_new_one() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.fan_writes();
        thermal.fans().tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
        vents.sensors.lock().unwrap()[0] = 150;
        thermal.fans().tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 78)]);
    }

    #[test]
    fn with_no_reading_to_steer_by_the_fans_go_back_to_the_ec() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.fan_writes();
        vents.sensors.lock().unwrap()[0] = 0xfe;
        thermal.fans().tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0)]);
        assert!(thermal.fans().curve_active());
    }

    #[test]
    fn a_duty_or_auto_stops_the_curve() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        ready(thermal.set_fan_control(FanControl::Fixed(30))).unwrap();
        assert!(!thermal.fans().curve_active());
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Fixed(30)));
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        assert_eq!(
            ready(thermal.fan_control()),
            Ok(curve(&[(40, 0), (80, 100)]))
        );
        ready(thermal.set_fan_control(FanControl::Auto)).unwrap();
        vents.fan_writes();
        thermal.fans().tick().unwrap();
        assert_eq!(vents.fan_writes(), []);
    }

    #[test]
    fn a_release_hands_a_curves_fans_back_and_refuses_every_setter_after() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.fan_writes();
        thermal.fans().release().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0)]);
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
        assert!(ready(thermal.set_fan_control(FanControl::Fixed(30))).is_err());
        assert!(ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).is_err());
        assert_eq!(vents.fan_writes(), []);
    }

    #[test]
    fn a_release_leaves_a_fixed_duty_alone() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(FanControl::Fixed(30))).unwrap();
        vents.fan_writes();
        thermal.fans().release().unwrap();
        assert_eq!(vents.fan_writes(), []);
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Fixed(30)));
    }

    #[test]
    fn a_memmap_gone_silent_hands_a_curves_fans_back() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.fan_writes();
        vents.refusing.store(true, Ordering::Relaxed);
        assert!(thermal.fans().tick().is_err());
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0)]);
        vents.refusing.store(false, Ordering::Relaxed);
        thermal.fans().tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
    }

    #[test]
    fn a_hand_back_keeps_the_curve_and_takes_its_duty_at_once_after() {
        let (thermal, vents) = over(Vents::default());
        let control = curve(&[(40, 0), (80, 100)]);
        ready(thermal.set_fan_control(control.clone())).unwrap();
        vents.fan_writes();
        thermal.fans().hand_back().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0)]);
        assert_eq!(ready(thermal.fan_control()), Ok(control));
        thermal.fans().tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
    }

    #[test]
    fn a_hand_back_leaves_a_fixed_duty_alone() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(FanControl::Fixed(30))).unwrap();
        vents.fan_writes();
        thermal.fans().hand_back().unwrap();
        assert_eq!(vents.fan_writes(), []);
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Fixed(30)));
    }

    #[test]
    fn a_machine_with_fans_and_no_sensor_offers_no_fan_control() {
        let (thermal, _) = over(Vents {
            sensors: Mutex::new(vec![0xff; 4]),
            ..Vents::default()
        });
        assert!(
            !ready(thermal.features())
                .unwrap()
                .contains(&ThermalFeature::FanControl)
        );
    }

    #[test]
    fn a_curve_resumed_after_a_sleep_takes_its_duty_at_once() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.sensors.lock().unwrap()[0] = 120;
        thermal.fans().tick().unwrap();
        thermal.fans().suspend().unwrap();
        vents.fan_writes();
        thermal.fans().resume().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 18)]);
    }

    #[test]
    fn what_was_asked_is_written_back_on_a_restore() {
        let store = Arc::new(Memory::default());
        let mirrors = holding(&store);
        mirrors.restore().set_enabled(true);
        let control = curve(&[(40, 0), (80, 100)]);
        ready(
            Thermal::new(Arc::new(Vents::default()), &mirrors)
                .unwrap()
                .set_fan_control(control.clone()),
        )
        .unwrap();
        let vents = Arc::new(Vents::default());
        let restarted = Thermal::new(vents.clone(), &holding(&store)).unwrap();
        assert_eq!(ready(restarted.fan_control()), Ok(FanControl::Auto));
        ready(restarted.restore()).unwrap();
        assert_eq!(ready(restarted.fan_control()), Ok(control));
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
    }

    #[test]
    fn auto_is_never_written_back() {
        let store = Arc::new(Memory::default());
        let mirrors = holding(&store);
        mirrors.restore().set_enabled(true);
        let (thermal, vents) = (
            Thermal::new(Arc::new(Vents::default()), &mirrors).unwrap(),
            Arc::new(Vents::default()),
        );
        ready(thermal.set_fan_control(FanControl::Fixed(30))).unwrap();
        ready(thermal.set_fan_control(FanControl::Auto)).unwrap();
        assert_eq!(store.get(&format!("wanted_{KEY_FAN_CONTROL}")), None);
        let restarted = Thermal::new(vents.clone(), &holding(&store)).unwrap();
        ready(restarted.restore()).unwrap();
        assert_eq!(vents.fan_writes(), []);
    }

    #[test]
    fn what_is_in_force_is_remembered_when_the_switch_goes_on() {
        let store = Arc::new(Memory::default());
        let mirrors = holding(&store);
        let thermal = Thermal::new(Arc::new(Vents::default()), &mirrors).unwrap();
        ready(thermal.set_fan_control(FanControl::Fixed(30))).unwrap();
        mirrors.restore().set_enabled(true);
        ready(thermal.remember()).unwrap();
        assert_eq!(
            mirrors.wanted::<FanControl>(KEY_FAN_CONTROL).current(),
            Some(FanControl::Fixed(30))
        );
    }

    #[test]
    fn a_fan_control_is_stored_and_read_back_and_a_bad_one_is_not() {
        for control in [
            FanControl::Auto,
            FanControl::Fixed(45),
            curve(&[(40, 0), (60, 40), (85, 100)]),
        ] {
            assert_eq!(FanControl::from_stored(&control.stored()), Some(control));
        }
        assert_eq!(FanControl::from_stored("fixed:101"), None);
        assert_eq!(FanControl::from_stored("curve:60/0,40/100"), None);
        assert_eq!(FanControl::from_stored("curve:40/0"), None);
        assert_eq!(FanControl::from_stored("loud"), None);
    }

    #[test]
    fn a_fixed_duty_is_handed_back_for_a_sleep_and_its_record_ends() {
        let (thermal, vents) = over(two_fans());
        ready(thermal.set_fan_control(FanControl::Fixed(60))).unwrap();
        vents.fan_writes();
        thermal.fans().suspend().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0), FanWrite::Auto(1)]);
        assert_eq!(ready(thermal.fan_control()), Ok(FanControl::Auto));
    }

    #[test]
    fn a_fan_refusing_the_hand_back_keeps_no_other_from_it() {
        let (thermal, vents) = over(two_fans());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.fan_writes();
        *vents.refuses.lock().unwrap() = |write| *write == FanWrite::Auto(0);
        assert!(thermal.fans().suspend().is_err());
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(1)]);
        assert!(thermal.fans().release().is_err());
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(1)]);
    }

    #[test]
    fn auto_is_written_for_a_sleep_even_with_nothing_held() {
        let (thermal, vents) = over(two_fans());
        thermal.fans().suspend().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0), FanWrite::Auto(1)]);
    }

    #[test]
    fn a_sleep_the_ec_refuses_still_pauses_the_curve_and_ends_the_record() {
        let store = Arc::new(Memory::default());
        store.set(KEY_FAN_DUTY, Some("60".into()));
        let vents = Arc::new(Vents {
            refusing_fan_writes: true,
            ..Vents::default()
        });
        let thermal = Thermal::new(vents.clone(), &holding(&store)).unwrap();
        thermal
            .fans()
            .0
            .curve
            .lock()
            .unwrap()
            .replace(super::Following {
                curve: FanCurve {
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
                },
                stepper: crate::fan_curve::CurveStepper::default(),
                paused_until: None,
            });
        let now = Instant::now();
        assert!(thermal.fans().suspend_at(now).is_err());
        assert_eq!(store.get(KEY_FAN_DUTY), None);
        assert!(thermal.fans().tick_at(now).is_ok());
    }

    #[test]
    fn a_curve_is_kept_through_a_sleep_and_its_ticks_paused() {
        let (thermal, vents) = over(Vents::default());
        let control = curve(&[(40, 0), (80, 100)]);
        ready(thermal.set_fan_control(control.clone())).unwrap();
        vents.fan_writes();
        let fans = thermal.fans();
        let now = Instant::now();
        fans.suspend_at(now).unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Auto(0)]);
        fans.tick_at(now + Duration::from_secs(59)).unwrap();
        assert_eq!(vents.fan_writes(), []);
        assert_eq!(ready(thermal.fan_control()), Ok(control));
        assert!(fans.curve_active());
    }

    #[test]
    fn a_resume_takes_a_paused_curves_fans_back_at_once() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        let fans = thermal.fans();
        fans.suspend().unwrap();
        vents.fan_writes();
        fans.resume().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
        fans.tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
    }

    #[test]
    fn a_resume_writes_nothing_for_a_curve_not_paused() {
        let (thermal, vents) = over(Vents::default());
        thermal.fans().resume().unwrap();
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        vents.fan_writes();
        thermal.fans().resume().unwrap();
        assert_eq!(vents.fan_writes(), []);
    }

    #[test]
    fn a_sleep_called_off_lets_the_curve_go_on_once_the_pause_runs_out() {
        let (thermal, vents) = over(Vents::default());
        ready(thermal.set_fan_control(curve(&[(40, 0), (80, 100)]))).unwrap();
        let fans = thermal.fans();
        let now = Instant::now();
        fans.suspend_at(now).unwrap();
        vents.fan_writes();
        fans.tick_at(now + Duration::from_secs(60)).unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
        fans.tick_at(now + Duration::from_secs(61)).unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
    }

    #[test]
    fn the_same_curve_asked_for_again_ends_the_pause() {
        let (thermal, vents) = over(Vents::default());
        let control = curve(&[(40, 0), (80, 100)]);
        ready(thermal.set_fan_control(control.clone())).unwrap();
        let fans = thermal.fans();
        fans.suspend().unwrap();
        ready(thermal.set_fan_control(control)).unwrap();
        vents.fan_writes();
        fans.tick().unwrap();
        assert_eq!(vents.fan_writes(), [FanWrite::Duty(0, 68)]);
    }
}
