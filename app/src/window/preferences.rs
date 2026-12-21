//! The Preferences dialog: the rows about the app rather than the hardware,
//! opened from the main window's `win.preferences` action, and their writes.

use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::DeviceError;
use frameguin_wire::from_bus_error;
use gtk4 as gtk;
use gtk4::gio;

use super::Ui;
use crate::confirm::Confirmations;
use crate::settings::Settings;
use crate::synced::{connect_switch, show_switch};
use crate::tray::{TrayIcon, TrayValues, tray_push};
use crate::{autostart, failure};

pub(super) const ACTION: &str = "preferences";

/// Read off the row rather than spelled again, because a message naming a
/// row by a title it no longer has is worse than a vaguer one.
fn setting(row: &adw::SwitchRow) -> String {
    format!("Setting “{}”", row.title())
}

/// Kept for the window's life rather than built per open, its rows being
/// read and connected once with the window.
pub(super) struct Group {
    dialog: adw::PreferencesDialog,
    autostart: adw::SwitchRow,
    tray_icon: adw::SwitchRow,
    /// The daemon's restore switch, which is no control: it belongs to no
    /// device and is set through the root interface.
    restore: adw::SwitchRow,
    reset: gtk::Button,
}

impl Group {
    pub(super) fn build(settings: &Settings) -> Self {
        let autostart_row = adw::SwitchRow::builder()
            .title("Start at login")
            .subtitle("Show only the tray icon until opened")
            .active(autostart::entry_path().exists())
            .build();
        let tray_icon = adw::SwitchRow::builder()
            .title("Colored tray icon")
            .subtitle("Orange instead of the panel's text color")
            .active(settings.colored_tray_icon())
            .build();
        let restore = adw::SwitchRow::builder()
            .title("Restore settings")
            .subtitle("Put back what was set here after a restart or a resume")
            .sensitive(false)
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&autostart_row);
        group.add(&tray_icon);
        group.add(&restore);
        let reset = gtk::Button::builder()
            .label("Reset")
            .valign(gtk::Align::Center)
            .build();
        let reset_row = adw::ActionRow::builder()
            .title("Hidden confirmations")
            .subtitle("Ask again before turning things off")
            .activatable_widget(&reset)
            .build();
        reset_row.add_suffix(&reset);
        let confirmations = adw::PreferencesGroup::new();
        confirmations.add(&reset_row);
        let page = adw::PreferencesPage::new();
        page.add(&group);
        page.add(&confirmations);
        let dialog = adw::PreferencesDialog::new();
        dialog.add(&page);
        Self {
            dialog,
            autostart: autostart_row,
            tray_icon,
            restore,
            reset,
        }
    }

    /// Where a row's failure is told: the dialog is drawn over the window's
    /// own toasts.
    fn toast_error(&self, attempt: &str, error: impl Into<DeviceError>) {
        self.dialog.add_toast(failure::toast(attempt, error));
    }

    /// Registers the action that opens the dialog, and the writes of the
    /// rows that need no daemon.
    pub(super) fn attach(
        &self,
        app: &adw::Application,
        window: &adw::ApplicationWindow,
        confirmations: &Rc<Confirmations>,
        settings: Rc<Settings>,
        tray: Option<ksni::blocking::Handle<TrayIcon>>,
    ) {
        let dialog = self.dialog.clone();
        let open = gio::ActionEntry::builder(ACTION)
            .activate(move |window: &adw::ApplicationWindow, _, _| {
                dialog.present(Some(window));
            })
            .build();
        window.add_action_entries([open]);
        app.set_accels_for_action(&format!("win.{ACTION}"), &["<Control>comma"]);

        let dialog = self.dialog.clone();
        self.autostart.connect_active_notify(move |row| {
            if let Err(e) = autostart::set(row.is_active()) {
                dialog.add_toast(failure::toast(&setting(row), e));
            }
        });

        // Pushed before the save, so one that fails still holds for this run.
        let dialog = self.dialog.clone();
        self.tray_icon.connect_active_notify(move |row| {
            let colored = row.is_active();
            if let Some(handle) = &tray {
                tray_push(handle, TrayValues::colored_icon(colored));
            }
            if let Err(e) = settings.set_colored_tray_icon(colored) {
                dialog.add_toast(failure::toast(&setting(row), e));
            }
        });

        let reset = self.reset.downgrade();
        confirmations.watch(move |hidden| {
            if let Some(reset) = reset.upgrade() {
                reset.set_sensitive(hidden);
            }
        });
        let (dialog, confirmations) = (self.dialog.clone(), confirmations.clone());
        self.reset.connect_clicked(move |_| {
            if let Err(e) = confirmations.reset() {
                dialog.add_toast(failure::toast("Resetting the hidden confirmations", e));
            }
        });
    }

    /// Read once, with the first fill: outside debugging, this switch is the
    /// only writer.
    pub(super) async fn load(&self, ui: &Ui) {
        let enabled = async {
            let bus = ui.daemon.bus().await?;
            bus.frameguin.get_restore().await.map_err(from_bus_error)
        };
        match enabled.await {
            Ok(enabled) => show_switch(&ui.guard, &self.restore, enabled),
            Err(e) => ui.toast_error(&format!("Reading “{}”", self.restore.title()), e),
        }
    }

    /// A refused write leaves the switch claiming a setting will be there
    /// after a restart, and its prior value is the negation.
    pub(super) fn connect(&self, ui: &Rc<Ui>) {
        connect_switch(
            &ui.guard,
            ui,
            &ui.daemon,
            &self.restore,
            |ui, daemon, enabled| async move {
                let written = async {
                    let bus = daemon.bus().await?;
                    bus.frameguin
                        .set_restore(enabled)
                        .await
                        .map_err(from_bus_error)
                };
                if let Err(e) = written.await {
                    let group = &ui.preferences;
                    group.toast_error(&setting(&group.restore), e);
                    show_switch(&ui.guard, &group.restore, !enabled);
                }
            },
        );
    }
}
