//! The EC's temperature sensors and fans, and where the fan starts.

use std::sync::Arc;

use frameguin_contract::{
    Board, DeviceError, DeviceResult, Fan, FanDuty, MAX_FAN_SHIFT, MIN_FAN_SHIFT, Platform, Sensor,
    SensorReading, ThermalControl, ThermalFeature, ThermalLayout, ThermalState, Thresholds,
    Throttle,
};

use crate::ec::{Ec, ThermalEc};
use crate::fan_start::{self, Factory, Ramp};
use crate::mirror::Mirrors;
use crate::restore::{Restorable, Wanted};
use crate::state::Store;
use crate::thermal;

const KEY_FACTORY: &str = "fan_factory";
const KEY_SHIFT: &str = "fan_shift";

pub struct Thermal {
    ec: Arc<dyn ThermalEc>,
    layout: ThermalLayout,
    features: Vec<ThermalFeature>,
    store: Arc<dyn Store>,
    wanted_shift: Wanted<i16>,
}

impl Thermal {
    pub(crate) fn detect(ec: &Arc<Ec>, mirrors: &Mirrors, board: &Board) -> Option<Self> {
        Self::new(ec.clone(), mirrors, board.platform())
    }

    /// None where the memmap does not answer or reports no sensor and no
    /// fan. The thresholds, the fan duty and the throttle are each probed by
    /// their getter's own read.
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
        let mut thermal = Self {
            ec,
            layout: ThermalLayout { sensors, fans },
            features,
            store: mirrors.store(),
            wanted_shift: mirrors.wanted(KEY_SHIFT),
        };
        if fan_start::stock_fan_logic(platform) && thermal.fan_start_moves() {
            thermal.features.push(ThermalFeature::FanStart);
        }
        Some(thermal)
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

impl ThermalControl for Thermal {
    async fn features(&self) -> DeviceResult<Vec<ThermalFeature>> {
        Ok(self.features.clone())
    }

    async fn layout(&self) -> DeviceResult<ThermalLayout> {
        Ok(self.layout.clone())
    }

    /// A slot present at detection that reads as absent now is left out.
    async fn state(&self) -> DeviceResult<ThermalState> {
        let (bytes, words) = self.ec.thermal_memmap()?;
        let sensors = self
            .layout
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
        let fans = self
            .layout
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

    async fn thresholds(&self) -> DeviceResult<Vec<Thresholds>> {
        self.layout
            .sensors
            .iter()
            .map(|sensor| {
                self.ec
                    .thresholds(sensor.index)
                    .map(|raw| thermal::thresholds(sensor.index, raw))
            })
            .collect()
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

    use frameguin_contract::{
        DeviceError, Fan, FanDuty, Platform, Sensor, SensorReading, Temperature, ThermalControl,
        ThermalFeature, ThermalLayout, Throttle, ThrottleSource,
    };

    use super::{KEY_FACTORY, Thermal};
    use crate::ec::ThermalEc;
    use crate::restore::Restorable;
    use crate::testing::{Memory, Vents, fans, mirrors, ready};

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
            sensors: vec![0xff; 16],
            fans: fans(&[]),
            ..Vents::default()
        };
        assert!(read_only(vents).is_none());
    }
}
