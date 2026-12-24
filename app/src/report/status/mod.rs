//! The Readings window: what the hardware is doing now, as sections of rows in
//! a sidebar and the selected row's page beside them.
//!
//! A rarely needed switch sits on the page of the part it acts on, under
//! [`crate::synced`]'s guard; nothing here debounces or pushes to the tray.

mod battery;
mod battery_extender;
mod chassis;
mod ec_log;
mod ports;
mod privacy_switches;
mod thermal;
mod track;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use frameguin_contract::{BatteryFeature, DeviceError, DeviceResult};
use frameguin_model::reading::{Reading, Request};
use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;

use super::{Asked, Shell, collapse_when_narrow, headed};
use crate::confirm::{Confirmations, TurnOff};
use crate::daemon::Daemon;
use crate::failure;
use crate::reading::{Feed, show_while_mapped};
use crate::synced::Guard;
use crate::tray::ActivationToken;

/// The only way the window is opened.
pub(crate) const ACTION: &str = "status";

const TITLE: &str = "Readings";

const SIDEBAR_WIDTH: f64 = 260.0;

const CONTENT_WIDTH: i32 = 420;

/// Only the window holds the rows a target is settled against, so the
/// application action forwards its target to this action on the window.
const SELECT: &str = "select";

/// A page the window can be opened on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Battery,
    /// The port powering the machine, or the first port where none is —
    /// settled against the reading the window holds when it is opened.
    Charger,
    Temperatures,
}

impl Target {
    /// A target missing here is read back as no target at all.
    const ALL: [Self; 3] = [Self::Battery, Self::Charger, Self::Temperatures];

    fn name(self) -> &'static str {
        match self {
            Self::Battery => "battery",
            Self::Charger => "charger",
            Self::Temperatures => "temperatures",
        }
    }
}

/// The action's parameter: the target's name, whether the tray asked, and the
/// token its host sent. The token travels in the parameter so that it reaches
/// the window this one activation opens and no other.
///
/// Strings empty for no target and no token, rather than maybes: the
/// application's actions are exported over D-Bus, which has no maybe type.
type Parameter = (String, bool, String);

/// The action's parameter for a widget to open the window with. No target opens
/// it on whatever it already shows, and a fresh window on its first row.
pub(crate) fn target(target: Option<Target>) -> glib::Variant {
    parameter(target, &Asked::InWindow)
}

/// The action's parameter for the tray's event loop.
pub(crate) fn target_from_tray(target: Target, token: Option<ActivationToken>) -> glib::Variant {
    parameter(Some(target), &Asked::InTray(token))
}

fn parameter(target: Option<Target>, asked: &Asked) -> glib::Variant {
    let name = target.map_or("", Target::name).to_owned();
    let parameter: Parameter = match asked {
        Asked::InWindow => (name, false, String::new()),
        Asked::InTray(token) => {
            let token = token.as_ref().map_or("", ActivationToken::as_str);
            (name, true, token.to_owned())
        }
    };
    parameter.to_variant()
}

fn targeted(name: &str) -> Option<Target> {
    Target::ALL.into_iter().find(|target| target.name() == name)
}

/// The name still to be read by [`targeted`], in the window that settles it.
fn asked(parameter: &glib::Variant) -> Option<(String, Asked)> {
    let (name, from_tray, token) = parameter.get::<Parameter>()?;
    let asked = if from_tray {
        Asked::InTray(ActivationToken::new(token))
    } else {
        Asked::InWindow
    };
    Some((name, asked))
}

pub(super) fn action(
    daemon: Rc<Daemon>,
    feed: Rc<Feed>,
    confirmations: Rc<Confirmations>,
) -> gio::ActionEntry<adw::Application> {
    let fill = move |shell: Shell, window: &adw::Window| {
        build(shell, window, &daemon, &feed, &confirmations)
    };
    gio::ActionEntry::builder(ACTION)
        .parameter_type(Some(&Parameter::static_variant_type()))
        .activate(move |app: &adw::Application, _, parameter| {
            let Some((name, asked)) = parameter.and_then(asked) else {
                return;
            };
            let window = super::open(app, &asked, ACTION, TITLE, (760, 700), &fill);
            let _ = window.activate_action(&format!("{ACTION}.{SELECT}"), Some(&name.to_variant()));
        })
        .build()
}

fn build(
    shell: Shell,
    window: &adw::Window,
    daemon: &Rc<Daemon>,
    feed: &Rc<Feed>,
    confirmations: &Rc<Confirmations>,
) -> adw::NavigationSplitView {
    let (sidebar, split) = Sidebar::new();
    collapse_when_narrow(window, &split, SIDEBAR_WIDTH + f64::from(CONTENT_WIDTH));
    window.set_width_request(CONTENT_WIDTH);

    let select = gio::SimpleAction::new(SELECT, Some(glib::VariantTy::STRING));
    let selecting = sidebar.clone();
    select.connect_activate(move |_, parameter| {
        selecting.select(parameter.and_then(glib::Variant::str).and_then(targeted));
    });
    let actions = gio::SimpleActionGroup::new();
    actions.add_action(&select);
    window.insert_action_group(ACTION, Some(&actions));

    let daemon = daemon.clone();
    let feed = feed.clone();
    let confirmations = confirmations.clone();
    glib::spawn_future_local(async move {
        let writes = Rc::new(Writes {
            guard: Guard::default(),
            confirmations,
            toasts: shell.toasts.downgrade(),
            feed: Rc::downgrade(&feed),
        });
        fill(&sidebar, &daemon, &feed, &shell, &writes).await;
        sidebar.pages.set_opacity(1.0);
    });
    split
}

async fn fill(
    sidebar: &Rc<Sidebar>,
    daemon: &Daemon,
    feed: &Rc<Feed>,
    shell: &Shell,
    writes: &Rc<Writes>,
) {
    let controls = match daemon.controls().await {
        Ok(controls) => controls,
        Err(e) => {
            shell.toast_error("Reading the hardware", e);
            return;
        }
    };
    // A window closed while the daemon was being dialled has nothing left
    // to draw into.
    let Some(split) = sidebar
        .split
        .upgrade()
        .filter(|split| split.root().is_some())
    else {
        return;
    };
    if let Some(control) = &controls.thermal {
        let section = sidebar.section("Thermals");
        thermal::add(sidebar, section, feed, control, controls.board.platform());
    }
    if let Some(control) = &controls.battery {
        let section = sidebar.section("Battery");
        battery::add(sidebar, section, feed, control);
        if control.has(BatteryFeature::Extender) {
            battery_extender::add(sidebar, section, feed);
        }
    }
    if let Some(control) = &controls.ports {
        ports::add(sidebar, feed, controls.usb.is_some(), control, writes);
    }
    if controls.chassis.is_some() || controls.privacy_switches.is_some() {
        let section = sidebar.section("Switches");
        if let Some(control) = &controls.chassis {
            chassis::add(
                sidebar,
                section,
                feed,
                control,
                controls.board.platform(),
                writes,
            );
        }
        if controls.privacy_switches.is_some() {
            privacy_switches::add(sidebar, section, feed);
        }
    }
    if let Some(control) = &controls.ec_log {
        let section = sidebar.section("System");
        ec_log::add(sidebar, section, control, writes);
    }
    if sidebar.sections.borrow().is_empty() {
        sidebar.pages.add_child(
            &adw::StatusPage::builder()
                .icon_name("dialog-information-symbolic")
                .title("No readings to show")
                .description("The daemon found nothing on this machine whose state it reads.")
                .build(),
        );
    }
    let failure = match feed.fill(&split).await {
        Ok((_, failure)) => failure.map(|failure| failure.error),
        Err(e) => Some(e),
    };
    sidebar.filled.set(true);
    sidebar.settle();
    if let Some(e) = failure {
        shell.toast_error("Reading the hardware", e);
    }
}

/// What a control on a page writes through, one for the window.
struct Writes {
    guard: Guard,
    confirmations: Rc<Confirmations>,
    /// Weak: an ancestor of every control whose handler holds this.
    toasts: glib::WeakRef<adw::ToastOverlay>,
    /// Weak: closures on page controls hold `Writes` while the feed owns those
    /// views' subscriptions.
    feed: std::rc::Weak<Feed>,
}

impl Writes {
    async fn may_turn_off(&self, widget: &impl IsA<gtk::Widget>, what: TurnOff) -> bool {
        self.confirmations
            .ask(&self.guard, widget, what, |attempt, e| {
                self.toast_error(attempt, e);
            })
            .await
    }

    fn toast_error(&self, attempt: &str, error: impl Into<DeviceError>) {
        if let Some(toasts) = self.toasts.upgrade() {
            toasts.add_toast(failure::toast(attempt, error));
        }
    }

    /// Every write to something a page shows is followed by a reading, the
    /// widget having moved before the hardware took anything; a failed reading
    /// is the next tick's to report. A write that went through is read again
    /// `settled` later, where what it started is not readable at once.
    async fn written<Fut: Future<Output = DeviceResult<()>>>(
        &self,
        widget: &impl IsA<gtk::Widget>,
        settled: Option<Duration>,
        write: impl FnOnce() -> Fut,
    ) -> DeviceResult<()> {
        let Some(feed) = self.feed.upgrade() else {
            return Ok(());
        };
        let written = {
            let _writing = feed.writing();
            write().await
        };
        let _ = feed.fill(widget).await;
        if let (Ok(()), Some(settled)) = (&written, settled) {
            glib::timeout_future(settled).await;
            let _ = feed.fill(widget).await;
        }
        written
    }
}

struct SidebarRow {
    row: gtk::ListBoxRow,
    page: gtk::Widget,
    title: String,
    section: Section,
}

/// A heading in the sidebar, which rows are added under.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Section(usize);

/// The row a target opens, and what its page does once that row is selected.
struct Answer {
    row: gtk::ListBoxRow,
    then: Option<Box<dyn FnOnce()>>,
}

impl Answer {
    fn row(row: &impl IsA<gtk::ListBoxRow>) -> Self {
        Self {
            row: row.clone().upcast(),
            then: None,
        }
    }
}

type Find = dyn Fn(Target) -> Option<Answer>;

/// Holds the split view weakly, the rows' subscriptions hanging on it and
/// holding this. Everything else here is a descendant of it.
struct Sidebar {
    split: glib::WeakRef<adw::NavigationSplitView>,
    /// A list with no selected row hands its first row the selection along
    /// with keyboard focus entering it.
    list: gtk::ListBox,
    /// Indexed by [`Section`], in the order the rows are listed.
    sections: RefCell<Vec<String>>,
    pages: gtk::Stack,
    titled: adw::NavigationPage,
    heading: adw::WindowTitle,
    rows: RefCell<Vec<SidebarRow>>,
    finds: RefCell<Vec<Box<Find>>>,
    /// A target whose row has not arrived, or that arrived before the fill.
    pending: Cell<Option<Target>>,
    /// Whether the fill has read, before which nothing is selected: a target's
    /// row can depend on that reading.
    filled: Cell<bool>,
}

impl Sidebar {
    fn new() -> (Rc<Self>, adw::NavigationSplitView) {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let listed = headed(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&list)
                .build(),
        );
        let pages = gtk::Stack::new();
        // A homogeneous stack measures every page on every layout pass, where
        // only the page on screen has anything to say about the pane's size.
        pages.set_hhomogeneous(false);
        pages.set_vhomogeneous(false);
        // Transparent rather than hidden until the first fill has picked the
        // page to open on: a hidden page is unmapped, and an unmapped page
        // subscribes to nothing the fill would read.
        pages.set_opacity(0.0);
        let heading = adw::WindowTitle::new(TITLE, "");
        let content = adw::ToolbarView::builder()
            .width_request(CONTENT_WIDTH)
            .build();
        content.add_top_bar(&adw::HeaderBar::builder().title_widget(&heading).build());
        content.set_content(Some(&pages));
        let titled = adw::NavigationPage::builder()
            .title(TITLE)
            .child(&content)
            .build();
        let sidebar = adw::NavigationPage::builder()
            .title(TITLE)
            .child(&listed)
            .build();
        let split = adw::NavigationSplitView::builder()
            .sidebar(&sidebar)
            .content(&titled)
            .min_sidebar_width(SIDEBAR_WIDTH)
            .build();
        let this = Rc::new(Self {
            split: split.downgrade(),
            list,
            sections: RefCell::default(),
            pages,
            titled,
            heading,
            rows: RefCell::default(),
            finds: RefCell::default(),
            pending: Cell::default(),
            filled: Cell::default(),
        });
        // Weak: the list is a descendant of what this holds.
        let heading = Rc::downgrade(&this);
        this.list.set_header_func(move |row, before| {
            let Some(sidebar) = heading.upgrade() else {
                return;
            };
            let opens = sidebar.section_of(row).filter(|&section| {
                before.and_then(|before| sidebar.section_of(before)) != Some(section)
            });
            let Some(section) = opens else {
                row.set_header(None::<&gtk::Widget>);
                return;
            };
            let kept = row
                .header()
                .and_downcast::<gtk::Label>()
                .is_some_and(|label| label.label() == sidebar.sections.borrow()[section.0]);
            if !kept {
                row.set_header(Some(&sidebar.header(section)));
            }
        });
        let showing = Rc::downgrade(&this);
        this.list.connect_row_selected(move |_, row| {
            if let (Some(sidebar), Some(row)) = (showing.upgrade(), row) {
                sidebar.show(row);
            }
        });
        let revealing = Rc::downgrade(&this);
        this.list.connect_row_activated(move |_, _| {
            if let Some(sidebar) = revealing.upgrade() {
                // A row the reader picked outranks a target still waiting on
                // its reading.
                sidebar.pending.set(None);
                sidebar.reveal();
            }
        });
        (this, split)
    }

    /// A heading listed after every one before it, shown once a row is added
    /// under it.
    fn section(&self, heading: &str) -> Section {
        let mut sections = self.sections.borrow_mut();
        sections.push(heading.to_owned());
        Section(sections.len() - 1)
    }

    fn position(&self, row: &gtk::ListBoxRow) -> Option<usize> {
        self.rows
            .borrow()
            .iter()
            .position(|listed| listed.row == *row)
    }

    fn section_of(&self, row: &gtk::ListBoxRow) -> Option<Section> {
        self.position(row)
            .map(|index| self.rows.borrow()[index].section)
    }

    fn header(&self, section: Section) -> gtk::Label {
        gtk::Label::builder()
            .label(&self.sections.borrow()[section.0])
            .xalign(0.0)
            .margin_start(12)
            .margin_top(12)
            .margin_bottom(6)
            .css_classes(["heading"])
            .build()
    }

    fn add(&self, section: Section, title: &str, page: &impl IsA<gtk::Widget>) -> adw::ActionRow {
        let row = adw::ActionRow::builder().title(title).build();
        self.pages.add_child(page);
        let position = {
            let mut rows = self.rows.borrow_mut();
            let position = rows
                .iter()
                .filter(|listed| listed.section <= section)
                .count();
            rows.push(SidebarRow {
                row: row.clone().upcast(),
                page: page.clone().upcast(),
                title: title.to_owned(),
                section,
            });
            position
        };
        self.list
            .insert(&row, i32::try_from(position).unwrap_or(-1));
        row
    }

    fn remove(&self, row: &impl IsA<gtk::ListBoxRow>) {
        let row = row.as_ref();
        let Some(index) = self.position(row) else {
            return;
        };
        let removed = self.rows.borrow_mut().remove(index);
        self.list.remove(row);
        self.pages.remove(&removed.page);
    }

    fn answer(&self, find: impl Fn(Target) -> Option<Answer> + 'static) {
        self.finds.borrow_mut().push(Box::new(find));
    }

    /// Feeds sidebar rows for as long as the window is on screen,
    /// whichever page is selected.
    fn follow(&self, feed: &Rc<Feed>, request: Request, show: impl Fn(&Reading) + 'static) {
        if let Some(split) = self.split.upgrade() {
            show_while_mapped(feed, &split, request, show);
        }
    }

    /// No target leaves the selection standing, and replaces any target still
    /// pending: the latest open is the one the reader meant.
    fn select(&self, target: Option<Target>) {
        self.pending.set(target);
        self.settle();
    }

    /// A target no row answers for yet stays pending, and the first row stands
    /// in for it until a module adds the one it names.
    fn settle(&self) {
        if !self.filled.get() {
            return;
        }
        if let Some(answer) = self.pending.get().and_then(|target| self.find(target)) {
            self.pending.set(None);
            self.list.select_row(Some(&answer.row));
            if let Some(then) = answer.then {
                then();
            }
            self.reveal();
            return;
        }
        if self.list.selected_row().is_none() {
            self.list.select_row(self.list.row_at_index(0).as_ref());
        }
    }

    fn find(&self, target: Target) -> Option<Answer> {
        self.finds.borrow().iter().find_map(|find| find(target))
    }

    /// Showing the content is for a row the reader chose or a target named
    /// one, not for the first row a fill falls back on.
    fn reveal(&self) {
        if let Some(split) = self.split.upgrade() {
            split.set_show_content(true);
        }
    }

    fn show(&self, row: &gtk::ListBoxRow) {
        let Some(index) = self.position(row) else {
            return;
        };
        let (page, title, section) = {
            let rows = self.rows.borrow();
            let listed = &rows[index];
            (listed.page.clone(), listed.title.clone(), listed.section)
        };
        self.pages.set_visible_child(&page);
        self.titled.set_title(&title);
        self.heading.set_title(&self.sections.borrow()[section.0]);
        self.heading.set_subtitle(&title);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_back(parameter: &glib::Variant) -> (Option<Target>, Asked) {
        let (name, asked) = asked(parameter).unwrap();
        (targeted(&name), asked)
    }

    #[test]
    fn a_window_asks_with_no_token() {
        let targets = [
            None,
            Some(Target::Battery),
            Some(Target::Charger),
            Some(Target::Temperatures),
        ];
        for sent in targets {
            let (read, asked) = read_back(&target(sent));
            assert!(read == sent);
            assert!(matches!(asked, Asked::InWindow));
        }
    }

    #[test]
    fn the_token_a_host_sent_crosses_the_action() {
        let token = ActivationToken::new("kwin-1".to_owned());
        let (read, asked) = read_back(&target_from_tray(Target::Charger, token));
        assert!(read == Some(Target::Charger));
        assert!(matches!(asked, Asked::InTray(Some(token)) if token.as_str() == "kwin-1"));
    }

    #[test]
    fn a_tray_with_no_token_is_still_told_from_a_window() {
        let (read, asked) = read_back(&target_from_tray(Target::Battery, None));
        assert!(read == Some(Target::Battery));
        assert!(matches!(asked, Asked::InTray(None)));
    }
}
