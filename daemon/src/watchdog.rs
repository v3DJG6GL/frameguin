//! The keep-alive systemd's watchdog waits on, so a daemon that hangs
//! without exiting is killed and its service's stop runs as for a crash.
//! Which thread sends it is the caller's: a hung daemon must stop sending.
//! systemd times it on the monotonic clock, which a sleep stops as it stops
//! the sender's own, so a resume finds no deadline passed.

use std::ffi::OsStr;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::Duration;

const KEEP_ALIVE: &[u8] = b"WATCHDOG=1";

/// Where the keep-alive is sent, and how long systemd waits for the next.
pub struct Watchdog {
    socket: UnixDatagram,
    to: SocketAddr,
    interval: Duration,
}

impl Watchdog {
    /// The watchdog systemd asked this process for, None where it asked for
    /// none; one asked for and unreachable is logged, systemd killing the
    /// daemon at its first deadline.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let usec = std::env::var("WATCHDOG_USEC").ok();
        let pid = std::env::var("WATCHDOG_PID").ok();
        let interval = asked(usec.as_deref(), pid.as_deref(), std::process::id())?;
        let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
            eprintln!("systemd asked for a watchdog and gave no NOTIFY_SOCKET to answer it on");
            return None;
        };
        Self::new(&socket, interval)
            .inspect_err(|e| eprintln!("could not reach systemd's watchdog: {e}"))
            .ok()
    }

    fn new(socket: &OsStr, interval: Duration) -> io::Result<Self> {
        Ok(Self {
            socket: UnixDatagram::unbound()?,
            to: address(socket)?,
            interval,
        })
    }

    /// One keep-alive; a send that fails is left to the deadline, which is
    /// what a daemon unable to reach systemd should meet.
    pub fn pet(&self) {
        let _ = self.socket.send_to_addr(KEEP_ALIVE, &self.to);
    }
}

/// Pets `watchdog` on a thread of its own at half its interval, for a daemon
/// with no curve to follow, which no hang can leave holding a fan.
///
/// # Errors
///
/// Where the thread cannot be started, which systemd's deadline would find.
pub fn keep_alive(watchdog: Watchdog) -> io::Result<()> {
    std::thread::Builder::new()
        .name("watchdog".into())
        .spawn(move || {
            loop {
                watchdog.pet();
                std::thread::sleep(watchdog.interval / 2);
            }
        })
        .map(drop)
}

/// The interval `sd_watchdog_enabled(3)` reads from `WATCHDOG_USEC`, None
/// where it is unset, unreadable or zero, or where `WATCHDOG_PID` names
/// another process.
fn asked(usec: Option<&str>, pid: Option<&str>, own: u32) -> Option<Duration> {
    if pid.is_some_and(|pid| pid.parse() != Ok(own)) {
        return None;
    }
    let usec = usec?
        .parse()
        .ok()
        .filter(|&usec| usec > 0 && usec < u64::MAX)?;
    Some(Duration::from_micros(usec))
}

/// `NOTIFY_SOCKET`'s address: a leading `@` names an abstract socket, a
/// leading `/` a path.
fn address(socket: &OsStr) -> io::Result<SocketAddr> {
    match socket.as_bytes() {
        [b'@', name @ ..] => SocketAddr::from_abstract_name(name),
        [b'/', ..] => SocketAddr::from_pathname(socket),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "NOTIFY_SOCKET {} is neither a path nor abstract",
                socket.display()
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    use std::path::Path;
    use std::time::Duration;

    use super::{KEEP_ALIVE, Watchdog, address, asked};

    const OWN: u32 = 4242;

    #[test]
    fn the_interval_is_read_from_watchdog_usec() {
        assert_eq!(
            asked(Some("30000000"), None, OWN),
            Some(Duration::from_secs(30))
        );
    }

    #[test]
    fn no_interval_means_no_watchdog() {
        assert_eq!(asked(None, None, OWN), None);
        assert_eq!(asked(Some("0"), None, OWN), None);
        assert_eq!(asked(Some("thirty"), None, OWN), None);
        assert_eq!(asked(Some(&u64::MAX.to_string()), None, OWN), None);
    }

    #[test]
    fn a_watchdog_pid_must_be_this_process() {
        assert_eq!(
            asked(Some("30000000"), Some("4242"), OWN),
            Some(Duration::from_secs(30))
        );
        assert_eq!(asked(Some("30000000"), Some("1"), OWN), None);
        assert_eq!(asked(Some("30000000"), Some("main"), OWN), None);
    }

    #[test]
    fn an_at_sign_names_an_abstract_socket() {
        let to = address(OsStr::new("@/org/freedesktop/systemd1/notify")).unwrap();
        assert_eq!(
            to.as_abstract_name(),
            Some(&b"/org/freedesktop/systemd1/notify"[..])
        );
    }

    #[test]
    fn a_slash_names_a_path() {
        let to = address(OsStr::new("/run/systemd/notify")).unwrap();
        assert_eq!(to.as_pathname(), Some(Path::new("/run/systemd/notify")));
    }

    #[test]
    fn anything_else_is_refused() {
        assert!(address(OsStr::new("run/systemd/notify")).is_err());
        assert!(address(OsStr::new("")).is_err());
    }

    fn received(listener: &UnixDatagram, socket: &OsStr) -> Vec<u8> {
        Watchdog::new(socket, Duration::from_secs(30))
            .unwrap()
            .pet();
        let mut buf = [0; 64];
        let len = listener.recv(&mut buf).unwrap();
        buf[..len].to_vec()
    }

    #[test]
    fn a_pet_sends_the_keep_alive_to_an_abstract_socket() {
        let name = format!("frameguin-watchdog-test-{}", std::process::id());
        let listener =
            UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
        assert_eq!(
            received(&listener, OsStr::new(&format!("@{name}"))),
            KEEP_ALIVE
        );
    }

    #[test]
    fn a_pet_sends_the_keep_alive_to_a_path() {
        let path = std::env::temp_dir().join(format!(
            "frameguin-watchdog-test-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let listener = UnixDatagram::bind(&path).unwrap();
        let got = received(&listener, path.as_os_str());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(got, KEEP_ALIVE);
    }
}
