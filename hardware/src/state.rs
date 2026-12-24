//! The store for what cannot be read back, for what was asked for, for
//! factory values a write replaces, and for the daemon's own settings.
//!
//! The haptic touchpad ACKs `GET_FEATURE` with zeros, the charge current
//! limit has no readback in any command version, and the touch panel's own
//! enable command asks for no reply, so what was written is only knowable
//! from a mirror. One file, keyed: a mirror is two lines, `<key>` for the
//! value and `<key>_evidence` for what proves the holder still has it, a
//! wanted value one line under its own prefix, read and written through
//! [`Store`], so a key another version wrote is carried across a save
//! rather than dropped, and a key this version does not know costs nothing
//! but the line.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use frameguin_contract::{DeviceError, DeviceResult};

const STATE_FILE: &str = "/var/lib/frameguin/state";

/// Where a device keeps what it cannot read back, what it was asked for and
/// the factory values it overwrites.
/// A `None` value removes the key, for a mirror whose presence is the whole
/// of its claim.
pub(crate) trait Store: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: Option<String>);
    /// For what must be kept before the hardware is written: an error where
    /// it could not be, with what was held left as it was.
    fn save(&self, key: &str, value: String) -> DeviceResult<()>;
    /// The wanted values are dropped as a set, so a device absent this run
    /// loses its record with the rest.
    fn drop_prefix(&self, prefix: &str);
}

/// A value the store can keep and name again. What the store cannot name
/// is refused here.
pub(crate) trait Stored: Sized + Send {
    fn from_stored(value: &str) -> Option<Self>;
    fn stored(&self) -> String;

    fn load(store: &dyn Store, key: &str) -> Option<Self> {
        store.get(key).and_then(|v| Self::from_stored(&v))
    }
}

/// A value the daemon keeps for itself under one key: a policy it carries
/// out, or a note of its own work, rather than a claim about the hardware
/// or a value to write back — so no lifetime ends it and no switch drops it.
pub(crate) struct Setting<V> {
    store: Arc<dyn Store>,
    key: &'static str,
    value: PhantomData<V>,
}

impl<V: Stored> Setting<V> {
    pub(crate) fn new(store: Arc<dyn Store>, key: &'static str) -> Self {
        Self {
            store,
            key,
            value: PhantomData,
        }
    }

    pub(crate) fn current(&self) -> Option<V> {
        V::load(self.store.as_ref(), self.key)
    }

    pub(crate) fn set(&self, value: Option<&V>) {
        self.store.set(self.key, value.map(Stored::stored));
    }

    /// [`Store::save`], for a record that has to be on disk before the
    /// hardware is written.
    pub(crate) fn save(&self, value: &V) -> DeviceResult<()> {
        self.store.save(self.key, value.stored())
    }
}

macro_rules! stored_by_parsing {
    ($($t:ty),*) => {$(
        impl Stored for $t {
            fn from_stored(value: &str) -> Option<Self> {
                value.parse().ok()
            }

            fn stored(&self) -> String {
                self.to_string()
            }
        }
    )*};
}

stored_by_parsing!(NonZeroU32, bool, u8, i16);

/// The state file, held whole and written whole on every change.
pub(crate) struct StateFile {
    path: PathBuf,
    entries: Mutex<BTreeMap<String, String>>,
}

impl StateFile {
    /// A missing or unreadable file is an empty store: every mirror then
    /// answers its default until the first write, which on a machine whose
    /// touchpad was already changed by other means is a misreport nothing
    /// can avoid, the hardware being unreadable.
    pub(crate) fn load() -> Self {
        Self::at(PathBuf::from(STATE_FILE))
    }

    fn at(path: PathBuf) -> Self {
        let entries = std::fs::read_to_string(&path).map_or_default(|content| parse(&content));
        Self {
            path,
            entries: Mutex::new(entries),
        }
    }
}

fn parse(content: &str) -> BTreeMap<String, String> {
    content
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.trim().to_owned()))
        .collect()
}

/// What a `set` means to the map, spelled once for every store over one;
/// answers whether the map moved.
pub(crate) fn apply(
    entries: &mut BTreeMap<String, String>,
    key: &str,
    value: Option<String>,
) -> bool {
    match (entries.get_mut(key), value) {
        (Some(held), Some(value)) if *held == value => false,
        (Some(held), Some(value)) => {
            *held = value;
            true
        }
        (None, Some(value)) => {
            entries.insert(key.to_owned(), value);
            true
        }
        (_, None) => entries.remove(key).is_some(),
    }
}

/// Answers whether the map moved, as [`apply`] does.
pub(crate) fn drop_prefix(entries: &mut BTreeMap<String, String>, prefix: &str) -> bool {
    let before = entries.len();
    entries.retain(|key, _| !key.starts_with(prefix));
    entries.len() != before
}

fn render(entries: &BTreeMap<String, String>) -> String {
    use std::fmt::Write;
    entries.iter().fold(String::new(), |mut out, (key, value)| {
        let _ = writeln!(out, "{key}={value}");
        out
    })
}

impl Store for StateFile {
    fn get(&self, key: &str) -> Option<String> {
        self.entries.lock().unwrap().get(key).cloned()
    }

    fn set(&self, key: &str, value: Option<String>) {
        self.change(|entries| apply(entries, key, value));
    }

    fn save(&self, key: &str, value: String) -> DeviceResult<()> {
        let mut held = self.entries.lock().unwrap();
        let mut next = held.clone();
        apply(&mut next, key, Some(value));
        persist(&self.path, &render(&next))
            .and_then(|()| sync_rename(&self.path))
            .map_err(|e| DeviceError::Failed(format!("the state could not be saved: {e}")))?;
        *held = next;
        Ok(())
    }

    fn drop_prefix(&self, prefix: &str) {
        self.change(|entries| drop_prefix(entries, prefix));
    }
}

impl StateFile {
    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, String>) -> bool) {
        let mut entries = self.entries.lock().unwrap();
        if !change(&mut entries) {
            return;
        }
        if let Err(e) = persist(&self.path, &render(&entries)) {
            eprintln!("failed to persist state: {e}");
        }
    }
}

// The directory is provisioned by StateDirectory= in the systemd unit. A
// power loss mid-write leaves the previous file whole.
fn persist(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    let staged = path.with_extension("new");
    let mut file = std::fs::File::create(&staged)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(staged, path)
}

/// Without this a power loss can undo the rename after a caller has acted on
/// the save.
fn sync_rename(path: &Path) -> std::io::Result<()> {
    match path.parent() {
        Some(directory) => std::fs::File::open(directory)?.sync_all(),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{STATE_FILE, StateFile, Store, parse, render};

    #[test]
    fn the_uninstaller_looks_in_the_state_file() {
        let uninstaller = include_str!("../../install.sh");
        let (directory, file) = STATE_FILE.rsplit_once('/').unwrap();
        assert!(uninstaller.contains(&format!("state={directory}\n")));
        assert!(uninstaller.contains(&format!("\"$state/{file}\"")));
    }

    #[test]
    fn a_save_that_fails_leaves_what_was_held() {
        let file = StateFile::at(PathBuf::from("/nonexistent/frameguin/state"));
        file.set("held", Some("1".into()));
        assert!(file.save("held", "2".into()).is_err());
        assert_eq!(file.get("held").as_deref(), Some("1"));
    }

    #[test]
    fn a_file_round_trips_with_its_unknown_keys() {
        let content = "click_force=2\nsomething_newer=yes\n";
        assert_eq!(render(&parse(content)), content);
    }

    #[test]
    fn a_line_without_a_separator_is_skipped() {
        assert!(parse("garbage\n").is_empty());
    }
}
