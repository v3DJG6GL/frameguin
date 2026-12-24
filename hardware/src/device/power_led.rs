//! The power button LED: the EC's levels, the kernel's off, a blink while
//! the fingerprint reader in the button waits, and who holds the LED now.
//!
//! It has two possible drivers — the EC's own policy and the kernel holding
//! it dark — and only one at a time; a blink borrows the LED from whichever
//! holds it. `led` is the kernel half's mechanism; this is the arbitration:
//! which one holds it now, and taking the LED back before any write the EC
//! has to be the one to make.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_io::Timer;
use async_lock::Mutex;
use frameguin_contract::{
    DeviceError, DeviceResult, MIN_POWER_LED_BRIGHTNESS, PowerLedControl, PowerLedFeature,
    PowerLedLevel,
};

use crate::blink::{Due, Schedule};
use crate::ec::{Ec, PowerLedEc};
use crate::led::{self, LedClass};
use crate::mirror::Mirrors;
use crate::restore::{Restorable, Wanted};
use crate::state::{Setting, Stored};

const KEY_BRIGHTNESS: &str = "power_led";
const KEY_FINGERPRINT_BLINK: &str = "power_led_fingerprint_blink";
const KEY_BLINKING: &str = "power_led_blinking";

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

/// Which of the LED's two holders a blink hands it back to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Holder {
    Ec,
    /// The kernel, holding it dark for the user's Off.
    Dark,
}

impl Stored for Holder {
    fn from_stored(value: &str) -> Option<Self> {
        match value {
            "ec" => Some(Self::Ec),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    fn stored(&self) -> String {
        match self {
            Self::Ec => "ec",
            Self::Dark => "dark",
        }
        .to_owned()
    }
}

/// How long the EC's own deferred hook takes to move the LED's PWM duty to a
/// level just written, plus margin — the hook is scheduled at 100 ms, not
/// promised for then. Waited out rather than polled: nothing the EC answers
/// reports the duty, only the level it will eventually become.
const LEVEL_SETTLE: Duration = Duration::from_millis(150);

/// How long a blink stays paused for a sleep that has not been followed by
/// a restore: long enough to cover the way down, short enough that a sleep
/// called off does not leave the blink stopped. Counted on the monotonic
/// clock, so time asleep does not run it down.
const SLEEP_PAUSE: Duration = Duration::from_mins(1);

pub struct PowerLed {
    ec: Arc<dyn PowerLedEc>,
    levels: Vec<PowerLedLevel>,
    features: Vec<PowerLedFeature>,
    wanted: Wanted<Brightness>,
    lead: Arc<Lead>,
}

/// The kernel's side of the LED, shared by the setters and [`Blink`].
struct Lead {
    leds: Box<dyn LedClass>,
    /// An Off written while [`PowerLed::release`] waits out
    /// [`LEVEL_SETTLE`] would be relit by its `release`, and a blink's phase
    /// landing after a setter would undo its write.
    writing: Mutex<Blinking>,
    enabled: Setting<bool>,
    /// Who a blink took the LED from, kept until it is handed back, so a
    /// daemon that died holding it hands it back on its next start rather
    /// than leave it dark, where it would read as the user's Off.
    record: Setting<Holder>,
    /// Called once the switch has moved, so whoever drives the blink need
    /// not poll it to answer promptly.
    woken: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
struct Blinking {
    /// Who the LED goes back to, while a blink has it.
    holder: Option<Holder>,
    paused_until: Option<Instant>,
    /// A sleep cut the run, which a lock screen's wait outlives, so the
    /// wait is owed a run once the pause is over.
    slept: bool,
    /// Set for the daemon's exit: a blink started after it would be left
    /// with nobody to end it.
    stopped: bool,
}

impl Lead {
    /// Whether the switch is in force: one kept from a boot whose kernel had
    /// the node has nothing to blink with on one that has not.
    fn on(&self) -> bool {
        self.leds.controllable() && self.enabled.current().unwrap_or(false)
    }

    /// Whether the user's Off is in force, whatever phase a blink has the
    /// LED in.
    fn dark(&self, blinking: &Blinking) -> bool {
        blinking
            .holder
            .map_or_else(|| self.leds.held_dark(), |holder| holder == Holder::Dark)
    }

    /// The holder is kept through a refusal: without it the LED a refused
    /// release left dark reads as the user's Off, and nothing hands it back
    /// later.
    fn hand_back(&self, blinking: &mut Blinking) -> DeviceResult<()> {
        let Some(holder) = blinking.holder else {
            return Ok(());
        };
        self.give_back(holder)?;
        blinking.holder = None;
        Ok(())
    }

    fn give_back(&self, holder: Holder) -> DeviceResult<()> {
        self.leds.darken()?;
        if holder == Holder::Ec {
            self.leds.release()?;
        }
        self.record.set(None);
        Ok(())
    }

    /// A blink cut off by the daemon dying left the LED held; a reboot since
    /// has handed it back already. Answers who the LED is still owed to
    /// where the kernel refused the hand-back.
    fn recover(&self) -> Option<Holder> {
        let holder = self.record.current()?;
        if !self.leds.held() {
            self.record.set(None);
            return None;
        }
        if let Err(e) = self.give_back(holder) {
            eprintln!("could not hand back the power LED a blink left held: {e}");
            return Some(holder);
        }
        None
    }

    /// Ends a run dark, answering whom it held the LED for; the record
    /// stays, the LED being held still.
    fn end_dark(&self, blinking: &mut Blinking) -> DeviceResult<Option<Holder>> {
        let Some(holder) = blinking.holder else {
            return Ok(None);
        };
        self.leds.darken()?;
        blinking.holder = None;
        Ok(Some(holder))
    }

    fn may_start(blinking: &Blinking, now: Instant) -> bool {
        !blinking.stopped && blinking.paused_until.is_none_or(|until| now >= until)
    }

    fn start(&self, blinking: &mut Blinking) {
        if blinking.holder.is_some() {
            return;
        }
        blinking.slept = false;
        let holder = if self.leds.held_dark() {
            Holder::Dark
        } else {
            Holder::Ec
        };
        self.record.set(Some(&holder));
        blinking.holder = Some(holder);
    }
}

impl PowerLed {
    /// The LED the EC answers for, by the getter's own read. `reader` is
    /// whether the fingerprint reader the button carries was found.
    pub(crate) fn detect(ec: &Arc<Ec>, reader: bool, mirrors: &Mirrors) -> Option<Self> {
        ec.power_led_level().ok()?;
        Some(Self::new(
            ec.clone(),
            Box::new(led::Sysfs::power()),
            reader,
            mirrors,
        ))
    }

    /// Which levels the board has is settled here, once: the fixed levels on
    /// every firmware, the rest where the firmware takes them, and off where
    /// the kernel has a node this could take and give back. A blink is
    /// offered where off is, a blink being off's writes in turn, and a
    /// reader sits in the button to wait for a finger. A blink the last
    /// daemon died during is handed back here.
    pub fn new(
        ec: Arc<dyn PowerLedEc>,
        leds: Box<dyn LedClass>,
        reader: bool,
        mirrors: &Mirrors,
    ) -> Self {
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
        let features = (off_node && reader)
            .then_some(PowerLedFeature::FingerprintBlink)
            .into_iter()
            .collect();
        let mut lead = Lead {
            leds,
            writing: Mutex::new(Blinking::default()),
            enabled: mirrors.setting(KEY_FINGERPRINT_BLINK),
            record: mirrors.setting(KEY_BLINKING),
            woken: OnceLock::new(),
        };
        lead.writing.get_mut().holder = lead.recover();
        Self {
            ec,
            levels,
            features,
            wanted: mirrors.wanted(KEY_BRIGHTNESS),
            lead: Arc::new(lead),
        }
    }

    /// The handle a blink is driven through, for whoever hears the reader.
    pub fn blink(&self) -> Blink {
        Blink(self.lead.clone())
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
        let leds = &self.lead.leds;
        if !leds.held_dark() {
            return Ok(());
        }
        Timer::after(LEVEL_SETTLE).await;
        leds.release().map_err(|e| {
            DeviceError::Failed(format!("the EC took the write but the LED stays off: {e}"))
        })
    }

    /// Makes `write`, the EC's, in the order a change out of Off takes, a
    /// run ending dark first: handed back before the write, the LED would
    /// be relit at the old level until the EC applied the new one.
    async fn write_through(
        &self,
        blinking: &mut Blinking,
        write: impl FnOnce() -> DeviceResult<()>,
    ) -> DeviceResult<()> {
        let ended = self.lead.end_dark(blinking)?;
        if let Err(e) = write() {
            blinking.holder = ended;
            let _ = self.lead.hand_back(blinking);
            return Err(e);
        }
        let released = self.release().await;
        if ended.is_some() {
            // The EC's once it has the new level, whoever the run took it
            // from, so a refused release is tried again rather than read
            // as Off.
            let owed = released.is_err().then_some(Holder::Ec);
            blinking.holder = owed;
            self.lead.record.set(owed.as_ref());
        }
        released
    }
}

/// A blink, driven from a thread of its own: each phase is a host command
/// that blocks, so what that thread calls blocks too rather than awaits.
#[derive(Clone)]
pub struct Blink(Arc<Lead>);

impl Blink {
    /// Whether the switch is on, for whoever decides to listen for the
    /// reader at all.
    pub fn enabled(&self) -> bool {
        self.0.on()
    }

    /// Has `wake` called each time the switch is set; only the first call
    /// takes, there being one thread to wake.
    pub fn wake_on_switch(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.0.woken.set(Box::new(wake));
    }

    /// Does what `schedule` has due at `now`. A run is not started where
    /// a sleep is near, and its wait is offered again by each call until
    /// one may start, a run the sleep cut included; a run ended by a level
    /// written is not resumed. With the switch off
    /// nothing runs, and the schedule is told so a wait still open when it
    /// comes back on is blinked for. A write the kernel refuses ends the
    /// run and hands the LED back; a hand-back it refuses is tried again on
    /// each call that finds no run going.
    pub fn follow(&self, schedule: &mut Schedule, now: Instant) -> DeviceResult<()> {
        let lead = &self.0;
        let mut blinking = lead.writing.lock_blocking();
        if !lead.on() {
            schedule.switched_off();
            return lead.hand_back(&mut blinking);
        }
        while let Some(due) = schedule.due(now) {
            let outcome = match due {
                Due::Start if Lead::may_start(&blinking, now) => {
                    lead.start(&mut blinking);
                    Ok(())
                }
                // A sleep or an exit whose hand-back was refused still has a
                // holder.
                Due::Phase(lit) if blinking.holder.is_some() && Lead::may_start(&blinking, now) => {
                    lead.leds.flash(lit)
                }
                // Out of the loop, `due` answering the same start again.
                Due::Start => {
                    schedule.deferred();
                    break;
                }
                Due::Phase(_) if std::mem::take(&mut blinking.slept) => {
                    schedule.deferred();
                    break;
                }
                Due::Phase(_) => {
                    schedule.interrupted();
                    Ok(())
                }
                Due::End => {
                    blinking.slept = false;
                    lead.hand_back(&mut blinking)
                }
            };
            if let Err(e) = outcome {
                schedule.interrupted();
                let _ = lead.hand_back(&mut blinking);
                return Err(e);
            }
        }
        if schedule.next().is_none() {
            return lead.hand_back(&mut blinking);
        }
        Ok(())
    }

    /// Hands the LED back for a sleep, and starts no blink until
    /// [`Blink::resume`], or for [`SLEEP_PAUSE`] where no resume comes.
    /// Awaits the lock rather than blocking on it, being called from the
    /// bus, where a setter may hold it across a timer.
    pub async fn suspend(&self) -> DeviceResult<()> {
        self.suspend_at(Instant::now()).await
    }

    async fn suspend_at(&self, now: Instant) -> DeviceResult<()> {
        let mut blinking = self.0.writing.lock().await;
        blinking.paused_until = Some(now + SLEEP_PAUSE);
        blinking.slept |= blinking.holder.is_some();
        self.0.hand_back(&mut blinking)
    }

    pub async fn resume(&self) {
        self.0.writing.lock().await.paused_until = None;
    }

    /// Hands the LED back for the daemon's exit; no blink starts after.
    /// Blocks, being called from a thread of its own.
    pub fn stop(&self) -> DeviceResult<()> {
        let mut blinking = self.0.writing.lock_blocking();
        blinking.stopped = true;
        self.0.hand_back(&mut blinking)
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
    /// Under the lock from the first read, a level read before waiting for
    /// it being one a setter ahead may have replaced.
    async fn brightness(&self) -> DeviceResult<(u8, PowerLedLevel)> {
        let blinking = self.lead.writing.lock().await;
        let (percent, level) = self.ec.power_led_level()?;
        if self.lead.dark(&blinking) {
            return Ok((percent, PowerLedLevel::Off));
        }
        Ok((percent, level))
    }

    async fn levels(&self) -> DeviceResult<Vec<PowerLedLevel>> {
        Ok(self.levels.clone())
    }

    /// The one path to the LED, and the order a change out of Off has to be
    /// made in: a blink ended dark, the level, then the LED handed back. The
    /// release lives here rather than in each caller's memory of it, since
    /// an EC-driven write that skipped it would never be seen.
    async fn set_level(&self, level: PowerLedLevel) -> DeviceResult<()> {
        if level == PowerLedLevel::Custom {
            return Err(DeviceError::InvalidArgs(
                "custom is what the EC reports after a percentage write, not a level to set".into(),
            ));
        }
        let mut blinking = self.lead.writing.lock().await;
        let wanted = if level == PowerLedLevel::Off {
            // A blink's own hand-back would light the LED on the way. Its
            // holder goes only once the LED is dark, a refused Off leaving
            // the blink running.
            self.lead.leds.darken()?;
            blinking.holder = None;
            self.lead.record.set(None);
            None
        } else {
            self.write_through(&mut blinking, || self.ec.set_power_led_level(level))
                .await?;
            Some(Brightness::Level(level))
        };
        self.wanted.set(wanted.as_ref());
        Ok(())
    }

    async fn set_brightness(&self, percent: u8) -> DeviceResult<()> {
        Self::check_brightness(percent)?;
        let mut blinking = self.lead.writing.lock().await;
        self.write_through(&mut blinking, || self.ec.set_power_led_percentage(percent))
            .await?;
        self.wanted.set(Some(&Brightness::Percent(percent)));
        Ok(())
    }

    async fn features(&self) -> DeviceResult<Vec<PowerLedFeature>> {
        Ok(self.features.clone())
    }

    async fn fingerprint_blink(&self) -> DeviceResult<bool> {
        Ok(self.lead.on())
    }

    /// Validated against the node rather than the offer, which also weighs
    /// the reader.
    async fn set_fingerprint_blink(&self, enabled: bool) -> DeviceResult<()> {
        if !self.lead.leds.controllable() {
            return Err(DeviceError::NotSupported(
                "the kernel has no node to blink this LED with".into(),
            ));
        }
        let mut blinking = self.lead.writing.lock().await;
        if !enabled {
            self.lead.hand_back(&mut blinking)?;
        }
        self.lead.enabled.set(enabled.then_some(&true));
        drop(blinking);
        if let Some(wake) = self.lead.woken.get() {
            wake();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use frameguin_contract::{DeviceError, PowerLedControl, PowerLedFeature, PowerLedLevel};
    use futures_lite::future::poll_once;

    use super::{Brightness, KEY_BLINKING, KEY_BRIGHTNESS, PowerLed, Restorable, SLEEP_PAUSE};
    use crate::blink::{CAP, Event, PHASE, Schedule};
    use crate::mirror::Mirrors;
    use crate::state::Store;
    use crate::testing::{LedEc, Leds, Log, Memory, Refusals, mirrors, ready, writes};

    enum Refusing {
        Neither,
        Ec,
        Kernel,
    }

    #[allow(
        clippy::struct_excessive_bools,
        reason = "each flag is one thing a board has or lacks"
    )]
    struct Machine {
        custom: bool,
        auto: bool,
        node: bool,
        reader: bool,
        refusing: Refusing,
    }

    const FULL: Machine = Machine {
        custom: true,
        auto: true,
        node: true,
        reader: true,
        refusing: Refusing::Neither,
    };

    struct Bench {
        led: PowerLed,
        ec: Arc<LedEc>,
        refusing: Arc<Refusals>,
        log: Log,
    }

    fn over(machine: &Machine) -> Bench {
        over_mirrors(machine, &mirrors(&Arc::new(Memory::default()), None, None))
    }

    fn over_mirrors(machine: &Machine, mirrors: &Mirrors) -> Bench {
        over_leds(machine, mirrors, false)
    }

    fn over_leds(machine: &Machine, mirrors: &Mirrors, lit: bool) -> Bench {
        let log = Log::default();
        let ec = Arc::new(LedEc {
            custom: machine.custom,
            auto: machine.auto,
            refusing: matches!(machine.refusing, Refusing::Ec),
            log: log.clone(),
            ..LedEc::default()
        });
        let refusing = Arc::new(Refusals {
            release: AtomicBool::new(matches!(machine.refusing, Refusing::Kernel)),
            ..Refusals::default()
        });
        let leds = Box::new(Leds {
            controllable: machine.node,
            refusing: refusing.clone(),
            lit: Mutex::new(lit),
            log: log.clone(),
            ..Leds::default()
        });
        Bench {
            led: PowerLed::new(ec.clone(), leds, machine.reader, mirrors),
            ec,
            refusing,
            log,
        }
    }

    fn waiting() -> Event {
        Event::Reader {
            path: "/net/reactivated/Fprint/Device/0".into(),
            finger_needed: Some(true),
            finger_present: Some(false),
        }
    }

    fn touched() -> Event {
        Event::Reader {
            path: "/net/reactivated/Fprint/Device/0".into(),
            finger_needed: None,
            finger_present: Some(true),
        }
    }

    fn lifted() -> Event {
        Event::Reader {
            path: "/net/reactivated/Fprint/Device/0".into(),
            finger_needed: None,
            finger_present: Some(false),
        }
    }

    fn switched_on(machine: &Machine) -> (Bench, Arc<Memory>) {
        let store = Arc::new(Memory::default());
        let bench = over_mirrors(machine, &mirrors(&store, None, None));
        ready(bench.led.set_fingerprint_blink(true)).unwrap();
        (bench, store)
    }

    #[test]
    fn a_blink_is_offered_where_off_is_and_a_reader_sits_in_the_button() {
        let blink = vec![PowerLedFeature::FingerprintBlink];
        assert_eq!(ready(over(&FULL).led.features()), Ok(blink));
        for machine in [
            Machine {
                reader: false,
                ..FULL
            },
            Machine {
                node: false,
                ..FULL
            },
        ] {
            assert_eq!(ready(over(&machine).led.features()), Ok(vec![]));
        }
    }

    #[test]
    fn the_switch_is_kept_across_a_restart_and_starts_off() {
        let store = Arc::new(Memory::default());
        let mirrors = mirrors(&store, None, None);
        let Bench { led, log, .. } = over_mirrors(&FULL, &mirrors);
        assert_eq!(ready(led.fingerprint_blink()), Ok(false));
        ready(led.set_fingerprint_blink(true)).unwrap();
        let Bench { led, .. } = over_mirrors(&FULL, &mirrors);
        assert_eq!(ready(led.fingerprint_blink()), Ok(true));
        assert!(led.blink().enabled());
        assert!(writes(&log).is_empty());
    }

    #[test]
    fn the_switch_is_refused_where_the_kernel_has_no_node() {
        let Bench { led, .. } = over(&Machine {
            node: false,
            ..FULL
        });
        assert!(matches!(
            ready(led.set_fingerprint_blink(true)),
            Err(DeviceError::NotSupported(_))
        ));
        assert_eq!(ready(led.fingerprint_blink()), Ok(false));
    }

    #[test]
    fn a_switch_kept_from_a_boot_with_a_node_holds_nothing_on_one_without() {
        let store = Arc::new(Memory::default());
        let mirrors = mirrors(&store, None, None);
        let Bench { led, .. } = over_mirrors(&FULL, &mirrors);
        ready(led.set_fingerprint_blink(true)).unwrap();
        let no_node = Machine {
            node: false,
            ..FULL
        };
        let Bench { led, log, .. } = over_mirrors(&no_node, &mirrors);
        let blink = led.blink();
        assert!(!blink.enabled());
        assert_eq!(ready(led.fingerprint_blink()), Ok(false));
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, Instant::now()).unwrap();
        assert_eq!(store.get(KEY_BLINKING), None);
        ready(led.set_level(PowerLedLevel::Low)).unwrap();
        ready(led.set_brightness(20)).unwrap();
        assert_eq!(writes(&log), ["level Low", "percent 20"]);
    }

    #[test]
    fn nothing_blinks_with_the_switch_off() {
        let Bench { led, log, .. } = over(&FULL);
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        led.blink().follow(&mut schedule, Instant::now()).unwrap();
        assert!(writes(&log).is_empty());
        assert_eq!(schedule.next(), None);
    }

    #[test]
    fn a_waiting_finger_blinks_the_led_and_a_touch_hands_it_back_to_the_ec() {
        let (Bench { led, log, .. }, store) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("ec"));
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
        schedule.hear(touched());
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(writes(&log), ["lit", "dark", "darken", "release"]);
        assert_eq!(store.get(KEY_BLINKING), None);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
    }

    #[test]
    fn a_blink_over_the_users_off_leaves_it_dark_after() {
        let (Bench { led, log, .. }, store) = switched_on(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("dark"));
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
        blink.follow(&mut schedule, t0 + CAP).unwrap();
        assert_eq!(writes(&log), ["darken", "lit", "darken"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
        assert_eq!(store.get(KEY_BLINKING), None);
    }

    #[test]
    fn a_level_written_during_a_blink_ends_it_for_that_wait() {
        let (Bench { led, log, .. }, store) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        async_io::block_on(led.set_level(PowerLedLevel::Low)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        blink.follow(&mut schedule, t0 + PHASE * 2).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "level Low", "release"]);
        assert_eq!(store.get(KEY_BLINKING), None);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Low)));
    }

    #[test]
    fn a_percentage_written_during_a_blink_lands_before_the_led_is_released() {
        let (Bench { led, log, .. }, store) = switched_on(&FULL);
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        led.blink().follow(&mut schedule, Instant::now()).unwrap();
        async_io::block_on(led.set_brightness(20)).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "percent 20", "release"]);
        assert_eq!(store.get(KEY_BLINKING), None);
        assert_eq!(ready(led.brightness()), Ok((20, PowerLedLevel::Custom)));
    }

    #[test]
    fn a_level_the_ec_refuses_during_a_blink_hands_the_led_back() {
        let (Bench { led, log, .. }, store) = switched_on(&Machine {
            refusing: Refusing::Ec,
            ..FULL
        });
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        led.blink().follow(&mut schedule, Instant::now()).unwrap();
        assert!(ready(led.set_level(PowerLedLevel::Low)).is_err());
        assert_eq!(writes(&log), ["lit", "darken", "darken", "release"]);
        assert_eq!(store.get(KEY_BLINKING), None);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
    }

    #[test]
    fn a_release_refused_after_a_level_written_during_a_blink_is_owed_to_the_ec() {
        let (
            Bench {
                led, refusing, log, ..
            },
            store,
        ) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        refusing.release.store(true, Ordering::Relaxed);
        assert!(async_io::block_on(led.set_level(PowerLedLevel::Low)).is_err());
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("ec"));
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Low)));
        refusing.release.store(false, Ordering::Relaxed);
        schedule.hear(touched());
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(writes(&log).last().map(String::as_str), Some("release"));
        assert_eq!(store.get(KEY_BLINKING), None);
    }

    #[test]
    fn off_asked_during_a_blink_darkens_without_lighting_on_the_way() {
        let (Bench { led, log, .. }, store) = switched_on(&FULL);
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        led.blink().follow(&mut schedule, Instant::now()).unwrap();
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        assert_eq!(writes(&log), ["lit", "darken"]);
        assert_eq!(store.get(KEY_BLINKING), None);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
    }

    #[test]
    fn the_switch_turned_off_mid_blink_hands_the_led_back() {
        let (Bench { led, log, .. }, _) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        ready(led.set_fingerprint_blink(false)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "release"]);
        assert!(!blink.enabled());
    }

    #[test]
    fn a_wait_begun_with_the_switch_off_blinks_once_it_is_on() {
        let Bench { led, log, .. } = over(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        ready(led.set_fingerprint_blink(true)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(writes(&log), ["lit"]);
    }

    #[test]
    fn the_switch_off_and_on_again_within_a_wait_blinks_again() {
        let (Bench { led, log, .. }, store) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        ready(led.set_fingerprint_blink(false)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(store.get(KEY_BLINKING), None);
        ready(led.set_fingerprint_blink(true)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE * 2).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "release", "lit"]);
    }

    #[test]
    fn a_wait_the_cap_ended_is_not_blinked_again_for_the_switch() {
        let (Bench { led, log, .. }, _) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        blink.follow(&mut schedule, t0 + CAP).unwrap();
        ready(led.set_fingerprint_blink(false)).unwrap();
        blink.follow(&mut schedule, t0 + CAP).unwrap();
        ready(led.set_fingerprint_blink(true)).unwrap();
        blink.follow(&mut schedule, t0 + CAP + PHASE).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "release"]);
    }

    #[test]
    fn setting_the_switch_wakes_whoever_drives_the_blink() {
        let Bench { led, .. } = over(&FULL);
        let woken = Arc::new(AtomicUsize::new(0));
        let count = woken.clone();
        led.blink().wake_on_switch(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        ready(led.set_fingerprint_blink(true)).unwrap();
        ready(led.set_fingerprint_blink(false)).unwrap();
        assert_eq!(woken.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_sleep_hands_the_led_back_and_no_blink_starts_until_the_resume() {
        let (Bench { led, log, .. }, _) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        ready(blink.suspend_at(t0)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        schedule.hear(touched());
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0 + PHASE * 2).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "release"]);
        ready(blink.resume());
        schedule.hear(touched());
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0 + PHASE * 3).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "release", "lit"]);
    }

    #[test]
    fn a_run_the_sleep_cut_is_taken_up_again_for_the_same_wait() {
        for resumed in [true, false] {
            let (Bench { led, log, .. }, store) = switched_on(&FULL);
            let (blink, t0) = (led.blink(), Instant::now());
            let mut schedule = Schedule::default();
            schedule.hear(waiting());
            blink.follow(&mut schedule, t0).unwrap();
            ready(blink.suspend_at(t0)).unwrap();
            blink.follow(&mut schedule, t0 + PHASE).unwrap();
            assert_eq!(writes(&log), ["lit", "darken", "release"]);
            assert_eq!(store.get(KEY_BLINKING), None);
            let after = if resumed {
                ready(blink.resume());
                t0 + PHASE * 2
            } else {
                t0 + SLEEP_PAUSE
            };
            blink.follow(&mut schedule, after).unwrap();
            assert_eq!(writes(&log), ["lit", "darken", "release", "lit"]);
        }
    }

    #[test]
    fn a_level_written_after_the_sleep_cut_a_run_ends_it_for_that_wait() {
        let (Bench { led, log, .. }, _) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        ready(blink.suspend_at(t0)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        ready(blink.resume());
        blink.follow(&mut schedule, t0 + PHASE * 2).unwrap();
        async_io::block_on(led.set_level(PowerLedLevel::Low)).unwrap();
        blink.follow(&mut schedule, t0 + PHASE * 3).unwrap();
        blink.follow(&mut schedule, t0 + PHASE * 4).unwrap();
        assert_eq!(
            writes(&log),
            [
                "lit",
                "darken",
                "release",
                "lit",
                "darken",
                "level Low",
                "release"
            ]
        );
    }

    #[test]
    fn a_wait_begun_before_the_resume_blinks_once_the_pause_is_over() {
        for resumed in [true, false] {
            let (Bench { led, log, .. }, _) = switched_on(&FULL);
            let (blink, t0) = (led.blink(), Instant::now());
            let mut schedule = Schedule::default();
            ready(blink.suspend_at(t0)).unwrap();
            schedule.hear(waiting());
            blink.follow(&mut schedule, t0 + PHASE).unwrap();
            assert!(writes(&log).is_empty());
            assert_eq!(schedule.next(), None);
            let after = if resumed {
                ready(blink.resume());
                t0 + PHASE * 2
            } else {
                t0 + SLEEP_PAUSE
            };
            blink.follow(&mut schedule, after).unwrap();
            assert_eq!(writes(&log), ["lit"]);
        }
    }

    #[test]
    fn a_stopped_blink_hands_the_led_back_and_starts_no_other() {
        let (Bench { led, log, .. }, _) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        blink.stop().unwrap();
        schedule.hear(touched());
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(writes(&log), ["lit", "darken", "release"]);
    }

    #[test]
    fn a_blink_cut_off_by_a_crash_is_handed_back_on_the_next_start() {
        let store = Arc::new(Memory::default());
        store.set(KEY_BLINKING, Some("ec".into()));
        let Bench { log, .. } = over_leds(&FULL, &mirrors(&store, None, None), true);
        assert_eq!(writes(&log), ["darken", "release"]);
        assert_eq!(store.get(KEY_BLINKING), None);
        store.set(KEY_BLINKING, Some("dark".into()));
        let Bench { led, log, .. } = over_leds(&FULL, &mirrors(&store, None, None), true);
        assert_eq!(writes(&log), ["darken"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
    }

    #[test]
    fn a_blink_record_outlived_by_a_reboot_is_dropped_untouched() {
        let store = Arc::new(Memory::default());
        store.set(KEY_BLINKING, Some("dark".into()));
        let Bench { led, log, .. } = over_mirrors(&FULL, &mirrors(&store, None, None));
        assert!(writes(&log).is_empty());
        assert_eq!(store.get(KEY_BLINKING), None);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
    }

    #[test]
    fn a_hand_back_the_kernel_refuses_keeps_the_led_the_ecs() {
        let (Bench { led, log, .. }, store) = switched_on(&Machine {
            refusing: Refusing::Kernel,
            ..FULL
        });
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        schedule.hear(touched());
        assert!(blink.follow(&mut schedule, t0 + PHASE).is_err());
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("ec"));
        schedule.hear(lifted());
        blink.follow(&mut schedule, t0 + PHASE * 2).unwrap();
        assert_eq!(writes(&log).last().map(String::as_str), Some("lit"));
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("ec"));
    }

    #[test]
    fn a_refused_hand_back_is_made_by_the_next_look_with_nothing_due() {
        let (
            Bench {
                led, refusing, log, ..
            },
            store,
        ) = switched_on(&Machine {
            refusing: Refusing::Kernel,
            ..FULL
        });
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        schedule.hear(touched());
        assert!(blink.follow(&mut schedule, t0 + PHASE).is_err());
        refusing.release.store(false, Ordering::Relaxed);
        blink.follow(&mut schedule, t0 + PHASE * 2).unwrap();
        assert_eq!(writes(&log).last().map(String::as_str), Some("release"));
        assert_eq!(store.get(KEY_BLINKING), None);
        let made = writes(&log);
        blink.follow(&mut schedule, t0 + PHASE * 3).unwrap();
        assert_eq!(writes(&log), made);
    }

    #[test]
    fn a_sleep_or_a_stop_the_kernel_refuses_ends_the_blink_all_the_same() {
        for stopped in [false, true] {
            let (Bench { led, log, .. }, _) = switched_on(&Machine {
                refusing: Refusing::Kernel,
                ..FULL
            });
            let (blink, t0) = (led.blink(), Instant::now());
            let mut schedule = Schedule::default();
            schedule.hear(waiting());
            blink.follow(&mut schedule, t0).unwrap();
            let handed_back = if stopped {
                blink.stop()
            } else {
                ready(blink.suspend_at(t0))
            };
            assert!(handed_back.is_err());
            assert!(blink.follow(&mut schedule, t0 + PHASE).is_err());
            assert_eq!(writes(&log), ["lit", "darken", "darken"]);
        }
    }

    #[test]
    fn an_off_the_kernel_refuses_leaves_the_blink_running() {
        let (
            Bench {
                led, refusing, log, ..
            },
            store,
        ) = switched_on(&FULL);
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        refusing.darken.store(true, Ordering::Relaxed);
        assert!(ready(led.set_level(PowerLedLevel::Off)).is_err());
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("ec"));
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(writes(&log), ["lit", "dark"]);
    }

    #[test]
    fn a_crash_the_next_start_cannot_hand_back_never_reads_as_off() {
        let store = Arc::new(Memory::default());
        store.set(KEY_BLINKING, Some("ec".into()));
        let refusing = Machine {
            refusing: Refusing::Kernel,
            ..FULL
        };
        let Bench {
            led, refusing, log, ..
        } = over_leds(&refusing, &mirrors(&store, None, None), true);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::High)));
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("ec"));
        ready(led.set_fingerprint_blink(true)).unwrap();
        let (blink, t0) = (led.blink(), Instant::now());
        let mut schedule = Schedule::default();
        schedule.hear(waiting());
        blink.follow(&mut schedule, t0).unwrap();
        assert_eq!(store.get(KEY_BLINKING).as_deref(), Some("ec"));
        refusing.release.store(false, Ordering::Relaxed);
        schedule.hear(touched());
        blink.follow(&mut schedule, t0 + PHASE).unwrap();
        assert_eq!(writes(&log), ["darken", "lit", "darken", "release"]);
        assert_eq!(store.get(KEY_BLINKING), None);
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
        let Bench { led, log, .. } = over_mirrors(&FULL, &mirrors);
        ready(led.restore()).unwrap();
        assert_eq!(writes(&log), ["percent 20"]);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        let Bench { led, log, .. } = over_mirrors(&FULL, &mirrors);
        ready(led.restore()).unwrap();
        assert!(writes(&log).is_empty());
    }

    #[test]
    fn nothing_is_written_back_where_nothing_was_asked() {
        let Bench { led, log, .. } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Low)).unwrap();
        let Bench {
            led, log: fresh, ..
        } = over(&FULL);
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
        let Bench { led, log, .. } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        assert_eq!(writes(&log), ["darken"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Off)));
    }

    /// The level lands before the LED is handed back, so the EC lights it at
    /// the new level rather than flashing the old one.
    #[test]
    fn a_level_out_of_off_is_written_before_the_led_is_released() {
        let Bench { led, log, .. } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        async_io::block_on(led.set_level(PowerLedLevel::Low)).unwrap();
        assert_eq!(writes(&log), ["darken", "level Low", "release"]);
        assert_eq!(ready(led.brightness()), Ok((55, PowerLedLevel::Low)));
    }

    #[test]
    fn off_asked_while_a_level_out_of_off_settles_stays_off() {
        let Bench { led, log, .. } = over(&FULL);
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
    fn a_level_read_behind_a_write_is_the_one_written() {
        let Bench { led, ec, .. } = over(&FULL);
        let writing = led.lead.writing.try_lock().unwrap();
        let mut reading = pin!(led.brightness());
        assert_eq!(ready(poll_once(reading.as_mut())), None);
        *ec.level.lock().unwrap() = (30, PowerLedLevel::Low);
        drop(writing);
        assert_eq!(ready(reading), Ok((30, PowerLedLevel::Low)));
    }

    #[test]
    fn a_percentage_out_of_off_releases_the_led_too() {
        let Bench { led, log, .. } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Off)).unwrap();
        async_io::block_on(led.set_brightness(20)).unwrap();
        assert_eq!(writes(&log), ["darken", "percent 20", "release"]);
        assert_eq!(ready(led.brightness()), Ok((20, PowerLedLevel::Custom)));
    }

    /// Nothing to release where the LED was never held: a lit LED takes the
    /// level and nothing else happens.
    #[test]
    fn a_level_on_a_lit_led_touches_only_the_ec() {
        let Bench { led, log, .. } = over(&FULL);
        ready(led.set_level(PowerLedLevel::Medium)).unwrap();
        assert_eq!(writes(&log), ["level Medium"]);
    }

    #[test]
    fn a_write_the_ec_refuses_leaves_the_led_held() {
        let Bench { led, log, .. } = over(&Machine {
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
        let Bench { led, log, .. } = over(&Machine {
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
        let Bench { led, log, .. } = over(&Machine {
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
