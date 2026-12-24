//! The fan curve editor the switch reveals: the curve drawn over the
//! temperature the daemon follows it by, a readout of the point in hand or
//! of the curve's speed now, its points moved, added and removed with the
//! pointer or the keys, and a draft kept apart from the curve in force until
//! it is applied.
//!
//! What an edit may do to the points is `frameguin_model::curve`'s, and how
//! the draft is drawn is `chart`'s.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{CurvePoint, FanCurve, MAX_CURVE_CELSIUS, curve_input, kelvin_to_celsius};
use frameguin_model::curve;
use frameguin_model::reading::Request;
use frameguin_modelview::battery::reading::percent_label;
use frameguin_modelview::fan::{
    AXIS_FROM_CELSIUS, Landmark, Readout, curve_description, curve_landmarks, now_readout,
    point_label, point_readout,
};
use frameguin_modelview::thermal::celsius_label;
use gtk4 as gtk;
use gtk4::{gdk, glib, pango};

use super::Listened;
use super::chart::{self, LAYERS, Plot, View};
use crate::layers;
use crate::reading::{Feed, show_while_mapped};

const PLOT_HEIGHT: i32 = 200;

/// The first temperature the axis shows: the curve's own first point where
/// that is cooler than the usual start.
fn axis_from(points: &[CurvePoint]) -> u8 {
    points.first().map_or(AXIS_FROM_CELSIUS, |first| {
        first.celsius.min(AXIS_FROM_CELSIUS)
    })
}

/// The curve being edited, apart from the one in force.
struct Draft {
    curve: FanCurve,
    /// Where the temperature axis starts, settled when a curve is put in
    /// rather than as a point moves, so the axis holds still under a drag;
    /// only a key taking the first point past it widens it.
    coolest: u8,
    /// The point being dragged, with where it was drawn when taken.
    held: Option<(usize, f64, f64)>,
    hovered: Option<usize>,
    /// Where the pointer last moved to, None while it is off the drawing.
    pointer: Option<(f64, f64)>,
    /// The point the keys move, ringed while the drawing has focus.
    selected: Option<usize>,
    focused: bool,
    /// Whether the user made this draft, by starting it from a preset or by
    /// editing it, rather than a reading putting it in place.
    owned: bool,
    /// The temperature the curve is followed by, in °C.
    now: Option<i32>,
}

impl Draft {
    fn new(curve: FanCurve) -> Self {
        Self {
            coolest: axis_from(&curve.points),
            curve,
            held: None,
            hovered: None,
            pointer: None,
            selected: None,
            focused: false,
            owned: false,
            now: None,
        }
    }

    fn view(&self) -> View<'_> {
        View {
            points: &self.curve.points,
            held: self.held.map(|(index, _, _)| index),
            hovered: self.hovered,
            selected: self.selected.filter(|_| self.focused),
            now: self.now,
        }
    }

    /// What the readout says: the point in hand, else the speed the draft
    /// asks for at the temperature the fans follow, None before that is
    /// read. The temperature alone is the Fans group's own status row.
    fn readout(&self) -> Option<Readout> {
        match self.view().active() {
            Some(index) => Some(point_readout(index, self.curve.points[index])),
            None => self.now.map(|now| now_readout(now, &self.curve)),
        }
    }

    /// Takes the point a press at `(x, y)` lands on as held and selected, by
    /// its center rather than by where in reach of it the press fell, so it
    /// moves only as far as the pointer does.
    fn grab(&mut self, plot: Plot, x: f64, y: f64) -> bool {
        let hit = plot.hit(&self.curve.points, x, y);
        self.held = hit.map(|index| {
            let (x, y) = plot.point(self.curve.points[index]);
            (index, x, y)
        });
        if hit.is_some() {
            self.selected = hit;
        }
        hit.is_some()
    }

    /// The held point moved by `(dx, dy)` from where it was taken.
    fn drag(&mut self, plot: Plot, dx: f64, dy: f64) -> Step {
        let Some((index, x, y)) = self.held else {
            return Step::Ignored;
        };
        let point = curve::drag(
            &self.curve,
            index,
            plot.celsius_at(x + dx),
            plot.percent_at(y + dy),
        );
        match self.curve.points.get_mut(index) {
            Some(held) if *held != point => {
                *held = point;
                Step::Edited
            }
            _ => Step::Ignored,
        }
    }

    /// Takes the point under a pointer that moved to `(x, y)` as hovered, and
    /// answers what is there and whether that changed. None while a point is
    /// held, and for a pointer that is where it was: GTK repeats its motion
    /// once the layout changes, which would hover again what a key let go of.
    fn hover(&mut self, plot: Plot, x: f64, y: f64) -> Option<(Option<usize>, bool)> {
        if self.held.is_some() || self.pointer.replace((x, y)) == Some((x, y)) {
            return None;
        }
        let hit = plot.hit(&self.curve.points, x, y);
        Some((hit, std::mem::replace(&mut self.hovered, hit) != hit))
    }

    /// Lets go of the points the pointer is on, for a point added or removed:
    /// each index then names another.
    fn renumbered(&mut self) {
        self.held = None;
        self.hovered = None;
    }
}

/// What a key did to the draft.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Ignored,
    /// Moved the selection, or met an edge, the curve left as it was.
    Selected,
    Edited,
}

const PERCENT_STEP: u8 = 5;

/// Acts on `key` the way the help says: the arrows pick a point and move its
/// speed, Shift moves its temperature, Insert adds one after it and Delete
/// removes it — each through what `curve` allows.
fn step(draft: &mut Draft, key: gdk::Key, shift: bool) -> Step {
    use gdk::Key;
    let len = draft.curve.points.len();
    if len == 0 {
        return Step::Ignored;
    }
    let picked = draft.selected.map(|index| index.min(len - 1));
    let index = picked.unwrap_or(0);
    let point = draft.curve.points[index];
    let moved = match (key, shift) {
        (Key::Left | Key::KP_Left, false) => {
            draft.selected = Some(picked.map_or(0, |index| index.saturating_sub(1)));
            return Step::Selected;
        }
        (Key::Right | Key::KP_Right, false) => {
            draft.selected = Some(picked.map_or(0, |index| (index + 1).min(len - 1)));
            return Step::Selected;
        }
        (Key::Left | Key::KP_Left, true) => curve::drag(
            &draft.curve,
            index,
            point.celsius.saturating_sub(1),
            point.percent,
        ),
        (Key::Right | Key::KP_Right, true) => curve::drag(
            &draft.curve,
            index,
            point.celsius.saturating_add(1),
            point.percent,
        ),
        (Key::Up | Key::KP_Up, _) => curve::drag(
            &draft.curve,
            index,
            point.celsius,
            point.percent.saturating_add(PERCENT_STEP),
        ),
        (Key::Down | Key::KP_Down, _) => curve::drag(
            &draft.curve,
            index,
            point.celsius,
            point.percent.saturating_sub(PERCENT_STEP),
        ),
        (Key::Insert | Key::KP_Insert, _) => {
            let after = draft.curve.points.get(index + 1).map_or(
                MAX_CURVE_CELSIUS.saturating_sub(point.celsius).div_ceil(2),
                |next| (next.celsius - point.celsius) / 2,
            );
            let added = curve::insert(&mut draft.curve, point.celsius.saturating_add(after));
            draft.selected = Some(added.unwrap_or(index));
            return if added.is_some() {
                Step::Edited
            } else {
                Step::Selected
            };
        }
        (Key::Delete | Key::KP_Delete | Key::BackSpace, _) => {
            let removed = curve::remove(&mut draft.curve, index);
            draft.selected = Some(index.min(draft.curve.points.len() - 1));
            return if removed {
                Step::Edited
            } else {
                Step::Selected
            };
        }
        _ => return Step::Ignored,
    };
    draft.selected = Some(index);
    if draft.curve.points[index] == moved {
        return Step::Selected;
    }
    draft.curve.points[index] = moved;
    draft.coolest = draft.coolest.min(moved.celsius);
    Step::Edited
}

/// [`step`], after which the readout names the point the key acted on rather
/// than the one the pointer was left resting on.
fn press(draft: &mut Draft, key: gdk::Key, shift: bool) -> Step {
    let step = step(draft, key, shift);
    if step != Step::Ignored {
        draft.hovered = None;
    }
    step
}

/// Called after every change to the draft, whatever made it.
type Listener = Rc<RefCell<Option<Box<dyn Fn()>>>>;

/// The line above the drawing, held weakly as a sibling of the overlay
/// whose handlers hold it.
#[derive(Clone)]
struct ReadoutLabels {
    title: glib::WeakRef<gtk::Label>,
    value: glib::WeakRef<gtk::Label>,
}

impl ReadoutLabels {
    fn new() -> (gtk::Box, Self) {
        let title = gtk::Label::builder()
            .css_classes(["dim-label", "numeric"])
            .build();
        let value = gtk::Label::builder()
            .css_classes(["numeric"])
            .xalign(0.0)
            .hexpand(true)
            .build();
        let weight = pango::AttrList::new();
        weight.insert(pango::AttrInt::new_weight(pango::Weight::Semibold));
        value.set_attributes(Some(&weight));
        let line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();
        line.append(&title);
        line.append(&value);
        let labels = Self {
            title: title.downgrade(),
            value: value.downgrade(),
        };
        (line, labels)
    }

    fn show(&self, readout: Option<&Readout>) {
        if let (Some(title), Some(value)) = (self.title.upgrade(), self.value.upgrade()) {
            title.set_label(readout.map_or("", |readout| &readout.title));
            value.set_label(readout.map_or("", |readout| &readout.value));
        }
    }
}

/// The drawing and the draft it shows; a clone is the same drawing. Holds
/// its overlay weakly, the handlers on the overlay holding a clone.
#[derive(Clone)]
struct Drawing {
    overlay: glib::WeakRef<gtk::Overlay>,
    areas: Vec<gtk::DrawingArea>,
    readout: ReadoutLabels,
    draft: Rc<RefCell<Draft>>,
    listener: Listener,
    listened: Listened,
}

impl Drawing {
    /// The drawing, and the readout line that goes above it.
    fn new(curve: FanCurve, listened: Listened) -> (gtk::Overlay, gtk::Box, Self) {
        let draft = Rc::new(RefCell::new(Draft::new(curve)));
        let overlay = gtk::Overlay::builder()
            .accessible_role(gtk::AccessibleRole::Img)
            .height_request(PLOT_HEIGHT)
            .focusable(true)
            .vexpand(true)
            .hexpand(true)
            .build();
        overlay.update_property(&[gtk::accessible::Property::Label("Fan curve")]);
        let drawn = draft.clone();
        let areas = layers::stack(&overlay, &LAYERS, move |area, cr, width, height, layer| {
            let draft = drawn.borrow();
            let plot = Plot::of(area, f64::from(width), f64::from(height), draft.coolest);
            chart::paint(area, cr, plot, &draft.view(), layer)
        });
        let (line, readout) = ReadoutLabels::new();
        let drawing = Self {
            overlay: overlay.downgrade(),
            areas,
            readout,
            draft,
            listener: Listener::default(),
            listened,
        };
        drawing.changed();
        drawing.connect_drag(&overlay);
        drawing.connect_add(&overlay);
        drawing.connect_remove(&overlay);
        drawing.connect_hover(&overlay);
        drawing.connect_keys(&overlay);
        drawing.connect_focus(&overlay);
        (overlay, line, drawing)
    }

    fn curve(&self) -> FanCurve {
        self.draft.borrow().curve.clone()
    }

    /// Puts `curve` in place of the draft, `owned` saying whether it is the
    /// user's.
    fn set(&self, curve: FanCurve, owned: bool) {
        let held = {
            let mut draft = self.draft.borrow_mut();
            draft.coolest = axis_from(&curve.points);
            draft.selected = draft
                .selected
                .map(|index| index.min(curve.points.len().saturating_sub(1)));
            draft.curve = curve;
            draft.owned = owned;
            draft.hovered = None;
            draft.held.take()
        };
        if held.is_some() {
            self.set_cursor(None);
        }
        self.changed();
    }

    /// Runs `edit` on the draft, and where it changed the curve, takes the
    /// draft as the user's.
    fn edit(&self, edit: impl FnOnce(&mut Draft, Plot) -> Step) {
        let Some(plot) = self.plot() else {
            return;
        };
        let step = {
            let mut draft = self.draft.borrow_mut();
            let count = draft.curve.points.len();
            let step = edit(&mut draft, plot);
            if step == Step::Edited {
                draft.owned = true;
            }
            if draft.curve.points.len() != count {
                draft.renumbered();
            }
            step
        };
        if step != Step::Ignored {
            self.changed();
        }
    }

    fn plot(&self) -> Option<Plot> {
        let overlay = self.overlay.upgrade()?;
        Some(Plot::of(
            &overlay,
            f64::from(overlay.width()),
            f64::from(overlay.height()),
            self.draft.borrow().coolest,
        ))
    }

    fn set_cursor(&self, name: Option<&str>) {
        if let Some(overlay) = self.overlay.upgrade() {
            overlay.set_cursor_from_name(name);
        }
    }

    /// Redraws the draft and says it anew.
    fn changed(&self) {
        if let Some(overlay) = self.overlay.upgrade() {
            let description = {
                let draft = self.draft.borrow();
                let points = curve_description(&draft.curve);
                match draft
                    .selected
                    .and_then(|index| draft.curve.points.get(index))
                {
                    Some(&point) => format!("{points}. Selected: {}", point_label(point)),
                    None => points,
                }
            };
            overlay.update_property(&[gtk::accessible::Property::Description(&description)]);
        }
        self.redraw();
        if let Some(listener) = &*self.listener.borrow() {
            listener();
        }
    }

    /// Redraws the draft and the readout over it, for a change to what is
    /// pointed at or to the temperature rather than to the curve.
    fn redraw(&self) {
        for area in &self.areas {
            area.queue_draw();
        }
        let readout = self.draft.borrow().readout();
        self.readout.show(readout.as_ref());
    }

    fn connect_drag(&self, overlay: &gtk::Overlay) {
        let drag = gtk::GestureDrag::new();
        let began = self.clone();
        drag.connect_drag_begin(move |gesture, x, y| {
            let Some(plot) = began.plot() else {
                return;
            };
            // Released before the state is set, which can end the drag at once.
            let grabbed = began.draft.borrow_mut().grab(plot, x, y);
            if grabbed {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                began.set_cursor(Some("grabbing"));
                if let Some(overlay) = began.overlay.upgrade() {
                    overlay.grab_focus();
                }
                began.changed();
            } else {
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
        });
        let moved = self.clone();
        drag.connect_drag_update(move |_, dx, dy| {
            moved.edit(|draft, plot| draft.drag(plot, dx, dy));
        });
        let ended = self.clone();
        drag.connect_drag_end(move |_, _, _| {
            let held = ended.draft.borrow_mut().held.take();
            if held.is_some() {
                ended.set_cursor(None);
                ended.changed();
            }
        });
        overlay.add_controller(drag);
    }

    /// A double click away from every point adds one where it landed, short
    /// of the stretch past where a point may go.
    fn connect_add(&self, overlay: &gtk::Overlay) {
        let add = gtk::GestureClick::new();
        let adding = self.clone();
        add.connect_pressed(move |_, presses, x, y| {
            if presses != 2 {
                return;
            }
            adding.edit(|draft, plot| {
                if !plot.editable(x) || plot.hit(&draft.curve.points, x, y).is_some() {
                    return Step::Ignored;
                }
                let Some(index) = curve::insert(&mut draft.curve, plot.celsius_at(x)) else {
                    return Step::Ignored;
                };
                let at = draft.curve.points[index].celsius;
                draft.curve.points[index] =
                    curve::drag(&draft.curve, index, at, plot.percent_at(y));
                draft.selected = Some(index);
                Step::Edited
            });
        });
        overlay.add_controller(add);
    }

    fn connect_remove(&self, overlay: &gtk::Overlay) {
        let remove = gtk::GestureClick::builder()
            .button(gtk::gdk::BUTTON_SECONDARY)
            .build();
        let removing = self.clone();
        remove.connect_pressed(move |_, _, x, y| {
            removing.edit(|draft, plot| {
                let Some(index) = plot.hit(&draft.curve.points, x, y) else {
                    return Step::Ignored;
                };
                if !curve::remove(&mut draft.curve, index) {
                    return Step::Ignored;
                }
                draft.selected = Some(index.min(draft.curve.points.len() - 1));
                Step::Edited
            });
        });
        overlay.add_controller(remove);
    }

    fn connect_hover(&self, overlay: &gtk::Overlay) {
        let hover = gtk::EventControllerMotion::new();
        let hovering = self.clone();
        hover.connect_motion(move |_, x, y| {
            let Some(plot) = hovering.plot() else {
                return;
            };
            let over = hovering.draft.borrow_mut().hover(plot, x, y);
            let Some((hit, changed)) = over else {
                return;
            };
            hovering.set_cursor(hit.is_some().then_some("grab"));
            if changed {
                hovering.redraw();
            }
        });
        let left = self.clone();
        hover.connect_leave(move |_| {
            let hovered = {
                let mut draft = left.draft.borrow_mut();
                draft.pointer = None;
                draft.hovered.take()
            };
            if hovered.is_some() {
                left.redraw();
            }
        });
        overlay.add_controller(hover);
    }

    fn connect_keys(&self, overlay: &gtk::Overlay) {
        let keys = gtk::EventControllerKey::new();
        let keyed = self.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            let mut handled = false;
            keyed.edit(|draft, _| {
                let step = press(draft, key, state.contains(gdk::ModifierType::SHIFT_MASK));
                handled = step != Step::Ignored;
                step
            });
            if handled {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        overlay.add_controller(keys);
    }

    /// Rings the selected point only while the keys reach it.
    fn connect_focus(&self, overlay: &gtk::Overlay) {
        let focus = gtk::EventControllerFocus::new();
        for entering in [true, false] {
            let focused = self.clone();
            let handler = move |_: &gtk::EventControllerFocus| {
                {
                    let mut draft = focused.draft.borrow_mut();
                    draft.focused = entering;
                    if entering && draft.selected.is_none() {
                        draft.selected = Some(0);
                    }
                }
                focused.changed();
            };
            if entering {
                focus.connect_enter(handler);
            } else {
                focus.connect_leave(handler);
            }
        }
        overlay.add_controller(focus);
    }

    /// Marks the temperature the curve is followed by for as long as the
    /// drawing is on screen, once the thresholds that pick it are known.
    fn follow(&self, feed: &Rc<Feed>) {
        let Some(overlay) = self.overlay.upgrade() else {
            return;
        };
        let drawing = self.clone();
        show_while_mapped(feed, &overlay, Request::THERMAL, move |reading| {
            let listened = drawing.listened.borrow();
            let (Some(state), Some(thresholds)) = (&reading.thermal, &*listened) else {
                return;
            };
            let now = curve_input(state, thresholds).map(kelvin_to_celsius);
            let was = std::mem::replace(&mut drawing.draft.borrow_mut().now, now);
            if was != now {
                drawing.redraw();
            }
        });
    }
}

/// What the draft is weighed against: the user's curve the fans follow, and
/// what Reset puts back — that curve, or the one the draft was started from.
struct Baseline {
    in_force: Option<FanCurve>,
    base: FanCurve,
}

impl Baseline {
    /// Whether `draft` is the user's and one the fans do not follow.
    fn pending(&self, draft: &Draft) -> bool {
        draft.owned && self.in_force.as_ref() != Some(&draft.curve)
    }

    /// Records what a reading found the fans following, and with it that
    /// `draft`, which was not pending, holds nothing of the user's: a draft
    /// edited back to the curve in force would otherwise turn pending as
    /// that curve goes.
    fn found(&mut self, in_force: Option<&FanCurve>, draft: &mut Draft) {
        if let Some(curve) = in_force {
            self.base = curve.clone();
        }
        self.in_force = in_force.cloned();
        draft.owned = false;
    }
}

/// Told of the draft after every change to it, whatever made it.
type Followers = Rc<RefCell<Vec<Box<dyn Fn(&FanCurve)>>>>;

/// The editor's row: the readout and the help over the drawing, and under
/// it the summary beside Apply and Reset, those shown while the draft
/// differs from the curve in force.
pub(super) struct CurveEditor {
    pub(super) row: adw::PreferencesRow,
    drawing: Drawing,
    followers: Followers,
    baseline: Rc<RefCell<Baseline>>,
    pub(super) apply: gtk::Button,
    pub(super) reset: gtk::Button,
}

impl CurveEditor {
    /// `listened` is the thresholds the group reads, which pick the
    /// temperature the marker stands at.
    pub(super) fn new(seed: FanCurve, listened: Listened) -> Self {
        let (overlay, readout, drawing) = Drawing::new(seed.clone(), listened);
        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();
        header.append(&readout);
        header.append(&help_button());
        style();
        let summary = Landmarks::new();
        let reset = gtk::Button::with_mnemonic("_Reset");
        let apply = gtk::Button::with_mnemonic("_Apply");
        // Added rather than set: setting the classes drops the `text-button`
        // the label gave it, and its padding with it.
        apply.add_css_class("suggested-action");
        let buttons = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .build();
        buttons.append(&reset);
        buttons.append(&apply);
        // The summary takes the room the buttons leave, rather than a line
        // of its own, until the row is too narrow for both.
        let footer = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(2)
            .column_spacing(8)
            .row_spacing(8)
            .css_classes([FOOTER_CLASS])
            .build();
        let child = |widget: &gtk::Widget| {
            let child = gtk::FlowBoxChild::builder()
                .child(widget)
                .focusable(false)
                .build();
            footer.append(&child);
            child
        };
        child(summary.widget.upcast_ref());
        let bar = child(buttons.upcast_ref());
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&header);
        content.append(&overlay);
        content.append(&footer);
        let row = adw::PreferencesRow::builder()
            .title("Fan curve")
            .activatable(false)
            .child(&content)
            .build();
        let baseline = Rc::new(RefCell::new(Baseline {
            in_force: None,
            base: seed,
        }));
        let followers = Followers::default();
        let (weighed, draft, told) = (baseline.clone(), drawing.draft.clone(), followers.clone());
        let (applying, resetting, bar, summed) = (
            apply.downgrade(),
            reset.downgrade(),
            bar.downgrade(),
            summary.downgraded(),
        );
        drawing.listener.replace(Some(Box::new(move || {
            let (Some(apply), Some(reset), Some(bar), Some(summary)) = (
                applying.upgrade(),
                resetting.upgrade(),
                bar.upgrade(),
                summed.upgrade(),
            ) else {
                return;
            };
            let baseline = weighed.borrow();
            let draft = &draft.borrow().curve;
            show_landmarks(&summary, &curve_landmarks(draft));
            let pending = baseline.in_force.as_ref() != Some(draft);
            let moved = baseline.base != *draft;
            // Apply's sensitivity is `connect_button`'s, held off while its write runs.
            apply.set_visible(pending);
            reset.set_sensitive(moved);
            bar.set_visible(pending || moved);
            for follower in &*told.borrow() {
                follower(draft);
            }
        })));
        drawing.changed();
        Self {
            row,
            drawing,
            followers,
            baseline,
            apply,
            reset,
        }
    }

    /// Tells `follower` of the draft after every change to it, the first
    /// time now.
    pub(super) fn follow_draft(&self, follower: impl Fn(&FanCurve) + 'static) {
        follower(&self.drawing.curve());
        self.followers.borrow_mut().push(Box::new(follower));
    }

    /// The curve Apply would write.
    pub(super) fn draft(&self) -> FanCurve {
        self.drawing.curve()
    }

    /// Whether the draft is the user's and one the fans do not follow, which
    /// no reading may overwrite.
    pub(super) fn pending(&self) -> bool {
        self.baseline.borrow().pending(&self.drawing.draft.borrow())
    }

    /// Puts `curve` in place of the draft as the user's, for a shape picked:
    /// Reset still puts back the curve in force.
    pub(super) fn propose(&self, curve: FanCurve) {
        self.drawing.set(curve, true);
    }

    /// Records the user's curve the fans follow, None where they follow
    /// none, and draws it. Not for a pending draft, which it would replace.
    pub(super) fn show_in_force(&self, curve: Option<FanCurve>) {
        self.baseline
            .borrow_mut()
            .found(curve.as_ref(), &mut self.drawing.draft.borrow_mut());
        match curve {
            Some(curve) => self.drawing.set(curve, false),
            None => self.drawing.changed(),
        }
    }

    /// Records `curve` as written, the draft perhaps having moved on since.
    pub(super) fn applied(&self, curve: FanCurve) {
        let moved_on = self.drawing.curve() != curve;
        *self.baseline.borrow_mut() = Baseline {
            in_force: Some(curve.clone()),
            base: curve,
        };
        self.drawing.draft.borrow_mut().owned = moved_on;
        self.drawing.changed();
    }

    /// Puts back what the draft started from.
    pub(super) fn reset(&self) {
        let base = self.baseline.borrow().base.clone();
        self.drawing.set(base, true);
    }

    /// Drops unapplied changes, so the next reading is drawn rather than held
    /// off.
    pub(super) fn discard(&self) {
        let back = {
            let baseline = self.baseline.borrow();
            baseline
                .in_force
                .clone()
                .unwrap_or_else(|| baseline.base.clone())
        };
        self.drawing.set(back, false);
    }

    /// Subscribes the marker to the reading while the drawing is on screen.
    pub(super) fn watch(&self, feed: &Rc<Feed>) {
        self.drawing.follow(feed);
    }
}

/// A button left dim until it is pointed at or open, so it does not
/// compete with the readout beside it.
const QUIET_CLASS: &str = "frameguin-quiet";
/// A value set apart from the words around it, in no accent color: it marks
/// what moves, not one thing above the rest.
const CHIP_CLASS: &str = "frameguin-chip";

/// Lays two halves side by side without the padding and the hover a flow box
/// gives its children for drawing a selection, which this one has none of.
const FOOTER_CLASS: &str = "frameguin-footer";

fn style() {
    crate::window::add_css(&format!(
        ".{QUIET_CLASS} > button:not(:hover):not(:checked):not(:active) {{ opacity: 0.6; }}
         .{CHIP_CLASS} {{ padding: 0 7px; border-radius: 999px; font-weight: 600;
             background-color: alpha(currentColor, 0.1); font-feature-settings: \"tnum\"; }}
         .{FOOTER_CLASS} > flowboxchild {{ padding: 0; background: none; box-shadow: none; }}"
    ));
}

/// The summary under the drawing: where the curve starts and where it is at
/// full speed, one to a line, the words in one column and the temperatures
/// in chips lined up in the next. Two lines, which is every landmark a curve
/// has.
struct Landmarks {
    widget: gtk::Grid,
    lines: [(gtk::Label, gtk::Label); 2],
}

impl Landmarks {
    fn new() -> Self {
        let widget = gtk::Grid::builder()
            .column_spacing(6)
            .row_spacing(4)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        let line = |row| {
            let words = gtk::Label::builder()
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build();
            let value = gtk::Label::builder().halign(gtk::Align::Start).build();
            value.add_css_class(CHIP_CLASS);
            widget.attach(&words, 0, row, 1, 1);
            widget.attach(&value, 1, row, 1, 1);
            (words, value)
        };
        let lines = [line(0), line(1)];
        Self { widget, lines }
    }

    fn downgraded(&self) -> WeakLandmarks {
        WeakLandmarks(
            self.lines
                .each_ref()
                .map(|(words, value)| (words.downgrade(), value.downgrade())),
        )
    }
}

/// [`Landmarks`] as the listener holds them, beside the widgets it outlives.
struct WeakLandmarks([(glib::WeakRef<gtk::Label>, glib::WeakRef<gtk::Label>); 2]);

impl WeakLandmarks {
    fn upgrade(&self) -> Option<Vec<(gtk::Label, gtk::Label)>> {
        self.0
            .iter()
            .map(|(words, value)| Some((words.upgrade()?, value.upgrade()?)))
            .collect()
    }
}

fn show_landmarks(lines: &[(gtk::Label, gtk::Label)], landmarks: &[Landmark]) {
    for (index, (words, value)) in lines.iter().enumerate() {
        let landmark = landmarks.get(index);
        words.set_visible(landmark.is_some());
        words.set_label(landmark.map_or("", |landmark| landmark.label));
        let temperature = landmark.and_then(|landmark| landmark.value.as_deref());
        value.set_visible(temperature.is_some());
        value.set_label(temperature.unwrap_or_default());
    }
}

/// The help, behind a button so the drawing keeps the room: a paragraph for
/// the pointer, one for the keys, and one for what the curve is followed by
/// and for how long.
fn help_button() -> gtk::MenuButton {
    let keys = format!(
        "Left and Right pick a point, and Up and Down change its speed by {}. Shift with Left \
         or Right moves it by {}. Insert adds a point after it, and Delete removes it.",
        percent_label(PERCENT_STEP),
        celsius_label(1),
    );
    // Pango markup, a setting the app names set in bold.
    let topics = [
        (
            "Mouse",
            "Drag a point to move it. Double-click to add a point, and right-click one to \
             remove it."
                .into(),
        ),
        ("Keyboard", glib::markup_escape_text(&keys)),
        (
            "Following the Curve",
            "The fan follows the hottest of the sensors the firmware's own fan control \
             watches, which the dashed line marks. A speed is a share of the range the fan \
             runs in: 1% is its slowest, and 0% stops it. The last point always stays at \
             full speed, by 100 °C at the latest, and the hatched stretch past it holds the fan \
             there. Frameguin follows the curve through a sleep and a restart, until the switch \
             is turned off."
                .into(),
        ),
    ];
    let help = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    for (heading, body) in topics {
        let topic = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        topic.append(
            &gtk::Label::builder()
                .label(heading)
                .xalign(0.0)
                .css_classes(["heading"])
                .build(),
        );
        topic.append(
            &gtk::Label::builder()
                .label(body.as_str())
                .use_markup(true)
                .wrap(true)
                .max_width_chars(40)
                .xalign(0.0)
                .build(),
        );
        help.append(&topic);
    }
    // Adwaita and Breeze both draw this name as a monochrome symbolic, where
    // Breeze has no `dialog-information-symbolic` and falls back to a color one.
    let button = gtk::MenuButton::builder()
        .icon_name("help-about-symbolic")
        .tooltip_text("How to edit the curve")
        .valign(gtk::Align::Center)
        .popover(&gtk::Popover::builder().child(&help).build())
        .css_classes(["flat", "circular", QUIET_CLASS])
        .build();
    button.update_property(&[gtk::accessible::Property::Label("How to edit the curve")]);
    button
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, FanCurve};
    use gtk4::gdk::Key;

    use super::chart::{Frame, Plot};
    use super::{Baseline, Draft, Step, axis_from, press, step};

    fn at(celsius: u8, percent: u8) -> CurvePoint {
        CurvePoint { celsius, percent }
    }

    #[test]
    fn the_axis_starts_cooler_only_for_a_curve_that_does() {
        assert_eq!(axis_from(&[at(40, 0), at(80, 100)]), 20);
        assert_eq!(axis_from(&[at(5, 0), at(80, 100)]), 5);
        assert_eq!(axis_from(&[]), 20);
    }

    fn draft(points: &[(u8, u8)], selected: Option<usize>) -> Draft {
        let mut draft = Draft::new(FanCurve {
            points: points.iter().map(|&(c, p)| at(c, p)).collect(),
        });
        draft.selected = selected;
        draft
    }

    fn pairs(draft: &Draft) -> Vec<(u8, u8)> {
        draft
            .curve
            .points
            .iter()
            .map(|p| (p.celsius, p.percent))
            .collect()
    }

    #[test]
    fn the_arrows_pick_a_point_and_stop_at_either_end() {
        let mut picked = draft(&[(40, 0), (60, 30), (80, 100)], None);
        assert_eq!(step(&mut picked, Key::Right, false), Step::Selected);
        assert_eq!(picked.selected, Some(0));
        step(&mut picked, Key::Right, false);
        step(&mut picked, Key::Right, false);
        step(&mut picked, Key::Right, false);
        assert_eq!(picked.selected, Some(2));
        step(&mut picked, Key::Left, false);
        assert_eq!(picked.selected, Some(1));
        assert_eq!(pairs(&picked), [(40, 0), (60, 30), (80, 100)]);
    }

    #[test]
    fn up_and_down_move_the_speed_and_shift_the_temperature_within_the_neighbours() {
        let mut moved = draft(&[(40, 0), (60, 30), (80, 100)], Some(1));
        assert_eq!(step(&mut moved, Key::Up, false), Step::Edited);
        step(&mut moved, Key::Right, true);
        assert_eq!(pairs(&moved), [(40, 0), (61, 35), (80, 100)]);
        let mut held = draft(&[(40, 0), (41, 30), (80, 100)], Some(1));
        assert_eq!(step(&mut held, Key::Left, true), Step::Selected);
        assert_eq!(step(&mut held, Key::Up, false), Step::Edited);
        let mut last = draft(&[(40, 0), (80, 100)], Some(1));
        assert_eq!(step(&mut last, Key::Down, false), Step::Selected);
    }

    #[test]
    fn insert_adds_a_point_after_the_selected_and_delete_removes_it() {
        let mut edited = draft(&[(40, 0), (60, 30), (80, 100)], Some(1));
        assert_eq!(step(&mut edited, Key::Insert, false), Step::Edited);
        assert_eq!(edited.selected, Some(2));
        assert_eq!(pairs(&edited)[2], (70, 65));
        assert_eq!(step(&mut edited, Key::Delete, false), Step::Edited);
        assert_eq!(pairs(&edited), [(40, 0), (60, 30), (80, 100)]);
        step(&mut edited, Key::Right, false);
        assert_eq!(step(&mut edited, Key::Delete, false), Step::Selected);
        assert_eq!(step(&mut edited, Key::a, false), Step::Ignored);
    }

    #[test]
    fn a_key_taking_the_first_point_past_the_axis_widens_it() {
        let mut cooled = draft(&[(20, 0), (80, 100)], Some(0));
        assert_eq!(step(&mut cooled, Key::Left, true), Step::Edited);
        assert_eq!(pairs(&cooled)[0], (19, 0));
        assert_eq!(cooled.coolest, 19);
        step(&mut cooled, Key::Right, true);
        assert_eq!(pairs(&cooled)[0], (20, 0));
        assert_eq!(cooled.coolest, 19);
    }

    #[test]
    fn a_key_moves_the_readout_off_the_point_the_pointer_rests_on() {
        let mut pointed = draft(&[(40, 0), (60, 30), (80, 100)], Some(1));
        pointed.focused = true;
        pointed.hovered = Some(1);
        assert_eq!(press(&mut pointed, Key::a, false), Step::Ignored);
        assert_eq!(pointed.hovered, Some(1));
        assert_eq!(press(&mut pointed, Key::Right, false), Step::Selected);
        assert_eq!(pointed.readout().unwrap().title, "Point 3");
    }

    fn plot() -> Plot {
        Plot {
            width: 800.0,
            height: 100.0,
            coolest: 20,
            frame: Frame {
                left: 0.0,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            },
        }
    }

    #[test]
    fn a_point_taken_off_its_center_moves_only_as_far_as_the_pointer() {
        let mut taken = draft(&[(40, 0), (60, 30), (80, 100)], None);
        let (x, y) = plot().point(at(60, 30));
        assert!(taken.grab(plot(), x + 8.0, y - 8.0));
        assert_eq!(taken.selected, Some(1));
        assert_eq!(taken.drag(plot(), 0.4, 0.4), Step::Ignored);
        assert_eq!(taken.drag(plot(), 20.0, -10.0), Step::Edited);
        assert_eq!(pairs(&taken), [(40, 0), (62, 40), (80, 100)]);
        assert!(!taken.grab(plot(), x + 100.0, y));
        assert_eq!(taken.drag(plot(), 20.0, 0.0), Step::Ignored);
    }

    #[test]
    fn a_pointer_that_did_not_move_hovers_nothing_again_after_a_key() {
        let mut pointed = draft(&[(40, 0), (60, 30), (80, 100)], Some(1));
        let (x, y) = plot().point(at(60, 30));
        assert_eq!(pointed.hover(plot(), x, y), Some((Some(1), true)));
        press(&mut pointed, Key::Right, false);
        assert_eq!(pointed.hover(plot(), x, y), None);
        assert_eq!(pointed.hovered, None);
        assert_eq!(pointed.hover(plot(), x + 1.0, y), Some((Some(1), true)));
    }

    #[test]
    fn a_renumbered_curve_leaves_no_point_held_or_hovered() {
        let mut dragged = draft(&[(40, 0), (60, 30), (80, 100)], Some(1));
        dragged.held = Some((1, 0.0, 0.0));
        dragged.hovered = Some(1);
        dragged.renumbered();
        assert_eq!(dragged.held, None);
        assert_eq!(dragged.hovered, None);
    }

    #[test]
    fn a_draft_edited_back_to_the_curve_in_force_stays_settled_as_that_curve_goes() {
        let mut edited = draft(&[(40, 0), (80, 100)], Some(0));
        let mut baseline = Baseline {
            in_force: Some(edited.curve.clone()),
            base: edited.curve.clone(),
        };
        edited.owned = true;
        step(&mut edited, Key::Right, true);
        assert!(baseline.pending(&edited));
        step(&mut edited, Key::Left, true);
        assert!(!baseline.pending(&edited));
        baseline.found(None, &mut edited);
        assert!(!baseline.pending(&edited));
    }

    #[test]
    fn the_readout_names_the_selected_point_only_while_the_keys_reach_it() {
        let mut shown = draft(&[(40, 0), (60, 30), (80, 100)], Some(1));
        assert_eq!(shown.readout(), None);
        shown.now = Some(50);
        assert_eq!(shown.readout().unwrap().title, "At 50 °C");
        assert_eq!(shown.readout().unwrap().value, "15%");
        shown.focused = true;
        assert_eq!(shown.readout().unwrap().title, "Point 2");
        shown.hovered = Some(2);
        assert_eq!(shown.readout().unwrap().value, "80 °C · 100%");
        shown.held = Some((0, 0.0, 0.0));
        assert_eq!(shown.readout().unwrap().title, "Point 1");
    }
}
