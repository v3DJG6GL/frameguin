//! The tray icon (`StatusNotifierItem`; shown by GNOME's `AppIndicator`
//! extension) and the values its menu renders from.
//!
//! It draws with no window open, so it keeps its own copy of everything the
//! menu names, pushed in by whoever last read or wrote it.

use std::rc::Rc;

use frameguin_contract::{
    BatteryFeature, BatteryState, ChargeCurrentLimit, CurveSetting, FanCurve, PortState,
    ThermalFeature,
};
use frameguin_model::control::Controls;
use frameguin_model::control::battery::ChargeSpeeds;
use frameguin_model::port::Placement;
use frameguin_modelview::battery::{
    ChargeLimitRows, ChargeSpeedRows, charge_speed_label,
    reading::{battery_summary, percent_label},
};
use frameguin_modelview::fan::{FanMenu, FanPick, UNLISTED_CURVE, shift_label};
use frameguin_modelview::ports::supply_summary;
use frameguin_modelview::touchscreen::{state_at, state_labels, state_row};
use frameguin_wire::Bus;

use crate::daemon::Daemon;
use crate::recent::{self, Recent};
use crate::{APP_ID, APP_NAME};

pub(crate) enum TrayEvent {
    /// A click on the icon itself, the one gesture among these: whether it
    /// shows the window or hides it turns on where the window is, which only
    /// the GTK side knows.
    IconClicked(Option<ActivationToken>),
    /// The state the menu's Open names: the window on screen, wherever it was.
    Show(Option<ActivationToken>),
    /// The Readings window's battery page, which the menu's own reading heads.
    /// Carries no reading: the window reads for itself rather than being
    /// handed the summary the menu happens to hold.
    ShowBattery(Option<ActivationToken>),
    /// The Readings window's ports page with the port powering the machine
    /// picked, which the menu's supply line heads. Carries no reading
    /// either.
    ShowCharger(Option<ActivationToken>),
    Refresh,
    SetChargeLimit(u8),
    /// Already resolved to a limit against the capacity the menu was drawn
    /// from, so applying it needs nothing the window has to supply.
    SetChargeSpeed(ChargeCurrentLimit),
    /// The state to move to, which is what the row that was clicked names.
    /// The menu's mark can be a moment stale — the pad is where the truth is
    /// and a suspend moves it — so "off" has to still mean off when it
    /// arrives, rather than inverting whatever the app believes by then.
    SetTouchscreen(bool),
    /// A start preset, sent while the EC runs the fan.
    SetFanStart(i16),
    /// A curve carried whole rather than as its row, which the app would
    /// resolve against a menu since redrawn. It changes the curve a curve
    /// already runs the fan along and never turns one on: the switch stays in
    /// the window, behind its question.
    SetFanCurve(FanCurve),
    Quit,
}

/// The host's word that the user asked for a window, without which a Wayland
/// compositor refuses to raise one.
pub(crate) struct ActivationToken(String);

impl ActivationToken {
    /// A host with no token to give may send an empty one.
    pub(crate) fn new(token: String) -> Option<Self> {
        (!token.is_empty()).then_some(Self(token))
    }

    /// The one that came with the event being handled, so asked for only
    /// inside its handler. Read once, without the retry ksni suggests: the
    /// handler runs on the one thread that would take in a late token, so
    /// waiting here only holds it up.
    fn current() -> Option<Self> {
        ksni::current_xdg_activation_token().and_then(Self::new)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

pub(crate) struct TrayIcon {
    tx: async_channel::Sender<TrayEvent>,
    values: TrayValues,
}

impl TrayIcon {
    /// The icon is chosen here so the first one drawn is the right one;
    /// everything the menu draws from arrives later, over `tray_push`.
    pub(crate) fn new(tx: async_channel::Sender<TrayEvent>, colored: bool) -> Self {
        Self {
            tx,
            values: TrayValues::colored_icon(colored),
        }
    }

    fn send(&self, event: TrayEvent) {
        let _ = self.tx.send_blocking(event);
    }
}

impl ksni::Tray for TrayIcon {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn icon_name(&self) -> String {
        icon_name(self.values.colored_icon.unwrap_or(false))
    }

    fn title(&self) -> String {
        APP_NAME.into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayEvent::IconClicked(ActivationToken::current()));
    }

    /// The menu renders from values pushed in earlier, which the EC and other
    /// tools can invalidate at any time.
    ///
    /// ksni answers the host before `refresh_tray` has read anything, and the
    /// host redraws a menu still open from the `tray_push` that follows.
    fn menu_about_to_show(&mut self) {
        self.send(TrayEvent::Refresh);
    }

    /// The menu, grouped by subsystem, in the order the window's own page
    /// puts them — what is coming in, then the pack's own reading, then the
    /// controls that shape it, with the way in and the way out bracketing the
    /// lot. The array
    /// below is the list; naming the groups here as well would be a second
    /// place to update every time one is added.
    ///
    /// Each item decides for itself whether this board can offer it, so the
    /// separators are placed by asking which groups came back with anything
    /// rather than by restating those conditions here — a board with no
    /// battery controls draws no separator around the gap where they would
    /// have been.
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        let groups: [Vec<ksni::MenuItem<Self>>; 5] = [
            vec![
                StandardItem {
                    label: "Open".into(),
                    activate: Box::new(|tray: &mut Self| {
                        tray.send(TrayEvent::Show(ActivationToken::current()));
                    }),
                    ..Default::default()
                }
                .into(),
            ],
            [
                self.supply_item(),
                self.battery_item(),
                self.charge_limit_item(),
                self.charge_speed_item(),
            ]
            .into_iter()
            .flatten()
            .collect(),
            self.fan_item().into_iter().collect(),
            self.touchscreen_item().into_iter().collect(),
            vec![
                StandardItem {
                    label: "Quit Frameguin".into(),
                    activate: Box::new(|tray: &mut Self| tray.send(TrayEvent::Quit)),
                    ..Default::default()
                }
                .into(),
            ],
        ];
        let mut items: Vec<ksni::MenuItem<Self>> = Vec::new();
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !items.is_empty() {
                items.push(ksni::MenuItem::Separator);
            }
            items.extend(group);
        }
        items
    }
}

/// The symbolic icon by default, which the panel draws in its own text color.
/// The full-color one goes by a name of its own, since Plasma shows a name's
/// `-symbolic` sibling in its place wherever the theme has one.
fn icon_name(colored: bool) -> String {
    if colored {
        format!("{APP_ID}-color")
    } else {
        format!("{APP_ID}-symbolic")
    }
}

/// One shape for every line that shows a reading and opens the report behind
/// it, beside [`radio_submenu`] for the same reason: the convention is that
/// such a line carries no state of its own and the report reads for itself.
///
/// `open` is the event to make of the click's own token, which exists only once
/// there is a click.
fn report_item(
    label: String,
    open: fn(Option<ActivationToken>) -> TrayEvent,
) -> ksni::MenuItem<TrayIcon> {
    ksni::menu::StandardItem {
        label,
        activate: Box::new(move |tray: &mut TrayIcon| {
            tray.send(open(ActivationToken::current()));
        }),
        ..Default::default()
    }
    .into()
}

/// One shape for every preset menu the tray offers: a submenu named after the
/// value in force, holding a radio group over the presets. `selected` is None
/// when the hardware sits on no preset, which leaves the group unmarked and
/// the title naming `unlisted` — the value's own spelling, where the control
/// has one, and nothing where it hasn't or nothing has been read yet.
fn radio_submenu(
    name: &str,
    selected: Option<usize>,
    unlisted: Option<&str>,
    labels: Vec<String>,
    select: impl Fn(&mut TrayIcon, usize) + Send + 'static,
) -> ksni::MenuItem<TrayIcon> {
    use ksni::menu::{RadioGroup, RadioItem, SubMenu};
    let current = selected.map(|row| labels[row].as_str()).or(unlisted);
    SubMenu {
        label: current.map_or_else(|| name.to_string(), |current| format!("{name} ({current})")),
        submenu: vec![
            RadioGroup {
                selected: selected.unwrap_or(usize::MAX),
                select: Box::new(select),
                options: labels
                    .into_iter()
                    .map(|label| RadioItem {
                        label,
                        ..Default::default()
                    })
                    .collect(),
            }
            .into(),
        ],
        ..Default::default()
    }
    .into()
}

impl TrayIcon {
    /// The reading heading the battery group, and the way into its Readings
    /// page. Gated on the reading itself: a board that has a pack still has
    /// nothing to show until the first one arrives.
    ///
    /// Unnamed, unlike the supply below it: a percentage and a direction say
    /// what they are, where a bare "Not connected" would not.
    fn battery_item(&self) -> Option<ksni::MenuItem<Self>> {
        Some(report_item(
            battery_summary(self.values.battery?),
            TrayEvent::ShowBattery,
        ))
    }

    /// What is powering the machine, and the way into the Readings window's
    /// ports page with its port picked.
    /// Gated on a reading, as the battery's line is: a board with ports still
    /// has nothing to say about them until one arrives.
    ///
    /// Above the pack's own line, as the window's charger row is above its
    /// battery row.
    ///
    /// Named here, as the window names its row and as `radio_submenu`'s
    /// callers name theirs: what the line is about is the menu's to say, and
    /// a menu row has no title of its own to say it in.
    fn supply_item(&self) -> Option<ksni::MenuItem<Self>> {
        let supply = supply_summary(
            self.values.ports.as_ref()?,
            self.values.placement.unwrap_or_default(),
        );
        Some(report_item(
            format!("Charger: {supply}"),
            TrayEvent::ShowCharger,
        ))
    }

    fn offers(&self, feature: BatteryFeature) -> bool {
        self.values
            .battery_features
            .as_ref()
            .is_some_and(|features| features.contains(&feature))
    }

    fn charge_limit_item(&self) -> Option<ksni::MenuItem<Self>> {
        if !self.offers(BatteryFeature::ChargeLimit) {
            return None;
        }
        let labels = ChargeLimitRows::preset_labels();
        let selected = self
            .values
            .charge_limit
            .and_then(ChargeLimitRows::preset_row);
        // A ceiling dialled in from the window sits on no row; the raw value
        // is named rather than dropped, as for the speed below.
        let unlisted = self.values.charge_limit.map(percent_label);
        Some(radio_submenu(
            "Charge limit",
            selected,
            unlisted.as_deref(),
            labels,
            |tray, row| {
                if let Some(percent) = ChargeLimitRows::at(row) {
                    tray.send(TrayEvent::SetChargeLimit(percent));
                }
            },
        ))
    }

    fn charge_speed_item(&self) -> Option<ksni::MenuItem<Self>> {
        if !self.offers(BatteryFeature::ChargeCurrentLimit) {
            return None;
        }
        let rows = ChargeSpeedRows::new(self.values.charge_speeds?);
        // Bare preset names, not `combo_labels`: those carry the rate in
        // brackets, which would nest inside the submenu title's own
        // brackets.
        let labels = ChargeSpeedRows::preset_names();
        let selected = self
            .values
            .charge_current_limit
            .and_then(|limit| rows.preset_row(limit));
        // Named by its preset where there is one, and by the current itself
        // where there isn't — a menu that can only show presets would say
        // nothing at all about a limit dialled in from the window.
        let unlisted = self
            .values
            .charge_current_limit
            .and_then(ChargeCurrentLimit::milliamps)
            .map(|milliamps| charge_speed_label(milliamps.get()));
        Some(radio_submenu(
            "Charge speed",
            selected,
            unlisted.as_deref(),
            labels,
            move |tray, row| {
                if let Some(limit) = rows.at(row) {
                    tray.send(TrayEvent::SetChargeSpeed(limit));
                }
            },
        ))
    }

    /// Two states named as presets, through the same submenu the rest use.
    /// A checkmark would say as much in less room, but it draws in a column
    /// the submenus around it do not have, so the row sits out of line with
    /// every other control. Gated on a reading: the panel's device answers
    /// for itself, and the app hears of it by reading it.
    fn touchscreen_item(&self) -> Option<ksni::MenuItem<Self>> {
        let enabled = self.values.touchscreen?;
        let options = state_labels();
        let row = state_row(enabled)?;
        Some(radio_submenu(
            "Touchscreen",
            Some(row),
            None,
            options,
            |tray, row| {
                if let Some(enabled) = state_at(row) {
                    tray.send(TrayEvent::SetTouchscreen(enabled));
                }
            },
        ))
    }
}

impl TrayIcon {
    /// Follows the switch: the start presets while the EC runs the fan, the
    /// shapes, the last constant speed and the user's own curve while a
    /// curve does. A start or a curve
    /// on no row is named in the title instead. Gated on the board offering
    /// the start, and on a reading of whichever is in force.
    fn fan_item(&self) -> Option<ksni::MenuItem<Self>> {
        let offered = self.values.fans_offered?;
        if !offered.start {
            return None;
        }
        let setting = if offered.curve {
            Some(self.values.fan_curve.as_ref()?)
        } else {
            None
        };
        let following = setting.is_some_and(|setting| setting.following);
        let recent = self.values.fans_recent.clone().unwrap_or_default();
        let menu = FanMenu::new(following, recent.own.as_ref(), recent.constant);
        let (selected, unlisted) = match setting.and_then(|setting| setting.curve.clone()) {
            Some(curve) if following => (
                menu.row(&FanPick::Curve(curve)),
                Some(UNLISTED_CURVE.to_owned()),
            ),
            _ => {
                let shift = self.values.fan_shift?;
                (
                    shift.and_then(|degrees| menu.row(&FanPick::Start(degrees))),
                    shift.map(shift_label),
                )
            }
        };
        Some(radio_submenu(
            menu.title(),
            selected,
            unlisted.as_deref(),
            menu.labels(),
            move |tray, row| match menu.at(row) {
                Some(FanPick::Start(degrees)) => tray.send(TrayEvent::SetFanStart(degrees)),
                Some(FanPick::Curve(curve)) => tray.send(TrayEvent::SetFanCurve(curve)),
                None => {}
            },
        ))
    }
}

/// Which of the fan's settings the board offers.
#[derive(Clone, Copy)]
pub(crate) struct FansOffered {
    start: bool,
    curve: bool,
}

/// What a caller knows about the tray's state. A field left None is one this
/// caller cannot speak for, and the menu keeps what it already holds — a
/// write speaks for its own value and nothing else, and the capacity the
/// speeds resolve against comes only from a reload or the tray's own read.
#[derive(Clone, Default)]
pub(crate) struct TrayValues {
    /// The pack as the daemon last reported it. The one value here that moves
    /// on its own, so the menu carries it only because opening the menu is
    /// what asks for it — and a refresh that fails to read leaves the last
    /// one standing, the push protocol having no way to say "no longer
    /// known".
    pub(crate) battery: Option<BatteryState>,
    /// Which limits the charger takes, pushed in with the detected controls;
    /// None until then, which a machine with no pack never changes.
    pub(crate) battery_features: Option<Vec<BatteryFeature>>,
    pub(crate) placement: Option<Placement>,
    /// Moving on their own for the same reason as the pack.
    pub(crate) ports: Option<Vec<PortState>>,
    pub(crate) charge_limit: Option<u8>,
    /// Without it the charge speed submenu stays out: a fraction has no rate
    /// to show or to send.
    pub(crate) charge_speeds: Option<ChargeSpeeds>,
    pub(crate) charge_current_limit: Option<ChargeCurrentLimit>,
    /// None until the first read, which a machine with no panel to switch
    /// never makes.
    pub(crate) touchscreen: Option<bool>,
    /// Whether the icon is the full-color one, which only Preferences moves.
    pub(crate) colored_icon: Option<bool>,
    /// Pushed in with the detected controls.
    pub(crate) fans_offered: Option<FansOffered>,
    /// The start's shift, itself None where the sensors' starts disagree.
    #[allow(
        clippy::option_option,
        reason = "a start not read apart from one no single shift gives"
    )]
    pub(crate) fan_shift: Option<Option<i16>>,
    pub(crate) fan_curve: Option<CurveSetting>,
    /// Filled by [`tray_push`] alone, from whatever curve setting a caller
    /// pushes.
    fans_recent: Option<Recent>,
}

impl TrayValues {
    /// A field added to the struct fails to build here until it is checked
    /// too.
    fn is_empty(&self) -> bool {
        let Self {
            battery,
            battery_features,
            placement,
            ports,
            charge_limit,
            charge_speeds,
            charge_current_limit,
            touchscreen,
            colored_icon,
            fans_offered,
            fan_shift,
            fan_curve,
            fans_recent,
        } = self;
        battery.is_none()
            && battery_features.is_none()
            && placement.is_none()
            && ports.is_none()
            && charge_limit.is_none()
            && charge_speeds.is_none()
            && charge_current_limit.is_none()
            && touchscreen.is_none()
            && colored_icon.is_none()
            && fans_offered.is_none()
            && fan_shift.is_none()
            && fan_curve.is_none()
            && fans_recent.is_none()
    }

    fn merge(&mut self, incoming: Self) {
        let Self {
            battery,
            battery_features,
            placement,
            ports,
            charge_limit,
            charge_speeds,
            charge_current_limit,
            touchscreen,
            colored_icon,
            fans_offered,
            fan_shift,
            fan_curve,
            fans_recent,
        } = incoming;
        self.battery = battery.or(self.battery);
        self.battery_features = battery_features.or(self.battery_features.take());
        self.placement = placement.or(self.placement);
        self.ports = ports.or(self.ports.take());
        self.charge_limit = charge_limit.or(self.charge_limit);
        self.charge_speeds = charge_speeds.or(self.charge_speeds);
        self.charge_current_limit = charge_current_limit.or(self.charge_current_limit);
        self.touchscreen = touchscreen.or(self.touchscreen);
        self.colored_icon = colored_icon.or(self.colored_icon);
        self.fans_offered = fans_offered.or(self.fans_offered);
        self.fan_shift = fan_shift.or(self.fan_shift);
        self.fan_curve = fan_curve.or(self.fan_curve.take());
        self.fans_recent = fans_recent.or(self.fans_recent.take());
    }

    /// What the board offers: what each detected control has to say about
    /// its rows. Pushed once, the answer being fixed for the daemon's run.
    pub(crate) fn offered(controls: &Controls<Bus>) -> Self {
        Self {
            battery_features: controls
                .battery
                .as_ref()
                .map(|battery| battery.features().to_vec()),
            placement: controls.ports.as_ref().map(|ports| ports.placement()),
            fans_offered: Some(FansOffered {
                start: controls
                    .thermal
                    .as_ref()
                    .is_some_and(|thermal| thermal.has(ThermalFeature::FanStart)),
                curve: controls
                    .thermal
                    .as_ref()
                    .is_some_and(|thermal| thermal.has(ThermalFeature::FanCurve)),
            }),
            ..Self::default()
        }
    }

    pub(crate) fn charge_limit(percent: u8) -> Self {
        Self {
            charge_limit: Some(percent),
            ..Self::default()
        }
    }

    pub(crate) fn charge_speed(limit: ChargeCurrentLimit) -> Self {
        Self {
            charge_current_limit: Some(limit),
            ..Self::default()
        }
    }

    pub(crate) fn fan_shift(shift: Option<i16>) -> Self {
        Self {
            fan_shift: Some(shift),
            ..Self::default()
        }
    }

    pub(crate) fn fan_curve(setting: CurveSetting) -> Self {
        Self {
            fan_curve: Some(setting),
            ..Self::default()
        }
    }

    pub(crate) fn touchscreen(enabled: bool) -> Self {
        Self {
            touchscreen: Some(enabled),
            ..Self::default()
        }
    }

    pub(crate) fn colored_icon(colored: bool) -> Self {
        Self {
            colored_icon: Some(colored),
            ..Self::default()
        }
    }
}

/// The tray-push protocol, owned in one place: the window's `Ui`, the write
/// sinks and the tray-only startup path all come through here. Everything a
/// caller knows travels in one `update`, because each one blocks on the tray's
/// thread and makes it rebuild and re-signal the whole menu. A curve
/// setting pushed may hold the curve the menu offers again under Custom or
/// the speed it offers again under Constant, so it is remembered here, where
/// no caller can skip it.
pub(crate) fn tray_push(handle: &ksni::blocking::Handle<TrayIcon>, mut values: TrayValues) {
    if let Some(setting) = &values.fan_curve {
        values.fans_recent = Some(recent::remember(setting));
    }
    if values.is_empty() {
        return;
    }
    handle.update(move |tray| tray.values.merge(values));
}

/// Reads the values the menu renders from. The tray keeps its own copies
/// because it has to draw with no window open, so they are pulled from the
/// daemon rather than from the window's widgets.
pub(crate) async fn refresh_tray(handle: &ksni::blocking::Handle<TrayIcon>, daemon: &Rc<Daemon>) {
    // One write at the end. Every `update` blocks this thread on the tray's
    // own, and makes it rebuild the entire menu and signal it over D-Bus, so
    // a field-at-a-time refresh would do that once per field.
    // `Daemon`'s answer rather than a detection of the tray's own, and asked
    // unconditionally: it is a cached value after the first ask, where reading
    // the menu's copy would cost a hop onto ksni's thread to save nothing. The
    // menu keeps a copy because it draws over there, not because it caches.
    let Ok(controls) = daemon.controls().await else {
        return;
    };
    let mut values = TrayValues::offered(&controls);
    if let Some(pack) = &controls.battery {
        // The one block read in the app that does not go through the feed:
        // the feed's may pull the pack's condition with it, which a menu
        // opening cannot wait on. A second walk of the memmap is the cheaper
        // half of that trade.
        let info = pack.read().await.ok();
        values.battery = info.as_ref().map(|info| info.state);
        values.charge_speeds = pack.charge_speeds();
        if pack.has(BatteryFeature::ChargeLimit) {
            values.charge_limit = pack.charge_limit().await.ok();
        }
        // Without a capacity the speeds have no rate to name, so the menu
        // leaves the submenu out and the limit goes unasked.
        if pack.has(BatteryFeature::ChargeCurrentLimit) && values.charge_speeds.is_some() {
            values.charge_current_limit = pack.charge_current_limit().await.ok();
        }
    }
    if let Some(ports) = &controls.ports {
        values.ports = ports.read().await.ok();
    }
    if let Some(touchscreen) = &controls.touchscreen {
        values.touchscreen = touchscreen.read().await.ok();
    }
    if let Some(thermal) = &controls.thermal {
        if thermal.has(ThermalFeature::FanStart) {
            values.fan_shift = thermal.fan_shift().await.ok();
        }
        if thermal.has(ThermalFeature::FanCurve) {
            values.fan_curve = thermal.fan_curve().await.ok();
        }
    }
    tray_push(handle, values);
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, CurveSetting, FanCurve};
    use frameguin_modelview::fan::{ShapeRows, constant_curve};

    use super::{FansOffered, TrayIcon, TrayValues, icon_name};
    use crate::APP_ID;
    use crate::recent::Recent;

    fn tray(curve_offered: bool, shift: Option<i16>, setting: Option<CurveSetting>) -> TrayIcon {
        let (tx, _rx) = async_channel::unbounded();
        let mut tray = TrayIcon::new(tx, false);
        tray.values.fans_offered = Some(FansOffered {
            start: true,
            curve: curve_offered,
        });
        tray.values.fan_shift = Some(shift);
        tray.values.fan_curve = setting;
        tray
    }

    fn following(curve: FanCurve) -> Option<CurveSetting> {
        Some(CurveSetting {
            following: true,
            curve: Some(curve),
        })
    }

    fn own() -> FanCurve {
        FanCurve {
            points: [(40, 0), (41, 30), (80, 100)]
                .into_iter()
                .map(|(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    fn recent(own: Option<FanCurve>, constant: Option<u8>) -> Option<Recent> {
        Some(Recent { own, constant })
    }

    fn fan_menu(tray: &TrayIcon) -> Option<(String, Vec<String>)> {
        let ksni::MenuItem::SubMenu(submenu) = tray.fan_item()? else {
            return None;
        };
        let Some(ksni::MenuItem::RadioGroup(group)) = submenu.submenu.first() else {
            return None;
        };
        let rows = group.options.iter().map(|row| row.label.clone()).collect();
        Some((submenu.label, rows))
    }

    #[test]
    fn the_fan_menu_offers_the_starts_while_the_switch_is_off() {
        let off = CurveSetting {
            following: false,
            curve: Some(own()),
        };
        let (title, rows) = fan_menu(&tray(true, Some(0), Some(off))).unwrap();
        assert_eq!(title, "Fan start (Factory)");
        assert_eq!(rows, ["Quieter", "Factory", "Cooler"]);
        let (title, _) = fan_menu(&tray(false, Some(3), None)).unwrap();
        assert_eq!(title, "Fan start (3 °C later)");
    }

    #[test]
    fn the_fan_menu_offers_the_shapes_while_a_curve_runs_the_fan() {
        let (title, rows) = fan_menu(&tray(true, Some(0), following(ShapeRows::first()))).unwrap();
        assert_eq!(title, "Fan curve (Balanced)");
        assert_eq!(rows, ["Quiet", "Balanced", "Performance", "Constant 40%"]);
    }

    #[test]
    fn the_fan_menu_offers_the_users_own_curve_once_it_has_one() {
        let mut tray = tray(true, Some(0), following(own()));
        let (title, rows) = fan_menu(&tray).unwrap();
        assert_eq!(title, "Fan curve (Custom)");
        assert_eq!(rows.len(), 4);
        tray.values.fans_recent = recent(Some(own()), None);
        let (title, rows) = fan_menu(&tray).unwrap();
        assert_eq!(title, "Fan curve (Custom)");
        assert_eq!(
            rows,
            ["Quiet", "Balanced", "Performance", "Constant 40%", "Custom"]
        );
    }

    #[test]
    fn the_fan_menu_offers_the_last_constant_speed_and_names_it_in_force() {
        let mut tray = tray(true, Some(0), following(constant_curve(55)));
        tray.values.fans_recent = recent(None, Some(55));
        let (title, rows) = fan_menu(&tray).unwrap();
        assert_eq!(title, "Fan curve (Constant 55%)");
        assert_eq!(rows, ["Quiet", "Balanced", "Performance", "Constant 55%"]);
    }

    #[test]
    fn the_fan_menu_waits_on_a_reading_of_the_switch() {
        assert!(fan_menu(&tray(true, Some(0), None)).is_none());
    }

    #[test]
    fn each_icon_is_named_apart_from_the_other() {
        assert_eq!(icon_name(true), format!("{APP_ID}-color"));
        assert_eq!(icon_name(false), format!("{APP_ID}-symbolic"));
    }

    #[test]
    fn a_push_naming_no_icon_keeps_the_one_chosen() {
        let mut values = TrayValues::colored_icon(true);
        values.merge(TrayValues::touchscreen(false));
        assert_eq!(values.colored_icon, Some(true));
        values.merge(TrayValues::colored_icon(false));
        assert_eq!(values.colored_icon, Some(false));
    }
}
