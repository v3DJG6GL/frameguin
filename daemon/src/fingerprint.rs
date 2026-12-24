//! Listening to the fingerprint reader service, and the thread the power
//! LED is blinked on while a reader waits for a finger. A blink is a policy
//! only a running daemon carries out.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use frameguin_contract::DeviceResult;
use frameguin_hardware::blink::{Event, Schedule};
use frameguin_hardware::device::power_led::Blink;
use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::names::BusName;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};
use zbus::{MatchRule, Message};

/// fprintd's name, which only root may own under its bus policy.
const SERVICE: &str = "net.reactivated.Fprint";
const MANAGER: &str = "/net/reactivated/Fprint/Manager";
const MANAGER_INTERFACE: &str = "net.reactivated.Fprint.Manager";
const READERS: &str = "/net/reactivated/Fprint/Device";
const READER_INTERFACE: &str = "net.reactivated.Fprint.Device";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const BUS_DRIVER: &str = "org.freedesktop.DBus";

/// How often the thread looks round while nothing blinks: every event and
/// the switch wake it, but the end of a sleep's pause, with a wait still
/// owed its blink, and an LED whose hand-back was refused are only seen by
/// looking.
const IDLE: Duration = Duration::from_secs(2);

/// How long a connection the bus refused or closed waits before the next.
const RETRY: Duration = Duration::from_secs(30);

/// Drives `blink` on a thread of its own — every phase is a host command
/// that blocks, and the bus's executor must not wait on one — and listens
/// to fprintd from the first time the switch is seen on, stamping the idle
/// clock while it is on so the daemon stays to blink. Once listening, it
/// follows the readers with the switch off too, and a listener reads them
/// whole when it starts, so a wait already open when the switch goes on is
/// blinked for at once. A failure is logged
/// when it starts and when it ends rather than every phase.
///
/// # Errors
///
/// Where the thread cannot be started.
pub fn follow(blink: Blink, last_used: Arc<Mutex<Instant>>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("fingerprint blink".into())
        .spawn(move || {
            let (events, heard) = mpsc::channel();
            let switched = events.clone();
            blink.wake_on_switch(move || {
                let _ = switched.send(Event::Switched);
            });
            let mut listening = false;
            let mut schedule = Schedule::default();
            let mut failing = false;
            loop {
                if blink.enabled() {
                    *last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                    if !listening {
                        listening = start_listening(events.clone());
                    }
                }
                wait(&heard, &mut schedule);
                let outcome = blink.follow(&mut schedule, Instant::now());
                if let Some(line) = news(&mut failing, outcome, &schedule) {
                    eprintln!("{line}");
                }
            }
        })
        .map(drop)
}

/// The journal's line for `outcome`, None where it changes nothing. A look
/// that finds nothing due succeeds too, so only a run under way, its phase
/// taken, ends a failure.
fn news(failing: &mut bool, outcome: DeviceResult<()>, schedule: &Schedule) -> Option<String> {
    match outcome {
        Ok(()) if *failing && schedule.next().is_some() => {
            *failing = false;
            Some("blinking the power LED again".into())
        }
        Err(e) if !*failing => {
            *failing = true;
            Some(format!(
                "could not blink the power LED or hand it back: {e}"
            ))
        }
        _ => None,
    }
}

/// Hands a blinking LED back for the daemon's exit, logging a refusal:
/// nothing is left to report it to.
pub fn release(blink: Option<&Blink>) {
    if let Some(Err(e)) = blink.map(Blink::stop) {
        eprintln!("could not hand the power LED back: {e}");
    }
}

/// Until the schedule's next phase, or [`IDLE`], taking every event heard
/// meanwhile.
fn wait(heard: &Receiver<Event>, schedule: &mut Schedule) {
    let timeout = schedule.next().map_or(IDLE, |next| {
        next.saturating_duration_since(Instant::now()).min(IDLE)
    });
    match heard.recv_timeout(timeout) {
        Ok(event) => schedule.hear(event),
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
    }
    while let Ok(event) = heard.try_recv() {
        schedule.hear(event);
    }
}

/// Answers whether the listener is running; one that could not be started
/// is tried again on the next look at the switch.
fn start_listening(events: Sender<Event>) -> bool {
    std::thread::Builder::new()
        .name("fingerprint listener".into())
        .spawn(move || {
            loop {
                match listen(&events) {
                    Ok(()) => return,
                    Err(e) => eprintln!("could not listen to the fingerprint reader: {e}"),
                }
                if events.send(Event::Restarted).is_err() {
                    return;
                }
                std::thread::sleep(RETRY);
            }
        })
        .inspect_err(|e| eprintln!("could not start listening to the fingerprint reader: {e}"))
        .is_ok()
}

/// Forwards what fprintd's readers say until the blink thread is gone,
/// which is the one way it returns `Ok`.
///
/// Its own connection rather than the daemon's, whose executor must not
/// wait on a blocking read. A match rule naming a well-known sender is
/// held by the bus to the name's owner, but anyone may send a signal
/// straight to this connection, so a signal is taken only from the owner
/// the bus driver last named, and only where it was broadcast. Each owner
/// is asked once what its readers already say, after the match rules are
/// in place so a change in between is heard as a signal, since a wait
/// begun before then announces nothing more until it changes.
fn listen(events: &Sender<Event>) -> zbus::Result<()> {
    let conn = Connection::system()?;
    let messages = MessageIterator::from(&conn);
    let bus = DBusProxy::new(&conn)?;
    bus.add_match_rule(
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVICE)?
            .interface(PROPERTIES_INTERFACE)?
            .member("PropertiesChanged")?
            .path_namespace(READERS)?
            .build(),
    )?;
    bus.add_match_rule(
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS_DRIVER)?
            .interface(BUS_DRIVER)?
            .member("NameOwnerChanged")?
            .arg(0, SERVICE)?
            .build(),
    )?;
    let mut owner = bus
        .get_name_owner(BusName::try_from(SERVICE)?)
        .ok()
        .map(|name| name.to_string());
    if !forward(events, current(&conn, owner.as_deref())) {
        return Ok(());
    }
    for message in messages {
        let Some(event) = heard(&message?, &mut owner) else {
            continue;
        };
        let restarted = event == Event::Restarted;
        if events.send(event).is_err()
            || (restarted && !forward(events, current(&conn, owner.as_deref())))
        {
            return Ok(());
        }
    }
    Err(zbus::Error::Failure("the bus closed the connection".into()))
}

/// Answers whether the blink thread is still there to be sent to; a read
/// that failed leaves the readers to their signals.
fn forward(events: &Sender<Event>, read: zbus::Result<Vec<Event>>) -> bool {
    match read {
        Ok(read) => read.into_iter().all(|event| events.send(event).is_ok()),
        Err(e) => {
            eprintln!("could not read the fingerprint readers' state: {e}");
            true
        }
    }
}

/// What `owner`'s readers say now, nothing where the name has none. Asked
/// of the unique name, which the bus never activates a service for, so a
/// fprintd that exited idle is not started by asking.
fn current(conn: &Connection, owner: Option<&str>) -> zbus::Result<Vec<Event>> {
    let Some(owner) = owner else {
        return Ok(Vec::new());
    };
    let paths: Vec<OwnedObjectPath> = conn
        .call_method(
            Some(owner),
            MANAGER,
            Some(MANAGER_INTERFACE),
            "GetDevices",
            &(),
        )?
        .body()
        .deserialize()?;
    let mut read = Vec::new();
    for path in paths.iter().filter(|path| is_reader(path)) {
        let properties: HashMap<String, OwnedValue> = conn
            .call_method(
                Some(owner),
                path.as_str(),
                Some(PROPERTIES_INTERFACE),
                "GetAll",
                &READER_INTERFACE,
            )?
            .body()
            .deserialize()?;
        read.extend(reader(path, &properties));
    }
    Ok(read)
}

/// What `message` says of the readers, None where it is not a broadcast
/// from whoever is entitled to say it.
fn heard(message: &Message, owner: &mut Option<String>) -> Option<Event> {
    let header = message.header();
    if header.message_type() != Type::Signal || header.destination().is_some() {
        return None;
    }
    let sender = header.sender()?.as_str();
    let member = header.member()?.as_str();
    if sender == BUS_DRIVER && member == "NameOwnerChanged" {
        let (name, _, new): (String, String, String) = message.body().deserialize().ok()?;
        if name != SERVICE {
            return None;
        }
        *owner = Some(new).filter(|new| !new.is_empty());
        return Some(Event::Restarted);
    }
    let path = header.path()?;
    if owner.as_deref() != Some(sender) || member != "PropertiesChanged" || !is_reader(path) {
        return None;
    }
    let (interface, changed, _): (String, HashMap<String, OwnedValue>, Vec<String>) =
        message.body().deserialize().ok()?;
    if interface != READER_INTERFACE {
        return None;
    }
    reader(path, &changed)
}

/// What `properties` say of the reader at `path`, None where they carry
/// neither flag.
fn reader(path: &ObjectPath<'_>, properties: &HashMap<String, OwnedValue>) -> Option<Event> {
    let flag = |name: &str| {
        properties
            .get(name)
            .and_then(|value| bool::try_from(value).ok())
    };
    let (finger_needed, finger_present) = (flag("finger-needed"), flag("finger-present"));
    (finger_needed.is_some() || finger_present.is_some()).then(|| Event::Reader {
        path: path.to_string(),
        finger_needed,
        finger_present,
    })
}

fn is_reader(path: &ObjectPath<'_>) -> bool {
    path.as_str()
        .strip_prefix(READERS)
        .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    use frameguin_contract::PowerLedControl;
    use frameguin_hardware::blink::{Event, PHASE, Schedule};
    use frameguin_hardware::device::power_led::PowerLed;
    use frameguin_hardware::testing::{LedEc, Leds, Memory, Refusals, mirrors, ready};
    use zbus::Message;
    use zbus::zvariant::{ObjectPath, OwnedValue, Value};

    use super::{BUS_DRIVER, SERVICE, heard, news, reader};

    const OWNER: &str = ":1.42";
    const READER: &str = "/net/reactivated/Fprint/Device/0";

    fn changed(sender: &str, path: &str, needed: bool) -> Message {
        let mut properties = HashMap::new();
        properties.insert("finger-needed", Value::from(needed));
        Message::signal(path, "org.freedesktop.DBus.Properties", "PropertiesChanged")
            .unwrap()
            .sender(sender)
            .unwrap()
            .build(&(
                "net.reactivated.Fprint.Device",
                properties,
                Vec::<String>::new(),
            ))
            .unwrap()
    }

    fn owner_changed(new: &str) -> Message {
        Message::signal("/org/freedesktop/DBus", BUS_DRIVER, "NameOwnerChanged")
            .unwrap()
            .sender(BUS_DRIVER)
            .unwrap()
            .build(&(SERVICE, OWNER, new))
            .unwrap()
    }

    #[test]
    fn a_reader_waiting_is_heard_from_the_services_owner() {
        let mut owner = Some(OWNER.to_owned());
        assert_eq!(
            heard(&changed(OWNER, READER, true), &mut owner),
            Some(Event::Reader {
                path: READER.into(),
                finger_needed: Some(true),
                finger_present: None,
            })
        );
    }

    #[test]
    fn a_signal_from_anyone_else_or_sent_to_this_connection_alone_is_ignored() {
        let mut owner = Some(OWNER.to_owned());
        assert_eq!(heard(&changed(":1.99", READER, true), &mut owner), None);
        let unicast = Message::signal(
            READER,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
        )
        .unwrap()
        .sender(OWNER)
        .unwrap()
        .destination(":1.7")
        .unwrap()
        .build(&(
            "net.reactivated.Fprint.Device",
            HashMap::from([("finger-needed", Value::from(true))]),
            Vec::<String>::new(),
        ))
        .unwrap();
        assert_eq!(heard(&unicast, &mut owner), None);
        assert_eq!(
            heard(
                &changed(OWNER, "/net/reactivated/Fprint/Manager", true),
                &mut owner
            ),
            None
        );
    }

    #[test]
    fn the_service_changing_owner_ends_every_wait_and_names_whom_to_believe() {
        let mut owner = None;
        assert_eq!(
            heard(&owner_changed(":1.50"), &mut owner),
            Some(Event::Restarted)
        );
        assert_eq!(owner.as_deref(), Some(":1.50"));
        assert_eq!(
            heard(&owner_changed(""), &mut owner),
            Some(Event::Restarted)
        );
        assert_eq!(owner, None);
    }

    fn reading(finger_present: bool) -> Event {
        Event::Reader {
            path: READER.into(),
            finger_needed: Some(true),
            finger_present: Some(finger_present),
        }
    }

    #[test]
    fn a_failure_is_over_only_once_the_led_blinks_again() {
        let refusing = Arc::new(Refusals::default());
        let leds = Leds {
            refusing: refusing.clone(),
            ..Leds::default()
        };
        let mirrors = mirrors(&Arc::new(Memory::default()), None, None);
        let led = PowerLed::new(Arc::new(LedEc::default()), Box::new(leds), true, &mirrors);
        ready(led.set_fingerprint_blink(true)).unwrap();
        let (blink, t0) = (led.blink(), Instant::now());
        let (mut schedule, mut failing) = (Schedule::default(), false);
        let mut look = |schedule: &mut Schedule, now| {
            let outcome = blink.follow(schedule, now);
            news(&mut failing, outcome, schedule)
        };
        refusing.flash.store(true, Ordering::Relaxed);
        schedule.hear(reading(false));
        assert_eq!(
            look(&mut schedule, t0).as_deref(),
            Some("could not blink the power LED or hand it back: trigger: permission denied")
        );
        assert_eq!(look(&mut schedule, t0 + PHASE), None);
        refusing.flash.store(false, Ordering::Relaxed);
        schedule.hear(reading(true));
        assert_eq!(look(&mut schedule, t0 + PHASE * 2), None);
        schedule.hear(reading(false));
        assert_eq!(
            look(&mut schedule, t0 + PHASE * 3).as_deref(),
            Some("blinking the power LED again")
        );
        assert_eq!(look(&mut schedule, t0 + PHASE * 4), None);
    }

    #[test]
    fn a_reader_read_whole_says_both_flags() {
        let properties = HashMap::from([
            (
                "name".to_owned(),
                OwnedValue::try_from(Value::from("Goodix")).unwrap(),
            ),
            ("finger-needed".to_owned(), OwnedValue::from(true)),
            ("finger-present".to_owned(), OwnedValue::from(false)),
            ("num-enroll-stages".to_owned(), OwnedValue::from(8_i32)),
        ]);
        assert_eq!(
            reader(&ObjectPath::try_from(READER).unwrap(), &properties),
            Some(Event::Reader {
                path: READER.into(),
                finger_needed: Some(true),
                finger_present: Some(false),
            })
        );
    }

    #[test]
    fn properties_without_either_flag_say_nothing() {
        let properties = HashMap::from([(
            "scan-type".to_owned(),
            OwnedValue::try_from(Value::from("press")).unwrap(),
        )]);
        assert_eq!(
            reader(&ObjectPath::try_from(READER).unwrap(), &properties),
            None
        );
    }
}
