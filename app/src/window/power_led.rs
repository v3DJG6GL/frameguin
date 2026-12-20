//! The Power Button LED group: a combo over the levels the board has, the
//! slider its Custom row reveals, and the switch for a blink while the
//! fingerprint reader waits.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{PowerLedFeature, PowerLedLevel};
use frameguin_model::control::power_led::{self, MIN_POWER_LED_BRIGHTNESS, Snapshot};
use frameguin_modelview::power_led::LevelRows;
use frameguin_modelview::rows::Custom;
use frameguin_wire::Bus;
use gtk4 as gtk;

use crate::confirm::TurnOff;
use crate::synced::{connect_combo, connect_switch, show_switch, string_list};
use crate::window::Ui;
use crate::window::widgets::{
    SliderWrites, build_scale, connect_slider_writes, reveal_under, scale_percent, select_row,
};

pub(crate) type PowerLed = power_led::PowerLed<Bus>;

pub(crate) struct Group {
    pub(crate) widget: adw::PreferencesGroup,
    combo: adw::ComboRow,
    /// Where a declined turn-off puts the combo back: its position after the
    /// last successful reading.
    shown: Cell<u32>,
    scale: gtk::Scale,
    custom_row: adw::ActionRow,
    blink: adw::SwitchRow,
}

impl Group {
    pub(crate) fn build() -> Self {
        // The wording is the one Framework's own firmware setup uses.
        let widget = adw::PreferencesGroup::builder()
            .title("Power Button LED")
            .build();
        // No model: which levels a board has is the device's answer, and the
        // row it would show meanwhile is one the board may not have.
        let combo = adw::ComboRow::builder()
            .title("Level")
            .sensitive(false)
            .build();
        widget.add(&combo);
        let custom_row = adw::ActionRow::builder().title("Brightness").build();
        let floor = f64::from(MIN_POWER_LED_BRIGHTNESS);
        let adjustment = gtk::Adjustment::new(floor, floor, 100.0, 10.0, 10.0, 0.0);
        let scale = build_scale(&adjustment, |value| format!("{value:.0}%"));
        custom_row.add_suffix(&scale);
        custom_row.set_visible(false);
        widget.add(&custom_row);
        let blink = adw::SwitchRow::builder()
            .title("Blink when a fingerprint is needed")
            .subtitle("While the reader waits for a finger")
            .sensitive(false)
            .visible(false)
            .build();
        widget.add(&blink);
        Self {
            widget,
            combo,
            shown: Cell::new(gtk::INVALID_LIST_POSITION),
            scale,
            custom_row,
            blink,
        }
    }

    /// Shows the group where the EC answers for the LED, and hides it
    /// otherwise. The combo's rows are the levels this board has, fixed for
    /// the daemon's run, so they are set here rather than by every reload —
    /// and before any handler is connected, so nothing echoes the model.
    pub(crate) fn gate(&self, control: Option<&Rc<PowerLed>>) {
        self.widget.set_visible(control.is_some());
        if let Some(control) = control {
            let rows = LevelRows::new(control.levels());
            self.combo.set_model(Some(&string_list(&rows.labels())));
            if let Some(index) = rows.custom_row() {
                reveal_under(&self.combo, &self.custom_row, index);
            }
        }
        self.blink.set_visible(
            control.is_some_and(|control| control.has(PowerLedFeature::FingerprintBlink)),
        );
    }

    pub(crate) async fn load(&self, ui: &Ui, control: &PowerLed) {
        match control.read().await {
            Ok(snapshot) => self.show(ui, control, snapshot, Custom::Rederive),
            Err(e) => ui.toast_error("Reading the power button LED", e),
        }
        if !control.has(PowerLedFeature::FingerprintBlink) {
            return;
        }
        match control.fingerprint_blink().await {
            Ok(enabled) => show_switch(&ui.guard, &self.blink, enabled),
            Err(e) => ui.toast_error("Reading the fingerprint blink", e),
        }
    }

    /// Moves the widgets onto the snapshot without their handlers writing it
    /// back, and makes them usable — a row is only ever filled from a read
    /// that succeeded.
    fn show(&self, ui: &Ui, control: &PowerLed, snapshot: Snapshot, custom: Custom) {
        ui.guard.sync_unasked(&self.combo, || {
            self.scale.set_value(f64::from(snapshot.percent));
            self.scale.set_sensitive(true);
            self.combo.set_sensitive(true);
            select_row(&self.combo, |selected| {
                LevelRows::new(control.levels()).row(snapshot.level, selected, custom)
            });
            self.shown.set(self.combo.selected());
        });
    }

    /// Shown from a read after every write, taken or refused: a preset
    /// resolves to a percentage only the EC knows, and a refused write can
    /// leave a level the window never picked — Off, where the kernel would
    /// not hand the LED back — which the combo would otherwise go on
    /// asserting as lit. Silent on a read that fails, the next reload asking
    /// again.
    async fn reload(&self, ui: &Ui, control: &PowerLed, custom: Custom) {
        if let Ok(snapshot) = control.read().await {
            self.show(ui, control, snapshot, custom);
        }
    }

    pub(crate) fn connect(&self, ui: &Rc<Ui>, control: &Rc<PowerLed>) {
        // Put back on a refusal, its prior value being its negation: left
        // standing, a switch claiming the button will blink is believed
        // until a prompt goes unnoticed.
        connect_switch(
            &ui.guard,
            ui,
            control,
            &self.blink,
            |ui, control, enabled| async move {
                let standing = match control.set_fingerprint_blink(enabled).await {
                    Ok(()) => enabled,
                    Err(e) => {
                        ui.toast_error("Switching the fingerprint blink", e);
                        !enabled
                    }
                };
                show_switch(&ui.guard, &ui.power_led.blink, standing);
            },
        );

        // Only reachable while the combo sits on Custom.
        connect_slider_writes(
            ui,
            control,
            &self.scale,
            scale_percent,
            |ui, control, percent| async move { write_brightness(&ui, &control, percent).await },
            SliderWrites::Live,
        );

        let at_control = control.clone();
        connect_combo(
            &ui.guard,
            ui,
            control,
            &self.combo,
            move |index| LevelRows::new(at_control.levels()).at(index),
            |ui, control, level| {
                let percent = scale_percent(ui.power_led.scale.value());
                async move {
                    let group = &ui.power_led;
                    if level == PowerLedLevel::Custom {
                        write_brightness(&ui, &control, percent).await;
                        return;
                    }
                    if level == PowerLedLevel::Off
                        && !ui.may_turn_off(&group.combo, TurnOff::PowerLed).await
                    {
                        ui.guard
                            .sync(|| group.combo.set_selected(group.shown.get()));
                    } else if let Err(e) = control.set_level(level).await {
                        ui.toast_error("Setting the power button LED level", e);
                    }
                    group.reload(&ui, &control, Custom::Rederive).await;
                }
            },
        );
    }
}

async fn write_brightness(ui: &Ui, control: &PowerLed, percent: u8) {
    let custom = match control.set_brightness(percent).await {
        Ok(()) => Custom::Keep,
        Err(e) => {
            ui.toast_error("Setting the power button LED brightness", e);
            Custom::Rederive
        }
    };
    ui.power_led.reload(ui, control, custom).await;
}
