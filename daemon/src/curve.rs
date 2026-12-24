//! The thread a fan curve is followed on. A curve is a policy only a running
//! daemon carries out, so whatever ends the daemon hands the fans back: the
//! stop signal here, and the service's stop for a daemon that died. A daemon
//! hung with a fan at the last speed it set is killed by systemd's watchdog,
//! petted from this thread after each tick so a tick that never returns is
//! what starves it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use frameguin_contract::{DeviceError, DeviceResult};
use frameguin_hardware::device::thermal::Fans;

use crate::watchdog::Watchdog;

/// How often a curve reads the sensors and writes the fans.
const TICK: Duration = Duration::from_secs(2);

/// Ticks `fans` on a thread of its own — every hardware call blocks, and the
/// bus's executor must not wait on one — from the moment it starts, so a
/// curve taken up by a new daemon runs at once, stamping the idle clock
/// while a curve is followed so the daemon does not exit from under it. A
/// failure is logged when it starts and when it ends rather than every
/// tick; a tick that panics hands the fans back to the EC, where they stay
/// until the curve is set again, a restore or the next start. `watchdog` is petted after every pass, a curve followed or
/// not and a tick failed or not, since each leaves the fans either on the
/// curve or with the EC.
///
/// # Errors
///
/// Where the thread cannot be started. The caller treats that as fatal: a
/// daemon taking a curve it can never tick would leave the fans at the one
/// speed the setter wrote.
pub fn follow(
    fans: Fans,
    last_used: Arc<Mutex<Instant>>,
    watchdog: Option<Watchdog>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("fan curve".into())
        .spawn(move || {
            let mut failing = false;
            loop {
                if fans.curve_active() {
                    *last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                    match tick(&fans) {
                        Ok(()) if failing => {
                            eprintln!("following the fan curve again");
                            failing = false;
                        }
                        Err(e) if !failing => {
                            eprintln!("could not follow the fan curve: {e}");
                            failing = true;
                        }
                        _ => {}
                    }
                } else {
                    failing = false;
                }
                if let Some(watchdog) = &watchdog {
                    watchdog.pet();
                }
                std::thread::sleep(TICK);
            }
        })
        .map(drop)
}

/// One tick, a panic in it handing the fans back to the EC and answering as
/// a failure that says whether the EC took them.
fn tick(fans: &Fans) -> DeviceResult<()> {
    catch_unwind(AssertUnwindSafe(|| fans.tick())).unwrap_or_else(|_| {
        Err(DeviceError::Failed(match fans.hand_back() {
            Ok(()) => {
                "a tick panicked; the fans are back with the EC until the curve is set again".into()
            }
            Err(e) => format!("a tick panicked, and the fans could not be handed back: {e}"),
        }))
    })
}

/// Hands a followed curve's fans back to the EC for the daemon's exit,
/// logging a refusal: nothing is left to report it to.
pub fn release(fans: Option<&Fans>) {
    if let Some(Err(e)) = fans.map(Fans::release) {
        eprintln!("could not hand the fans back to the EC: {e}");
    }
}

/// The option the service's stop runs the daemon's binary with.
pub const HAND_BACK_FANS: &str = "--hand-back-fans";

/// What the service runs once the daemon has stopped, however it stopped;
/// answers the exit status. Reaches the EC only where the switch says a curve
/// ran the fans.
pub fn hand_back_after_stop() -> std::process::ExitCode {
    match frameguin_hardware::device::hand_back_fans() {
        Ok(true) => {
            eprintln!("handed the fans back to the EC");
            std::process::ExitCode::SUCCESS
        }
        Ok(false) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("could not hand the fans back to the EC: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use frameguin_contract::{CurvePoint, DeviceError, FanCurve, Platform, ThermalControl};
    use frameguin_hardware::device::thermal::Thermal;
    use frameguin_hardware::testing::{FanWrite, Memory, Vents, mirrors, ready};

    use super::{HAND_BACK_FANS, TICK, tick};

    fn tick_told(refuses: fn(&FanWrite) -> bool) -> (String, Vec<FanWrite>, bool) {
        let vents = Arc::new(Vents::default());
        let store = Arc::new(Memory::default());
        let thermal = Thermal::new(
            vents.clone(),
            &mirrors(&store, None, None),
            Platform::Laptop13ProUltra3,
        )
        .unwrap();
        let points = [(40, 0), (80, 100)]
            .map(|(celsius, percent)| CurvePoint { celsius, percent })
            .to_vec();
        ready(thermal.set_fan_curve(Some(FanCurve { points }))).unwrap();
        vents.fan_writes();
        *vents.refuses.lock().unwrap() = refuses;
        let fans = thermal.fans().unwrap();
        let Err(DeviceError::Failed(told)) = tick(&fans) else {
            panic!("the tick did not fail");
        };
        (told, vents.fan_writes(), fans.curve_active())
    }

    #[test]
    fn a_tick_that_panics_hands_the_fans_back_and_ticks_no_more() {
        let (told, writes, active) = tick_told(|write| match write {
            FanWrite::Rpm(..) => panic!("a write inside framework_lib"),
            FanWrite::Auto(_) => false,
        });
        assert_eq!(writes, [FanWrite::Auto(0)]);
        assert!(!active);
        assert_eq!(
            told,
            "a tick panicked; the fans are back with the EC until the curve is set again"
        );
    }

    #[test]
    fn a_hand_back_refused_after_a_panic_is_told_as_refused() {
        let (told, writes, active) = tick_told(|write| match write {
            FanWrite::Rpm(..) => panic!("a write inside framework_lib"),
            FanWrite::Auto(_) => true,
        });
        assert_eq!(writes, []);
        assert!(active);
        assert!(told.contains("could not be handed back"), "{told}");
    }

    #[test]
    fn the_service_hands_the_fans_back_however_the_daemon_stopped() {
        let service = include_str!("../../data/frameguin-daemon.service.in");
        let stop = format!("ExecStopPost=@LIBEXECDIR@/frameguin-daemon {HAND_BACK_FANS}\n");
        assert!(service.contains(&stop), "{service}");
    }

    #[test]
    fn the_service_kills_a_daemon_that_stops_ticking() {
        let service = include_str!("../../data/frameguin-daemon.service.in");
        let watchdog = service
            .lines()
            .find_map(|line| line.strip_prefix("WatchdogSec="))
            .expect("no WatchdogSec");
        let seconds: u64 = watchdog.parse().unwrap();
        assert!(Duration::from_secs(seconds) >= 10 * TICK, "{watchdog}");
        assert!(!service.contains("NotifyAccess=none"), "{service}");
    }
}
