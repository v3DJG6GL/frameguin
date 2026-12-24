//! System D-Bus daemon exposing privileged Framework laptop controls.
//!
//! Owns io.github.valeronm.Frameguin on the system bus and reaches the
//! machine through `frameguin_hardware`. Setters require the polkit
//! action io.github.valeronm.frameguin.manage. Exits after 5 idle
//! minutes, which a followed fan curve and the fingerprint blink's switch
//! hold off; D-Bus activation restarts it on demand. Answers systemd's
//! watchdog where its service asks for one. With
//! `--hand-back-fans` it serves nothing and hands the fans back to the EC
//! where a curve ran them, for its service to run once it has stopped.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use frameguin_daemon::watchdog::{self, Watchdog};
use frameguin_daemon::{curve, fingerprint, root, stop};
use frameguin_hardware::device;
use frameguin_hardware::device::power_led::PowerLed;
use frameguin_hardware::device::thermal::Thermal;
use zbus::Connection;

const IDLE_EXIT: Duration = Duration::from_mins(5);

fn main() -> std::process::ExitCode {
    // The one option: anything else starts the daemon, as D-Bus activation
    // does.
    if std::env::args().nth(1).as_deref() == Some(curve::HAND_BACK_FANS) {
        return curve::hand_back_after_stop();
    }
    match serve() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn serve() -> zbus::Result<()> {
    let last_used = Arc::new(Mutex::new(Instant::now()));
    let clock = last_used.clone();
    let detected = device::detect();
    // Held only once detection is done, so a start hung in it can still be
    // stopped: no thread is there to take the signals before then.
    let stop_signals = stop::hold_stop_signals()
        .inspect_err(|e| eprintln!("could not hold the stop signals: {e}"))
        .ok();
    let blink = detected.devices.power_led.as_ref().map(PowerLed::blink);
    let fans = detected.devices.thermal.as_ref().and_then(Thermal::fans);
    if let Some(signals) = stop_signals {
        let (blink, fans) = (blink.clone(), fans.clone());
        stop::release_on_stop(signals, move || {
            curve::release(fans.as_ref());
            fingerprint::release(blink.as_ref());
        })?;
    }
    // Petted by the curve's thread where there is one, which a hang leaving
    // a fan at a stale speed would stop.
    let watchdog = Watchdog::from_env();
    if let Some(fans) = &fans {
        curve::follow(fans.clone(), last_used.clone(), watchdog)?;
    } else if let Some(watchdog) = watchdog {
        watchdog::keep_alive(watchdog)?;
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
    // The curve and the blink are already following, and a failed start
    // reaches neither the stop thread nor the idle exit.
    .inspect_err(|_| {
        curve::release(fans.as_ref());
        fingerprint::release(blink.as_ref());
    })?;
    loop {
        std::thread::sleep(Duration::from_mins(1));
        if clock.lock().unwrap().elapsed() > IDLE_EXIT {
            // A curve and the blink's switch keep the clock fresh, so there
            // is nothing to release unless that has failed.
            curve::release(fans.as_ref());
            fingerprint::release(blink.as_ref());
            return Ok(());
        }
    }
}
