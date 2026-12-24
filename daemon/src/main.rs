//! System D-Bus daemon exposing privileged Framework laptop controls.
//!
//! Owns io.github.valeronm.Frameguin on the system bus and reaches the
//! machine through `frameguin_hardware`. Setters require the polkit
//! action io.github.valeronm.frameguin.manage. Exits after 5 idle
//! minutes, which the fingerprint blink's switch holds off; D-Bus
//! activation restarts it on demand.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use frameguin_daemon::{fingerprint, root, stop};
use frameguin_hardware::device;
use frameguin_hardware::device::power_led::PowerLed;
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
    let blink = detected.devices.power_led.as_ref().map(PowerLed::blink);
    if let Some(signals) = stop_signals {
        let blink = blink.clone();
        stop::release_on_stop(signals, move || fingerprint::release(blink.as_ref()))?;
    }
    // Started whatever the switch says: it watches the switch, and listens
    // to the reader only once it is on.
    if let Some(blink) = &blink {
        fingerprint::follow(blink.clone(), last_used.clone())?;
    }
    let _conn = zbus::block_on(async move {
        let conn = Connection::system().await?;
        root::serve(&conn, last_used, detected).await?;
        Ok::<_, zbus::Error>(conn)
    })
    // The blink is already following, and a failed start reaches neither
    // the stop thread nor the idle exit.
    .inspect_err(|_| fingerprint::release(blink.as_ref()))?;
    loop {
        std::thread::sleep(Duration::from_mins(1));
        if clock.lock().unwrap().elapsed() > IDLE_EXIT {
            // The blink's switch keeps the clock fresh, so there is nothing
            // to release unless that has failed.
            fingerprint::release(blink.as_ref());
            return Ok(());
        }
    }
}
