//! The question asked before something is turned off whose loss the user may
//! not expect — the firmware's own fan logic among them — and which of those
//! questions the user has hidden.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use adw::prelude::*;
use frameguin_model::deck::DeckLoad;
use frameguin_modelview::chassis::force_off_warning;
use gtk4 as gtk;

use crate::settings::Settings;
use crate::synced::Guard;

const GROUP: &str = "hidden-confirmations";

#[derive(Clone, Copy)]
pub(crate) enum TurnOff {
    PowerLed,
    ChargingLed,
    Port,
    Deck(Option<DeckLoad>),
    /// The firmware's fan logic, which a Frameguin fan curve takes over from.
    FirmwareFan,
}

impl TurnOff {
    fn key(self) -> &'static str {
        match self {
            Self::PowerLed => "power-led",
            Self::ChargingLed => "charging-led",
            Self::Port => "port",
            Self::Deck(_) => "deck",
            Self::FirmwareFan => "fan-curve",
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::PowerLed => "Turn the Power Button LED Off?",
            Self::ChargingLed => "Turn the Charging LED Off?",
            Self::Port => "Turn This Port Off?",
            Self::Deck(_) => "Turn the Input Deck Off?",
            Self::FirmwareFan => "Use a Frameguin Fan Curve?",
        }
    }

    fn response(self) -> &'static str {
        match self {
            Self::FirmwareFan => "_Use Curve",
            Self::PowerLed | Self::ChargingLed | Self::Port | Self::Deck(_) => "_Turn Off",
        }
    }

    fn warning(self) -> &'static str {
        match self {
            Self::PowerLed => "The button no longer shows whether the computer is on or asleep.",
            Self::ChargingLed => {
                "It also stops showing battery and fault warnings, which appear nowhere else."
            }
            Self::Port => {
                "Anything plugged into it loses power and data. The port stays off, even after \
                 a restart, until you turn it back on here."
            }
            Self::Deck(load) => force_off_warning(load),
            Self::FirmwareFan => {
                "The firmware stops adjusting the fan, and Frameguin sets its speed instead. If \
                 Frameguin stops working, the fan may stay at its last speed. A curve that is \
                 too low can make the laptop slow down or switch itself off."
            }
        }
    }
}

type Changed = dyn Fn(bool);

pub(crate) struct Confirmations {
    settings: Rc<Settings>,
    changed: RefCell<Option<Box<Changed>>>,
}

impl Confirmations {
    pub(crate) fn new(settings: Rc<Settings>) -> Self {
        Self {
            settings,
            changed: RefCell::default(),
        }
    }

    /// Whether to go on with turning `what` off. `failed` takes what was
    /// attempted and the error where hiding the question could not be
    /// recorded, which holds for this run anyway.
    pub(crate) async fn ask(
        &self,
        guard: &Guard,
        widget: &impl IsA<gtk::Widget>,
        what: TurnOff,
        failed: impl FnOnce(&str, io::Error),
    ) -> bool {
        const TURN_OFF: &str = "off";
        const CANCEL: &str = "cancel";
        if self.hidden(what) {
            return true;
        }
        let dialog = adw::AlertDialog::new(Some(what.heading()), Some(what.warning()));
        dialog.add_responses(&[(CANCEL, "_Cancel"), (TURN_OFF, what.response())]);
        dialog.set_response_appearance(TURN_OFF, adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some(CANCEL));
        dialog.set_close_response(CANCEL);
        let hide = gtk::CheckButton::with_mnemonic("_Don't ask again");
        hide.set_halign(gtk::Align::Center);
        dialog.set_extra_child(Some(&hide));
        let question = async { dialog.choose_future(Some(widget)).await == TURN_OFF };
        let confirmed = guard.asking(widget, question).await;
        if confirmed
            && hide.is_active()
            && let Err(e) = self.hide(what)
        {
            failed("Hiding a confirmation", e);
        }
        confirmed
    }

    fn hidden(&self, what: TurnOff) -> bool {
        self.settings
            .file()
            .boolean(GROUP, what.key())
            .unwrap_or(false)
    }

    fn hide(&self, what: TurnOff) -> io::Result<()> {
        self.settings.file().set_boolean(GROUP, what.key(), true);
        self.save()
    }

    /// Has every question asked again.
    pub(crate) fn reset(&self) -> io::Result<()> {
        // Fails only where nothing is hidden.
        let _ = self.settings.file().remove_group(GROUP);
        self.save()
    }

    /// Calls `changed` with whether any question is hidden, now and on every
    /// change, in place of the last one given.
    pub(crate) fn watch(&self, changed: impl Fn(bool) + 'static) {
        changed(self.settings.file().has_group(GROUP));
        self.changed.replace(Some(Box::new(changed)));
    }

    fn save(&self) -> io::Result<()> {
        if let Some(changed) = &*self.changed.borrow() {
            changed(self.settings.file().has_group(GROUP));
        }
        self.settings.save()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::path::PathBuf;
    use std::rc::Rc;

    use super::{Confirmations, TurnOff};
    use crate::settings::Settings;

    struct Config(PathBuf);

    impl Config {
        fn new(test: &str) -> Self {
            let directory =
                std::env::temp_dir().join(format!("frameguin-{}-{test}", std::process::id()));
            Self(directory)
        }

        fn settings(&self) -> Rc<Settings> {
            Rc::new(Settings::at(self.0.join("frameguin/preferences.ini")))
        }

        fn load(&self) -> Confirmations {
            Confirmations::new(self.settings())
        }
    }

    impl Drop for Config {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_question_hidden_stays_hidden_in_the_next_run_and_alone() {
        let config = Config::new("hide");
        config.load().hide(TurnOff::ChargingLed).unwrap();
        let next = config.load();
        assert!(next.hidden(TurnOff::ChargingLed));
        assert!(!next.hidden(TurnOff::PowerLed));
        assert!(!next.hidden(TurnOff::Port));
        assert!(!next.hidden(TurnOff::Deck(None)));
        assert!(!next.hidden(TurnOff::FirmwareFan));
    }

    #[test]
    fn a_reset_has_every_question_asked_again() {
        let config = Config::new("reset");
        let first = config.load();
        first.hide(TurnOff::Port).unwrap();
        first.hide(TurnOff::Deck(None)).unwrap();
        assert!(first.hidden(TurnOff::Port));
        first.reset().unwrap();
        for confirmations in [first, config.load()] {
            assert!(!confirmations.hidden(TurnOff::Port));
            assert!(!confirmations.hidden(TurnOff::Deck(None)));
        }
    }

    #[test]
    fn a_watcher_hears_whether_anything_is_hidden() {
        let config = Config::new("watch");
        let confirmations = config.load();
        let heard = Rc::new(Cell::new(None));
        let hearing = heard.clone();
        confirmations.watch(move |any| hearing.set(Some(any)));
        assert_eq!(heard.get(), Some(false));
        confirmations.hide(TurnOff::PowerLed).unwrap();
        assert_eq!(heard.get(), Some(true));
        confirmations.reset().unwrap();
        assert_eq!(heard.get(), Some(false));
    }

    #[test]
    fn hiding_a_question_keeps_the_tray_icon_chosen_beside_it() {
        let config = Config::new("shared");
        let settings = config.settings();
        let confirmations = Confirmations::new(settings.clone());
        settings.set_colored_tray_icon(true).unwrap();
        confirmations.hide(TurnOff::Port).unwrap();
        confirmations.reset().unwrap();
        assert!(config.settings().colored_tray_icon());
    }
}
