//! The power button LED: the EC's levels, the kernel's off, and who holds
//! the LED now.
//!
//! It has two possible drivers — the EC's own policy and the kernel holding
//! it dark — and only one at a time. `led` is the kernel half's
//! mechanism; this is the arbitration: which one holds it now, and taking
//! the LED back before any write the EC has to be the one to make.

use std::sync::Arc;
use std::time::Duration;

use async_io::Timer;
use async_lock::Mutex;
use frameguin_contract::{
    DeviceError, DeviceResult, MIN_POWER_LED_BRIGHTNESS, PowerLedControl, PowerLedLevel,
};

use crate::ec::{Ec, PowerLedEc};
use crate::led::{self, LedClass};
use crate::mirror::Mirrors;
use crate::restore::{Restorable, Wanted};
use crate::state::Stored;

const KEY_BRIGHTNESS: &str = "power_led";

/// What the LED was asked for, by whichever setter asked. Never off: an LED
/// darkened for the night is not meant to stay dark past a restart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Brightness {
    Level(PowerLedLevel),
    Percent(u8),
}

impl Stored for Brightness {
    fn from_stored(value: &str) -> Option<Self> {
        if let Some(percent) = u8::from_stored(value) {
            return PowerLed::check_brightness(percent)
                .is_ok()
                .then_some(Self::Percent(percent));
        }
        PowerLedLevel::from_name(value)
            .filter(|level| level.is_settable() && *level != PowerLedLevel::Off)
            .map(Self::Level)
    }

    fn stored(&self) -> String {
        match self {
            Self::Level(level) => level.name().to_owned(),
            Self::Percent(percent) => percent.to_string(),
        }
    }
}

/// How long the EC's own deferred hook takes to move the LED's PWM duty to a
/// level just written, plus margin — the hook is scheduled at 100 ms, not
/// promised for then. Waited out rather than polled: nothing the EC answers
/// reports the duty, only the level it will eventually become.
const LEVEL_SETTLE: Duration = Duration::from_millis(150);

pub struct PowerLed {
    ec: Arc<dyn PowerLedEc>,
    leds: Box<dyn LedClass>,
    levels: Vec<PowerLedLevel>,
    wanted: Wanted<Brightness>,
    /// An Off written while [`release`](Self::release) waits out
    /// [`LEVEL_SETTLE`] would be relit by its `release`.
    writing: Mutex<()>,
}

impl PowerLed {
    /// The LED the EC answers for, by the getter's own read.
    pub(crate) fn detect(ec: &Arc<Ec>, mirrors: &Mirrors) -> Option<Self> {
        ec.power_led_level().ok()?;
        Some(Self::new(
            ec.clone(),
            Box::new(led::Sysfs::power()),
            mirrors,
        ))
    }

    /// Which levels the board has is settled here, once: the fixed levels on
    /// every firmware, the rest where the firmware takes them, and off where
    /// the kernel has a node this could take and give back.
    pub fn new(ec: Arc<dyn PowerLedEc>, leds: Box<dyn LedClass>, mirrors: &Mirrors) -> Self {
        let custom = ec.custom_power_led_levels();
        let auto = ec.power_led_auto();
        let off_node = leds.controllable();
        let levels = PowerLedLevel::ALL
            .into_iter()
            .filter(|level| match level {
                PowerLedLevel::High | PowerLedLevel::Medium | PowerLedLevel::Low => true,
                PowerLedLevel::UltraLow | PowerLedLevel::Custom => custom,
                PowerLedLevel::Auto => auto,
                PowerLedLevel::Off => off_node,
            })
            .collect();
        Self {
            ec,
            leds,
            levels,
            wanted: mirrors.wanted(KEY_BRIGHTNESS),
            writing: Mutex::new(()),
        }
    }

    /// 0xFF, past the top, is the protocol's read sentinel.
    fn check_brightness(percent: u8) -> DeviceResult<()> {
        if (MIN_POWER_LED_BRIGHTNESS..=100).contains(&percent) {
            Ok(())
        } else {
            Err(DeviceError::InvalidArgs(format!(
                "brightness must be {MIN_POWER_LED_BRIGHTNESS}-100"
            )))
        }
    }

    /// Returns the LED to the EC if the kernel is holding it dark, so that a
    /// write of a level or a percentage is visible rather than swallowed by
    /// an LED the EC no longer drives.
    ///
    /// Waits [`LEVEL_SETTLE`] out first: the EC applies a level late, and
    /// lighting the LED before it lands shows the previous level — a flash of
    /// the old brightness on the way out of Off.
    ///
    /// The EC has the level by then, so a swallowed refusal would report a
    /// brightness the dark LED never shows.
    async fn release(&self) -> DeviceResult<()> {
        if !self.leds.held_dark() {
            return Ok(());
        }
        Timer::after(LEVEL_SETTLE).await;
        self.leds.release().map_err(|e| {
            DeviceError::Failed(format!("the EC took the write but the LED stays off: {e}"))
        })
    }
}

impl Restorable for PowerLed {
    async fn remember(&self) -> DeviceResult<()> {
        let (percent, level) = self.brightness().await?;
        let wanted = match level {
            PowerLedLevel::Off => None,
            PowerLedLevel::Custom => Some(Brightness::Percent(percent)),
            level => Some(Brightness::Level(level)),
        };
        self.wanted.set(wanted.as_ref());
        Ok(())
    }

    async fn restore(&self) -> DeviceResult<()> {
        match self.wanted.current() {
            Some(Brightness::Level(level)) => self.set_level(level).await,
            Some(Brightness::Percent(percent)) => self.set_brightness(percent).await,
            None => Ok(()),
        }
    }
}

impl PowerLedControl for PowerLed {
    async fn brightness(&self) -> DeviceResult<(u8, PowerLedLevel)> {
        let (percent, level) = self.ec.power_led_level()?;
        if self.leds.held_dark() {
            return Ok((percent, PowerLedLevel::Off));
        }
        Ok((percent, level))
    }

    async fn levels(&self) -> DeviceResult<Vec<PowerLedLevel>> {
        Ok(self.levels.clone())
    }

    /// The one path to the LED, and the order a change out of Off has to be
    /// made in: the level first, then the LED handed back. The release lives
    /// here rather than in each caller's memory of it, since an EC-driven
    /// write that skipped it would never be seen.
    async fn set_level(&self, level: PowerLedLevel) -> DeviceResult<()> {
        if level == PowerLedLevel::Custom {
            return Err(DeviceError::InvalidArgs(
                "custom is what the EC reports after a percentage write, not a level to set".into(),
            ));
        }
        let _writing = self.writing.lock().await;
        let wanted = if level == PowerLedLevel::Off {
            self.leds.darken()?;
            None
        } else {
            self.ec.set_power_led_level(level)?;
            self.release().await?;
            Some(Brightness::Level(level))
        };
        self.wanted.set(wanted.as_ref());
        Ok(())
    }

    async fn set_brightness(&self, percent: u8) -> DeviceResult<()> {
        Self::check_brightness(percent)?;
        let _writing = self.writing.lock().await;
        self.ec.set_power_led_percentage(percent)?;
        self.release().await?;
        self.wanted.set(Some(&Brightness::Percent(percent)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use frameguin_contract::{DeviceError, PowerLedControl, PowerLedLevel};

    use super::{Brightness, KEY_BRIGHTNESS, PowerLed, Restorable};
    use crate::mirror::Mirrors;
    use crate::testing::{LedEc, Leds, Log, Memory, Refusals, mirrors, ready, writes};

    enum Refusing {
        Neither,
        Ec,
        Kernel,
    }

    struct Machine {
        custom: bool,
        auto: bool,
        node: bool,
        refusing: Refusing,
    }

    const FULL: Machine = Machine {
        custom: true,
        auto: true,
        node: true,
        refusing: Refusing::Neither,
    };

    struct Bench {
        led: PowerLed,
        log: Log,
    }

    fn over(machine: &Machine) -> Bench {
        over_mirrors(machine, &mirrors(&Arc::new(Memory::default()), None, None))
    }

    fn over_mirrors(machine: &Machine, mirrors: &Mirrors) -> Bench {
        let log = Log::default();
        let ec = Arc::new(LedEc {
            custom: machine.custom,
            auto: machine.auto,
            refusing: matches!(machine.refusing, Refusing::Ec),
            log: log.clone(),
            ..LedEc::default()
        });
        let leds = Box::new(Leds {
            controllable: machine.node,
            refusing: Arc::new(Refusals {
                release: AtomicBool::new(matches!(machine.refusing, Refusing::Kernel)),
                ..Refusals::default()
            }),
            log: log.clone(),
            ..Leds::default()
        });
        Bench {
            led: PowerLed::new(ec, leds, mirrors),
            log,
        }
    }

    #[test]
    fn the_last_ask_is_written_back_on_a_restore_whichever_setter_made_it() {
        let store = Arc::new(Memory::default());
        let mirrors = mirrors(&store, None, None);
        mirrors.restore().set_enabled(true);
        let first = over_mirrors(&FULL, &mirrors);
        ready(first.led.set_level(PowerLedLevel::Low)).unwrap();
        assert_eq!(
            mirrors.wanted::<Brightness>(KEY_BRIGHTNESS).current(),
            Some(Brightness::Level(PowerLedLevel::Low))
        );
        ready(first.led.set_brightness(20)).unwrap();
        let Bench { led, log } = over_mirrors(&FULL, &mirrors);
        ready(led.restore()).unwrap();
        assert_eq!(writes(&log), ["percent 20"]);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        let Bench { led, log } = over_mirrors(&FULL, &mirrors);
        ready(led.restore()).unwrap();
        assert!(writes(&log).is_empty());
    }

    #[test]
    fn nothing_is_written_back_where_nothing_was_asked() {
        let Bench { led, log } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Low)).unwrap();
        let Bench { led, log: fresh } = over(&FULL);
        ready(led.restore()).unwrap();
        assert!(writes(&fresh).is_empty());
        assert_eq!(writes(&log), ["level Low"]);
    }

    #[test]
    fn the_level_in_force_is_remembered_when_the_switch_goes_on() {
        let store = Arc::new(Memory::default());
        let mirrors = mirrors(&store, None, None);
        let Bench { led, .. } = over_mirrors(&FULL, &mirrors);
        ready(led.set_brightness(20)).unwrap();
        mirrors.restore().set_enabled(true);
        ready(led.remember()).unwrap();
        assert_eq!(
            mirrors.wanted::<Brightness>(KEY_BRIGHTNESS).current(),
            Some(Brightness::Percent(20))
        );
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        ready(led.remember()).unwrap();
        assert_eq!(mirrors.wanted::<Brightness>(KEY_BRIGHTNESS).current(), None);
    }

    #[test]
    fn the_fixed_levels_are_every_firmwares_and_the_rest_are_earned() {
        let bare = over(&Machine {
            custom: false,
            auto: false,
            node: false,
            ..FULL
        });
        assert_eq!(
            ready(bare.led.levels()),
            Ok(vec![
                PowerLedLevel::High,
                PowerLedLevel::Medium,
                PowerLedLevel::Low
            ])
        );
        let full = over(&FULL);
        assert_eq!(ready(full.led.levels()), Ok(PowerLedLevel::ALL.to_vec()));
    }

    #[test]
    fn an_ec_taking_percentages_without_auto_is_offered_no_auto() {
        let no_auto = over(&Machine {
            auto: false,
            ..FULL
        });
        let levels = ready(no_auto.led.levels()).unwrap();
        assert!(!levels.contains(&PowerLedLevel::Auto));
        assert!(levels.contains(&PowerLedLevel::UltraLow));
    }

    #[test]
    fn off_darkens_through_the_kernel() {
        let Bench { led, log } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        assert_eq!(writes(&log), ["darken"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
    }

    /// The level lands before the LED is handed back, so the EC lights it at
    /// the new level rather than flashing the old one.
    #[test]
    fn a_level_out_of_off_is_written_before_the_led_is_released() {
        let Bench { led, log } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        async_io::block_on(led.set_level(PowerLedLevel::Low)).unwrap();
        assert_eq!(writes(&log), ["darken", "level Low", "release"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Low)));
    }

    #[test]
    fn off_asked_while_a_level_out_of_off_settles_stays_off() {
        let Bench { led, log } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        let (level, off) = async_io::block_on(futures_lite::future::zip(
            led.set_level(PowerLedLevel::Low),
            led.set_level(PowerLedLevel::Off),
        ));
        level.unwrap();
        off.unwrap();
        assert_eq!(writes(&log), ["darken", "level Low", "release", "darken"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
    }

    #[test]
    fn a_percentage_out_of_off_releases_the_led_too() {
        let Bench { led, log } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        async_io::block_on(led.set_brightness(20)).unwrap();
        assert_eq!(writes(&log), ["darken", "percent 20", "release"]);
        assert_eq!(ready(led.brightness()), Ok((20, PowerLedLevel::Custom)));
    }

    /// Nothing to release where the LED was never held: a lit LED takes the
    /// level and nothing else happens.
    #[test]
    fn a_level_on_a_lit_led_touches_only_the_ec() {
        let Bench { led, log } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Medium)).unwrap();
        assert_eq!(writes(&log), ["level Medium"]);
    }

    #[test]
    fn a_write_the_ec_refuses_leaves_the_led_held() {
        let Bench { led, log } = over(&Machine {
            refusing: Refusing::Ec,
            ..FULL
        });
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        assert!(ready(led.set_level(PowerLedLevel::High)).is_err());
        assert_eq!(writes(&log), ["darken"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
    }

    #[test]
    fn a_release_the_kernel_refuses_is_reported_with_the_level_written() {
        let Bench { led, log } = over(&Machine {
            refusing: Refusing::Kernel,
            ..FULL
        });
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        assert_eq!(
            async_io::block_on(led.set_level(PowerLedLevel::Low)),
            Err(DeviceError::Failed(
                "the EC took the write but the LED stays off: trigger: permission denied".into()
            ))
        );
        assert_eq!(writes(&log), ["darken", "level Low"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
    }

    #[test]
    fn the_levels_the_ec_cannot_take_are_refused_before_anything_is_written() {
        let Bench { led, log } = over(&Machine {
            node: false,
            ..FULL
        });
        assert!(matches!(
            ready(led.set_level(PowerLedLevel::Off)),
            Err(DeviceError::NotSupported(_))
        ));
        assert!(matches!(
            ready(led.set_level(PowerLedLevel::Custom)),
            Err(DeviceError::InvalidArgs(_))
        ));
        for percent in [0, 101] {
            assert!(matches!(
                ready(led.set_brightness(percent)),
                Err(DeviceError::InvalidArgs(_))
            ));
        }
        assert!(writes(&log).is_empty());
    }
}
