//! GTK4/libadwaita front-end for Framework laptop controls.
//!
//! Everything it knows of the hardware, the board's name included, comes
//! from the frameguin daemon on the system bus.

mod about;
mod autostart;
mod confirm;
mod daemon;
mod failure;
mod icons;
mod kwin;
mod layers;
mod mapped;
mod raise;
mod reading;
mod recent;
mod report;
mod settings;
mod synced;
mod tray;
mod window;

use std::cell::RefCell;
use std::ops::ControlFlow;
use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::FanCurve;
use frameguin_modelview::rows::Custom;
use gtk4::gio;
use gtk4::glib;

use crate::confirm::Confirmations;
use crate::daemon::Daemon;
use crate::failure::Notifier;
use crate::kwin::Keeper;
use crate::raise::Answer;
use crate::reading::Feed;
use crate::report::status::{self, Target};
use crate::settings::Settings;
use crate::tray::{TrayEvent, TrayIcon, refresh_tray};
use crate::window::{Sink, Ui, build_window};

const APP_ID: &str = "io.github.valeronm.Frameguin";
const APP_NAME: &str = "Frameguin";

/// Window and tray state shared between activation and tray events. The
/// window is built on first use, so a service-mode start (autostart) costs
/// only the tray icon.
struct AppState {
    window: RefCell<Option<(adw::ApplicationWindow, Rc<Ui>)>>,
    tray: RefCell<Option<ksni::blocking::Handle<TrayIcon>>>,
    /// Set once the application is on the bus, and None for good where the
    /// session is not Plasma's.
    keeper: RefCell<Option<Rc<Keeper>>>,
    daemon: Rc<Daemon>,
    /// Here rather than on either window: the Readings window can be open with
    /// no main window built, and the main window outlives it.
    feed: Rc<Feed>,
    /// Here rather than on the window: the tray reads it at spawn, when no
    /// window may ever be built.
    settings: Rc<Settings>,
    confirmations: Rc<Confirmations>,
}

impl AppState {
    fn new() -> Self {
        let daemon = Rc::new(Daemon::default());
        let settings = Rc::new(Settings::load());
        Self {
            window: RefCell::default(),
            tray: RefCell::default(),
            keeper: RefCell::default(),
            feed: Rc::new(Feed::new(daemon.clone())),
            daemon,
            confirmations: Rc::new(Confirmations::new(settings.clone())),
            settings,
        }
    }

    fn window_for(&self, app: &adw::Application) -> (adw::ApplicationWindow, Rc<Ui>) {
        let mut slot = self.window.borrow_mut();
        slot.get_or_insert_with(|| {
            build_window(
                app,
                self.tray.borrow().clone(),
                self.daemon.clone(),
                self.feed.clone(),
                self.settings.clone(),
                self.confirmations.clone(),
            )
        })
        .clone()
    }

    /// Has the main window's place ready before `answer` is carried out. Only
    /// an opening that maps the window waits for `KWin`, and `answer` is
    /// decided before the wait, since the window can gain the focus during it.
    async fn prepare_place(&self, window: &gtk4::Window, answer: Answer, from_icon: bool) {
        let keeper = self.keeper.borrow().clone();
        if let Some(keeper) = keeper.filter(|_| raise::will_map(window, answer)) {
            keeper.prepare(from_icon).await;
        }
    }

    fn built_ui(&self) -> Option<Rc<Ui>> {
        self.window.borrow().as_ref().map(|(_, ui)| ui.clone())
    }

    fn shown_ui(&self) -> Option<Rc<Ui>> {
        self.window
            .borrow()
            .as_ref()
            .filter(|(window, _)| window.is_visible())
            .map(|(_, ui)| ui.clone())
    }
}

fn setup_tray(app: &adw::Application, state: Rc<AppState>) {
    use ksni::blocking::TrayMethods;

    let (tx, rx) = async_channel::unbounded();
    let handle = match TrayIcon::new(tx, state.settings.colored_tray_icon()).spawn() {
        Ok(handle) => handle,
        Err(e) => {
            eprintln!("tray icon unavailable: {e}");
            return;
        }
    };
    *state.tray.borrow_mut() = Some(handle.clone());

    let hold = app.hold();
    let app = app.clone();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let notifier = Notifier::new(app.clone());
        // Populate the menu right away: in tray-only mode (autostart) nothing
        // else detects the controls until the window is first opened, which
        // would leave the menu at Open/Quit.
        refresh_tray(&handle, &state.daemon).await;
        while let Ok(event) = rx.recv().await {
            // The sink is resolved once, so the fallback is stated in one
            // place however many presets the menu grows.
            let shown = state.shown_ui();
            let sink = shown.as_deref().map_or(
                Sink::Tray {
                    handle: &handle,
                    notifier: &notifier,
                },
                Sink::Window,
            );
            // The controls are asked for per write rather than held from
            // startup, and only by the arms that write: `Daemon` keeps them
            // once it has them, so a write costs a borrow and no handshake —
            // and a session whose first dial failed pays the dial again only
            // for a click that needs it, never for Show or Quit.
            match event {
                TrayEvent::IconClicked(token) => {
                    let window = state.window_for(&app).0.upcast();
                    // Before the wait, during which the window may gain the
                    // focus.
                    let answer = raise::answer_icon(&window, token.as_ref());
                    state.prepare_place(&window, answer, true).await;
                    raise::carry_out(&window, answer, token.as_ref());
                }
                TrayEvent::Show(token) => {
                    let window = state.window_for(&app).0.upcast();
                    let answer = raise::answer_open(&window, token.as_ref());
                    state.prepare_place(&window, answer, false).await;
                    raise::carry_out(&window, answer, token.as_ref());
                }
                // Tray presets call the shared write rather than writing by
                // moving the widget: a widget already showing the requested
                // value emits no change, and the click would be swallowed.
                TrayEvent::SetChargeLimit(percent) => {
                    if let Ok(controls) = state.daemon.controls().await
                        && let Some(control) = &controls.battery
                    {
                        window::battery::apply_charge_limit(
                            sink,
                            control,
                            percent,
                            Custom::Rederive,
                        )
                        .await;
                    }
                }
                TrayEvent::Refresh => refresh_tray(&handle, &state.daemon).await,
                TrayEvent::SetChargeSpeed(limit) => {
                    if let Ok(controls) = state.daemon.controls().await
                        && let Some(control) = &controls.battery
                    {
                        window::battery::apply_charge_speed(sink, control, limit, Custom::Rederive)
                            .await;
                    }
                }
                TrayEvent::SetTouchscreen(enabled) => {
                    if let Ok(controls) = state.daemon.controls().await
                        && let Some(control) = &controls.touchscreen
                    {
                        window::touchscreen::apply(sink, control, enabled).await;
                    }
                }
                TrayEvent::SetFanStart(degrees) => {
                    if let Ok(controls) = state.daemon.controls().await
                        && let Some(control) = &controls.thermal
                    {
                        window::fans::apply_fan_shift(sink, control, degrees, Custom::Rederive)
                            .await;
                    }
                }
                TrayEvent::SetFanCurve(curve) => set_fan_curve(&state, sink, curve).await,
                TrayEvent::ShowBattery(token) => app.activate_action(
                    status::ACTION,
                    Some(&status::target_from_tray(Target::Battery, token)),
                ),
                TrayEvent::ShowCharger(token) => app.activate_action(
                    status::ACTION,
                    Some(&status::target_from_tray(Target::Charger, token)),
                ),
                TrayEvent::Quit => app.quit(),
            }
        }
    });
}

/// A curve from the tray, written only where one already runs the fan: the
/// switch is the window's, and a menu drawn before it was turned off turns no
/// curve back on.
async fn set_fan_curve(state: &AppState, sink: Sink<'_>, curve: FanCurve) {
    let Ok(controls) = state.daemon.controls().await else {
        return;
    };
    let Some(control) = &controls.thermal else {
        return;
    };
    if !control
        .fan_curve()
        .await
        .is_ok_and(|setting| setting.following)
    {
        return;
    }
    let landed =
        window::fans::apply_fan_curve(sink, control, Some(curve), window::fans::Writer::Tray).await;
    // A hidden window's draft is older than this write.
    if landed
        && matches!(sink, Sink::Tray { .. })
        && let Some(ui) = state.built_ui()
    {
        ui.fans_superseded();
    }
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();

    app.add_main_option(
        "version",
        b'V'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Print the version",
        None,
    );
    // The About window's report, for the no-display and window-won't-open
    // cases that produce bug reports in the first place.
    app.add_main_option(
        "debug-info",
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Print a hardware report",
        None,
    );
    app.connect_handle_local_options(|_, options| {
        let report = if options.contains("version") {
            format!("frameguin {}\n", frameguin_wire::version())
        } else if options.contains("debug-info") {
            glib::MainContext::default().block_on(about::debug_info())
        } else {
            return ControlFlow::Continue(());
        };
        print!("{report}");
        ControlFlow::Break(glib::ExitCode::SUCCESS)
    });

    // Built before the actions rather than beside the handlers below: the
    // reports' actions need the daemon handle, the feed and the
    // confirmations it holds.
    let state = Rc::new(AppState::new());

    app.add_action_entries(report::actions(
        &state.daemon,
        &state.feed,
        &state.confirmations,
    ));
    app.add_action_entries([
        gio::ActionEntry::builder("about")
            .activate(|app: &adw::Application, _, _| about::show(app.active_window().as_ref()))
            .build(),
        gio::ActionEntry::builder("quit")
            .activate(|app: &adw::Application, _, _| app.quit())
            .build(),
    ]);

    // Autostart launches with GIO's built-in --gapplication-service, which
    // registers the primary instance without emitting activate — so login
    // brings up only the tray; the first Show or plain launch builds the
    // window.
    let startup_state = state.clone();
    app.connect_startup(move |app| {
        icons::register();
        layers::style();
        startup_state.keeper.replace(Keeper::new(app).map(Rc::new));
        setup_tray(app, startup_state.clone());
    });
    let activate_state = state.clone();
    app.connect_activate(move |app| {
        // Built before anything is awaited, a window being what keeps an app
        // with no tray running.
        let window = activate_state.window_for(app).0;
        if activate_state.keeper.borrow().is_none() {
            window.present();
            return;
        }
        let state = activate_state.clone();
        glib::spawn_future_local(async move {
            state
                .prepare_place(window.upcast_ref(), Answer::Present, false)
                .await;
            window.present();
        });
    });
    app.connect_shutdown(move |_| {
        if let Some(keeper) = &*state.keeper.borrow() {
            keeper.unload();
        }
    });
    app.run()
}
