//! The main window: the `Ui` its groups share, the `Sink` a write reports
//! to, and the window built around them.
//!
//! [`Sink`] lives here rather than beside the tray because the window is the
//! end with somewhere to report; a group's `apply` takes one, so a tray
//! preset borrows the window when one is on screen and answers for itself
//! when none is.
//!
//! A control with a module of its own in `frameguin_model` has a group
//! module of its own here — its widgets, how a snapshot moves them, and what
//! its handlers dispatch.

pub(crate) mod battery;
mod charging_led;
pub(crate) mod fans;
mod fill;
pub(crate) mod power_led;
mod preferences;
mod touchpad;
pub(crate) mod touchscreen;
mod widgets;

pub(crate) use widgets::add_css;

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{DeviceError, ThermalFeature};
use frameguin_model::control::Controls;
use frameguin_modelview::part;
use frameguin_modelview::reading::attempt;
use frameguin_wire::Bus;
use gtk4 as gtk;
use gtk4::gio;

use crate::confirm::{Confirmations, TurnOff};
use crate::daemon::Daemon;
use crate::failure::{self, Notifier};
use crate::icons;
use crate::reading::Feed;
use crate::report::{parts, status};
use crate::synced::Guard;
use crate::tray::{TrayIcon, TrayValues, tray_push};
use crate::{APP_ID, APP_NAME};

pub(crate) struct Ui {
    toasts: adw::ToastOverlay,
    guard: Guard,
    header: adw::HeaderBar,
    title: adw::WindowTitle,
    switcher: adw::ViewSwitcher,
    switcher_bar: adw::ViewSwitcherBar,
    narrow: adw::Breakpoint,
    /// Set by `gate`, since every tab page is visible until the first gate runs.
    switchable: Cell<bool>,
    stack: adw::ViewStack,
    tabs: Vec<Tab>,
    battery: battery::Group,
    fans: fans::Group,
    power_led: power_led::Group,
    charging_led: charging_led::Group,
    touchpad: touchpad::Group,
    touchscreen: touchscreen::Group,
    preferences: preferences::Group,
    tray: Option<ksni::blocking::Handle<TrayIcon>>,
    daemon: Rc<Daemon>,
    feed: Rc<Feed>,
    confirmations: Rc<Confirmations>,
}

impl Ui {
    fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }

    fn toast_error(&self, attempt: &str, error: impl Into<DeviceError>) {
        self.toasts.add_toast(failure::toast(attempt, error));
    }

    async fn may_turn_off(&self, widget: &impl IsA<gtk::Widget>, what: TurnOff) -> bool {
        self.confirmations
            .ask(&self.guard, widget, what, |attempt, e| {
                self.toast_error(attempt, e);
            })
            .await
    }

    /// Drops a curve draft a tray write to the fans has overtaken while the
    /// window was hidden, so the window shows what the tray set when next
    /// shown.
    pub(crate) fn fans_superseded(&self) {
        self.fans.superseded();
    }

    fn sync_tray(&self, values: TrayValues) {
        if let Some(handle) = &self.tray {
            tray_push(handle, values);
        }
    }

    /// Shows each group where its control is, each tab where one of its
    /// groups is, and the switcher where more than one tab is left.
    fn gate(&self, controls: &Controls<Bus>) {
        self.title
            .set_subtitle(part::mainboard_name(controls.board.platform()));
        self.battery
            .gate(controls.battery.as_ref(), controls.ports.as_ref());
        self.fans
            .gate(controls.thermal.as_ref(), controls.board.platform());
        self.power_led.gate(controls.power_led.as_ref());
        self.charging_led.gate(controls.charging_led.as_ref());
        self.touchpad.gate(controls.touchpad.as_ref());
        self.touchscreen.gate(controls.touchscreen.as_ref());
        let mut shown = 0;
        for tab in &self.tabs {
            let visible = tab.groups.iter().any(WidgetExt::is_visible);
            tab.page.set_visible(visible);
            shown += usize::from(visible);
        }
        self.switchable.set(shown > 1);
        self.place_switcher();
    }

    // Not a breakpoint setter: on unapply a setter restores the value from
    // before it applied, undoing a title widget `gate` set while narrow.
    fn place_switcher(&self) {
        let narrow = self
            .header
            .root()
            .and_downcast::<adw::ApplicationWindow>()
            .and_then(|window| window.current_breakpoint())
            .is_some_and(|current| current == self.narrow);
        let switchable = self.switchable.get();
        if switchable && !narrow {
            self.header.set_title_widget(Some(&self.switcher));
        } else {
            self.header.set_title_widget(Some(&self.title));
        }
        self.switcher_bar.set_reveal(switchable && narrow);
    }

    fn has_content(&self) -> bool {
        self.tabs.iter().any(|tab| tab.page.is_visible())
    }

    fn show_first_tab(&self) {
        if let Some(tab) = self.tabs.iter().find(|tab| tab.page.is_visible()) {
            self.stack.set_visible_child(&tab.page.child());
        }
    }

    /// Subscribes every group's fed rows to the reading. Its own fan-out
    /// rather than part of `connect_handlers`, which runs last so a loaded
    /// value cannot echo back as a write — nothing here writes.
    ///
    /// Takes no controls: a subscription is held only while its widget is
    /// mapped, so `gate` having left an unsupported row off the screen is
    /// already the gate.
    fn watch(self: &Rc<Self>) {
        self.battery.watch(self);
        self.fans.watch(self);
        self.charging_led.watch(self);
    }

    /// Re-reads every tab's controls and moves the widgets to match, pushing
    /// the same values to the tray along with what each control offers.
    /// Each write goes through the guard, so a reload can't echo back as a
    /// setter call. The tray's copies are collected and handed over in one go
    /// at the end: each push blocks on the tray's thread and rebuilds its
    /// whole menu, which would be wasted once per control on a menu nobody
    /// has opened.
    async fn load_values(&self, controls: &Controls<Bus>) {
        let mut values = TrayValues::offered(controls);
        self.load_fed(&mut values).await;
        for kind in TabKind::ALL {
            for &group in kind.members() {
                self.load_group(group, controls, &mut values).await;
            }
        }
        self.sync_tray(values);
    }

    /// One tab's share of [`Ui::load_values`], for the tab coming on screen.
    /// The feed is read only where the tab shows fed rows: with none of its
    /// own on screen, a fill would read for another window's rows instead.
    async fn load_tab(&self, kind: TabKind, controls: &Controls<Bus>) {
        let mut values = TrayValues::default();
        let members = kind.members();
        if members.iter().any(|&group| self.has_fed_rows(group)) {
            self.load_fed(&mut values).await;
        }
        for &group in members {
            self.load_group(group, controls, &mut values).await;
        }
        self.sync_tray(values);
    }

    fn has_fed_rows(&self, group: TabGroup) -> bool {
        match group {
            TabGroup::Battery => self.battery.has_fed_rows(),
            TabGroup::ChargingLed => self.charging_led.has_fed_rows(),
            TabGroup::Fans => self.fans.has_fed_rows(),
            TabGroup::PowerLed | TabGroup::Touchpad | TabGroup::Touchscreen => false,
        }
    }

    async fn load_group(&self, group: TabGroup, controls: &Controls<Bus>, values: &mut TrayValues) {
        match group {
            TabGroup::Battery => {
                if let Some(battery) = &controls.battery {
                    self.battery.load(self, battery, values).await;
                }
            }
            TabGroup::Fans => {
                if let Some(thermal) = &controls.thermal {
                    self.fans.load(self, thermal, values).await;
                }
            }
            TabGroup::PowerLed => {
                if let Some(power_led) = &controls.power_led {
                    self.power_led.load(self, power_led).await;
                }
            }
            TabGroup::ChargingLed => {
                if let Some(charging_led) = &controls.charging_led {
                    self.charging_led.load(self, charging_led).await;
                }
            }
            TabGroup::Touchpad => {
                if let Some(touchpad) = &controls.touchpad {
                    self.touchpad.load(self, touchpad).await;
                }
            }
            TabGroup::Touchscreen => {
                if let Some(touchscreen) = &controls.touchscreen {
                    self.touchscreen.load(self, touchscreen, values).await;
                }
            }
        }
    }

    /// Fills the fed rows on screen in one read, and hands the tray what they
    /// show.
    ///
    /// Read here as well as fed: the feed's first tick is a couple of seconds
    /// after the window appears, and an empty row until then reads as a
    /// control that failed rather than one still filling. It paints nothing
    /// itself — the read is broadcast before it returns, so the subscriptions
    /// [`Ui::watch`] took have already shown it. A row on a tab not shown is
    /// unmapped and so unsubscribed, which leaves it out of the read.
    async fn load_fed(&self, values: &mut TrayValues) {
        match self.feed.fill(&self.stack).await {
            Ok((reading, failure)) => {
                if let Some(failure) = failure {
                    self.toast_error(attempt(failure.extra), failure.error);
                }
                values.battery = reading.info.as_ref().map(|info| info.state);
                values.ports.clone_from(&reading.ports);
            }
            Err(e) => self.toast_error("Reading the hardware", e),
        }
    }

    async fn load_preferences(&self) {
        self.preferences.load(self).await;
    }

    /// A control's group connects only where the control is, its handlers
    /// needing one to dispatch to.
    fn connect_handlers(self: &Rc<Self>, controls: &Controls<Bus>) {
        if let Some(battery) = &controls.battery {
            self.battery.connect(self, battery);
        }
        if let Some(thermal) = &controls.thermal
            && thermal.has(ThermalFeature::FanControl)
        {
            self.fans.connect(self, thermal);
        }
        if let Some(power_led) = &controls.power_led {
            self.power_led.connect(self, power_led);
        }
        if let Some(charging_led) = &controls.charging_led {
            self.charging_led.connect(self, charging_led);
        }
        if let Some(touchpad) = &controls.touchpad {
            self.touchpad.connect(self, touchpad);
        }
        if let Some(touchscreen) = &controls.touchscreen {
            self.touchscreen.connect(self, touchscreen);
        }
        self.preferences.connect(self);
    }
}

/// Where a write reports back to. A tray preset can arrive in a session whose
/// window has never been built or is closed to the tray, and a toast there is
/// one nobody will see — so the tray answers for itself, and only the window
/// carries the parts a window has. What the tray has is the desktop's
/// notifications, and only a refusal earns one — the menu retitling itself is
/// the success.
#[derive(Clone, Copy)]
pub(crate) enum Sink<'a> {
    Window(&'a Ui),
    Tray {
        handle: &'a ksni::blocking::Handle<TrayIcon>,
        notifier: &'a Notifier,
    },
}

impl Sink<'_> {
    fn toast(&self, message: &str) {
        if let Sink::Window(ui) = self {
            ui.toast(message);
        }
    }

    fn toast_error(&self, attempt: &str, error: impl Into<DeviceError>) {
        match self {
            Sink::Window(ui) => ui.toast_error(attempt, error),
            Sink::Tray { notifier, .. } => notifier.refused(attempt, &error.into()),
        }
    }

    /// Sends what this sink can vouch for to the tray, wherever it lives.
    fn push_tray(&self, values: TrayValues) {
        match self {
            Sink::Window(ui) => ui.sync_tray(values),
            Sink::Tray { handle, .. } => tray_push(handle, values),
        }
    }
}

/// Recorded where its groups are added, so whether the tab shows cannot
/// disagree with what it holds.
struct Tab {
    kind: TabKind,
    page: adw::ViewStackPage,
    groups: Vec<adw::PreferencesGroup>,
}

#[derive(Clone, Copy)]
pub(super) enum TabKind {
    Power,
    Fans,
    Input,
    Lights,
}

#[derive(Clone, Copy)]
enum TabGroup {
    Battery,
    Fans,
    PowerLed,
    ChargingLed,
    Touchpad,
    Touchscreen,
}

impl TabKind {
    /// In the order the switcher shows them.
    const ALL: [Self; 4] = [Self::Power, Self::Fans, Self::Input, Self::Lights];

    /// The one list of what a tab holds, which both building the tab and
    /// loading it read.
    const fn members(self) -> &'static [TabGroup] {
        match self {
            Self::Power => &[TabGroup::Battery],
            Self::Fans => &[TabGroup::Fans],
            Self::Input => &[TabGroup::Touchpad, TabGroup::Touchscreen],
            Self::Lights => &[TabGroup::PowerLed, TabGroup::ChargingLed],
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Power => "Power",
            Self::Fans => "Fans",
            Self::Input => "Input",
            Self::Lights => "Lights",
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Power => "battery-symbolic",
            Self::Fans => icons::FAN,
            Self::Input => "input-touchpad-symbolic",
            Self::Lights => "display-brightness-symbolic",
        }
    }
}

fn add_tab(
    stack: &adw::ViewStack,
    kind: TabKind,
    widgets_for: &impl Fn(TabGroup) -> Vec<adw::PreferencesGroup>,
) -> Tab {
    let content = adw::PreferencesPage::new();
    let widgets: Vec<adw::PreferencesGroup> = kind
        .members()
        .iter()
        .flat_map(|&group| widgets_for(group))
        .collect();
    for widget in &widgets {
        content.add(widget);
    }
    Tab {
        kind,
        page: stack.add_titled_with_icon(&content, None, kind.title(), kind.icon()),
        groups: widgets,
    }
}

fn menu_button() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    menu.append(Some("_Hardware"), Some(&format!("app.{}", parts::ACTION)));
    let status_item = gio::MenuItem::new(Some("_Readings"), None);
    status_item.set_action_and_target_value(
        Some(&format!("app.{}", status::ACTION)),
        Some(&status::target(None)),
    );
    menu.append_item(&status_item);
    menu.append(
        Some("_Preferences"),
        Some(&format!("win.{}", preferences::ACTION)),
    );
    menu.append(Some("_About Frameguin"), Some("app.about"));
    menu.append(Some("_Quit"), Some("app.quit"));
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .tooltip_text("Main menu")
        .build()
}

pub(crate) fn build_window(
    app: &adw::Application,
    tray: Option<ksni::blocking::Handle<TrayIcon>>,
    daemon: Rc<Daemon>,
    feed: Rc<Feed>,
    confirmations: Rc<Confirmations>,
) -> (adw::ApplicationWindow, Rc<Ui>) {
    let battery = battery::Group::build();
    let fans = fans::Group::build();
    let touchpad = touchpad::Group::build();
    let touchscreen = touchscreen::Group::build();
    let power_led = power_led::Group::build();
    let charging_led = charging_led::Group::build();
    let stack = adw::ViewStack::new();
    let widgets_for = |group| match group {
        TabGroup::Battery => vec![battery.state.clone(), battery.limits.clone()],
        TabGroup::Fans => vec![fans.state.clone(), fans.widget.clone()],
        TabGroup::PowerLed => vec![power_led.widget.clone()],
        TabGroup::ChargingLed => vec![charging_led.widget.clone()],
        TabGroup::Touchpad => vec![touchpad.widget.clone()],
        TabGroup::Touchscreen => vec![touchscreen.widget.clone()],
    };
    let tabs = TabKind::ALL
        .into_iter()
        .map(|kind| add_tab(&stack, kind, &widgets_for))
        .collect();

    let preferences = preferences::Group::build();

    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let switcher_bar = adw::ViewSwitcherBar::builder().stack(&stack).build();
    let title = adw::WindowTitle::new(APP_NAME, "");
    let header = adw::HeaderBar::builder().title_widget(&title).build();
    header.pack_end(&menu_button());
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_bottom_bar(&switcher_bar);
    let empty = fill::build_empty_page(&view, &stack);
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(APP_NAME)
        .default_width(410)
        .default_height(500)
        // libadwaita requires a minimum size on a window with breakpoints.
        .width_request(360)
        .height_request(294)
        .content(&toasts)
        .icon_name(APP_ID)
        .build();

    // The width a header needs to spell every tab title beside its menu
    // button and a minimize, maximize and close button.
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        658.0,
        adw::LengthUnit::Sp,
    ));
    window.add_breakpoint(narrow.clone());

    // Hiding instead of closing only makes sense while a tray icon exists to
    // bring the window back.
    window.set_hide_on_close(tray.is_some());

    let ui = Rc::new(Ui {
        toasts,
        guard: Guard::default(),
        header,
        title,
        switcher,
        switcher_bar,
        narrow,
        switchable: Cell::default(),
        stack,
        tabs,
        battery,
        fans,
        power_led,
        charging_led,
        touchpad,
        touchscreen,
        preferences,
        tray,
        daemon,
        feed,
        confirmations,
    });

    ui.preferences.attach(app, &window, &ui.confirmations);
    fill::attach(&window, &ui, empty);

    let resized_ui = ui.clone();
    window.connect_current_breakpoint_notify(move |_| resized_ui.place_switcher());

    // On unmap, since switching on map would reload a second tab beside the
    // one the map already reloaded.
    let unmapped_ui = ui.clone();
    window.connect_unmap(move |_| unmapped_ui.show_first_tab());

    (window, ui)
}
