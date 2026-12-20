//! System D-Bus daemon exposing privileged Framework laptop controls.
//!
//! Owns io.github.valeronm.Frameguin on the system bus and reaches the
//! machine through `frameguin_hardware`. Setters require the polkit
//! action io.github.valeronm.frameguin.manage. Exits after 5 idle
//! minutes, which a followed fan curve holds off; D-Bus activation
//! restarts it on demand.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use frameguin_daemon::{curve, root, stop};
use frameguin_hardware::device;
use frameguin_hardware::device::thermal::Thermal;
use zbus::Connection;

const IDLE_EXIT: Duration = Duration::from_mins(5);

fn main() -> zbus::Result<()> {
    let last_used = Arc::new(Mutex::new(Instant::now()));
    let clock = last_used.clone();
    let detected = device::detect();
    // Held only once detection is done, so a start hung in it can still be
    // stopped: no thread is there to take the signals before then.
    let stop_signals = stop::hold_stop_signals()
        .inspect_err(|e| eprintln!("could not hold the stop signals: {e}"))
        .ok();
    let fans = detected.devices.thermal.as_ref().map(Thermal::fans);
    if let Some(signals) = stop_signals {
        let fans = fans.clone();
        stop::release_on_stop(signals, move || curve::release(fans.as_ref()))?;
    }
    if let Some(fans) = &fans {
        curve::follow(fans.clone(), last_used.clone())?;
    }
    let _conn = zbus::block_on(async move {
        let conn = Connection::system().await?;
        root::serve(&conn, last_used, detected).await?;
        Ok::<_, zbus::Error>(conn)
    })?;
    loop {
        std::thread::sleep(Duration::from_mins(1));
        if clock.lock().unwrap().elapsed() > IDLE_EXIT {
            // A followed curve keeps the clock fresh, so there is nothing to
            // release unless that has failed.
            curve::release(fans.as_ref());
            return Ok(());
        }
    }
}
