//! The EC's temperature sensors and fans, where the fan starts, and the fan
//! curve the daemon runs the fan along in place of the EC.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use frameguin_contract::{
    Board, CurvePoint, CurveSetting, DeviceError, DeviceResult, Fan, FanCurve, FanDuty,
    MAX_FAN_SHIFT, MIN_FAN_SHIFT, Platform, Sensor, SensorReading, ThermalControl, ThermalFeature,
    ThermalLayout, ThermalState, Thresholds, Throttle, curve_input, kelvin_to_celsius,
};

use crate::ec::{Ec, ThermalEc};
use crate::fan_curve::{self, CurveStepper, Speeds};
use crate::fan_start::{self, Factory, Ramp};
use crate::mirror::Mirrors;
use crate::restore::{Restorable, Wanted};
use crate::state::{Setting, Store, Stored};
use crate::thermal;

const KEY_FACTORY: &str = "fan_factory";
const KEY_SHIFT: &str = "fan_shift";
const KEY_CURVE: &str = "fan_curve";
const KEY_FOLLOWED: &str = "fan_curve_followed";

/// How long a curve stays paused for a sleep that has not been followed by
/// a restore: long enough to cover the way down, short enough that a sleep
/// called off does not leave the curve stopped. Counted on the monotonic
/// clock, so time asleep does not run it down.
const SLEEP_PAUSE: Duration = Duration::from_mins(1);

/// `40/0,60/40`; a curve that fails its check is not one the store names.
impl Stored for FanCurve {
    fn from_stored(value: &str) -> Option<Self> {
        let curve = Self {
            points: value
                .split(',')
                .map(|point| {
                    let (celsius, percent) = point.split_once('/')?;
                    Some(CurvePoint {
                        celsius: celsius.parse().ok()?,
                        percent: percent.parse().ok()?,
                    })
                })
                .collect::<Option<_>>()?,
        };
        curve.check().ok().map(|()| curve)
    }

    fn stored(&self) -> String {
        let points: Vec<String> = self
            .points
            .iter()
            .map(|point| format!("{}/{}", point.celsius, point.percent))
            .collect();
        points.join(",")
    }
}

pub struct Thermal {
    ec: Arc<dyn ThermalEc>,
    layout: ThermalLayout,
    features: Vec<ThermalFeature>,
    store: Arc<dyn Store>,
    wanted_shift: Wanted<i16>,
    /// None on a board whose fan speeds are not known, or with no fan or no
    /// sensor to steer one by.
    fans: Option<Fans>,
}

impl Thermal {
    pub(crate) fn detect(ec: &Arc<Ec>, mirrors: &Mirrors, board: &Board) -> Option<Self> {
        Self::new(ec.clone(), mirrors, board.platform())
    }

    /// None where the memmap does not answer or reports no sensor and no
    /// fan. The thresholds, the fan duty and the throttle are each probed by
    /// their getter's own read; the curve, whose writes have no readback, by
    /// asking the firmware for both commands, and only where the fan start
    /// is offered, the boards with fan logic of their own being untried. A
    /// curve whose switch is on is taken up again, and handed back where it
    /// is not offered this run.
    pub fn new(ec: Arc<dyn ThermalEc>, mirrors: &Mirrors, platform: Platform) -> Option<Self> {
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
        let mut features = Vec::new();
        if !sensors.is_empty()
            && sensors
                .iter()
                .all(|sensor| ec.thresholds(sensor.index).is_ok())
        {
            features.push(ThermalFeature::Thresholds);
        }
        if !fans.is_empty() && fans.iter().all(|index| ec.fan_duty(*index).is_ok()) {
            features.push(ThermalFeature::FanDuty);
        }
        if ec.throttle().is_ok() {
            features.push(ThermalFeature::Throttle);
        }
        let layout = ThermalLayout { sensors, fans };
        let fans = fan_curve::speeds(platform)
            .filter(|_| !layout.fans.is_empty() && !layout.sensors.is_empty())
            .map(|speeds| Fans::new(ec.clone(), &layout, speeds, mirrors));
        let mut thermal = Self {
            ec,
            layout,
            features,
            store: mirrors.store(),
            wanted_shift: mirrors.wanted(KEY_SHIFT),
            fans,
        };
        if fan_start::stock_fan_logic(platform) && thermal.fan_start_moves() {
            thermal.features.push(ThermalFeature::FanStart);
            if thermal.fans.is_some() && thermal.ec.drives_fans() {
                thermal.features.push(ThermalFeature::FanCurve);
            }
        }
        if let Some(fans) = &thermal.fans {
            fans.take_up(thermal.features.contains(&ThermalFeature::FanCurve));
        }
        Some(thermal)
    }

    /// The handle a curve is followed through, for whoever ticks it.
    pub fn fans(&self) -> Option<Fans> {
        self.fans.clone()
    }

    fn driver(&self) -> DeviceResult<&Fans> {
        self.fans.as_ref().ok_or_else(|| {
            DeviceError::NotSupported("no fan curve is known for this board's fan".into())
        })
    }

    fn fan_start_moves(&self) -> bool {
        !self.layout.fans.is_empty()
            // A sensor with no name could be the battery's.
            && self
                .layout
                .sensors
                .iter()
                .all(|sensor| sensor.name.is_some())
            && self.ec.sets_thresholds()
            && self.fan_start().is_ok()
    }

    fn held(&self) -> DeviceResult<Vec<Ramp>> {
        self.layout
            .sensors
            .iter()
            .filter(|sensor| sensor.name.as_deref().is_some_and(fan_start::may_move))
            .filter_map(|sensor| {
                self.ec
                    .thresholds(sensor.index)
                    .map(|raw| Ramp::of(&thermal::thresholds(sensor.index, raw)))
                    .transpose()
            })
            .collect()
    }

    /// The factory ranges are compiled into the firmware: a record of them
    /// holds across restarts, for the build it was made on alone.
    fn fan_start(&self) -> DeviceResult<FanStart> {
        let build = self.ec.build()?;
        let build = build.trim();
        let held = self.held()?;
        let saved = self
            .store
            .get(KEY_FACTORY)
            .and_then(|record| Factory::recorded(&record, build));
        let is_saved = saved.is_some();
        let factory = saved
            .or_else(|| Factory::of(build, &held))
            .ok_or_else(|| DeviceError::Failed("no sensor's fan start can be moved".into()))?;
        Ok(FanStart {
            shift: fan_start::shift(&factory, &held),
            factory,
            is_saved,
        })
    }
}

struct FanStart {
    factory: Factory,
    is_saved: bool,
    shift: Option<i16>,
}

/// Who runs the fans, shared by the device's setter and whoever ticks a
/// curve, under one lock so a tick cannot land after a setter handed the
/// fans back.
#[derive(Clone)]
pub struct Fans(Arc<Driver>);

struct Driver {
    ec: Arc<dyn ThermalEc>,
    layout: ThermalLayout,
    /// Read once: which sensors the EC's own logic weighs is fixed for its
    /// run, and a moved fan start keeps both ends of a sensor's range.
    thresholds: Vec<Thresholds>,
    speeds: Speeds,
    /// The curve last set, kept while the EC runs the fans.
    curve: Setting<FanCurve>,
    /// The switch: whether the daemon runs the fans, a policy it carries out
    /// whenever it runs rather than a value the hardware holds.
    followed: Setting<bool>,
    held: Mutex<Driving>,
}

#[derive(Default)]
struct Driving {
    following: Option<Following>,
    /// Set for the daemon's exit, after which no curve is taken: one landing
    /// before the exit would be left with nobody to follow or hand it back.
    released: bool,
}

struct Following {
    curve: FanCurve,
    stepper: CurveStepper,
    /// Until when a tick leaves the fans to the EC, set for a sleep.
    paused_until: Option<Instant>,
    /// Handed back for a tick that panicked: a panic that comes back every
    /// pass would otherwise hand the fans over and back every tick.
    stalled: bool,
}

impl Following {
    fn new(curve: FanCurve) -> Self {
        Self {
            curve,
            stepper: CurveStepper::default(),
            paused_until: None,
            stalled: false,
        }
    }
}

impl Fans {
    fn new(
        ec: Arc<dyn ThermalEc>,
        layout: &ThermalLayout,
        speeds: Speeds,
        mirrors: &Mirrors,
    ) -> Self {
        let thresholds = read_thresholds(ec.as_ref(), layout).unwrap_or_default();
        Self(Arc::new(Driver {
            ec,
            layout: layout.clone(),
            thresholds,
            speeds,
            curve: mirrors.setting(KEY_CURVE),
            followed: mirrors.setting(KEY_FOLLOWED),
            held: Mutex::default(),
        }))
    }

    /// For a daemon's start: a curve whose switch is on is followed again
    /// from the next tick where `offered`, and its fans are handed back
    /// otherwise, which a daemon that died holding them would have left.
    fn take_up(&self, offered: bool) {
        let driver = &self.0;
        if !driver.followed.current().unwrap_or(false) {
            return;
        }
        match driver.curve.current().filter(|_| offered) {
            Some(curve) => self.held().following = Some(Following::new(curve)),
            None => {
                let _ = driver.each_fan(|fan| driver.ec.set_fan_auto(fan));
            }
        }
    }

    pub fn curve_active(&self) -> bool {
        self.held()
            .following
            .as_ref()
            .is_some_and(|following| !following.stalled)
    }

    /// One step along the curve, where one is followed. Every fan is written
    /// every tick, the write being a state assertion: it is what takes the
    /// fans back after the EC handed them to its own logic on a resume.
    pub fn tick(&self) -> DeviceResult<()> {
        self.tick_at(Instant::now())
    }

    fn tick_at(&self, now: Instant) -> DeviceResult<()> {
        let mut held = self.held();
        match held.following.as_mut() {
            Some(following)
                if following.stalled || following.paused_until.is_some_and(|until| now < until) =>
            {
                Ok(())
            }
            Some(following) => {
                following.paused_until = None;
                self.0.follow_or_hand_back(following)
            }
            None => Ok(()),
        }
    }

    /// Hands every fan back to the EC for a sleep: the EC keeps a set speed
    /// through modern standby, so the fans would run on in a bag. A curve is
    /// kept and its ticks paused until [`Fans::resume`], or for
    /// [`SLEEP_PAUSE`] where no resume comes, whether or not the EC takes
    /// the write.
    pub fn suspend(&self) -> DeviceResult<()> {
        self.suspend_at(Instant::now())
    }

    fn suspend_at(&self, now: Instant) -> DeviceResult<()> {
        let driver = &self.0;
        let mut held = self.held();
        let Some(following) = held.following.as_mut() else {
            return Ok(());
        };
        following.paused_until = Some(now + SLEEP_PAUSE);
        following.stepper.reset();
        driver.each_fan(|fan| driver.ec.set_fan_auto(fan))
    }

    /// Takes a paused curve's fans back at once, for the way up from a
    /// sleep, and a stalled one from the next tick, which catches a panic
    /// that comes back.
    pub fn resume(&self) -> DeviceResult<()> {
        let mut held = self.held();
        match held.following.as_mut() {
            Some(following) if following.stalled => {
                following.stalled = false;
                following.paused_until = None;
                Ok(())
            }
            Some(following) if following.paused_until.is_some() => {
                following.paused_until = None;
                self.0.follow_or_hand_back(following)
            }
            _ => Ok(()),
        }
    }

    /// Hands a followed curve's fans back to the EC for the daemon's exit,
    /// keeping the switch on for the next daemon to take the curve up; no
    /// curve is taken from here on.
    pub fn release(&self) -> DeviceResult<()> {
        let mut held = self.held();
        held.released = true;
        if held.following.take().is_some() {
            self.0.each_fan(|fan| self.0.ec.set_fan_auto(fan))?;
        }
        Ok(())
    }

    /// Hands a followed curve's fans back to the EC, keeping the curve but
    /// ticking it no more until it is set again or [`Fans::resume`]: for a
    /// tick that failed in a way nothing here could report. A hand-back the
    /// EC refuses leaves the curve ticking, its last speed being held
    /// otherwise.
    pub fn hand_back(&self) -> DeviceResult<()> {
        let mut held = self.held();
        let Some(following) = held.following.as_mut() else {
            return Ok(());
        };
        following.stepper.reset();
        self.0.each_fan(|fan| self.0.ec.set_fan_auto(fan))?;
        following.stalled = true;
        Ok(())
    }

    fn held(&self) -> MutexGuard<'_, Driving> {
        self.0.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn setting(&self) -> CurveSetting {
        CurveSetting {
            following: self.curve_active(),
            curve: self.0.curve.current(),
        }
    }

    /// The switch and the curve are recorded before the first write, so a
    /// daemon dying after it leaves a record for its stop to hand the fans
    /// back by, the switch refusing the curve where it cannot reach the
    /// disk; a write the EC refuses puts both back.
    fn follow_curve(&self, curve: FanCurve) -> DeviceResult<()> {
        let driver = &self.0;
        let mut held = self.held();
        if held.released {
            return Err(DeviceError::Failed(
                "the fans have been handed back for the daemon's exit".into(),
            ));
        }
        if let Some(following) = held.following.as_mut().filter(|f| f.curve == curve) {
            following.paused_until = None;
            following.stalled = false;
            return Ok(());
        }
        let before = (driver.followed.current(), driver.curve.current());
        driver.followed.save(&true)?;
        driver.curve.set(Some(&curve));
        let mut following = Following::new(curve);
        match driver.follow(&mut following) {
            Ok(()) => {
                held.following = Some(following);
                Ok(())
            }
            Err(e) => {
                driver.followed.set(before.0.as_ref());
                driver.curve.set(before.1.as_ref());
                // A curve still held takes the fans back on its next tick.
                if held.following.is_none() {
                    let _ = driver.each_fan(|fan| driver.ec.set_fan_auto(fan));
                }
                Err(e)
            }
        }
    }

    /// Always written, the fans having perhaps been taken by something other
    /// than this daemon; a refusal leaves the curve running them.
    fn hand_over(&self) -> DeviceResult<()> {
        let driver = &self.0;
        let mut held = self.held();
        driver.each_fan(|fan| driver.ec.set_fan_auto(fan))?;
        held.following = None;
        driver.followed.set(None);
        Ok(())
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

    /// A step along a curve already followed, which gives the fans to the
    /// EC where it cannot be made: the speed last written would otherwise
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
            // With nothing to steer by, the EC's own logic is safer than a
            // speed held blind.
            following.stepper.reset();
            return self.each_fan(|fan| self.ec.set_fan_auto(fan));
        };
        let percent = following
            .stepper
            .next(kelvin_to_celsius(kelvin), &following.curve);
        let rpm = self.speeds.rpm(percent);
        self.each_fan(|fan| self.ec.set_fan_rpm(fan, rpm))?;
        following.stepper.note_applied(percent);
        Ok(())
    }
}

/// Whether the switch says the daemon runs the fans, for a stop that cannot
/// ask the daemon, which may have died holding them.
pub(crate) fn followed(store: Arc<dyn Store>) -> bool {
    Setting::<bool>::new(store, KEY_FOLLOWED)
        .current()
        .unwrap_or(false)
}

/// Every fan the memmap reports, handed back to the EC whatever another
/// refused.
pub(crate) fn hand_back_every_fan(ec: &dyn ThermalEc) -> DeviceResult<()> {
    let (_, words) = ec.thermal_memmap()?;
    (0u8..)
        .zip(&words)
        .filter(|(_, word)| thermal::fan_rpm(**word).is_some())
        .map(|(index, _)| ec.set_fan_auto(index))
        .fold(Ok(()), Result::and)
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

    async fn fan_shift(&self) -> DeviceResult<Option<i16>> {
        Ok(self.fan_start()?.shift)
    }

    async fn set_fan_shift(&self, degrees: i16) -> DeviceResult<()> {
        if !(MIN_FAN_SHIFT..=MAX_FAN_SHIFT).contains(&degrees) {
            return Err(DeviceError::InvalidArgs(format!(
                "the fan's start moves by {MIN_FAN_SHIFT} to {MAX_FAN_SHIFT} degrees"
            )));
        }
        let held = self.fan_start()?;
        if held.shift != Some(degrees) {
            if !held.is_saved {
                self.store.save(KEY_FACTORY, held.factory.record())?;
            }
            for ramp in held.factory.ramps() {
                let start = fan_start::moved(ramp, degrees);
                self.ec
                    .set_fan_ramp(ramp.index, start.into(), ramp.full.into())?;
            }
        }
        self.wanted_shift.set(Some(&degrees));
        Ok(())
    }

    async fn fan_curve(&self) -> DeviceResult<CurveSetting> {
        Ok(self.driver()?.setting())
    }

    async fn set_fan_curve(&self, curve: Option<FanCurve>) -> DeviceResult<()> {
        match curve {
            Some(curve) => {
                curve.check()?;
                self.driver()?.follow_curve(curve)
            }
            None => self.driver()?.hand_over(),
        }
    }
}

impl Restorable for Thermal {
    /// A board not offered the control may not answer the read, and a restore
    /// must not write its thresholds.
    async fn remember(&self) -> DeviceResult<()> {
        if self.features.contains(&ThermalFeature::FanStart) {
            self.wanted_shift.set(self.fan_shift().await?.as_ref());
        }
        Ok(())
    }

    async fn restore(&self) -> DeviceResult<()> {
        match self.wanted_shift.current() {
            Some(degrees) => self.set_fan_shift(degrees).await,
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use std::time::{Duration, Instant};

    use frameguin_contract::{
        CurvePoint, CurveSetting, DeviceError, Fan, FanCurve, FanDuty, Platform, Sensor,
        SensorReading, Temperature, ThermalControl, ThermalFeature, ThermalLayout, Throttle,
        ThrottleSource,
    };

    use super::{KEY_FACTORY, Thermal, followed, hand_back_every_fan};
    use crate::ec::ThermalEc;
    use crate::fan_curve::speeds;
    use crate::restore::Restorable;
    use crate::state::{Store, Stored};
    use crate::testing::{FanWrite, Memory, Vents, fans, mirrors, ready};

    fn read_only(vents: Vents) -> Option<Thermal> {
        let mirrors = mirrors(&Arc::new(Memory::default()), None, None);
        Thermal::new(Arc::new(vents), &mirrors, Platform::Unknown)
    }

    const FIRST: u8 = 0;
    const SECOND: u8 = 2;

    struct Bench {
        store: Arc<Memory>,
        ec: Arc<Vents>,
    }

    impl Bench {
        fn new(vents: Vents) -> Self {
            Self {
                store: Arc::default(),
                ec: Arc::new(vents),
            }
        }

        fn daemon(&self) -> Thermal {
            let mirrors = mirrors(&self.store, None, None);
            Thermal::new(self.ec.clone(), &mirrors, Platform::Laptop13ProUltra3).unwrap()
        }

        fn restoring(&self) -> Thermal {
            mirrors(&self.store, None, None).restore().set_enabled(true);
            self.daemon()
        }

        fn holds(&self, start: u32, full: u32) {
            *self.ec.ramps.lock().unwrap() =
                [(FIRST, (start, full)), (SECOND, (start, full))].into();
        }

        fn flash(&self, build: &str, start: u32, full: u32) {
            *self.ec.build.lock().unwrap() = Some(build.to_owned());
            self.holds(start, full);
        }

        fn starts(&self) -> [u32; 2] {
            [FIRST, SECOND].map(|index| self.ec.thresholds(index).unwrap().fan_off)
        }
    }

    #[test]
    fn a_shift_moves_every_sensor_that_drives_the_fan() {
        let bench = Bench::new(Vents::default());
        let thermal = bench.daemon();
        assert!(
            ready(thermal.features())
                .unwrap()
                .contains(&ThermalFeature::FanStart)
        );
        assert_eq!(ready(thermal.fan_shift()), Ok(Some(0)));
        ready(thermal.set_fan_shift(5)).unwrap();
        assert_eq!(bench.starts(), [318, 318]);
        assert_eq!(bench.ec.thresholds(FIRST).unwrap().fan_max, 348);
        assert_eq!(ready(thermal.fan_shift()), Ok(Some(5)));
    }

    #[test]
    fn a_shift_already_in_place_is_not_written_again() {
        let bench = Bench::new(Vents::default());
        let thermal = bench.daemon();
        ready(thermal.set_fan_shift(5)).unwrap();
        *bench.ec.refusing_writes.lock().unwrap() = vec![FIRST, SECOND];
        assert_eq!(ready(thermal.set_fan_shift(5)), Ok(()));
        assert!(ready(thermal.set_fan_shift(0)).is_err());
    }

    #[test]
    fn a_sensor_missing_an_end_of_its_range_is_left_alone() {
        for (start, full) in [(0, 348), (313, 0)] {
            let bench = Bench::new(Vents::default());
            bench.ec.set_fan_ramp(SECOND, start, full).unwrap();
            ready(bench.daemon().set_fan_shift(5)).unwrap();
            assert_eq!(bench.starts(), [318, start]);
        }
    }

    #[test]
    fn the_factory_start_is_saved_once() {
        let bench = Bench::new(Vents::default());
        let thermal = bench.daemon();
        ready(thermal.set_fan_shift(5)).unwrap();
        bench.store.refuse_saves();
        ready(thermal.set_fan_shift(-5)).unwrap();
        assert_eq!(bench.starts(), [308, 308]);
    }

    #[test]
    fn the_uninstaller_looks_for_the_factory_start_under_its_own_key() {
        let uninstaller = include_str!("../../../install.sh");
        assert!(uninstaller.contains(&format!("'^{KEY_FACTORY}='")));
    }

    #[test]
    fn the_battery_keeps_its_factory_start() {
        let bench = Bench::new(Vents {
            names: [(SECOND, "battery_temp@b".to_owned())].into(),
            ..Vents::default()
        });
        ready(bench.daemon().set_fan_shift(5)).unwrap();
        assert_eq!(bench.starts(), [318, 313]);
    }

    #[test]
    fn no_shift_puts_the_factory_start_back_after_a_daemon_restart() {
        let bench = Bench::new(Vents::default());
        ready(bench.daemon().set_fan_shift(5)).unwrap();
        let thermal = bench.daemon();
        assert_eq!(ready(thermal.fan_shift()), Ok(Some(5)));
        ready(thermal.set_fan_shift(0)).unwrap();
        assert_eq!(bench.starts(), [313, 313]);
    }

    #[test]
    fn new_firmware_brings_its_own_factory_start() {
        let bench = Bench::new(Vents::default());
        ready(bench.daemon().set_fan_shift(5)).unwrap();
        bench.flash("sakura-3.0.5-0000000 2026-11-02 10:00:00 a@b", 320, 350);
        let thermal = bench.daemon();
        assert_eq!(ready(thermal.fan_shift()), Ok(Some(0)));
        ready(thermal.set_fan_shift(5)).unwrap();
        assert_eq!(bench.starts(), [325, 325]);
        ready(thermal.set_fan_shift(0)).unwrap();
        assert_eq!(bench.starts(), [320, 320]);
    }

    #[test]
    fn a_full_speed_another_tool_moved_goes_back_with_the_start() {
        for degrees in [0, 5] {
            let bench = Bench::new(Vents::default());
            let thermal = bench.daemon();
            ready(thermal.set_fan_shift(-5)).unwrap();
            bench.holds(310, 318);
            assert_eq!(ready(thermal.fan_shift()), Ok(None));
            ready(thermal.set_fan_shift(degrees)).unwrap();
            assert_eq!(bench.ec.thresholds(FIRST).unwrap().fan_max, 348);
            assert_eq!(ready(thermal.fan_shift()), Ok(Some(degrees)));
        }
    }

    #[test]
    fn firmware_that_does_not_say_which_build_it_is_is_left_alone() {
        let bench = Bench::new(Vents::default());
        *bench.ec.build.lock().unwrap() = None;
        let thermal = bench.daemon();
        assert!(
            !ready(thermal.features())
                .unwrap()
                .contains(&ThermalFeature::FanStart)
        );
        assert!(ready(thermal.set_fan_shift(5)).is_err());
        assert_eq!(bench.starts(), [313, 313]);
    }

    #[test]
    fn a_start_nothing_here_set_is_no_shift() {
        let bench = Bench::new(Vents::default());
        let thermal = bench.daemon();
        ready(thermal.set_fan_shift(5)).unwrap();
        bench.ec.set_fan_ramp(FIRST, 300, 348).unwrap();
        assert_eq!(ready(thermal.fan_shift()), Ok(None));
        ready(thermal.set_fan_shift(0)).unwrap();
        assert_eq!(bench.starts(), [313, 313]);
    }

    #[test]
    fn a_write_that_fails_midway_is_reported_and_repaired() {
        let bench = Bench::new(Vents::default());
        let thermal = bench.daemon();
        bench.ec.refusing_writes.lock().unwrap().push(SECOND);
        assert!(ready(thermal.set_fan_shift(5)).is_err());
        assert_eq!(bench.starts(), [318, 313]);
        assert_eq!(ready(thermal.fan_shift()), Ok(None));
        bench.ec.refusing_writes.lock().unwrap().clear();
        let thermal = bench.daemon();
        assert_eq!(ready(thermal.fan_shift()), Ok(None));
        ready(thermal.set_fan_shift(0)).unwrap();
        assert_eq!(bench.starts(), [313, 313]);
    }

    #[test]
    fn nothing_is_written_where_the_factory_start_cannot_be_saved() {
        let bench = Bench::new(Vents::default());
        let thermal = bench.daemon();
        bench.store.refuse_saves();
        assert!(ready(thermal.set_fan_shift(5)).is_err());
        assert_eq!(bench.starts(), [313, 313]);
    }

    #[test]
    fn a_shift_out_of_range_is_refused() {
        let bench = Bench::new(Vents::default());
        let thermal = bench.daemon();
        for degrees in [-11, 6] {
            assert!(matches!(
                ready(thermal.set_fan_shift(degrees)),
                Err(DeviceError::InvalidArgs(_))
            ));
        }
        assert_eq!(bench.starts(), [313, 313]);
    }

    #[test]
    fn a_fan_start_is_offered_only_where_it_can_be_set() {
        let offered = |vents: Vents, platform| {
            let mirrors = mirrors(&Arc::new(Memory::default()), None, None);
            let thermal = Thermal::new(Arc::new(vents), &mirrors, platform).unwrap();
            ready(thermal.features())
                .unwrap()
                .contains(&ThermalFeature::FanStart)
        };
        let board = Platform::Laptop13ProUltra3;
        assert!(offered(Vents::default(), board));
        assert!(!offered(Vents::default(), Platform::Laptop16AmdAi300));
        let battery = "battery_temp@b";
        for vents in [
            Vents {
                settable: false,
                ..Vents::default()
            },
            Vents {
                thresholds: None,
                ..Vents::default()
            },
            Vents {
                names: [FIRST, SECOND].map(|index| (index, battery.into())).into(),
                ..Vents::default()
            },
            Vents {
                names: [(SECOND, String::new())].into(),
                ..Vents::default()
            },
            Vents {
                fans: fans(&[]),
                ..Vents::default()
            },
        ] {
            assert!(!offered(vents, board));
        }
    }

    #[test]
    fn a_restore_writes_the_shift_back_after_an_ec_restart() {
        let bench = Bench::new(Vents::default());
        ready(bench.restoring().set_fan_shift(-5)).unwrap();
        bench.holds(313, 348);
        ready(bench.daemon().restore()).unwrap();
        assert_eq!(bench.starts(), [308, 308]);
    }

    #[test]
    fn turning_the_switch_on_remembers_the_shift_in_force() {
        let bench = Bench::new(Vents::default());
        ready(bench.daemon().set_fan_shift(5)).unwrap();
        ready(bench.restoring().remember()).unwrap();
        bench.holds(313, 348);
        ready(bench.daemon().restore()).unwrap();
        assert_eq!(bench.starts(), [318, 318]);
    }

    #[test]
    fn detection_keeps_the_present_sensors_and_fans_with_their_names() {
        let thermal = read_only(Vents::default()).expect("the memmap answered");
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
                ThermalFeature::Throttle
            ])
        );
    }

    #[test]
    fn a_reading_carries_each_present_sensor_and_fan() {
        let thermal = read_only(Vents::default()).unwrap();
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
        let thermal = read_only(Vents::default()).unwrap();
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
        let thermal = read_only(vents).unwrap();
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![ThermalFeature::FanDuty, ThermalFeature::Throttle])
        );
        assert!(ready(thermal.thresholds()).is_err());
    }

    #[test]
    fn a_duty_is_read_for_every_fan() {
        let thermal = read_only(Vents::default()).unwrap();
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
        let thermal = read_only(vents).unwrap();
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![ThermalFeature::Thresholds, ThermalFeature::Throttle])
        );
        assert!(ready(thermal.fan_duties()).is_err());
    }

    #[test]
    fn each_throttle_names_who_asks_for_it() {
        let vents = Vents {
            throttle: Some((0b0000_0001, 0b0001_0010)),
            ..Vents::default()
        };
        let thermal = read_only(vents).unwrap();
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
        let thermal = read_only(vents).unwrap();
        assert_eq!(
            ready(thermal.features()),
            Ok(vec![ThermalFeature::Thresholds, ThermalFeature::FanDuty])
        );
        assert!(ready(thermal.throttle()).is_err());
    }

    #[test]
    fn a_read_refused_at_detection_is_answered_once_the_ec_does() {
        let vents = Vents {
            failing_first: Mutex::new(3),
            ..Vents::default()
        };
        let thermal = read_only(vents).unwrap();
        assert_eq!(ready(thermal.features()), Ok(Vec::new()));
        assert_eq!(ready(thermal.thresholds()).unwrap()[0].high, Some(361));
        assert_eq!(ready(thermal.fan_duties()).unwrap()[0].percent, 45);
        assert_eq!(ready(thermal.throttle()), Ok(Throttle::default()));
    }

    #[test]
    fn a_memmap_that_does_not_answer_is_no_device() {
        let vents = Vents {
            refusing: true,
            ..Vents::default()
        };
        assert!(read_only(vents).is_none());
    }

    #[test]
    fn a_memmap_reporting_nothing_present_is_no_device() {
        let vents = Vents {
            sensors: Mutex::new(vec![0xff; 16]),
            fans: fans(&[]),
            ..Vents::default()
        };
        assert!(read_only(vents).is_none());
    }

    const BOARD: Platform = Platform::Laptop13ProUltra3;
    const READ_CELSIUS: i32 = 67;
    const HOTTER_KELVIN: u16 = 358;
    const HOTTER_CELSIUS: i32 = 85;

    fn curve(pairs: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    fn ramp() -> FanCurve {
        curve(&[(40, 0), (80, 100)])
    }

    fn rpm_at(curve: &FanCurve, celsius: i32) -> u32 {
        speeds(BOARD).unwrap().rpm(curve.percent_at(celsius))
    }

    struct Rig {
        store: Arc<Memory>,
        ec: Arc<Vents>,
    }

    impl Rig {
        fn new(vents: Vents) -> Self {
            Self {
                store: Arc::default(),
                ec: Arc::new(vents),
            }
        }

        fn daemon(&self) -> Thermal {
            let mirrors = mirrors(&self.store, None, None);
            Thermal::new(self.ec.clone(), &mirrors, BOARD).unwrap()
        }

        fn two_fans() -> Self {
            Self::new(Vents {
                fans: fans(&[2400, 2600]),
                ..Vents::default()
            })
        }

        fn refuse(&self, refuses: fn(&FanWrite) -> bool) {
            *self.ec.refuses.lock().unwrap() = refuses;
        }
    }

    fn offers_curve(thermal: &Thermal) -> bool {
        ready(thermal.features())
            .unwrap()
            .contains(&ThermalFeature::FanCurve)
    }

    #[test]
    fn a_curve_is_offered_only_where_the_fan_start_is_and_the_firmware_drives_fans() {
        assert!(offers_curve(&Rig::new(Vents::default()).daemon()));
        let undriven = Rig::new(Vents {
            drives: false,
            ..Vents::default()
        });
        assert!(!offers_curve(&undriven.daemon()));
        let unnamed = Rig::new(Vents {
            names: [(SECOND, String::new())].into(),
            ..Vents::default()
        });
        assert!(!offers_curve(&unnamed.daemon()));
        let mirrors = mirrors(&Arc::new(Memory::default()), None, None);
        let own_logic = Thermal::new(
            Arc::new(Vents::default()),
            &mirrors,
            Platform::Laptop16AmdAi300,
        )
        .unwrap();
        assert!(!offers_curve(&own_logic));
        assert!(own_logic.fans().is_none());
    }

    #[test]
    fn a_curve_runs_every_fan_at_the_speed_its_share_maps_to() {
        let rig = Rig::two_fans();
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        let rpm = rpm_at(&ramp(), READ_CELSIUS);
        assert_eq!(
            rig.ec.fan_writes(),
            [FanWrite::Rpm(0, rpm), FanWrite::Rpm(1, rpm)]
        );
        assert_eq!(
            ready(thermal.fan_curve()),
            Ok(CurveSetting {
                following: true,
                curve: Some(ramp())
            })
        );
    }

    #[test]
    fn a_curve_turned_off_hands_every_fan_back_and_is_kept() {
        let rig = Rig::two_fans();
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        rig.ec.fan_writes();
        ready(thermal.set_fan_curve(None)).unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0), FanWrite::Auto(1)]);
        assert_eq!(
            ready(thermal.fan_curve()),
            Ok(CurveSetting {
                following: false,
                curve: Some(ramp())
            })
        );
        ready(thermal.set_fan_curve(None)).unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0), FanWrite::Auto(1)]);
        assert!(!followed(rig.store.clone()));
    }

    #[test]
    fn a_curve_never_set_is_none() {
        let thermal = Rig::new(Vents::default()).daemon();
        assert_eq!(
            ready(thermal.fan_curve()),
            Ok(CurveSetting {
                following: false,
                curve: None
            })
        );
    }

    #[test]
    fn a_curve_short_of_full_speed_at_100_degrees_is_refused_before_anything_is_written() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        for late in [curve(&[(109, 0), (110, 100)]), curve(&[(40, 0), (90, 50)])] {
            assert!(matches!(
                ready(thermal.set_fan_curve(Some(late))),
                Err(DeviceError::InvalidArgs(_))
            ));
        }
        assert_eq!(rig.ec.fan_writes(), []);
        assert!(!followed(rig.store.clone()));
    }

    #[test]
    fn a_first_write_refused_leaves_the_switch_off_and_the_fans_with_the_ec() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        rig.refuse(|write| matches!(write, FanWrite::Rpm(..)));
        assert!(ready(thermal.set_fan_curve(Some(ramp()))).is_err());
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0)]);
        assert_eq!(
            ready(thermal.fan_curve()),
            Ok(CurveSetting {
                following: false,
                curve: None
            })
        );
        assert!(!followed(rig.store.clone()));
    }

    #[test]
    fn a_refused_new_curve_leaves_the_one_running() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        rig.refuse(|write| matches!(write, FanWrite::Rpm(..)));
        assert!(ready(thermal.set_fan_curve(Some(curve(&[(30, 50), (60, 100)])))).is_err());
        assert_eq!(
            ready(thermal.fan_curve()),
            Ok(CurveSetting {
                following: true,
                curve: Some(ramp())
            })
        );
    }

    #[test]
    fn a_hand_back_the_ec_refuses_leaves_the_curve_running() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        rig.refuse(|write| matches!(write, FanWrite::Auto(_)));
        assert!(ready(thermal.set_fan_curve(None)).is_err());
        assert!(ready(thermal.fan_curve()).unwrap().following);
        assert!(followed(rig.store.clone()));
    }

    #[test]
    fn every_tick_writes_again_and_steps_toward_a_new_speed() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        let fans = thermal.fans().unwrap();
        rig.ec.fan_writes();
        fans.tick().unwrap();
        let held = rpm_at(&ramp(), READ_CELSIUS);
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Rpm(0, held)]);
        rig.ec.read_kelvin(HOTTER_KELVIN);
        fans.tick().unwrap();
        let stepped = ramp().percent_at(READ_CELSIUS) + 10;
        assert!(stepped < ramp().percent_at(HOTTER_CELSIUS));
        let rpm = speeds(BOARD).unwrap().rpm(stepped);
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Rpm(0, rpm)]);
    }

    #[test]
    fn with_no_reading_to_steer_by_the_fans_go_back_to_the_ec() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        rig.ec.fan_writes();
        rig.ec.sensors.lock().unwrap()[0] = 0xfe;
        thermal.fans().unwrap().tick().unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0)]);
        assert!(ready(thermal.fan_curve()).unwrap().following);
    }

    #[test]
    fn a_release_hands_the_fans_back_and_keeps_the_switch_for_the_next_daemon() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        rig.ec.fan_writes();
        thermal.fans().unwrap().release().unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0)]);
        assert!(ready(thermal.set_fan_curve(Some(curve(&[(30, 0), (60, 100)])))).is_err());
        assert_eq!(rig.ec.fan_writes(), []);
        assert!(followed(rig.store.clone()));
    }

    #[test]
    fn a_daemon_starting_with_the_switch_on_takes_the_curve_up() {
        let rig = Rig::new(Vents::default());
        ready(rig.daemon().set_fan_curve(Some(ramp()))).unwrap();
        rig.ec.fan_writes();
        let next = rig.daemon();
        assert!(ready(next.fan_curve()).unwrap().following);
        next.fans().unwrap().tick().unwrap();
        let rpm = rpm_at(&ramp(), READ_CELSIUS);
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Rpm(0, rpm)]);
    }

    #[test]
    fn a_daemon_starting_with_the_switch_on_and_no_curve_offered_hands_the_fans_back() {
        let rig = Rig::new(Vents::default());
        ready(rig.daemon().set_fan_curve(Some(ramp()))).unwrap();
        let undriven = Rig {
            store: rig.store.clone(),
            ec: Arc::new(Vents {
                drives: false,
                ..Vents::default()
            }),
        };
        let next = undriven.daemon();
        assert_eq!(undriven.ec.fan_writes(), [FanWrite::Auto(0)]);
        assert!(!next.fans().unwrap().curve_active());
    }

    #[test]
    fn a_daemon_starting_with_the_switch_off_writes_nothing() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        ready(thermal.set_fan_curve(None)).unwrap();
        rig.ec.fan_writes();
        assert!(!rig.daemon().fans().unwrap().curve_active());
        assert_eq!(rig.ec.fan_writes(), []);
    }

    #[test]
    fn a_stop_hands_every_fan_back_only_where_the_switch_is_on() {
        let rig = Rig::two_fans();
        assert!(!followed(rig.store.clone()));
        ready(rig.daemon().set_fan_curve(Some(ramp()))).unwrap();
        assert!(followed(rig.store.clone()));
        rig.ec.fan_writes();
        hand_back_every_fan(rig.ec.as_ref()).unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0), FanWrite::Auto(1)]);
    }

    #[test]
    fn a_fan_refusing_the_stops_hand_back_keeps_no_other_from_it() {
        let rig = Rig::two_fans();
        rig.refuse(|write| *write == FanWrite::Auto(0));
        assert!(hand_back_every_fan(rig.ec.as_ref()).is_err());
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(1)]);
    }

    #[test]
    fn a_curve_is_kept_through_a_sleep_and_its_ticks_paused() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        let fans = thermal.fans().unwrap();
        rig.ec.fan_writes();
        let now = Instant::now();
        fans.suspend_at(now).unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0)]);
        fans.tick_at(now + Duration::from_secs(30)).unwrap();
        assert_eq!(rig.ec.fan_writes(), []);
        assert!(ready(thermal.fan_curve()).unwrap().following);
        fans.tick_at(now + Duration::from_mins(2)).unwrap();
        let rpm = rpm_at(&ramp(), READ_CELSIUS);
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Rpm(0, rpm)]);
    }

    #[test]
    fn a_resume_takes_a_paused_curves_fans_back_at_once() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        let fans = thermal.fans().unwrap();
        fans.suspend().unwrap();
        rig.ec.fan_writes();
        fans.resume().unwrap();
        let rpm = rpm_at(&ramp(), READ_CELSIUS);
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Rpm(0, rpm)]);
        fans.resume().unwrap();
        assert_eq!(rig.ec.fan_writes(), []);
    }

    #[test]
    fn a_sleep_with_no_curve_writes_nothing() {
        let rig = Rig::new(Vents::default());
        rig.daemon().fans().unwrap().suspend().unwrap();
        assert_eq!(rig.ec.fan_writes(), []);
    }

    #[test]
    fn the_same_curve_asked_for_again_ends_a_pause_and_writes_nothing() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        let fans = thermal.fans().unwrap();
        let now = Instant::now();
        fans.suspend_at(now).unwrap();
        rig.ec.fan_writes();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        assert_eq!(rig.ec.fan_writes(), []);
        fans.tick_at(now).unwrap();
        assert_eq!(rig.ec.fan_writes().len(), 1);
    }

    #[test]
    fn a_curve_whose_switch_cannot_be_saved_writes_no_fan() {
        let rig = Rig::new(Vents::default());
        rig.store.refuse_saves();
        let thermal = rig.daemon();
        assert!(matches!(
            ready(thermal.set_fan_curve(Some(ramp()))),
            Err(DeviceError::Failed(_))
        ));
        assert_eq!(rig.ec.fan_writes(), []);
        assert!(!followed(rig.store.clone()));
        assert_eq!(
            ready(thermal.fan_curve()),
            Ok(CurveSetting {
                following: false,
                curve: None
            })
        );
    }

    #[test]
    fn a_curve_handed_back_ticks_no_more_until_it_is_set_again_or_resumed() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        let fans = thermal.fans().unwrap();
        let step = FanWrite::Rpm(0, rpm_at(&ramp(), READ_CELSIUS));
        rig.ec.fan_writes();
        fans.hand_back().unwrap();
        fans.tick().unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0)]);
        assert!(!ready(thermal.fan_curve()).unwrap().following);
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        fans.tick().unwrap();
        assert_eq!(rig.ec.fan_writes(), [step]);
        fans.hand_back().unwrap();
        fans.resume().unwrap();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0)]);
        fans.tick().unwrap();
        assert_eq!(rig.ec.fan_writes(), [step]);
    }

    #[test]
    fn a_curve_whose_hand_back_the_ec_refuses_keeps_ticking() {
        let rig = Rig::new(Vents::default());
        let thermal = rig.daemon();
        ready(thermal.set_fan_curve(Some(ramp()))).unwrap();
        let fans = thermal.fans().unwrap();
        rig.refuse(|write| matches!(write, FanWrite::Auto(_)));
        rig.ec.fan_writes();
        assert!(fans.hand_back().is_err());
        fans.tick().unwrap();
        let step = FanWrite::Rpm(0, rpm_at(&ramp(), READ_CELSIUS));
        assert_eq!(rig.ec.fan_writes(), [step]);
        assert!(fans.curve_active());
    }

    #[test]
    fn a_curve_is_stored_and_read_back_and_a_bad_one_is_not() {
        let stored = ramp().stored();
        assert_eq!(stored, "40/0,80/100");
        assert_eq!(FanCurve::from_stored(&stored), Some(ramp()));
        for bad in ["", "40/0", "40/0,80/90", "40/0,x/100", "40/0,110/100"] {
            assert_eq!(FanCurve::from_stored(bad), None, "{bad:?}");
        }
        let store = Arc::new(Memory::default());
        store.set("fan_curve", Some("40/0,80/90".into()));
        store.set("fan_curve_followed", Some("true".into()));
        let rig = Rig {
            store,
            ec: Arc::new(Vents::default()),
        };
        let thermal = rig.daemon();
        assert_eq!(rig.ec.fan_writes(), [FanWrite::Auto(0)]);
        assert!(!thermal.fans().unwrap().curve_active());
    }
}
