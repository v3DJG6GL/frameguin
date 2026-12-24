//! The windows that report on the machine — the Hardware window, what the
//! hardware is, and the Readings window, what it is doing — and the shell they
//! share: a toast
//! overlay filling the window, a page under a header bar, the row that names
//! one value, and the one way such a window is opened.
//!
//! Such a window is destroyed on close, unlike the main window, which hides
//! to the tray: a hidden window stays registered with the application and
//! would hold a tray-less app alive with nothing on screen. Nothing is lost
//! by rebuilding — what it reads over belongs to the daemon handle and the
//! feed, which outlive any one window — and a second open finds the first
//! by its name rather than in a slot a closed window would leave stale.

pub(crate) mod parts;
pub(crate) mod status;

use std::rc::Rc;

use adw::prelude::*;
use gtk4 as gtk;
use gtk4::gio;

use frameguin_contract::DeviceError;

use crate::confirm::Confirmations;
use crate::daemon::Daemon;
use crate::failure;
use crate::raise;
use crate::reading::Feed;
use crate::tray::ActivationToken;

/// Every report's action, for the application to register together. An
/// action rather than a handler on either caller because the tray, which
/// builds no widgets and holds no window, opens the Readings window too; and
/// one list, because a report is reachable only through its action, so one
/// left out would be a menu row that does nothing.
pub(crate) fn actions(
    daemon: &Rc<Daemon>,
    feed: &Rc<Feed>,
    confirmations: &Rc<Confirmations>,
) -> [gio::ActionEntry<adw::Application>; 2] {
    [
        parts::action(daemon.clone()),
        status::action(daemon.clone(), feed.clone(), confirmations.clone()),
    ]
}

/// Where a report says a read failed.
struct Shell {
    toasts: adw::ToastOverlay,
}

impl Shell {
    fn toast_error(&self, attempt: &str, error: impl Into<DeviceError>) {
        self.toasts.add_toast(failure::toast(attempt, error));
    }
}

/// Where a report was asked for, which decides how it can be brought to the
/// front.
enum Asked {
    /// GTK obtains a token of its own out of the click in one of the app's
    /// windows.
    InWindow,
    /// The compositor saw no click in the app, so the host's token is all
    /// there is.
    InTray(Option<ActivationToken>),
}

/// The action that opens one report, for a report whose action carries no
/// target.
fn entry<W: IsA<gtk::Widget>>(
    action: &'static str,
    title: &'static str,
    size: (i32, i32),
    fill: impl Fn(Shell, &adw::Window) -> W + 'static,
) -> gio::ActionEntry<adw::Application> {
    gio::ActionEntry::builder(action)
        .activate(move |app: &adw::Application, _, _| {
            open(app, &Asked::InWindow, action, title, size, &fill);
        })
        .build()
}

/// The window already open for a report where there is one, and otherwise a
/// fresh shell whose content `fill` builds — presented either way. The one way
/// a report's window is made, so a report cannot build a window the lookup
/// would not find: the window is named after the action, and only reports
/// name one.
fn open<W: IsA<gtk::Widget>>(
    app: &adw::Application,
    asked: &Asked,
    action: &'static str,
    title: &'static str,
    size: (i32, i32),
    fill: &impl Fn(Shell, &adw::Window) -> W,
) -> gtk::Window {
    if let Some(open) = app
        .windows()
        .into_iter()
        .find(|window| window.widget_name() == action)
    {
        present(&open, asked);
        return open;
    }
    let (width, height) = size;
    let window = adw::Window::builder()
        .application(app)
        .title(title)
        .default_width(width)
        .default_height(height)
        .build();
    window.set_widget_name(action);
    let toasts = adw::ToastOverlay::new();
    let content = fill(
        Shell {
            toasts: toasts.clone(),
        },
        &window,
    );
    toasts.set_child(Some(&content));
    window.set_content(Some(&toasts));
    let window = window.upcast();
    present(&window, asked);
    window
}

fn present(window: &gtk::Window, asked: &Asked) {
    match asked {
        Asked::InWindow => window.present(),
        Asked::InTray(token) => raise::open(window, token.as_ref()),
    }
}

/// The window carries no titlebar of its own, so its controls sit in this
/// header bar.
fn headed(content: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(content));
    view
}

/// Below `width` a sidebar and its content do not both fit.
fn collapse_when_narrow(window: &adw::Window, split: &adw::NavigationSplitView, width: f64) {
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        width,
        adw::LengthUnit::Px,
    ));
    narrow.add_setter(split, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(narrow);
}

/// A row naming one value, and the label that carries it.
fn value_row(group: &adw::PreferencesGroup, title: &str) -> (adw::ActionRow, gtk::Label) {
    let row = adw::ActionRow::builder().title(title).build();
    let value = value_label();
    row.add_suffix(&value);
    group.add(&row);
    (row, value)
}

/// Selectable, because a serial or a part number is what a reader came to
/// copy; and wrapping only where the row cannot fit the line — a wrapping
/// label asks for a few characters' width and gets it, the title beside it
/// being what expands, unless told to ask for its whole line.
fn value_label() -> gtk::Label {
    let value = gtk::Label::builder()
        .selectable(true)
        .wrap(true)
        .natural_wrap_mode(gtk::NaturalWrapMode::None)
        .xalign(1.0)
        .build();
    value.add_css_class("dim-label");
    value
}

/// A row whose value is all anyone needs back — most of them. The row itself
/// is worth keeping only where something moves it later, hence
/// [`value_row`] beside this.
fn value(group: &adw::PreferencesGroup, title: &str) -> gtk::Label {
    value_row(group, title).1
}

/// A row whose title needs a second line to say what it means.
fn described_value(group: &adw::PreferencesGroup, title: &str, subtitle: &str) -> gtk::Label {
    let (row, value) = value_row(group, title);
    row.set_subtitle(subtitle);
    value
}
