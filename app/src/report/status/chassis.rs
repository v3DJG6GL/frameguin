//! The chassis: one row saying whether the machine is open and naming
//! the input deck's state where it is not on, and a page adding how often the
//! EC has counted it opened, and the input deck's power state with the mode
//! and the reset that move it.
//!
//! What each value is *called* is `frameguin_modelview::chassis`'s.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{ChassisFeature, DeckMode, Platform};
use frameguin_model::control::chassis::Chassis;
use frameguin_model::deck::{self, DeckLoad};
use frameguin_model::reading::Request;
use frameguin_modelview::chassis::{
    DECK_RESET_SUBTITLE, chassis_summary, deck_label, deck_mode_at, deck_mode_labels,
    deck_mode_row, force_off_warning, open_now_label, times_label,
};
use frameguin_wire::Bus;
use gtk4 as gtk;

use super::{Section, Sidebar, Writes};
use crate::reading::Feed;
use crate::report::value;
use crate::synced::{combo_selection, connect_button, connect_combo, string_list};

pub(super) fn add(
    sidebar: &Rc<Sidebar>,
    section: Section,
    feed: &Rc<Feed>,
    chassis: &Rc<Chassis<Bus>>,
    platform: Platform,
    writes: &Rc<Writes>,
) {
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    let open = value(&group, "Open now");
    let opened = value(&group, "Times opened");
    let found_open = value(&group, "Times found open at power-up");
    page.add(&group);
    let has_deck = chassis.has(ChassisFeature::Deck);
    let deck = has_deck.then(|| Deck::build(&page, chassis, deck::load(platform), writes));
    let row = sidebar.add(section, "Chassis", &page);

    let request = Request::CHASSIS.with(Request::DECK.when(has_deck));
    let writes = writes.clone();
    sidebar.follow(feed, request, move |reading| {
        if let Some(state) = reading.chassis {
            row.set_subtitle(&chassis_summary(state.open, reading.deck));
            open.set_label(open_now_label(state.open));
            opened.set_label(&times_label(state.opened));
            found_open.set_label(&times_label(state.found_open));
        }
        if let (Some(state), Some(deck)) = (reading.deck, &deck) {
            deck.state.set_label(deck_label(state));
            deck.shown.set(deck_mode_row(state));
            writes.sync(&deck.mode, || {
                deck.mode.set_selected(combo_selection(deck.shown.get()));
                deck.mode.set_sensitive(true);
            });
        }
    });
}

struct Deck {
    state: gtk::Label,
    mode: adw::ComboRow,
    /// The row the last reading put the combo on.
    shown: Rc<Cell<Option<usize>>>,
}

impl Deck {
    fn build(
        page: &adw::PreferencesPage,
        chassis: &Rc<Chassis<Bus>>,
        load: Option<DeckLoad>,
        writes: &Rc<Writes>,
    ) -> Self {
        let group = adw::PreferencesGroup::builder().title("Input Deck").build();
        let state = value(&group, "State");
        let mode = adw::ComboRow::builder()
            .title("Mode")
            .model(&string_list(&deck_mode_labels()))
            .sensitive(false)
            .build();
        group.add(&mode);
        writes
            .dangerous
            .lock_rows(&mode, |row| deck_mode_at(row) == Some(DeckMode::ForceOff));
        let reset = gtk::Button::builder()
            .label("Reset")
            .valign(gtk::Align::Center)
            .build();
        let reset_row = adw::ActionRow::builder()
            .title("Reset")
            .subtitle(DECK_RESET_SUBTITLE)
            .activatable_widget(&reset)
            .build();
        reset_row.add_suffix(&reset);
        group.add(&reset_row);
        page.add(&group);

        let shown = Rc::new(Cell::new(None));
        let (moved, declined) = (mode.downgrade(), shown.clone());
        connect_combo(
            &writes.guard,
            writes,
            chassis,
            &mode,
            deck_mode_at,
            move |writes, chassis, wanted| {
                let (moved, declined) = (moved.clone(), declined.clone());
                async move {
                    let Some(combo) = moved.upgrade() else {
                        return;
                    };
                    if wanted == DeckMode::ForceOff
                        && !writes
                            .may_turn_off(
                                &combo,
                                "Turn the Input Deck Off?",
                                force_off_warning(load),
                            )
                            .await
                    {
                        writes
                            .guard
                            .sync(|| combo.set_selected(combo_selection(declined.get())));
                        return;
                    }
                    let written = writes.written(&combo, None, || chassis.set_deck_mode(wanted));
                    if let Err(e) = written.await {
                        writes.toast_error("Setting the input deck's mode", e);
                    }
                }
            },
        );
        let (reset_writes, reset_chassis) = (writes.clone(), chassis.clone());
        connect_button(&reset, move |button| {
            let (writes, chassis) = (reset_writes.clone(), reset_chassis.clone());
            async move {
                if let Err(e) = writes.written(&button, None, || chassis.reset_deck()).await {
                    writes.toast_error("Resetting the input deck", e);
                }
            }
        });
        Self { state, mode, shown }
    }
}
