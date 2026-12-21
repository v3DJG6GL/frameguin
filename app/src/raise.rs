//! How the tray brings the main window to the front.

use adw::prelude::*;

use crate::tray::ActivationToken;

/// Where the main window is, as far as GTK can tell. A Wayland compositor does
/// not say that a window is minimized, covered or on another desktop, so all
/// three are [`Standing::Behind`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum Standing {
    Hidden,
    Behind,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    /// Maps a hidden window and raises one on screen, leaving it in place.
    Present,
    /// A compositor denies raising a window to an app with no activation
    /// token, but grants focus to a freshly mapped one. The compositor then
    /// places it anew, so its position is lost.
    Remap,
}

fn on_open(standing: Standing, has_token: bool) -> Answer {
    if standing == Standing::Behind && !has_token {
        Answer::Remap
    } else {
        Answer::Present
    }
}

pub(crate) fn open(window: &adw::ApplicationWindow, token: Option<&ActivationToken>) {
    carry_out(window, on_open(standing(window), token.is_some()), token);
}

fn standing(window: &adw::ApplicationWindow) -> Standing {
    if !window.is_visible() {
        Standing::Hidden
    } else if window.is_active() {
        Standing::Active
    } else {
        Standing::Behind
    }
}

fn carry_out(window: &adw::ApplicationWindow, answer: Answer, token: Option<&ActivationToken>) {
    if answer == Answer::Remap {
        window.set_visible(false);
    }
    window.unminimize();
    if let Some(token) = token {
        window.set_startup_id(token.as_str());
    }
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_remapped_only_to_raise_it_without_a_token() {
        assert_eq!(on_open(Standing::Behind, false), Answer::Remap);
        assert_eq!(on_open(Standing::Behind, true), Answer::Present);
        assert_eq!(on_open(Standing::Hidden, false), Answer::Present);
        assert_eq!(on_open(Standing::Active, false), Answer::Present);
    }
}
