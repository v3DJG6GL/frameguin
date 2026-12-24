//! The fan curve drawn: the frame its labels need, the grid, the curve with
//! its points and the pills naming the active one, and the temperature the
//! curve is followed by. Only cairo and Pango are here; what the drawing
//! shows is handed in as a [`View`], which nothing here can edit.

use std::f64::consts::{FRAC_PI_2, TAU};

use frameguin_contract::{CurvePoint, MAX_CURVE_CELSIUS, MAX_FAN_PERCENT};
use frameguin_modelview::battery::reading::PERCENT_UNIT;
use frameguin_modelview::fan::{CELSIUS_STRIDES, PERCENT_STRIDES, stride, tick_label, ticks};
use frameguin_modelview::thermal::{CELSIUS_UNIT, celsius_label};
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{cairo, pango};

use crate::layers::BLUE_CLASS;

/// Where the temperature axis starts unless the curve's first point is
/// cooler.
pub(super) const AXIS_FROM_CELSIUS: u8 = 20;
/// Where the temperature axis ends: past [`MAX_CURVE_CELSIUS`], where no
/// point may go, so a sensor reading hotter is still marked where it reads.
const AXIS_TO_CELSIUS: u8 = 110;
/// The grid's spacing along the temperature axis, whichever labels it
/// carries.
const CELSIUS_GRID: u8 = 10;

/// The labels' size against the widget's own font, libadwaita's caption's.
const LABEL_PERCENT: i32 = 82;
/// Between an axis and its labels.
const TICK_GAP: f64 = 6.0;
/// Between an axis and a pill on it.
const PILL_GAP: f64 = 3.0;
const PILL_PAD: f64 = 5.0;
/// Between the first temperature label and the axis's unit.
const UNIT_GAP: f64 = 4.0;
/// Where the marker's pill sits above the plot, and the room under it.
const LIVE_TOP: f64 = 2.0;
const LIVE_GAP: f64 = 5.0;

const POINT_RADIUS: f64 = 4.5;
const POINT_RING: f64 = 1.75;
const HOVERED_RADIUS: f64 = 5.0;
const HOVERED_HALO: f64 = 5.0;
const HELD_RADIUS: f64 = 5.5;
const HELD_HALO: f64 = 6.5;
/// The ring around the selected point, apart from it by a gap.
const FOCUS_GAP: f64 = 2.0;
const FOCUS_RING: f64 = 2.0;
const DOT_RADIUS: f64 = 4.5;
/// What is cut from the curve around the dot, so the two read apart.
const DOT_GAP: f64 = 2.0;
/// How near a point the pointer has to be to take it, kept apart from the
/// drawn radius so a thin ring stays easy to grab.
const HIT_RADIUS: f64 = 12.0;
const DASH: [f64; 2] = [3.0, 3.0];
/// The spacing of the hatching over the stretch no point may go.
const HATCH: f64 = 6.0;

const VERTICAL_ALPHA: f64 = 0.06;
const HATCH_ALPHA: f64 = 0.08;
const HORIZONTAL_ALPHA: f64 = 0.11;
const AXIS_ALPHA: f64 = 0.25;
const LABEL_ALPHA: f64 = 0.55;
const LIVE_ALPHA: f64 = 0.1;
const DROP_ALPHA: f64 = 0.45;
const FILL_ALPHAS: (f64, f64) = (0.16, 0.02);
const HOVERED_ALPHA: f64 = 0.18;
const HELD_ALPHA: f64 = 0.25;
const FOCUS_ALPHA: f64 = 0.5;

#[derive(Clone, Copy)]
pub(super) enum Layer {
    Grid,
    Marker,
    Curve,
    Now,
}

/// The dot is the foreground's, the one color that cannot be taken for the
/// curve's whatever accent the user set.
pub(super) const LAYERS: [(Option<&str>, Layer); 4] = [
    (None, Layer::Grid),
    (Some("dim-label"), Layer::Marker),
    (Some(BLUE_CLASS), Layer::Curve),
    (None, Layer::Now),
];

/// What the drawing shows: the draft's points, which of them the pointer
/// or the keys are on, and the temperature the curve is followed by.
pub(super) struct View<'a> {
    pub(super) points: &'a [CurvePoint],
    pub(super) held: Option<usize>,
    pub(super) hovered: Option<usize>,
    /// Only while the keys reach it.
    pub(super) selected: Option<usize>,
    /// In °C.
    pub(super) now: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Look {
    Held,
    Hovered,
    Selected,
}

impl View<'_> {
    pub(super) fn look(&self, index: usize) -> Option<Look> {
        [
            (self.held, Look::Held),
            (self.hovered, Look::Hovered),
            (self.selected, Look::Selected),
        ]
        .into_iter()
        .find(|&(at, _)| at == Some(index))
        .map(|(_, look)| look)
    }

    /// The point the readout names: the one held, else the one under the
    /// pointer, else the one the keys move.
    pub(super) fn active(&self) -> Option<usize> {
        self.held
            .or(self.hovered)
            .or(self.selected)
            .filter(|&index| index < self.points.len())
    }
}

/// The room around the plot for the labels on its axes, measured in the
/// widget's own font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    pub(super) left: f64,
    pub(super) right: f64,
    pub(super) top: f64,
    pub(super) bottom: f64,
}

impl Frame {
    fn measure(widget: &impl IsA<gtk::Widget>) -> Self {
        let widest = |value| size(&text(widget, &tick_label(value), pango::Weight::Normal)).0;
        let (pill, line) = size(&text(
            widget,
            &tick_label(MAX_CURVE_CELSIUS),
            pango::Weight::Semibold,
        ));
        let (pill, pill_height) = (pill + 2.0 * PILL_PAD, line + 2.0);
        let unit = size(&text(widget, CELSIUS_UNIT, pango::Weight::Normal)).0;
        let half = widest(MAX_CURVE_CELSIUS) / 2.0;
        Self {
            left: (widest(MAX_FAN_PERCENT) + TICK_GAP)
                .max(pill + PILL_GAP)
                .max(half + UNIT_GAP + unit)
                .ceil(),
            // No label or point sits at the axis's end, only the marker's
            // dot for a reading past it.
            right: DOT_RADIUS.ceil(),
            top: (LIVE_TOP + pill_height + LIVE_GAP).ceil(),
            bottom: (TICK_GAP + line).max(PILL_GAP + pill_height).ceil() + 1.0,
        }
    }
}

/// Where the plot's axes sit in a drawing of `width` by `height`, the
/// temperature axis starting at `coolest`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Plot {
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) coolest: u8,
    pub(super) frame: Frame,
}

impl Plot {
    pub(super) fn of(widget: &impl IsA<gtk::Widget>, width: f64, height: f64, coolest: u8) -> Self {
        Self {
            width,
            height,
            coolest,
            frame: Frame::measure(widget),
        }
    }

    fn span_x(self) -> f64 {
        (self.width - self.frame.left - self.frame.right).max(1.0)
    }

    fn span_y(self) -> f64 {
        (self.height - self.frame.top - self.frame.bottom).max(1.0)
    }

    fn degrees(self) -> f64 {
        f64::from(AXIS_TO_CELSIUS.saturating_sub(self.coolest).max(1))
    }

    pub(super) fn x(self, celsius: f64) -> f64 {
        self.frame.left + self.span_x() * (celsius - f64::from(self.coolest)) / self.degrees()
    }

    pub(super) fn y(self, percent: f64) -> f64 {
        self.frame.top + self.span_y() * (1.0 - percent / f64::from(MAX_FAN_PERCENT))
    }

    pub(super) fn point(self, point: CurvePoint) -> (f64, f64) {
        (
            self.x(f64::from(point.celsius)),
            self.y(f64::from(point.percent)),
        )
    }

    /// Whether `x` is short of the stretch past [`MAX_CURVE_CELSIUS`].
    pub(super) fn editable(self, x: f64) -> bool {
        x <= self.x(f64::from(MAX_CURVE_CELSIUS))
    }

    /// The temperature under `x`, held to where a point may go.
    pub(super) fn celsius_at(self, x: f64) -> u8 {
        let celsius =
            f64::from(self.coolest) + (x - self.frame.left) / self.span_x() * self.degrees();
        whole(celsius, self.coolest, MAX_CURVE_CELSIUS)
    }

    /// The speed under `y`, held to the axis.
    pub(super) fn percent_at(self, y: f64) -> u8 {
        let percent = (1.0 - (y - self.frame.top) / self.span_y()) * f64::from(MAX_FAN_PERCENT);
        whole(percent, 0, MAX_FAN_PERCENT)
    }

    /// The point nearest `(x, y)` within reach of the pointer.
    pub(super) fn hit(self, points: &[CurvePoint], x: f64, y: f64) -> Option<usize> {
        points
            .iter()
            .map(|&point| {
                let (px, py) = self.point(point);
                (px - x).hypot(py - y)
            })
            .enumerate()
            .filter(|&(_, distance)| distance <= HIT_RADIUS)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    /// The temperature the marker stands at, held to the axis.
    fn marked(self, now: i32) -> f64 {
        f64::from(now.clamp(i32::from(self.coolest), i32::from(AXIS_TO_CELSIUS)))
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped into a u8 range before the cast"
)]
fn whole(value: f64, low: u8, high: u8) -> u8 {
    value.round().clamp(f64::from(low), f64::from(high)) as u8
}

/// The speed the drawn line sits at for `celsius`, unrounded so a mark put
/// on it lands on it.
fn on_line(points: &[CurvePoint], celsius: f64) -> Option<f64> {
    let (first, last) = (points.first()?, points.last()?);
    if celsius <= f64::from(first.celsius) {
        return Some(f64::from(first.percent));
    }
    let after = points.windows(2).find_map(|pair| {
        let (low, high) = (pair[0], pair[1]);
        let (x1, x2) = (f64::from(low.celsius), f64::from(high.celsius));
        let (y1, y2) = (f64::from(low.percent), f64::from(high.percent));
        (celsius <= x2).then(|| y1 + (y2 - y1) * (celsius - x1) / (x2 - x1))
    });
    Some(after.unwrap_or(f64::from(last.percent)))
}

/// A one-pixel line's center on a pixel's middle, so it covers whole pixels.
fn crisp(at: f64) -> f64 {
    at.round() + 0.5
}

fn text(widget: &impl IsA<gtk::Widget>, words: &str, weight: pango::Weight) -> pango::Layout {
    let layout = widget.create_pango_layout(Some(words));
    let mut font = widget
        .pango_context()
        .font_description()
        .unwrap_or_default();
    let scaled = font.size() * LABEL_PERCENT / 100;
    if font.is_size_absolute() {
        font.set_absolute_size(f64::from(scaled));
    } else {
        font.set_size(scaled);
    }
    font.set_weight(weight);
    layout.set_font_description(Some(&font));
    // Tabular figures, so a label does not change width as its value moves.
    let attributes = pango::AttrList::new();
    attributes.insert(pango::AttrFontFeatures::new("tnum 1"));
    layout.set_attributes(Some(&attributes));
    layout
}

fn size(layout: &pango::Layout) -> (f64, f64) {
    let (width, height) = layout.pixel_size();
    (f64::from(width), f64::from(height))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

/// A value on an axis set in a filled capsule.
struct Pill {
    rect: Rect,
    layout: pango::Layout,
}

impl Pill {
    fn new(
        widget: &impl IsA<gtk::Widget>,
        words: &str,
        place: impl FnOnce(f64, f64) -> (f64, f64),
    ) -> Self {
        let layout = text(widget, words, pango::Weight::Semibold);
        let (width, height) = size(&layout);
        let (width, height) = (width + 2.0 * PILL_PAD, height + 2.0);
        let (x, y) = place(width, height);
        Self {
            rect: Rect {
                x,
                y,
                width,
                height,
            },
            layout,
        }
    }

    fn trace(&self, cr: &cairo::Context) {
        let Rect {
            x,
            y,
            width,
            height,
        } = self.rect;
        let radius = height / 2.0;
        cr.new_sub_path();
        cr.arc(
            x + width - radius,
            y + radius,
            radius,
            -FRAC_PI_2,
            FRAC_PI_2,
        );
        cr.arc(x + radius, y + radius, radius, FRAC_PI_2, 3.0 * FRAC_PI_2);
        cr.close_path();
    }

    fn words_at(&self, cr: &cairo::Context) {
        cr.move_to(self.rect.x + PILL_PAD, self.rect.y + 1.0);
    }
}

/// The active point's values, each on its own axis over the label there.
fn pills(area: &gtk::DrawingArea, plot: Plot, view: &View) -> Vec<Pill> {
    let Some(point) = view.active().map(|index| view.points[index]) else {
        return Vec::new();
    };
    let (x, y) = plot.point(point);
    let below = Pill::new(area, &tick_label(point.celsius), |width, _| {
        (
            (x - width / 2.0).clamp(0.0, (plot.width - width).max(0.0)),
            plot.y(0.0) + PILL_GAP,
        )
    });
    let beside = Pill::new(area, &tick_label(point.percent), |width, height| {
        (
            plot.x(f64::from(plot.coolest)) - PILL_GAP - width,
            y - height / 2.0,
        )
    });
    vec![below, beside]
}

/// Sets the source to `area`'s own color at `alpha` of its own opacity.
fn tint(cr: &cairo::Context, area: &gtk::DrawingArea, alpha: f64) {
    let color = area.color();
    cr.set_source_rgba(
        f64::from(color.red()),
        f64::from(color.green()),
        f64::from(color.blue()),
        f64::from(color.alpha()) * alpha,
    );
}

/// Erases what this layer drew under the path, so the layers beneath show
/// through.
fn punch(cr: &cairo::Context) -> Result<(), cairo::Error> {
    cr.set_operator(cairo::Operator::Clear);
    let filled = cr.fill();
    cr.set_operator(cairo::Operator::Over);
    filled
}

fn disc(cr: &cairo::Context, (x, y): (f64, f64), radius: f64) {
    cr.new_sub_path();
    cr.arc(x, y, radius, 0.0, TAU);
}

pub(super) fn paint(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    plot: Plot,
    view: &View,
    layer: Layer,
) -> Result<(), cairo::Error> {
    match layer {
        Layer::Grid => paint_grid(area, cr, plot, view),
        Layer::Marker => paint_marker(cr, plot, view),
        Layer::Curve => paint_curve(area, cr, plot, view),
        Layer::Now => paint_now(area, cr, plot, view),
    }
}

/// Sets `layout` at `(x, y)` unless a pill covers its ink, the line's
/// spacing around the figures being free to run under a pill.
fn label(cr: &cairo::Context, layout: &pango::Layout, (x, y): (f64, f64), pills: &[Pill]) {
    let (ink, _) = layout.pixel_extents();
    let rect = Rect {
        x: x + f64::from(ink.x()),
        y: y + f64::from(ink.y()),
        width: f64::from(ink.width()),
        height: f64::from(ink.height()),
    };
    if pills.iter().any(|pill| pill.rect.overlaps(rect)) {
        return;
    }
    cr.move_to(x, y);
    pangocairo::functions::show_layout(cr, layout);
}

fn paint_grid(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    plot: Plot,
    view: &View,
) -> Result<(), cairo::Error> {
    let pills = pills(area, plot, view);
    let (left, right) = (
        plot.x(f64::from(plot.coolest)),
        plot.x(f64::from(AXIS_TO_CELSIUS)),
    );
    let (top, bottom) = (plot.y(f64::from(MAX_FAN_PERCENT)), plot.y(0.0));
    let figure = |value| text(area, &tick_label(value), pango::Weight::Normal);
    let (widest, line) = size(&figure(MAX_CURVE_CELSIUS));
    let celsius_stride = stride(
        &CELSIUS_STRIDES,
        plot.span_x() / plot.degrees(),
        widest + TICK_GAP,
    );
    let percent_stride = stride(
        &PERCENT_STRIDES,
        plot.span_y() / f64::from(MAX_FAN_PERCENT),
        line + 2.0 * PILL_GAP,
    );

    cr.set_line_width(1.0);
    hatch(cr, plot.x(f64::from(MAX_CURVE_CELSIUS)), right, top, bottom);
    tint(cr, area, HATCH_ALPHA);
    cr.stroke()?;
    tint(cr, area, VERTICAL_ALPHA);
    for celsius in ticks(plot.coolest, AXIS_TO_CELSIUS, CELSIUS_GRID) {
        if celsius > plot.coolest {
            let x = crisp(plot.x(f64::from(celsius)));
            cr.move_to(x, top);
            cr.line_to(x, bottom);
        }
    }
    cr.stroke()?;
    tint(cr, area, HORIZONTAL_ALPHA);
    for percent in ticks(1, MAX_FAN_PERCENT, percent_stride) {
        let y = crisp(plot.y(f64::from(percent)));
        cr.move_to(left, y);
        cr.line_to(right, y);
    }
    cr.stroke()?;
    tint(cr, area, AXIS_ALPHA);
    cr.move_to(crisp(left), top);
    cr.line_to(crisp(left), crisp(bottom));
    cr.line_to(right, crisp(bottom));
    cr.stroke()?;

    tint(cr, area, LABEL_ALPHA);
    for celsius in ticks(plot.coolest, MAX_CURVE_CELSIUS, celsius_stride) {
        let layout = figure(celsius);
        let x = plot.x(f64::from(celsius)) - size(&layout).0 / 2.0;
        label(cr, &layout, (x, bottom + TICK_GAP), &pills);
    }
    for percent in ticks(0, MAX_FAN_PERCENT, percent_stride) {
        let layout = figure(percent);
        let (width, height) = size(&layout);
        let y = plot.y(f64::from(percent)) - height / 2.0;
        label(cr, &layout, (left - TICK_GAP - width, y), &pills);
    }
    // In the corner under the percentages, the one place on the axis that
    // costs the plot no width.
    let unit = text(area, CELSIUS_UNIT, pango::Weight::Normal);
    let width = size(&unit).0;
    label(
        cr,
        &unit,
        (left - widest / 2.0 - UNIT_GAP - width, bottom + TICK_GAP),
        &pills,
    );
    let unit = text(area, PERCENT_UNIT, pango::Weight::Normal);
    let width = size(&unit).0;
    label(
        cr,
        &unit,
        (left - TICK_GAP - width, top - line / 2.0 - line),
        &pills,
    );
    Ok(())
}

/// Diagonals across the box from `left` to `right` and `top` to `bottom`,
/// cut to it.
fn hatch(cr: &cairo::Context, left: f64, right: f64, top: f64, bottom: f64) {
    let height = bottom - top;
    let mut x = left - height;
    while x < right {
        let (from, to) = (x.max(left), (x + height).min(right));
        cr.move_to(from, bottom - (from - x));
        cr.line_to(to, bottom - (to - x));
        x += HATCH;
    }
}

fn paint_marker(cr: &cairo::Context, plot: Plot, view: &View) -> Result<(), cairo::Error> {
    let Some(now) = view.now else {
        return Ok(());
    };
    let x = crisp(plot.x(plot.marked(now)));
    cr.set_line_width(1.0);
    cr.set_dash(&DASH, 0.0);
    cr.move_to(x, plot.frame.top - LIVE_GAP);
    cr.line_to(x, plot.y(0.0));
    cr.stroke()
}

fn paint_curve(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    plot: Plot,
    view: &View,
) -> Result<(), cairo::Error> {
    let (Some(&first), Some(&last)) = (view.points.first(), view.points.last()) else {
        return Ok(());
    };
    let (left, right) = (
        plot.x(f64::from(plot.coolest)),
        plot.x(f64::from(AXIS_TO_CELSIUS)),
    );
    let (top, bottom) = (plot.y(f64::from(MAX_FAN_PERCENT)), plot.y(0.0));
    cr.move_to(left, plot.y(f64::from(first.percent)));
    for &point in view.points {
        let (x, y) = plot.point(point);
        cr.line_to(x, y);
    }
    cr.line_to(right, plot.y(f64::from(last.percent)));
    let curve = cr.copy_path()?;

    cr.line_to(right, bottom);
    cr.line_to(left, bottom);
    cr.close_path();
    let color = area.color();
    let fill = cairo::LinearGradient::new(0.0, top, 0.0, bottom);
    for (offset, alpha) in [(0.0, FILL_ALPHAS.0), (1.0, FILL_ALPHAS.1)] {
        fill.add_color_stop_rgba(
            offset,
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            f64::from(color.alpha()) * alpha,
        );
    }
    cr.set_source(&fill)?;
    cr.fill()?;

    if let Some(index) = view.active() {
        let (x, y) = plot.point(view.points[index]);
        tint(cr, area, DROP_ALPHA);
        cr.set_line_width(1.0);
        cr.set_dash(&DASH, 0.0);
        cr.move_to(crisp(x), y);
        cr.line_to(crisp(x), bottom);
        cr.move_to(x, crisp(y));
        cr.line_to(left, crisp(y));
        cr.stroke()?;
        cr.set_dash(&[], 0.0);
    }

    tint(cr, area, 1.0);
    cr.append_path(&curve);
    cr.set_line_width(2.0);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.stroke()?;

    if let Some(now) = view.now {
        let celsius = plot.marked(now);
        if let Some(percent) = on_line(view.points, celsius) {
            disc(cr, (plot.x(celsius), plot.y(percent)), DOT_RADIUS + DOT_GAP);
            punch(cr)?;
        }
    }

    paint_points(area, cr, plot, view)?;

    tint(cr, area, 1.0);
    for pill in pills(area, plot, view) {
        pill.trace(cr);
        cr.fill()?;
        // The figure is cut out of the capsule rather than drawn in a
        // second color, which no layer here carries.
        cr.set_operator(cairo::Operator::Clear);
        pill.words_at(cr);
        pangocairo::functions::show_layout(cr, &pill.layout);
        cr.set_operator(cairo::Operator::Over);
    }
    Ok(())
}

/// Each point hollow, except the one held, the one under the pointer and
/// the one the keys move, which are filled.
fn paint_points(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    plot: Plot,
    view: &View,
) -> Result<(), cairo::Error> {
    for (index, &point) in view.points.iter().enumerate() {
        let at = plot.point(point);
        match view.look(index) {
            None => {
                disc(cr, at, POINT_RADIUS);
                punch(cr)?;
                cr.arc(at.0, at.1, POINT_RADIUS - POINT_RING / 2.0, 0.0, TAU);
                cr.set_line_width(POINT_RING);
                cr.stroke()?;
            }
            Some(Look::Held | Look::Hovered) => {
                let (radius, halo, alpha) = if view.look(index) == Some(Look::Held) {
                    (HELD_RADIUS, HELD_HALO, HELD_ALPHA)
                } else {
                    (HOVERED_RADIUS, HOVERED_HALO, HOVERED_ALPHA)
                };
                tint(cr, area, alpha);
                disc(cr, at, radius + halo);
                cr.fill()?;
                tint(cr, area, 1.0);
                disc(cr, at, radius);
                cr.fill()?;
            }
            Some(Look::Selected) => {
                let ring = HOVERED_RADIUS + FOCUS_GAP + FOCUS_RING;
                disc(cr, at, ring);
                punch(cr)?;
                tint(cr, area, FOCUS_ALPHA);
                cr.arc(at.0, at.1, ring - FOCUS_RING / 2.0, 0.0, TAU);
                cr.set_line_width(FOCUS_RING);
                cr.stroke()?;
                tint(cr, area, 1.0);
                disc(cr, at, HOVERED_RADIUS);
                cr.fill()?;
            }
        }
    }
    Ok(())
}

fn paint_now(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    plot: Plot,
    view: &View,
) -> Result<(), cairo::Error> {
    let Some(now) = view.now else {
        return Ok(());
    };
    let celsius = plot.marked(now);
    let x = plot.x(celsius);
    let pill = Pill::new(area, &celsius_label(now), |width, _| {
        (
            (x - width / 2.0).clamp(0.0, (plot.width - width).max(0.0)),
            LIVE_TOP,
        )
    });
    tint(cr, area, LIVE_ALPHA);
    pill.trace(cr);
    cr.fill()?;
    tint(cr, area, 1.0);
    pill.words_at(cr);
    pangocairo::functions::show_layout(cr, &pill.layout);
    if let Some(percent) = on_line(view.points, celsius) {
        disc(cr, (x, plot.y(percent)), DOT_RADIUS);
        cr.fill()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, FanCurve};

    use super::{Frame, Look, Plot, Rect, View, on_line};

    const FRAME: Frame = Frame {
        left: 30.0,
        right: 28.0,
        top: 24.0,
        bottom: 20.0,
    };

    fn plot() -> Plot {
        Plot {
            width: FRAME.left + FRAME.right + 800.0,
            height: FRAME.top + FRAME.bottom + 100.0,
            coolest: 20,
            frame: FRAME,
        }
    }

    fn at(celsius: u8, percent: u8) -> CurvePoint {
        CurvePoint { celsius, percent }
    }

    #[test]
    fn a_point_drawn_is_read_back_where_it_was_drawn() {
        let plot = plot();
        for point in [at(20, 0), at(65, 40), at(100, 100)] {
            let (x, y) = plot.point(point);
            assert_eq!(plot.celsius_at(x), point.celsius);
            assert_eq!(plot.percent_at(y), point.percent);
        }
    }

    #[test]
    fn the_ends_of_the_axes_are_where_the_plot_starts_and_stops() {
        let plot = plot();
        assert!((plot.x(20.0) - FRAME.left).abs() < f64::EPSILON);
        assert!((plot.x(110.0) - (FRAME.left + 800.0)).abs() < f64::EPSILON);
        assert!((plot.y(100.0) - FRAME.top).abs() < f64::EPSILON);
        assert!((plot.y(0.0) - (FRAME.top + 100.0)).abs() < f64::EPSILON);
    }

    #[test]
    fn the_pointer_off_the_plot_reads_as_its_edge() {
        let plot = plot();
        assert_eq!(plot.celsius_at(0.0), 20);
        assert_eq!(plot.celsius_at(10_000.0), 100);
        assert_eq!(plot.percent_at(-50.0), 100);
        assert_eq!(plot.percent_at(10_000.0), 0);
    }

    #[test]
    fn past_the_hottest_point_the_axis_reads_but_takes_no_point() {
        let plot = plot();
        assert!(plot.editable(plot.x(100.0)));
        assert!(!plot.editable(plot.x(100.5)));
        assert_eq!(plot.celsius_at(plot.x(106.0)), 100);
    }

    #[test]
    fn the_marker_stands_at_the_reading_up_to_either_end_of_the_axis() {
        let plot = plot();
        assert!((plot.marked(105) - 105.0).abs() < f64::EPSILON);
        assert!((plot.marked(110) - 110.0).abs() < f64::EPSILON);
        assert!((plot.marked(125) - 110.0).abs() < f64::EPSILON);
        assert!((plot.marked(5) - 20.0).abs() < f64::EPSILON);
    }

    #[test]
    fn the_line_past_the_last_point_is_what_the_daemon_asks() {
        let curve = FanCurve {
            points: vec![at(40, 0), at(70, 30), at(95, 100)],
        };
        for celsius in 95..=110 {
            assert_eq!(
                on_line(&curve.points, f64::from(celsius)),
                Some(f64::from(curve.percent_at(celsius)))
            );
        }
    }

    #[test]
    fn a_hit_takes_the_nearest_point_in_reach_and_nothing_beyond() {
        let plot = plot();
        let points = [at(40, 20), at(42, 20), at(80, 60)];
        let (x, y) = plot.point(points[1]);
        assert_eq!(plot.hit(&points, x + 1.0, y), Some(1));
        let (x, y) = plot.point(points[2]);
        assert_eq!(plot.hit(&points, x, y + 30.0), None);
    }

    #[test]
    fn the_line_is_flat_past_either_end_and_straight_between_points() {
        let points = [at(40, 0), at(60, 30), at(80, 100)];
        assert_eq!(on_line(&points, 20.0), Some(0.0));
        assert_eq!(on_line(&points, 50.0), Some(15.0));
        assert_eq!(on_line(&points, 70.0), Some(65.0));
        assert_eq!(on_line(&points, 100.0), Some(100.0));
        assert_eq!(on_line(&[], 50.0), None);
    }

    #[test]
    fn the_held_point_beats_the_hovered_and_the_hovered_the_selected() {
        let points = [at(40, 0), at(60, 30), at(80, 100)];
        let view = View {
            points: &points,
            held: None,
            hovered: Some(1),
            selected: Some(2),
            now: None,
        };
        assert_eq!(view.active(), Some(1));
        assert_eq!(view.look(2), Some(Look::Selected));
        assert_eq!(view.look(0), None);
        let held = View {
            held: Some(0),
            hovered: Some(0),
            ..view
        };
        assert_eq!(held.active(), Some(0));
        assert_eq!(held.look(0), Some(Look::Held));
        let gone = View {
            hovered: None,
            selected: Some(3),
            ..view
        };
        assert_eq!(gone.active(), None);
    }

    #[test]
    fn rects_touching_at_an_edge_do_not_overlap() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        assert!(rect.overlaps(Rect { x: 9.0, ..rect }));
        assert!(!rect.overlaps(Rect { x: 10.0, ..rect }));
        assert!(!rect.overlaps(Rect { y: -10.0, ..rect }));
    }
}
