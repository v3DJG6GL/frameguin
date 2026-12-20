//! The thread a fan curve is followed on, and handing the fans back to the
//! EC when the daemon is told to stop: a curve held by a daemon that is gone
//! would leave the fans at whatever duty it last wrote.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use frameguin_hardware::device::thermal::Fans;
use nix::sys::signal::{SigSet, Signal};

/// How often a curve reads the sensors and writes the fans.
const TICK: Duration = Duration::from_secs(2);

/// Ticks `fans` on a thread of its own — every hardware call blocks, and the
/// bus's executor must not wait on one — stamping the idle clock while a
/// curve is followed, so the daemon does not exit from under it. A failure
/// is logged when it starts and when it ends rather than every tick; a tick
/// that panics hands the fans back to the EC and the next one tries again.
///
/// # Errors
///
/// Where the thread cannot be started. The caller treats that as fatal: a
/// daemon taking a curve it can never tick would leave the fans at the one
/// duty the setter wrote.
pub fn follow(fans: Fans, last_used: Arc<Mutex<Instant>>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("fan curve".into())
        .spawn(move || {
            let mut failing = false;
            loop {
                std::thread::sleep(TICK);
                if !fans.curve_active() {
                    failing = false;
                    continue;
                }
                *last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                let outcome = catch_unwind(AssertUnwindSafe(|| fans.tick())).unwrap_or_else(|_| {
                    let _ = fans.hand_back();
                    Err(frameguin_contract::DeviceError::Failed(
                        "a tick panicked; the fans are back with the EC".into(),
                    ))
                });
                match outcome {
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
            }
        })
        .map(drop)
}

/// Blocks the two signals that ask the daemon to stop, in this thread and
/// every thread it starts after, so [`release_on_stop`] is the one to take
/// them. Called before anything starts a thread.
///
/// # Errors
///
/// Where the signal mask cannot be set, which leaves the signals' default
/// action in place.
pub fn hold_stop_signals() -> nix::Result<SigSet> {
    let mut signals = SigSet::empty();
    signals.add(Signal::SIGTERM);
    signals.add(Signal::SIGINT);
    signals.thread_block()?;
    Ok(signals)
}

/// Waits on its own thread for one of `signals`, hands a followed curve's
/// fans back to the EC, and exits. A fixed duty is left in place: the EC
/// holds it and the mirror answers for it.
///
/// # Errors
///
/// Where the thread cannot be started. The caller treats that as fatal: the
/// signals are held, so nothing else would ever take them.
pub fn release_on_stop(signals: SigSet, fans: Option<Fans>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("stop".into())
        .spawn(move || {
            let signal = signals.wait();
            release(fans.as_ref());
            if let Ok(signal) = signal {
                eprintln!("stopping on {signal}");
            }
            std::process::exit(0);
        })
        .map(drop)
}

/// Hands a followed curve's fans back to the EC for the daemon's exit,
/// logging a refusal: nothing is left to report it to.
pub fn release(fans: Option<&Fans>) {
    if let Some(Err(e)) = fans.map(Fans::release) {
        eprintln!("could not hand the fans back to the EC: {e}");
    }
}
