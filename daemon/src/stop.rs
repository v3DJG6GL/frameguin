//! Taking the signals that ask the daemon to stop, so what it carries out
//! itself — a followed curve, a blink — is handed back before it exits.

use nix::sys::signal::{SigSet, Signal};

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

/// Waits on its own thread for one of `signals`, runs `release`, and exits.
///
/// # Errors
///
/// Where the thread cannot be started. The caller treats that as fatal: the
/// signals are held, so nothing else would ever take them.
pub fn release_on_stop(
    signals: SigSet,
    release: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("stop".into())
        .spawn(move || {
            let signal = signals.wait();
            release();
            if let Ok(signal) = signal {
                eprintln!("stopping on {signal}");
            }
            std::process::exit(0);
        })
        .map(drop)
}
