//! The Cooling group: a combo over the fan's presets, and the slider its
//! Custom row reveals.

use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{MAX_FAN_SHIFT, MIN_FAN_SHIFT, ThermalFeature};
use frameguin_model::control::thermal;
use frameguin_modelview::fan::{FanRows, shift_label, subtitle};
use frameguin_modelview::rows::Custom;
use frameguin_wire::Bus;
use gtk4 as gtk;

use crate::synced::{connect_combo, string_list};
use crate::window::Ui;
use crate::window::widgets::{
    SliderWrites, build_scale, connect_slider_writes, reveal_under, select_row,
};

type Thermal = thermal::Thermal<Bus>;

pub(crate) struct Group {
    pub(crate) widget: adw::PreferencesGroup,
    combo: adw::ComboRow,
    scale: gtk::Scale,
}

impl Group {
    pub(crate) fn build() -> Self {
        let widget = adw::PreferencesGroup::builder().title("Cooling").build();
        let combo = adw::ComboRow::builder()
            .title("Fan")
            .model(&string_list(&FanRows::labels()))
            .sensitive(false)
            .build();
        widget.add(&combo);
        let custom_row = adw::ActionRow::builder().title("Fan start").build();
        let (earliest, latest) = (f64::from(MIN_FAN_SHIFT), f64::from(MAX_FAN_SHIFT));
        let adjustment = gtk::Adjustment::new(0.0, earliest, latest, 1.0, 1.0, 0.0);
        let scale = build_scale(&adjustment, |value| shift_label(scale_degrees(value)));
        scale.connect_value_changed(|scale| scale.set_draw_value(true));
        custom_row.add_suffix(&scale);
        reveal_under(&combo, &custom_row, FanRows::custom_row());
        widget.add(&custom_row);
        Self {
            widget,
            combo,
            scale,
        }
    }

    pub(crate) fn gate(&self, control: Option<&Rc<Thermal>>) {
        self.widget
            .set_visible(control.is_some_and(|thermal| thermal.has(ThermalFeature::FanStart)));
    }

    pub(crate) async fn load(&self, ui: &Ui, control: &Thermal) {
        if !control.has(ThermalFeature::FanStart) {
            return;
        }
        match control.fan_shift().await {
            Ok(shift) => self.show(ui, shift, Custom::Rederive),
            Err(e) => ui.toast_error("Reading the fan setting", e),
        }
    }

    fn show(&self, ui: &Ui, shift: Option<i16>, custom: Custom) {
        ui.guard.sync(|| {
            self.scale.set_value(f64::from(shift.unwrap_or_default()));
            // A start no shift gives leaves the handle at zero, which a label
            // would call the factory's.
            self.scale.set_draw_value(shift.is_some());
            self.scale.set_sensitive(true);
            self.combo.set_sensitive(true);
            self.combo.set_subtitle(subtitle(shift));
            select_row(&self.combo, |selected| {
                FanRows::row(shift, selected, custom)
            });
        });
    }

    async fn write(&self, ui: &Ui, control: &Thermal, degrees: i16, custom: Custom) {
        let custom = match control.set_fan_shift(degrees).await {
            Ok(()) => custom,
            Err(e) => {
                ui.toast_error("Setting the fan", e);
                Custom::Rederive
            }
        };
        // A write that fails midway leaves some sensors moved and others not.
        if let Ok(shift) = control.fan_shift().await {
            self.show(ui, shift, custom);
        }
    }

    pub(crate) fn connect(&self, ui: &Rc<Ui>, control: &Rc<Thermal>) {
        connect_combo(
            &ui.guard,
            ui,
            control,
            &self.combo,
            FanRows::at,
            |ui, control, degrees| async move {
                ui.fan.write(&ui, &control, degrees, Custom::Rederive).await;
            },
        );
        // Only reachable while the combo sits on Custom.
        connect_slider_writes(
            ui,
            control,
            &self.scale,
            scale_degrees,
            |ui, control, degrees| async move {
                ui.fan.write(&ui, &control, degrees, Custom::Keep).await;
            },
            SliderWrites::OnRelease,
        );
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the slider's adjustment holds it to a few degrees"
)]
fn scale_degrees(value: f64) -> i16 {
    value.round() as i16
}
