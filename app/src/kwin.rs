//! Brings the main window back to where the user left it, in a Plasma session
//! on Wayland.
//!
//! Wayland neither tells an app where its window is nor lets it choose, so a
//! small script inside `KWin` does both: it reports where a drag ended and puts
//! the window there as it opens. `KWin` already has the session management
//! protocol that does this without help. Once GTK offers it to apps, this
//! module, its directory and its calls in `main.rs` can go.

mod spot;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use std::{fs, io};

use adw::prelude::*;
use async_lock::Mutex;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib::{self, variant::ToVariant};

use crate::APP_ID;
use spot::{Spot, script};

const PATH: &str = "/io/github/valeronm/Frameguin/KWin";
const INTERFACE: &str = "io.github.valeronm.Frameguin.KWin";
const INTROSPECTION: &str = r#"<node><interface name="io.github.valeronm.Frameguin.KWin">
<method name="Ready"/>
<method name="Moved">
<arg type="s" name="output"/><arg type="s" name="monitor"/><arg type="s" name="x"/><arg type="s" name="y"/>
</method>
</interface></node>"#;

/// How long the window waits for a `KWin` that does not answer. One that does
/// takes a few milliseconds.
const PATIENCE: Duration = Duration::from_millis(300);

pub(crate) struct Keeper {
    bus: gio::DBusConnection,
    saved: Rc<Saved>,
    ready: async_channel::Receiver<()>,
    /// Held while a script is replaced, `KWin` keeping one per name.
    loading: Mutex<()>,
}

impl Keeper {
    /// None in any session but Plasma's on Wayland, where the window opens
    /// wherever the desktop puts it.
    pub(crate) fn new(app: &adw::Application) -> Option<Self> {
        let wayland = gdk::Display::default()?.type_().name() == "GdkWaylandDisplay";
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if !wayland || !desktop.split(':').any(|name| name == "KDE") {
            return None;
        }
        let bus = app.dbus_connection()?;
        let saved = Rc::new(Saved::load());
        let (loaded, ready) = async_channel::bounded(1);
        let listening = listen(&bus, saved.clone(), loaded);
        listening
            .inspect_err(|e| eprintln!("the window's position is not kept: {e}"))
            .ok()?;
        Some(Self {
            bus,
            saved,
            ready,
            loading: Mutex::new(()),
        })
    }

    /// To be awaited before the window is mapped. A script is loaded for each
    /// time it opens, so it always knows the last spot, and one that `KWin` lost
    /// is back.
    pub(crate) async fn prepare(&self, from_icon: bool) {
        let _loading = self.loading.lock().await;
        let loaded = glib::future_with_timeout(PATIENCE, self.load(from_icon)).await;
        match loaded {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("KWin did not take the window's position: {e}"),
            Err(_) => eprintln!("KWin did not take the window's position in time"),
        }
    }

    async fn load(&self, from_icon: bool) -> Result<(), glib::Error> {
        let service = self.bus.unique_name().unwrap_or_default();
        let file = ScriptFile::write(&script(
            &service,
            self.saved.spot.borrow().as_ref(),
            from_icon,
        ))
        .map_err(|e| glib::Error::new(gio::IOErrorEnum::Failed, &e.to_string()))?;
        let path = file.0.to_string_lossy();
        self.ask("unloadScript", &(APP_ID,).to_variant()).await?;
        self.ask("loadScript", &(&*path, APP_ID).to_variant())
            .await?;
        // Whatever a script given up on still sent has arrived by now.
        while self.ready.try_recv().is_ok() {}
        // Not the script's own `run`: its path carries a number KWin gives out
        // twice once a script loaded earlier is gone.
        self.ask("start", &().to_variant()).await?;
        let _ = self.ready.recv().await;
        Ok(())
    }

    async fn ask(&self, method: &str, arguments: &glib::Variant) -> Result<(), glib::Error> {
        self.bus
            .call_future(
                Some("org.kde.KWin"),
                "/Scripting",
                "org.kde.kwin.Scripting",
                method,
                Some(arguments),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await
            .map(|_| ())
    }

    /// Takes the script out of `KWin` as the app exits. A crash leaves it, with
    /// no window of that process to act on, until the next start replaces it.
    pub(crate) fn unload(&self) {
        self.bus.call(
            Some("org.kde.KWin"),
            "/Scripting",
            "org.kde.kwin.Scripting",
            "unloadScript",
            Some(&(APP_ID,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
            gio::Cancellable::NONE,
            |_| {},
        );
        let _ = self.bus.flush_sync(gio::Cancellable::NONE);
    }
}

fn listen(
    bus: &gio::DBusConnection,
    saved: Rc<Saved>,
    loaded: async_channel::Sender<()>,
) -> Result<gio::RegistrationId, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(INTROSPECTION)?;
    let interface = node
        .lookup_interface(INTERFACE)
        .expect("the introspection declares it");
    bus.register_object(PATH, &interface)
        .method_call(move |_, _, _, _, method, arguments, invocation| {
            if method == "Ready" {
                let _ = loaded.try_send(());
            } else if let Some((output, monitor, x, y)) =
                arguments.get::<(String, String, String, String)>()
                && let Some(spot) = Spot::parse(&output, &monitor, &x, &y)
            {
                saved.keep(spot);
            }
            invocation.return_value(None);
        })
        .build()
}

/// Where `KWin` reads the script from, for as long as it takes to.
struct ScriptFile(PathBuf);

impl ScriptFile {
    fn write(script: &str) -> io::Result<Self> {
        let path = glib::user_runtime_dir().join(format!("{APP_ID}.kwin.js"));
        fs::write(&path, script)?;
        Ok(Self(path))
    }
}

impl Drop for ScriptFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct Saved {
    path: PathBuf,
    spot: RefCell<Option<Spot>>,
}

impl Saved {
    fn load() -> Self {
        Self::at(glib::user_config_dir().join("frameguin/window.ini"))
    }

    /// A file that is missing or unreadable holds no spot.
    fn at(path: PathBuf) -> Self {
        let file = glib::KeyFile::new();
        let _ = file.load_from_file(&path, glib::KeyFileFlags::NONE);
        Self {
            path,
            spot: RefCell::new(Spot::read(&file)),
        }
    }

    /// A failure to save is logged: the spot holds for this run anyway.
    fn keep(&self, spot: Spot) {
        let file = glib::KeyFile::new();
        spot.write(&file);
        self.spot.replace(Some(spot));
        let directory = self.path.parent().map_or(Ok(()), fs::create_dir_all);
        let saved =
            directory.and_then(|()| file.save_to_file(&self.path).map_err(io::Error::other));
        if let Err(e) = saved {
            eprintln!("could not save the window's position: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Saved, Spot};

    #[test]
    fn a_kept_spot_is_known_in_the_next_run() {
        let directory =
            std::env::temp_dir().join(format!("frameguin-window-{}", std::process::id()));
        let path = directory.join("frameguin/window.ini");
        let first = Saved::at(path.clone());
        assert_eq!(*first.spot.borrow(), None);
        let spot = Spot::parse("DP-3", "Desk", "12.5", "-3");
        first.keep(spot.clone().unwrap());
        let next = Saved::at(path);
        assert_eq!(*first.spot.borrow(), spot);
        assert_eq!(*next.spot.borrow(), spot);
        let _ = fs::remove_dir_all(directory);
    }
}
