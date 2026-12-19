//! The USB-C ports: one row carrying where the machine is powered from, and
//! a page picking one port among them, with the rest of what the EC's copy
//! of that port's controller's state says and what the controller's own
//! registers add, headed by a switch where the controller can turn the port
//! off.
//!
//! Each port's groups are laid out as titled rows before any widget is built
//! and redrawn whole only when the titles change, its rows coming and going
//! with what is attached; a reading that keeps them sets the values in place.
//!
//! What each value is *called* is `frameguin_modelview::ports`'s. Where a
//! socket is on the machine is `frameguin_model::port`'s, which answers only
//! for the boards it has been measured on; what that place is called is
//! `frameguin_modelview::port`'s.

mod picker;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use frameguin_contract::{Attached, OffRefusal, PortMask, PortReading, PortState};
use frameguin_model::control::ports::{Ports, attached, bus_voltage, powering};
use frameguin_model::port::Placement;
use frameguin_model::reading::{Reading, Request};
use frameguin_modelview::port;
use frameguin_modelview::ports::{
    DISPLAY_PORT, bus_track, cable_label, cable_type_label, carried, contract_type_label,
    data_role_label, display_port_label, measured_label, mismatch_label, out_of_range_label,
    peak_label, power_limited_label, power_role_label, powered_from, refusal_label,
    supply_kind_label, vconn_label,
};
use frameguin_modelview::track::Track;
use frameguin_modelview::usb::{capacity_label, device_name, network_label, speed_label};
use frameguin_wire::Bus;
use gtk4 as gtk;
use gtk4::glib;

use self::picker::Picker;
use super::track::{TrackRow, TrackView};
use super::{Answer, Sidebar, Target, Writes};
use crate::dangerous::LOCKED;
use crate::reading::{Feed, show_while_mapped};
use crate::report::value_row;
use crate::synced::{Switch, connect_switch};

const PORTS: &str = "Ports";

const STAYS_OFF: &str = "Stays off across restarts until turned back on";

const TURN_OFF_WARNING: &str = "Anything plugged into it loses power and data. The port \
                                stays off, even after a restart, until you turn it back on \
                                here.";

/// A port turned on reads nothing attached until its controller has
/// detected the partner.
const PARTNER_DETECTED: Duration = Duration::from_millis(500);

struct Section {
    heading: super::Section,
    /// None until a reading carries a port.
    shown: RefCell<Option<Shown>>,
    control: Rc<Ports<Bus>>,
    writes: Rc<Writes>,
}

struct Shown {
    row: adw::ActionRow,
    page: Rc<PortsPage>,
    /// In the order `Placement::order` puts them.
    indices: Vec<u8>,
    powering: Cell<Option<u8>>,
}

/// Fed only while it is on screen.
struct PortsPage {
    /// Weak: the page's own subscription holds this.
    page: glib::WeakRef<adw::PreferencesPage>,
    picker: Picker,
    details: Vec<PortDetails>,
}

/// Drawn from every reading, whether or not its port is picked.
struct PortDetails {
    index: u8,
    placement: Placement,
    switch: Option<Rc<PortSwitch>>,
    drawn: RefCell<Option<Drawn>>,
}

/// Beside the first group's title, moved onto the new one on a redraw.
struct PortSwitch {
    suffix: gtk::Box,
    switch: gtk::Switch,
    /// A button rather than a tooltip, which touch and keyboard cannot reach.
    info: gtk::MenuButton,
    note: gtk::Label,
    writes: Rc<Writes>,
    /// Whether the last reading had the port on, and why it could not be
    /// turned off; None until one arrives.
    masked: Cell<Option<(bool, Option<OffRefusal>)>>,
}

impl PortSwitch {
    /// A failed write puts the switch back to the last reading: a port shown
    /// in a state it is not in is one someone plugs into or leaves alone on
    /// its word. Every write is followed by a reading, since the lock moves
    /// with the port switched.
    fn new(index: u8, control: &Rc<Ports<Bus>>, writes: &Rc<Writes>) -> Rc<Self> {
        let switch = gtk::Switch::builder()
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        switch.update_property(&[gtk::accessible::Property::Label("Enabled")]);
        let note = gtk::Label::builder().wrap(true).max_width_chars(32).build();
        let info = gtk::MenuButton::builder()
            .icon_name("dialog-information-symbolic")
            .valign(gtk::Align::Center)
            .popover(&gtk::Popover::builder().child(&note).build())
            .visible(false)
            .build();
        info.add_css_class("flat");
        info.update_property(&[gtk::accessible::Property::Label("About this switch")]);
        let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        suffix.append(&info);
        suffix.append(&switch);
        let this = Rc::new(Self {
            suffix,
            switch,
            info,
            note,
            writes: writes.clone(),
            masked: Cell::default(),
        });
        let switched = Rc::downgrade(&this);
        connect_switch(
            &writes.guard,
            writes,
            control,
            &this.switch,
            move |writes, control, enabled| {
                let switched = switched.clone();
                async move {
                    let Some(this) = switched.upgrade() else {
                        return;
                    };
                    let switch = &this.switch;
                    if !enabled
                        && !writes
                            .may_turn_off(switch, "Turn This Port Off?", TURN_OFF_WARNING)
                            .await
                    {
                        this.show();
                        return;
                    }
                    // The reading after the write makes it usable again.
                    switch.set_sensitive(false);
                    let detected = enabled.then_some(PARTNER_DETECTED);
                    let written =
                        writes.written(switch, detected, || control.set_enabled(index, enabled));
                    if let Err(e) = written.await {
                        writes.toast_error("Switching a USB-C port", e);
                        this.show();
                    }
                }
            },
        );
        this
    }

    fn show_mask(&self, mask: &PortMask) {
        let on = !matches!(mask, PortMask::Off);
        self.masked.set(Some((on, mask.refusal())));
        self.show();
    }

    fn show(&self) {
        let Some((on, refusal)) = self.masked.get() else {
            return;
        };
        let locked = on && !self.writes.dangerous.allowed();
        self.writes.sync(&self.switch, || {
            let note = switch_note(on, locked, refusal);
            self.info.set_visible(note.is_some());
            self.note.set_label(note.unwrap_or_default());
            self.switch.show_active(on);
            self.switch.set_sensitive(refusal.is_none() && !locked);
        });
    }
}

struct Drawn {
    groups: Vec<adw::PreferencesGroup>,
    /// In the order `shape` lists them.
    rows: Vec<DrawnRow>,
    shape: Vec<GroupShape>,
}

struct GroupShape {
    title: String,
    rows: Vec<(&'static str, bool)>,
}

impl GroupShape {
    fn of(group: &Group) -> Self {
        Self {
            title: group.title.clone(),
            rows: group
                .rows
                .iter()
                .map(|(title, value)| (*title, value.tracked()))
                .collect(),
        }
    }

    fn matches(&self, group: &Group) -> bool {
        self.title == group.title
            && self.rows.iter().copied().eq(group
                .rows
                .iter()
                .map(|(title, value)| (*title, value.tracked())))
    }
}

struct DrawnRow {
    line: Line,
    value: gtk::Label,
    /// Hidden while the row's value carries no warning.
    warning: gtk::Image,
    warning_shown: Cell<Option<&'static str>>,
}

/// The widget that shows a row's [`Beneath`].
enum Line {
    Plain(adw::ActionRow),
    Tracked(TrackView),
}

/// A group as the page lays it out, before any widget is built: a reading
/// that keeps every title moves only the values, which are set in place.
struct Group {
    /// Empty where the group continues the one above it.
    title: String,
    rows: Vec<(&'static str, Value)>,
}

struct Value {
    text: String,
    /// What the warning icon says, and None where it is hidden.
    warning: Option<&'static str>,
    beneath: Beneath,
}

/// What sits under a row's title and value. A row with a track is a widget of
/// another kind, holding the track whether or not this reading draws one.
enum Beneath {
    /// Hidden where empty.
    Subtitle(String),
    Track(Option<Track>),
}

impl Value {
    fn tracked(&self) -> bool {
        matches!(self.beneath, Beneath::Track(_))
    }
}

impl Group {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            rows: Vec::new(),
        }
    }

    fn row(&mut self, title: &'static str, text: impl Into<String>) {
        self.described(title, None, text);
    }

    fn described(
        &mut self,
        title: &'static str,
        subtitle: impl Into<Option<&'static str>>,
        text: impl Into<String>,
    ) {
        self.push(
            title,
            Value {
                text: text.into(),
                warning: None,
                beneath: Beneath::Subtitle(subtitle.into().unwrap_or_default().to_owned()),
            },
        );
    }

    fn push(&mut self, title: &'static str, value: Value) {
        self.rows.push((title, value));
    }
}

/// Whether `fresh` keeps every group and row title of `drawn`, and which
/// rows have a track, its values aside.
fn same_layout(drawn: &[GroupShape], fresh: &[Group]) -> bool {
    drawn.len() == fresh.len()
        && drawn
            .iter()
            .zip(fresh)
            .all(|(drawn, fresh)| drawn.matches(fresh))
}

/// The row arrives with the first reading that carries a port.
pub(super) fn add(
    sidebar: &Rc<Sidebar>,
    feed: &Rc<Feed>,
    usb: bool,
    control: &Rc<Ports<Bus>>,
    writes: &Rc<Writes>,
) {
    let placement = control.placement();
    let summary = Request::PORTS;
    let page = summary.with(Request::USB.when(usb && placement.wired()));
    let section = Rc::new(Section {
        heading: sidebar.section("USB-C Ports"),
        shown: RefCell::default(),
        control: control.clone(),
        writes: writes.clone(),
    });

    let answering = Rc::downgrade(&section);
    sidebar.answer(move |target| {
        if target != Target::Charger {
            return None;
        }
        answering.upgrade()?.charger()
    });

    let showing = sidebar.clone();
    sidebar.follow(feed, summary, move |reading| {
        if let Some(ports) = &reading.ports {
            section.show(&showing, page, ports);
        }
    });
}

impl Section {
    /// The page is rebuilt only where the set of ports changed, which on a
    /// board's fixed ports is the first reading alone.
    fn show(&self, sidebar: &Sidebar, request: Request, ports: &[PortState]) {
        let placement = self.control.placement();
        let powering = powering(ports).map(|(index, _)| index);
        let mut indices: Vec<u8> = ports.iter().map(|state| state.index).collect();
        indices.sort_by_key(|&index| placement.order(index));
        let same = self
            .shown
            .borrow()
            .as_ref()
            .map_or(indices.is_empty(), |shown| shown.indices == indices);
        if !same {
            let kept = self.shown.take().and_then(|shown| {
                sidebar.remove(&shown.row);
                shown.page.picker.picked()
            });
            let picked = kept
                .filter(|index| indices.contains(index))
                .or_else(|| preferred(powering, &indices));
            *self.shown.borrow_mut() =
                picked.map(|picked| self.build(sidebar, request, indices, picked));
        }
        if let Some(shown) = &*self.shown.borrow() {
            shown.powering.set(powering);
            shown
                .row
                .set_subtitle(&powered_from(ports, placement).unwrap_or_default());
        }
        if !same {
            sidebar.settle();
        }
    }

    fn build(&self, sidebar: &Sidebar, request: Request, indices: Vec<u8>, initial: u8) -> Shown {
        let placement = self.control.placement();
        let widget = adw::PreferencesPage::new();
        let picker = Picker::new(placement, &indices);
        widget.add(picker.group());
        let switchable = self.control.switchable();
        let details = indices
            .iter()
            .map(|&index| PortDetails {
                index,
                placement,
                switch: switchable
                    .contains(index)
                    .then(|| PortSwitch::new(index, &self.control, &self.writes)),
                drawn: RefCell::default(),
            })
            .collect();
        picker.select(initial);
        let page = Rc::new(PortsPage {
            page: widget.downgrade(),
            picker,
            details,
        });
        let row = sidebar.add(self.heading, PORTS, &widget);
        if let Some(feed) = self.writes.feed.upgrade() {
            let showing = page.clone();
            show_while_mapped(&feed, &widget, request, move |reading| {
                if let Some((ports, devices)) = read(reading) {
                    showing.show(ports, devices);
                }
            });
            let locking = page.clone();
            self.writes.dangerous.follow(&widget, move |_| {
                for switch in locking.details.iter().filter_map(|it| it.switch.as_ref()) {
                    switch.show();
                }
            });
        }
        Shown {
            row,
            page,
            indices,
            powering: Cell::default(),
        }
    }

    /// The row, with the port the machine is powered through picked on its
    /// page.
    fn charger(&self) -> Option<Answer> {
        let shown = self.shown.borrow();
        let shown = shown.as_ref()?;
        let index = preferred(shown.powering.get(), &shown.indices)?;
        let page = shown.page.clone();
        Some(Answer {
            row: shown.row.clone().upcast(),
            then: Some(Box::new(move || page.picker.select(index))),
        })
    }
}

/// The ports a reading carries and the devices on them, and None where it
/// carries no ports.
fn read(reading: &Reading) -> Option<(&[PortState], &[Attached])> {
    Some((
        reading.ports.as_deref()?,
        reading.usb.as_deref().unwrap_or_default(),
    ))
}

fn preferred(powering: Option<u8>, indices: &[u8]) -> Option<u8> {
    powering.or_else(|| indices.first().copied())
}

impl PortsPage {
    fn show(&self, ports: &[PortState], devices: &[Attached]) {
        self.picker.show(ports);
        let Some(page) = self.page.upgrade() else {
            return;
        };
        for details in &self.details {
            details.draw(&page, &self.picker, ports, devices);
        }
    }
}

impl PortDetails {
    fn draw(
        &self,
        page: &adw::PreferencesPage,
        picker: &Picker,
        ports: &[PortState],
        devices: &[Attached],
    ) {
        let Some(state) = ports.iter().find(|state| state.index == self.index) else {
            return;
        };
        if let Some(switch) = &self.switch {
            switch.show_mask(&state.mask);
        }
        let layout = layout(self.placement, state, devices);
        if let Some(drawn) = self.drawn.borrow_mut().as_mut()
            && same_layout(&drawn.shape, &layout)
        {
            let values = layout
                .into_iter()
                .flat_map(|group| group.rows.into_iter().map(|(_, value)| value));
            for (row, value) in drawn.rows.iter().zip(values) {
                row.show(value);
            }
            return;
        }
        if let Some(drawn) = self.drawn.take() {
            if let Some(first) = drawn.groups.first() {
                first.set_header_suffix(None::<&gtk::Widget>);
            }
            for group in drawn.groups {
                page.remove(&group);
            }
        }
        let shape = layout.iter().map(GroupShape::of).collect();
        let mut groups = Vec::new();
        let mut rows = Vec::new();
        for laid in layout {
            let group = adw::PreferencesGroup::builder().title(&laid.title).build();
            for (title, value) in laid.rows {
                let row = DrawnRow::new(&group, title, value.tracked());
                row.show(value);
                rows.push(row);
            }
            page.add(&group);
            picker.show_while_picked(self.index, &group);
            groups.push(group);
        }
        if let (Some(switch), Some(first)) = (&self.switch, groups.first()) {
            first.set_header_suffix(Some(&switch.suffix));
        }
        *self.drawn.borrow_mut() = Some(Drawn {
            groups,
            rows,
            shape,
        });
    }
}

impl DrawnRow {
    /// Its widgets show the default [`Value`]: empty, the icon and the track
    /// hidden.
    fn new(group: &adw::PreferencesGroup, title: &str, tracked: bool) -> Self {
        let warning = gtk::Image::from_icon_name("dialog-warning-symbolic");
        warning.add_css_class("warning");
        warning.set_visible(false);
        let (line, value) = if tracked {
            let row = TrackRow::new(group, title);
            row.add_suffix(&warning);
            (Line::Tracked(row.track), row.value)
        } else {
            let (row, value) = value_row(group, title);
            row.add_suffix(&warning);
            (Line::Plain(row), value)
        };
        Self {
            line,
            value,
            warning,
            warning_shown: Cell::new(None),
        }
    }

    fn show(&self, value: Value) {
        self.value.set_label(&value.text);
        if self.warning_shown.replace(value.warning) != value.warning {
            self.show_warning(value.warning);
        }
        match (&self.line, value.beneath) {
            (Line::Plain(row), Beneath::Subtitle(subtitle)) => row.set_subtitle(&subtitle),
            (Line::Tracked(view), Beneath::Track(track)) => view.show(track),
            (Line::Plain(_), Beneath::Track(_)) | (Line::Tracked(_), Beneath::Subtitle(_)) => {
                unreachable!("a row is built for its layout's kind, which same_layout keeps")
            }
        }
    }

    /// The tooltip is out of reach of touch and keyboard.
    fn show_warning(&self, warning: Option<&str>) {
        self.warning.set_visible(warning.is_some());
        self.warning.set_tooltip_text(warning);
        self.warning
            .update_property(&[gtk::accessible::Property::Label(
                warning.unwrap_or_default(),
            )]);
    }
}

fn switch_note(on: bool, locked: bool, refusal: Option<OffRefusal>) -> Option<&'static str> {
    refusal
        .map(refusal_label)
        .or_else(|| locked.then_some(LOCKED))
        .or_else(|| (!on).then_some(STAYS_OFF))
}

fn layout(placement: Placement, state: &PortState, devices: &[Attached]) -> Vec<Group> {
    let index = state.index;
    match &state.mask {
        PortMask::Off => vec![off_group(placement, index)],
        PortMask::On(reading, _) | PortMask::Unchecked(reading, _) => {
            let devices = placement.attached(index, devices);
            let mut layout = vec![port_group(placement, index, reading)];
            layout.extend(device_groups(&devices));
            layout
        }
    }
}

fn off_group(placement: Placement, index: u8) -> Group {
    Group::new(port::heading(placement, index))
}

fn port_group(placement: Placement, index: u8, reading: &PortReading) -> Group {
    let mut group = Group::new(port::heading(placement, index));
    let pd = reading.registers.and_then(|registers| registers.pd);
    if attached(reading) {
        if let Some(power) = power_role_label(reading.partner, reading.power_role) {
            group.row("Power role", power);
        }
        if let Some(supply) = carried(reading) {
            group.described("Contract", contract_type_label(reading.contract), supply);
        }
        if let Some(voltage) = bus_voltage(reading) {
            group.push(
                "Measured",
                Value {
                    text: measured_label(voltage),
                    warning: out_of_range_label(voltage),
                    beneath: Beneath::Track(bus_track(voltage)),
                },
            );
        }
        if let Some(mismatch) = pd.as_ref().and_then(mismatch_label) {
            group.described(
                "Capability mismatch",
                "The end drawing power wanted more than any offer",
                mismatch,
            );
        }
    }
    if let Some(cable) = reading.registers.and_then(|registers| registers.cable)
        && let Some(label) = cable_label(&cable)
    {
        group.described("Cable", cable_type_label(cable.kind), label);
    }
    if attached(reading) {
        if let Some(video) = display_port_label(reading) {
            group.row(DISPLAY_PORT, video);
        }
        // Detail a reader rarely acts on, after the rows they do.
        if let Some(pd) = pd {
            if let Some(kind) = supply_kind_label(pd.kind) {
                group.row("Supply type", kind);
            }
            if let Some(peak) = peak_label(&pd, reading.partner) {
                group.row("Peak current", peak);
            }
            if let Some(limited) = power_limited_label(&pd, reading.partner) {
                group.row("Power limited", limited);
            }
        }
        if let Some(vconn) = vconn_label(reading.vconn) {
            group.described(
                "VCONN",
                "Power for the chips inside the cable or accessory",
                vconn,
            );
        }
        if let Some(data) = data_role_label(reading.data_role) {
            group.row("Data role", data);
        }
    }
    group
}

fn device_groups(devices: &[&Attached]) -> Vec<Group> {
    let heading = if devices.len() > 1 {
        "USB Devices"
    } else {
        "USB Device"
    };
    devices
        .iter()
        .enumerate()
        .map(|(position, device)| device_group(if position == 0 { heading } else { "" }, device))
        .collect()
}

fn device_group(heading: &str, device: &Attached) -> Group {
    let mut group = Group::new(heading);
    group.row("Name", device_name(device));
    if !device.manufacturer.is_empty() {
        group.row("Manufacturer", device.manufacturer.as_str());
    }
    group.row("Link speed", speed_label(device.speed));
    for link in &device.network {
        group.row("Network", network_label(link));
        group.row("Interface", link.interface.as_str());
        if !link.mac.is_empty() {
            group.row("MAC address", link.mac.as_str());
        }
    }
    for &bytes in &device.storage {
        group.row("Capacity", capacity_label(bytes));
    }
    if !device.firmware.is_empty() {
        group.row("Firmware", device.firmware.as_str());
    }
    group
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{
        Attached, CableRating, DataRole, OffRefusal, PdContract, PeakCurrent, Platform,
        PortReading, PortRegisters, PowerRole, SupplyKind,
    };
    use frameguin_model::fixtures::{cable, card, offer, on, passive, port, reading};
    use frameguin_model::port::Placement;
    use frameguin_modelview::track::{Mark, Track};

    use super::{
        Beneath, Group, LOCKED, STAYS_OFF, Value, layout, refusal_label, same_layout, switch_note,
    };

    fn group(title: &str, rows: &[(&'static str, &str)]) -> Group {
        let mut group = Group::new(title);
        for (row, text) in rows {
            group.row(row, *text);
        }
        group
    }

    #[test]
    fn the_contract_row_sits_in_the_ports_group_naming_how_it_was_settled() {
        for (contract, settled) in [(true, "Power delivery"), (false, "Type-C only")] {
            let state = on(PortReading {
                contract,
                ..reading(0)
            });
            let layout = layout(Placement::default(), &state, &[]);
            let titles: Vec<_> = layout.iter().map(|group| group.title.as_str()).collect();
            assert_eq!(titles, ["Port 0"]);
            let (_, value) = layout[0]
                .rows
                .iter()
                .find(|(title, _)| *title == "Contract")
                .expect("a Contract row");
            let Beneath::Subtitle(subtitle) = &value.beneath else {
                panic!("the Contract row carries a track");
            };
            assert_eq!(subtitle, settled);
        }
    }

    #[test]
    fn the_ports_rows_lead_with_what_a_reader_acts_on() {
        let adjustable = PdContract {
            peak: Some(PeakCurrent::Overload150),
            capability_mismatch: true,
            ..offer(SupplyKind::EprAvs)
        };
        let programmable = PdContract {
            power_limited: Some(true),
            capability_mismatch: true,
            ..offer(SupplyKind::Pps)
        };
        let cases: [(PdContract, &[&str]); 2] = [
            (
                adjustable,
                &[
                    "Power role",
                    "Contract",
                    "Measured",
                    "Capability mismatch",
                    "Cable",
                    "DisplayPort",
                    "Supply type",
                    "Peak current",
                    "VCONN",
                    "Data role",
                ],
            ),
            (
                programmable,
                &[
                    "Power role",
                    "Contract",
                    "Measured",
                    "Capability mismatch",
                    "Cable",
                    "DisplayPort",
                    "Supply type",
                    "Power limited",
                    "VCONN",
                    "Data role",
                ],
            ),
        ];
        for (pd, rows) in cases {
            let every_row = PortReading {
                power_role: PowerRole::Unknown,
                data_role: DataRole::UpstreamFacing,
                video: true,
                registers: Some(PortRegisters {
                    cable: Some(cable(passive(CableRating::FiveAmps))),
                    pd: Some(pd),
                    measured_millivolts: 20_000,
                }),
                ..reading(0)
            };
            let state = on(every_row);
            let layout = layout(Placement::default(), &state, &[]);
            let titles: Vec<_> = layout[0].rows.iter().map(|(title, _)| *title).collect();
            assert_eq!(titles, rows);
        }
    }

    fn devices_laid_out(devices: &[Attached]) -> Vec<Group> {
        let placement = Placement::of(Platform::Laptop13ProUltra3);
        layout(placement, &port(2), devices).split_off(1)
    }

    fn texts(group: &Group) -> Vec<(&'static str, &str)> {
        group
            .rows
            .iter()
            .map(|(title, value)| (*title, value.text.as_str()))
            .collect()
    }

    #[test]
    fn a_devices_name_is_the_first_row_under_a_fixed_heading() {
        let groups = devices_laid_out(&[card("HDMI Expansion Card")]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].title, "USB Device");
        assert_eq!(
            texts(&groups[0]),
            [
                ("Name", "HDMI Expansion Card"),
                ("Manufacturer", "Framework"),
                ("Link speed", "12 Mbps"),
            ]
        );
    }

    #[test]
    fn several_devices_share_one_heading() {
        let groups = devices_laid_out(&[card("Hub"), card("Card Reader")]);
        let titles: Vec<_> = groups.iter().map(|group| group.title.as_str()).collect();
        assert_eq!(titles, ["USB Devices", ""]);
        let names: Vec<_> = groups.iter().map(|group| texts(group)[0]).collect();
        assert_eq!(names, [("Name", "Hub"), ("Name", "Card Reader")]);
    }

    #[test]
    fn a_port_free_to_turn_off_has_nothing_to_explain() {
        assert_eq!(switch_note(true, false, None), None);
    }

    #[test]
    fn a_switch_explains_what_holds_its_port_on_or_off() {
        let refusal = OffRefusal::LastPort;
        let refused = Some(refusal_label(refusal));
        assert_eq!(switch_note(true, false, Some(refusal)), refused);
        assert_eq!(switch_note(true, true, Some(refusal)), refused);
        assert_eq!(switch_note(true, true, None), Some(LOCKED));
        assert_eq!(switch_note(false, false, None), Some(STAYS_OFF));
    }

    fn shape(groups: &[Group]) -> Vec<super::GroupShape> {
        groups.iter().map(super::GroupShape::of).collect()
    }

    #[test]
    fn a_layout_keeping_every_title_is_the_same_whatever_its_values() {
        let drawn = shape(&[group("Port 1", &[("Contract", "100 W · 20 V")])]);
        let fresh = [group("Port 1", &[("Contract", "60 W · 20 V")])];
        assert!(same_layout(&drawn, &fresh));
    }

    #[test]
    fn a_row_title_that_changes_makes_a_new_layout() {
        let drawn = shape(&[group("Port 1", &[("Contract", "100 W · 20 V")])]);
        let fresh = [group("Port 1", &[("Measured", "20.1 V")])];
        assert!(!same_layout(&drawn, &fresh));
    }

    #[test]
    fn a_group_title_that_changes_makes_a_new_layout() {
        let drawn = shape(&[group("Port 1", &[("Contract", "100 W · 20 V")])]);
        let fresh = [group("Port 2", &[("Contract", "100 W · 20 V")])];
        assert!(!same_layout(&drawn, &fresh));
    }

    #[test]
    fn rows_split_differently_between_groups_make_a_new_layout() {
        let drawn = shape(&[group("A", &[("One", "1"), ("Two", "2")]), group("B", &[])]);
        let fresh = [group("A", &[("One", "1")]), group("B", &[("Two", "2")])];
        assert!(!same_layout(&drawn, &fresh));
    }

    #[test]
    fn a_row_gaining_a_track_makes_a_new_layout() {
        let drawn = shape(&[group("Port 1", &[("Measured", "19.9 V")])]);
        let mut fresh = Group::new("Port 1");
        fresh.push(
            "Measured",
            Value {
                text: "19.9 V".to_owned(),
                warning: None,
                beneath: Beneath::Track(None),
            },
        );
        assert!(!same_layout(&drawn, &[fresh]));
    }

    #[test]
    fn a_track_row_keeps_its_layout_whether_or_not_it_draws_a_track() {
        let tracked = |track| {
            let mut group = Group::new("Port 1");
            group.push(
                "Measured",
                Value {
                    text: "19.9 V".to_owned(),
                    warning: None,
                    beneath: Beneath::Track(track),
                },
            );
            group
        };
        let track = Track {
            band: Some((250, 750)),
            marks: vec![(568, Mark::Target)],
            dot: Some(550),
            ticks: Vec::new(),
            description: String::new(),
        };
        assert!(same_layout(
            &shape(&[tracked(None)]),
            &[tracked(Some(track))]
        ));
    }

    #[test]
    fn a_group_added_makes_a_new_layout() {
        let drawn = shape(&[group("A", &[("One", "1")])]);
        let fresh = [group("A", &[("One", "1")]), group("B", &[("Two", "2")])];
        assert!(!same_layout(&drawn, &fresh));
    }
}
