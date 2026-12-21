//! The Fans tab's groups: the cooling state — the temperature the fans are
//! steered by and each fan's speed, read in every mode — and the Fans group,
//! a combo over who drives the fans, the slider its Fixed row reveals, and
//! the curve editor its Custom row reveals.

mod chart;
mod editor;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{
    FanControl, FanCurve, Platform, Sensor, ThermalFeature, ThermalState, Thresholds, curve_sensor,
    kelvin_to_celsius,
};
use frameguin_model::control::thermal;
use frameguin_model::reading::{Reading, Request};
use frameguin_modelview::fan::{
    CUSTOM_ROW, FIXED_ROW, FanPick, FanRows, SliderSpeed, unkept_label,
};
use frameguin_modelview::rows::Custom;
use frameguin_modelview::thermal::{NOT_PRESENT, celsius_label, fan_label, fan_name, sensor_name};
use frameguin_wire::Bus;
use gtk4 as gtk;

use self::editor::CurveEditor;
use crate::confirm::TurnOff;
use crate::reading::show_while_mapped;
use crate::report::status::{self, Target};
use crate::synced::{combo_position, connect_button, connect_combo, string_list};
use crate::tray::TrayValues;
use crate::window::widgets::{
    SliderWrites, build_scale, connect_slider_writes, report_row, reveal_under, scale_percent,
    select_row,
};
use crate::window::{Sink, Ui};

pub(crate) type Thermal = thermal::Thermal<Bus>;

/// The curve the editor starts from before any of the user's own was read or
/// applied.
const FIRST_CURVE_ROW: usize = 2;

/// The thresholds that pick which sensor the fans are steered by; None until
/// they are read, which leaves the temperature unshown.
pub(super) type Listened = Rc<RefCell<Option<Vec<Thresholds>>>>;

/// The temperature a curve follows and each fan's speed, shown whoever drives
/// the fans, each row opening the Readings window on every sensor.
struct Cooling {
    group: adw::PreferencesGroup,
    temperature_row: adw::ActionRow,
    temperature: gtk::Label,
    /// One row per fan the board has, made at gating, when the layout is
    /// known.
    fans: RefCell<Vec<(u8, adw::ActionRow, gtk::Label)>>,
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
        for (_, row, _) in self.fans.take() {
            self.group.remove(&row);
        }
        let Some(control) = control else {
            return;
        };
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
                (index, row, value)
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
        for (index, _, value) in &*self.fans.borrow() {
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

pub(crate) struct Group {
    /// Above [`Group::widget`], as the charging state sits above its limits.
    pub(crate) state: adw::PreferencesGroup,
    cooling: Cooling,
    pub(crate) widget: adw::PreferencesGroup,
    combo: adw::ComboRow,
    /// Where a declined pick puts the combo back: its position after the
    /// last successful reading.
    shown: Cell<u32>,
    /// The setting last shown, None once a draft held another off, so the
    /// first reading after the draft is shown whatever it says.
    setting: RefCell<Option<FanControl>>,
    scale: gtk::Scale,
    editor: CurveEditor,
    /// The user's own curve, last read or applied, which the editor starts
    /// from when the combo comes from a row with no curve of its own.
    custom: RefCell<Option<FanCurve>>,
    listened: Listened,
    /// Where the last reading put the slider, which it holds while a stop is
    /// asked about, so it never shows a stop nothing was written for.
    speed: Cell<SliderSpeed>,
    /// What becomes of the setting in force after a sleep or a restart, and
    /// whether the restore switch is known to be off, which is when the
    /// group says so.
    unkept: Cell<Option<&'static str>>,
    restore_off: Cell<bool>,
}

impl Group {
    pub(crate) fn build() -> Self {
        let widget = adw::PreferencesGroup::builder().title("Fans").build();
        let combo = adw::ComboRow::builder()
            .title("Mode")
            .model(&string_list(&FanRows::labels()))
            .sensitive(false)
            .build();
        combo.connect_selected_notify(describe);
        describe(&combo);
        widget.add(&combo);

        let speed_row = adw::ActionRow::builder().title("Speed").build();
        let start = SliderSpeed::default();
        let adjustment =
            gtk::Adjustment::new(f64::from(start.percent()), 0.0, 100.0, 5.0, 5.0, 0.0);
        let scale = build_scale(&adjustment, |value| format!("{value:.0}%"));
        speed_row.add_suffix(&scale);
        widget.add(&speed_row);
        reveal_under(&combo, &speed_row, FIXED_ROW);

        let seed = FanRows::preset_curve(FIRST_CURVE_ROW).unwrap_or(FanCurve { points: vec![] });
        let listened = Listened::default();
        let editor = CurveEditor::new(seed, listened.clone());
        widget.add(&editor.row);
        reveal_under(&combo, &editor.row, CUSTOM_ROW);

        let cooling = Cooling::build();
        Self {
            state: cooling.group.clone(),
            cooling,
            widget,
            combo,
            shown: Cell::new(gtk::INVALID_LIST_POSITION),
            setting: RefCell::default(),
            scale,
            editor,
            custom: RefCell::default(),
            listened,
            speed: Cell::new(start),
            unkept: Cell::default(),
            restore_off: Cell::default(),
        }
    }

    /// Shows both groups where the fans can be set, and hides them
    /// otherwise: a tab of readings alone would belong in Readings.
    pub(crate) fn gate(&self, control: Option<&Rc<Thermal>>, platform: Platform) {
        let control = control.filter(|c| c.has(ThermalFeature::FanControl));
        self.widget.set_visible(control.is_some());
        self.state.set_visible(control.is_some());
        self.cooling.gate(control, platform);
    }

    /// Fills the group from a read, and puts what the tray should be told
    /// into `values`, for the one push the window makes at the end.
    pub(crate) async fn load(&self, ui: &Ui, control: &Thermal, values: &mut TrayValues) {
        if !control.has(ThermalFeature::FanControl) {
            return;
        }
        match control.fan_control().await {
            Ok(setting) => {
                self.show(ui, &setting, Custom::Rederive);
                values.fan_control = Some(setting);
            }
            Err(e) => ui.toast_error("Reading the fans", e),
        }
        // Asked again on each load until a read succeeds, the thresholds
        // being fixed for the run.
        if self.listened.borrow().is_none()
            && let Some(thresholds) = listened_to(control).await
        {
            self.listened.replace(Some(thresholds));
        }
    }

    /// Subscribes the cooling state, the setting and the curve's temperature
    /// marker to the reading.
    pub(crate) fn watch(&self, ui: &Rc<Ui>) {
        let row_ui = ui.clone();
        let request = Request::THERMAL
            .with(Request::FAN_DUTY)
            .with(Request::FAN_CONTROL);
        show_while_mapped(&ui.feed, &self.state, request, move |reading| {
            let group = &row_ui.fans;
            group
                .cooling
                .show(reading, group.listened.borrow().as_deref());
            if let Some(setting) = &reading.fan_control {
                group.follow(&row_ui, setting);
            }
        });
        self.editor.watch(&ui.feed);
    }

    pub(crate) fn has_fed_rows(&self) -> bool {
        self.state.is_visible()
    }

    /// Settles a tray write the window did not see, the state it asserted
    /// being later than any draft here.
    pub(crate) fn superseded(&self) {
        self.editor.discard();
    }

    /// Shows a setting that changed with no write from here, as a sleep that
    /// hands the fans back under an open window leaves it. Waits for a later
    /// reading while the user is choosing another.
    fn follow(&self, ui: &Ui, setting: &FanControl) {
        if self.setting.borrow().as_ref() != Some(setting) && !self.choosing() {
            self.show(ui, setting, Custom::Rederive);
        }
    }

    /// Whether the combo or the slider is away from where a reading put it,
    /// its write or the question before that still to come, or the slider is
    /// pressed.
    fn choosing(&self) -> bool {
        self.combo.selected() != self.resting()
            || scale_percent(self.scale.value()) != self.speed.get().percent()
            || self.scale.state_flags().contains(gtk::StateFlags::ACTIVE)
    }

    /// Where the combo sits with nothing being chosen.
    fn resting(&self) -> u32 {
        if self.editor.pending() {
            custom_position()
        } else {
            self.shown.get()
        }
    }

    /// Moves the widgets onto the setting without their handlers writing it
    /// back, and makes them usable — a row is only ever filled from a read
    /// that succeeded. A draft of the user's not yet applied outlasts any
    /// reading, so it holds the combo on the Custom row and the editor as it
    /// is.
    fn show(&self, ui: &Ui, setting: &FanControl, custom: Custom) {
        ui.guard.sync_unasked(&self.combo, || {
            self.unkept.set(unkept_label(setting));
            self.describe_unkept();
            self.speed.set(self.speed.get().after(setting));
            self.show_speed(self.speed.get().percent());
            self.scale.set_sensitive(true);
            self.combo.set_sensitive(true);
            if self.editor.pending() {
                self.combo.set_selected(custom_position());
                if self.setting.borrow().as_ref() != Some(setting) {
                    self.setting.take();
                }
                return;
            }
            select_row(&self.combo, |selected| {
                FanRows::row(setting, selected, custom)
            });
            let in_force = match setting {
                FanControl::Curve(curve) if self.on_custom_row() => Some(curve.clone()),
                _ => None,
            };
            if let Some(curve) = &in_force {
                self.keep_custom(curve.clone());
            }
            self.editor.show_in_force(in_force);
            self.shown.set(self.combo.selected());
            self.setting.replace(Some(setting.clone()));
        });
    }

    fn show_speed(&self, percent: u8) {
        self.scale.set_value(f64::from(percent));
    }

    fn describe_unkept(&self) {
        let unkept = self.unkept.get().filter(|_| self.restore_off.get());
        self.widget.set_description(unkept);
    }

    /// Follows the restore switch in Preferences, which is unknown until the
    /// dialog's first read makes it sensitive.
    fn follow_restore(ui: &Rc<Ui>) {
        let restore = ui.preferences.restore_row();
        let weak = Rc::downgrade(ui);
        let followed = move |row: &adw::SwitchRow| {
            if let Some(ui) = weak.upgrade() {
                ui.fans
                    .restore_off
                    .set(row.is_sensitive() && !row.is_active());
                ui.fans.describe_unkept();
            }
        };
        followed(restore);
        let sensitive = followed.clone();
        restore.connect_sensitive_notify(move |row| sensitive(row));
        restore.connect_active_notify(followed);
    }

    fn on_custom_row(&self) -> bool {
        combo_position(self.combo.selected()) == Some(CUSTOM_ROW)
    }

    fn keep_custom(&self, curve: FanCurve) {
        self.custom.replace(Some(curve));
    }

    /// Shown from a read where a question was declined, the write it would
    /// have made never sent. Silent on a read that fails, the next reload
    /// asking again.
    async fn reload(&self, ui: &Ui, control: &Thermal) {
        if let Ok(setting) = control.fan_control().await {
            self.show(ui, &setting, Custom::Rederive);
        }
    }

    pub(crate) fn connect(&self, ui: &Rc<Ui>, control: &Rc<Thermal>) {
        Self::follow_restore(ui);
        connect_slider_writes(
            ui,
            control,
            &self.scale,
            scale_percent,
            |ui, control, percent| async move {
                let group = &ui.fans;
                // A debounced write can outlive the row: dropped once the
                // combo has left Fixed.
                if combo_position(group.combo.selected()) != Some(FIXED_ROW) {
                    return;
                }
                if percent == 0 {
                    ui.guard
                        .sync(|| group.show_speed(group.speed.get().percent()));
                }
                // Asked about the combo, which is what a reload is held off.
                if may_set_speed(&ui, &group.combo, percent).await {
                    ui.guard.sync(|| group.show_speed(percent));
                    let fixed = FanControl::Fixed(percent);
                    apply_fan_control(Sink::Window(&ui), &control, fixed, Custom::Keep).await;
                } else {
                    ui.fans.reload(&ui, &control).await;
                }
            },
            SliderWrites::OnRelease,
        );

        connect_combo(
            &ui.guard,
            ui,
            control,
            &self.combo,
            FanRows::at,
            |ui, control, pick| async move {
                let group = &ui.fans;
                match pick {
                    FanPick::Send(setting) => {
                        apply_fan_control(Sink::Window(&ui), &control, setting, Custom::Rederive)
                            .await;
                    }
                    FanPick::Fixed => {
                        let percent = scale_percent(group.scale.value());
                        if may_set_speed(&ui, &group.combo, percent).await {
                            let fixed = FanControl::Fixed(percent);
                            apply_fan_control(Sink::Window(&ui), &control, fixed, Custom::Keep)
                                .await;
                        } else {
                            ui.guard.sync(|| group.combo.set_selected(group.resting()));
                            group.reload(&ui, &control).await;
                        }
                    }
                    // Nothing is written until the draft is applied.
                    FanPick::Custom => {
                        let seed = combo_position(group.shown.get())
                            .and_then(FanRows::preset_curve)
                            .or_else(|| group.custom.borrow().clone())
                            .or_else(|| FanRows::preset_curve(FIRST_CURVE_ROW));
                        if let Some(seed) = seed {
                            group.editor.seed(seed);
                        }
                    }
                }
            },
        );

        let (apply_ui, apply_control) = (ui.clone(), control.clone());
        connect_button(&self.editor.apply, move |_| {
            let (ui, control) = (apply_ui.clone(), apply_control.clone());
            async move {
                let setting = FanControl::Curve(ui.fans.editor.draft());
                apply_fan_control(Sink::Window(&ui), &control, setting, Custom::Keep).await;
            }
        });

        let reset_ui = ui.clone();
        self.editor
            .reset
            .connect_clicked(move |_| reset_ui.fans.editor.reset());
    }

    /// Settles the editor on a write that landed: a curve applied from the
    /// Custom row is the one in force, and anything else drops the draft, so
    /// the reading after it is shown rather than held off.
    fn written(&self, setting: &FanControl, custom: Custom) {
        match setting {
            FanControl::Curve(curve) if custom == Custom::Keep && self.on_custom_row() => {
                self.editor.applied(curve.clone());
                self.keep_custom(curve.clone());
            }
            _ => self.editor.discard(),
        }
    }
}

/// The thresholds that pick which sensor the fans are steered by, kept once
/// read, being fixed for the run: none where the device offers none, and None
/// where it offers them and the read failed, which would name another sensor's
/// temperature.
async fn listened_to(control: &Thermal) -> Option<Vec<Thresholds>> {
    if control.has(ThermalFeature::Thresholds) {
        control.thresholds().await.ok()
    } else {
        Some(Vec::new())
    }
}

fn custom_position() -> u32 {
    u32::try_from(CUSTOM_ROW).unwrap_or(gtk::INVALID_LIST_POSITION)
}

/// The combo's subtitle for the row it sits on.
fn describe(combo: &adw::ComboRow) {
    let description = combo_position(combo.selected())
        .and_then(FanRows::description)
        .unwrap_or_default();
    combo.set_subtitle(&description);
}

/// Whether to go on with a fixed speed: a stop asks first. A curve's 0 %
/// points never do, a curve that stops the fans while it is cool being what
/// the presets are.
async fn may_set_speed(ui: &Ui, widget: &impl IsA<gtk::Widget>, percent: u8) -> bool {
    percent > 0 || ui.may_turn_off(widget, TurnOff::Fans).await
}

/// The one write for the fans. The window's combo, slider and Apply and the
/// tray's presets all come here, so none of them can drift from the others on
/// what it reports or what it tells the tray. The question before a stop is
/// the window's to ask before calling, the tray offering no fixed speed.
///
/// Shown from a read after every write, taken or refused: a fixed speed reads
/// back as the firmware's own once the host has slept, and a refused write
/// can leave the combo on a row the fans never took. A refused write keeps
/// the editor's draft, and the combo on Custom with Apply still offered.
/// Answers whether the write landed.
pub(crate) async fn apply_fan_control(
    sink: Sink<'_>,
    control: &Thermal,
    setting: FanControl,
    custom: Custom,
) -> bool {
    // Held past the read below as well, so no reading of the feed's is shown
    // between the write and what it did.
    let _writing = match sink {
        Sink::Window(ui) => Some(ui.feed.writing()),
        Sink::Tray { .. } => None,
    };
    let (written, custom) = match control.set_fan_control(&setting).await {
        Ok(()) => {
            if let Sink::Window(ui) = sink {
                ui.fans.written(&setting, custom);
            }
            (Some(setting), custom)
        }
        Err(e) => {
            sink.toast_error("Setting the fans", e);
            (None, Custom::Rederive)
        }
    };
    let landed = written.is_some();
    // The tray is told what was written where the read after it fails.
    let Some(read) = control.fan_control().await.ok().or(written) else {
        return landed;
    };
    if let Sink::Window(ui) = sink {
        ui.fans.show(ui, &read, custom);
    }
    sink.push_tray(TrayValues::fan_control(read));
    landed
}
