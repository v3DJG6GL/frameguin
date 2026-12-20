//! The thread a fan curve is followed on.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use frameguin_hardware::device::thermal::Fans;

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
