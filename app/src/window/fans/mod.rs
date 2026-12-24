//! The Fans tab's groups: the cooling state — the temperature a curve
//! follows and each fan's speed, read whoever runs the fan — and the Fan
//! group, the switch handing the fan from the EC to a Frameguin curve and
//! back, with what each side offers: the Start combo and the slider its
//! Custom row reveals while the EC runs the fan, the Shape combo, the speed
//! slider its Constant row reveals and the curve editor while a curve does.

mod chart;
mod editor;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{
    CurveSetting, FanCurve, MAX_FAN_PERCENT, MAX_FAN_SHIFT, MIN_FAN_SHIFT, Platform, Sensor,
    ThermalFeature, ThermalState, Thresholds, curve_sensor, kelvin_to_celsius,
};
use frameguin_model::control::thermal;
use frameguin_model::reading::{Reading, Request};
use frameguin_modelview::battery::reading::percent_label;
use frameguin_modelview::fan::{
    FIRST_CONSTANT_PERCENT, FanRows, MIN_CONSTANT_PERCENT, ShapePick, ShapeRows, constant_curve,
    constant_speed, shift_label, subtitle, switch_write,
};
use frameguin_modelview::rows::Custom;
use frameguin_modelview::thermal::{NOT_PRESENT, celsius_label, fan_label, fan_name, sensor_name};
use frameguin_wire::Bus;
use gtk4 as gtk;
use gtk4::glib;

use self::editor::CurveEditor;
use crate::confirm::TurnOff;
use crate::reading::show_while_mapped;
use crate::recent;
use crate::report::status::{self, Target};
use crate::synced::{
    Guard, Switch, combo_position, combo_selection, connect_button, connect_combo, connect_switch,
    string_list,
};
use crate::tray::TrayValues;
use crate::window::widgets::{
    SliderWrites, build_scale, connect_slider_writes, report_row, select_row,
};
use crate::window::{Sink, Ui};

pub(crate) type Thermal = thermal::Thermal<Bus>;

/// The thresholds that pick which sensor a curve follows; None until they
/// are read, which leaves the temperature unshown.
pub(super) type Listened = Rc<RefCell<Option<Vec<Thresholds>>>>;

/// The temperature a curve follows and each fan's speed, shown whoever runs
/// the fan, each row opening the Readings window on every sensor.
struct Cooling {
    group: adw::PreferencesGroup,
    temperature_row: adw::ActionRow,
    temperature: gtk::Label,
    /// One row per fan the board has, made at gating, when the layout is
    /// known.
    fans: RefCell<Vec<(u8, gtk::Label)>>,
    sensors: RefCell<Vec<Sensor>>,
}

impl Cooling {
    fn build() -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Cooling State")
            .build();
        let target = status::target(Some(Target::Temperatures));
        let (temperature_row, temperature) = report_row("Temperature", status::ACTION, &target);
        group.add(&temperature_row);
        Self {
            group,
            temperature_row,
            temperature,
            fans: RefCell::default(),
            sensors: RefCell::default(),
        }
    }

    fn gate(&self, control: Option<&Rc<Thermal>>, platform: Platform) {
        let Some(control) = control else {
            return;
        };
        if !self.fans.borrow().is_empty() {
            return;
        }
        let layout = control.layout();
        self.sensors.replace(layout.sensors.clone());
        let target = status::target(Some(Target::Temperatures));
        let rows = layout
            .fans
            .iter()
            .map(|&index| {
                let name = fan_name(platform, index, layout.fans.len());
                let (row, value) = report_row(&name, status::ACTION, &target);
                self.group.add(&row);
                (index, value)
            })
            .collect();
        self.fans.replace(rows);
    }

    fn show(&self, reading: &Reading, thresholds: Option<&[Thresholds]>) {
        let Some(state) = &reading.thermal else {
            return;
        };
        if let Some(thresholds) = thresholds {
            self.show_temperature(state, thresholds);
        }
        let duties = reading.fan_duties.as_deref().unwrap_or_default();
        for (index, value) in &*self.fans.borrow() {
            let label = state
                .fans
                .iter()
                .find(|fan| fan.index == *index)
                .map_or(NOT_PRESENT.to_owned(), |fan| fan_label(fan, duties));
            value.set_label(&label);
        }
    }

    /// Names the sensor as well as its reading: the hottest is often the
    /// processor die, which reads well above the sensors around it.
    fn show_temperature(&self, state: &ThermalState, thresholds: &[Thresholds]) {
        let Some((index, kelvin)) = curve_sensor(state, thresholds) else {
            self.temperature.set_label(NOT_PRESENT);
            self.temperature_row.set_subtitle("");
            return;
        };
        self.temperature
            .set_label(&celsius_label(kelvin_to_celsius(kelvin)));
        let sensors = self.sensors.borrow();
        let name = sensors
            .iter()
            .find(|sensor| sensor.index == index)
            .map_or_else(String::new, sensor_name);
        self.temperature_row.set_subtitle(&name);
    }
}

/// The rows the switch trades for one another, held weakly by the handlers
/// on two of them.
#[derive(Clone)]
struct Sides {
    switch: glib::WeakRef<adw::SwitchRow>,
    start: glib::WeakRef<adw::ComboRow>,
    start_slider: glib::WeakRef<adw::ActionRow>,
    shape: glib::WeakRef<adw::ComboRow>,
    constant: glib::WeakRef<adw::ActionRow>,
    editor: glib::WeakRef<adw::PreferencesRow>,
}

impl Sides {
    /// The Start combo while the EC runs the fan, its slider under its Custom
    /// row, and the Shape combo, its slider under its Constant row, and the
    /// editor while a curve does.
    fn arrange(&self) {
        let (
            Some(switch),
            Some(start),
            Some(start_slider),
            Some(shape),
            Some(constant),
            Some(editor),
        ) = (
            self.switch.upgrade(),
            self.start.upgrade(),
            self.start_slider.upgrade(),
            self.shape.upgrade(),
            self.constant.upgrade(),
            self.editor.upgrade(),
        )
        else {
            return;
        };
        let curve = switch.is_active();
        start.set_visible(!curve);
        let on_custom = combo_position(start.selected()) == Some(FanRows::custom_row());
        start_slider.set_visible(!curve && on_custom);
        shape.set_visible(curve);
        let on_constant = combo_position(shape.selected()) == Some(ShapeRows::constant_row());
        constant.set_visible(curve && on_constant);
        editor.set_visible(curve);
    }
}

/// The last curve of the user's the editor drew, offered again under the
/// Shape combo's Custom row once a shape has replaced it.
type Edited = Rc<RefCell<Option<FanCurve>>>;

pub(crate) struct Group {
    /// Above [`Group::widget`], as the charging state sits above its limits.
    pub(crate) state: adw::PreferencesGroup,
    cooling: Cooling,
    pub(crate) widget: adw::PreferencesGroup,
    switch: adw::SwitchRow,
    start: adw::ComboRow,
    scale: gtk::Scale,
    shape: adw::ComboRow,
    /// The Constant row's speed, which only moves the draft.
    constant: gtk::Scale,
    editor: CurveEditor,
    edited: Edited,
    /// The setting last read, whose curve the switch turns on to.
    setting: RefCell<Option<CurveSetting>>,
    listened: Listened,
}

impl Group {
    /// `guard` is the window's, under which a draft moves the Shape combo.
    pub(crate) fn build(guard: &Guard) -> Self {
        let widget = adw::PreferencesGroup::builder().title("Fan").build();
        let switch = adw::SwitchRow::builder()
            .title("Use a Frameguin fan curve")
            .subtitle("Frameguin sets the fan speed in place of the firmware")
            .sensitive(false)
            .visible(false)
            .build();
        widget.add(&switch);

        let start = adw::ComboRow::builder()
            .title("Start")
            .model(&string_list(&FanRows::labels()))
            .sensitive(false)
            .build();
        widget.add(&start);
        let start_slider = adw::ActionRow::builder().title("Fan start").build();
        let (earliest, latest) = (f64::from(MIN_FAN_SHIFT), f64::from(MAX_FAN_SHIFT));
        let adjustment = gtk::Adjustment::new(0.0, earliest, latest, 1.0, 1.0, 0.0);
        let scale = build_scale(&adjustment, |value| shift_label(scale_degrees(value)));
        scale.connect_value_changed(|scale| scale.set_draw_value(true));
        start_slider.add_suffix(&scale);
        widget.add(&start_slider);

        let shapes = string_list(&ShapeRows::labels(false));
        let shape = adw::ComboRow::builder()
            .title("Shape")
            .model(&shapes)
            .sensitive(false)
            .build();
        widget.add(&shape);
        let constant_slider = adw::ActionRow::builder().title("Speed").build();
        let speed = f64::from(recent::constant().unwrap_or(FIRST_CONSTANT_PERCENT));
        let (slowest, fastest) = (f64::from(MIN_CONSTANT_PERCENT), f64::from(MAX_FAN_PERCENT));
        let adjustment = gtk::Adjustment::new(speed, slowest, fastest, 1.0, 10.0, 0.0);
        let constant = build_scale(&adjustment, |value| percent_label(scale_percent(value)));
        constant_slider.add_suffix(&constant);
        widget.add(&constant_slider);
        let described = constant.downgrade();
        shape.connect_selected_notify(move |combo| describe(combo, &described));
        let (described, speed) = (shape.downgrade(), constant.downgrade());
        constant.connect_value_changed(move |_| {
            if let Some(combo) = described.upgrade() {
                describe(&combo, &speed);
            }
        });

        let listened = Listened::default();
        let editor = CurveEditor::new(ShapeRows::first(), listened.clone());
        widget.add(&editor.row);

        let edited = Edited::default();
        let (guard, kept, combo, list, speed) = (
            guard.clone(),
            edited.clone(),
            shape.downgrade(),
            shapes.downgrade(),
            constant.downgrade(),
        );
        editor.follow_draft(move |draft| {
            if let (Some(combo), Some(list), Some(speed)) =
                (combo.upgrade(), list.upgrade(), speed.upgrade())
            {
                guard.sync(|| show_shape(&combo, &list, &speed, &kept, draft));
            }
        });

        let sides = Sides {
            switch: switch.downgrade(),
            start: start.downgrade(),
            start_slider: start_slider.downgrade(),
            shape: shape.downgrade(),
            constant: constant_slider.downgrade(),
            editor: editor.row.downgrade(),
        };
        let switched = sides.clone();
        switch.connect_active_notify(move |_| switched.arrange());
        let picked = sides.clone();
        start.connect_selected_notify(move |_| picked.arrange());
        let reshaped = sides.clone();
        shape.connect_selected_notify(move |_| reshaped.arrange());
        sides.arrange();

        let cooling = Cooling::build();
        Self {
            state: cooling.group.clone(),
            cooling,
            widget,
            switch,
            start,
            scale,
            shape,
            constant,
            editor,
            edited,
            setting: RefCell::default(),
            listened,
        }
    }

    /// Shows both groups where the fan's start can be set, and the switch
    /// where a curve can run the fan too; a tab of readings alone would
    /// belong in Readings.
    pub(crate) fn gate(&self, control: Option<&Rc<Thermal>>, platform: Platform) {
        let control = control.filter(|c| c.has(ThermalFeature::FanStart));
        self.widget.set_visible(control.is_some());
        self.state.set_visible(control.is_some());
        self.switch
            .set_visible(control.is_some_and(|c| c.has(ThermalFeature::FanCurve)));
        self.cooling.gate(control, platform);
    }

    /// Fills the group from a read, and puts what the tray should be told
    /// into `values`, for the one push the window makes at the end.
    pub(crate) async fn load(&self, ui: &Ui, control: &Thermal, values: &mut TrayValues) {
        if !control.has(ThermalFeature::FanStart) {
            return;
        }
        match control.fan_shift().await {
            Ok(shift) => {
                self.show_start(ui, shift, Custom::Rederive);
                values.fan_shift = Some(shift);
            }
            Err(e) => ui.toast_error("Reading the fan start", e),
        }
        // Asked again on each load until a read succeeds, the thresholds
        // being fixed for the run.
        if self.listened.borrow().is_none()
            && let Some(thresholds) = listened_to(control).await
        {
            self.listened.replace(Some(thresholds));
        }
        if !control.has(ThermalFeature::FanCurve) {
            return;
        }
        match control.fan_curve().await {
            Ok(setting) => {
                self.show_curve(ui, &setting);
                values.fan_curve = Some(setting);
            }
            Err(e) => ui.toast_error("Reading the fan curve", e),
        }
    }

    /// Subscribes the cooling state, the switch and the curve's temperature
    /// marker to the reading.
    pub(crate) fn watch(&self, ui: &Rc<Ui>) {
        let row_ui = ui.clone();
        let request = Request::THERMAL
            .with(Request::FAN_DUTY)
            .with(Request::FAN_CURVE);
        show_while_mapped(&ui.feed, &self.state, request, move |reading| {
            let group = &row_ui.fans;
            group
                .cooling
                .show(reading, group.listened.borrow().as_deref());
            if let Some(setting) = &reading.fan_curve {
                group.follow(&row_ui, setting);
            }
        });
        self.editor.watch(&ui.feed);
    }

    pub(crate) fn has_fed_rows(&self) -> bool {
        self.state.is_visible()
    }

    /// Settles a tray write the window did not see, the curve it set being
    /// later than any draft here.
    pub(crate) fn superseded(&self) {
        self.editor.discard();
    }

    /// Shows a setting that changed with no write from here, as another
    /// client of the daemon can leave it.
    fn follow(&self, ui: &Ui, setting: &CurveSetting) {
        if self.setting.borrow().as_ref() != Some(setting) {
            self.show_curve(ui, setting);
        }
    }

    fn show_start(&self, ui: &Ui, shift: Option<i16>, custom: Custom) {
        ui.guard.sync(|| {
            self.scale.set_value(f64::from(shift.unwrap_or_default()));
            // A start no shift gives leaves the handle at zero, which a label
            // would call the factory's.
            self.scale.set_draw_value(shift.is_some());
            self.scale.set_sensitive(true);
            self.start.set_sensitive(true);
            self.start.set_subtitle(&subtitle(shift));
            select_row(&self.start, |selected| {
                FanRows::row(shift, selected, custom)
            });
        });
    }

    /// Moves the switch onto the setting without its handler writing it
    /// back, unless the question before a curve is open. A draft of the
    /// user's not yet applied outlasts any reading.
    fn show_curve(&self, ui: &Ui, setting: &CurveSetting) {
        // Kept here as well as by the tray, which a session may be without,
        // and before the draft is drawn, which lists the Custom row by it.
        recent::remember(setting);
        ui.guard.sync_unasked(&self.switch, || {
            self.switch.show_active(setting.following);
            self.switch.set_sensitive(true);
            if !self.editor.pending() {
                let in_force = setting.curve.clone().filter(|_| setting.following);
                self.editor.show_in_force(in_force);
            }
        });
        self.shape.set_sensitive(true);
        self.constant.set_sensitive(true);
        self.setting.replace(Some(setting.clone()));
    }

    pub(crate) fn connect(&self, ui: &Rc<Ui>, control: &Rc<Thermal>) {
        connect_combo(
            &ui.guard,
            ui,
            control,
            &self.start,
            FanRows::at,
            |ui, control, degrees| async move {
                apply_fan_shift(Sink::Window(&ui), &control, degrees, Custom::Rederive).await;
            },
        );
        // Only reachable while the combo sits on Custom.
        connect_slider_writes(
            ui,
            control,
            &self.scale,
            scale_degrees,
            |ui, control, degrees| async move {
                apply_fan_shift(Sink::Window(&ui), &control, degrees, Custom::Keep).await;
            },
            SliderWrites::OnRelease,
        );

        connect_switch(
            &ui.guard,
            ui,
            control,
            &self.switch,
            |ui, control, on| async move {
                let group = &ui.fans;
                // Only the turning on asks, so nothing stands between the user
                // and handing the fan back.
                let confirmed = !on || ui.may_turn_off(&group.switch, TurnOff::FirmwareFan).await;
                let last = group
                    .setting
                    .borrow()
                    .as_ref()
                    .and_then(|setting| setting.curve.clone());
                match switch_write(on, confirmed, last.as_ref()) {
                    Some(curve) => {
                        apply_fan_curve(Sink::Window(&ui), &control, curve, Writer::Switch).await;
                    }
                    None => ui.guard.sync(|| group.switch.set_active(false)),
                }
            },
        );

        connect_combo(
            &ui.guard,
            ui,
            control,
            &self.shape,
            ShapeRows::at,
            // Nothing is written until the draft is applied.
            |ui, _control, pick| async move {
                let group = &ui.fans;
                let curve = match pick {
                    ShapePick::Preset(curve) => Some(curve),
                    ShapePick::Constant => {
                        Some(constant_curve(scale_percent(group.constant.value())))
                    }
                    ShapePick::Own => group.edited.borrow().clone().or_else(recent::own),
                };
                if let Some(curve) = curve {
                    group.editor.propose(curve);
                }
            },
        );
        // Moves the draft alone, as an edit in the editor does: the speed
        // reaches the fan on Apply, the switch having asked already.
        let slid = ui.clone();
        self.constant.connect_value_changed(move |scale| {
            if !slid.guard.syncing() {
                let curve = constant_curve(scale_percent(scale.value()));
                slid.fans.editor.propose(curve);
            }
        });

        let (apply_ui, apply_control) = (ui.clone(), control.clone());
        connect_button(&self.editor.apply, move |_| {
            let (ui, control) = (apply_ui.clone(), apply_control.clone());
            async move {
                let curve = Some(ui.fans.editor.draft());
                apply_fan_curve(Sink::Window(&ui), &control, curve, Writer::Editor).await;
            }
        });

        let reset_ui = ui.clone();
        self.editor
            .reset
            .connect_clicked(move |_| reset_ui.fans.editor.reset());
    }

    /// Settles the editor on a write that landed: a curve applied from it is
    /// the one in force, and the switch moving drops the draft, so the
    /// reading after it is drawn rather than held off. A tray write leaves
    /// a draft standing.
    fn written(&self, curve: Option<&FanCurve>, writer: Writer) {
        match (writer, curve) {
            (Writer::Editor, Some(curve)) => self.editor.applied(curve.clone()),
            (Writer::Switch, _) => self.editor.discard(),
            (Writer::Editor | Writer::Tray, _) => {}
        }
    }

    /// Puts the switch back on the setting last read, for a write refused
    /// with no read after it to say where the fan is.
    fn show_last(&self, ui: &Ui) {
        let last = self.setting.borrow().clone();
        if let Some(setting) = last {
            self.show_curve(ui, &setting);
        }
    }
}

/// Moves the Shape combo onto the row `draft` sits on, and the speed slider
/// onto a constant speed's, listing the Custom row while the user has a
/// curve of their own.
fn show_shape(
    combo: &adw::ComboRow,
    list: &gtk::StringList,
    speed: &gtk::Scale,
    edited: &Edited,
    draft: &FanCurve,
) {
    if let Some(percent) = constant_speed(draft) {
        speed.set_value(f64::from(percent));
    }
    let row = ShapeRows::row(draft);
    if row == ShapeRows::custom_row() {
        edited.replace(Some(draft.clone()));
    }
    let own = edited.borrow().is_some() || recent::own().is_some();
    let custom = u32::try_from(ShapeRows::custom_row()).unwrap_or(u32::MAX);
    let listed = list.n_items() > custom;
    if own && !listed {
        let labels = ShapeRows::labels(true);
        if let Some(label) = labels.last() {
            list.append(label);
        }
    } else if !own && listed {
        list.remove(custom);
    }
    combo.set_selected(combo_selection(Some(row)));
}

/// The thresholds that pick which sensor a curve follows, kept once read,
/// being fixed for the run: none where the device offers none, and None
/// where it offers them and the read failed, which would name another
/// sensor's temperature.
async fn listened_to(control: &Thermal) -> Option<Vec<Thresholds>> {
    if control.has(ThermalFeature::Thresholds) {
        control.thresholds().await.ok()
    } else {
        Some(Vec::new())
    }
}

/// The Shape combo's subtitle for the row it sits on, at the speed slider's
/// speed for the Constant row.
fn describe(combo: &adw::ComboRow, speed: &glib::WeakRef<gtk::Scale>) {
    let Some(speed) = speed.upgrade() else {
        return;
    };
    let description = combo_position(combo.selected())
        .and_then(|row| ShapeRows::description(row, scale_percent(speed.value())))
        .unwrap_or_default();
    combo.set_subtitle(&description);
}

/// What made a curve write, which decides what becomes of the editor's draft.
#[derive(Clone, Copy)]
pub(crate) enum Writer {
    Editor,
    Switch,
    Tray,
}

/// The one write of the fan's start. The window's combo and slider and the
/// tray's rows all come here, so none of them can drift from the others on
/// what it reports or what it tells the tray. Shown from a read after every
/// write, taken or refused: a write that fails midway leaves some sensors
/// moved and others not.
pub(crate) async fn apply_fan_shift(
    sink: Sink<'_>,
    control: &Thermal,
    degrees: i16,
    custom: Custom,
) {
    let custom = match control.set_fan_shift(degrees).await {
        Ok(()) => custom,
        Err(e) => {
            sink.toast_error("Setting the fan start", e);
            Custom::Rederive
        }
    };
    if let Ok(shift) = control.fan_shift().await {
        if let Sink::Window(ui) = sink {
            ui.fans.show_start(ui, shift, custom);
        }
        sink.push_tray(TrayValues::fan_shift(shift));
    }
}

/// The one write of the fan curve: `curve` for a curve to run the fan along,
/// None to hand the fan back to the EC. The switch, Apply and the tray's
/// rows all come here. The question before a curve is the switch's to ask
/// before calling, the tray turning no curve on.
///
/// Shown from a read after every write, taken or refused, so a refused write
/// leaves the switch where the fan is. Answers whether the write landed.
pub(crate) async fn apply_fan_curve(
    sink: Sink<'_>,
    control: &Thermal,
    curve: Option<FanCurve>,
    writer: Writer,
) -> bool {
    // Held past the read below as well, so no reading of the feed's is shown
    // between the write and what it did.
    let _writing = match sink {
        Sink::Window(ui) => Some(ui.feed.writing()),
        Sink::Tray { .. } => None,
    };
    let landed = match control.set_fan_curve(curve.as_ref()).await {
        Ok(()) => {
            if let Sink::Window(ui) = sink {
                ui.fans.written(curve.as_ref(), writer);
            }
            true
        }
        Err(e) => {
            let attempt = if curve.is_some() {
                "Setting the fan curve"
            } else {
                "Handing the fan back to the firmware"
            };
            sink.toast_error(attempt, e);
            false
        }
    };
    // The tray is told what was written where the read after it fails.
    let read = control.fan_curve().await.ok().or_else(|| {
        landed.then(|| CurveSetting {
            following: curve.is_some(),
            curve,
        })
    });
    if let Sink::Window(ui) = sink {
        match &read {
            Some(read) => ui.fans.show_curve(ui, read),
            None => ui.fans.show_last(ui),
        }
    }
    if let Some(read) = read {
        sink.push_tray(TrayValues::fan_curve(read));
    }
    landed
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the slider's adjustment holds it to a few degrees"
)]
fn scale_degrees(value: f64) -> i16 {
    value.round() as i16
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the slider's adjustment holds it to the constant speeds"
)]
fn scale_percent(value: f64) -> u8 {
    value.round() as u8
}
