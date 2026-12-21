//! What the tray does to the app's windows: which click shows one and which may
//! hide it, and how it is brought to the front.

use adw::prelude::*;
use gtk4 as gtk;

use crate::tray::ActivationToken;

/// Where a window is, as far as GTK can tell. A Wayland compositor does not say
/// that a window is minimized, covered or on another desktop, so all three are
/// [`Standing::Behind`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum Standing {
    Hidden,
    Behind,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Hide,
    /// Maps a hidden window and raises one on screen, leaving it in place.
    Present,
    /// A compositor denies raising a window to an app with no activation
    /// token, but grants focus to a freshly mapped one. The compositor then
    /// places it anew, so only the main window comes back where it was, and
    /// only where `kwin.rs` has a spot for it.
    Remap,
}

/// A click hides only the window the user is working in. A panel takes no
/// focus when clicked, so the window is still the active one when the click
/// arrives; a host's popup of hidden icons does take it, and there the window
/// is raised instead.
fn on_icon_click(standing: Standing, has_token: bool) -> Answer {
    match standing {
        Standing::Active => Answer::Hide,
        Standing::Hidden | Standing::Behind => on_open(standing, has_token),
    }
}

fn on_open(standing: Standing, has_token: bool) -> Answer {
    if standing == Standing::Behind && !has_token {
        Answer::Remap
    } else {
        Answer::Present
    }
}

/// GTK on X11 takes nothing from a token but the time some end in, so one from
/// a Wayland host raises nothing there.
fn can_raise(token: &str, on_wayland: bool) -> bool {
    on_wayland || token.contains("_TIME")
}

fn usable<'a>(
    window: &gtk::Window,
    token: Option<&'a ActivationToken>,
) -> Option<&'a ActivationToken> {
    let on_wayland = gtk::prelude::RootExt::display(window)
        .backend()
        .is_wayland();
    token.filter(|token| can_raise(token.as_str(), on_wayland))
}

pub(crate) fn icon_clicked(window: &gtk::Window, token: Option<&ActivationToken>) {
    let token = usable(window, token);
    carry_out(
        window,
        on_icon_click(standing(window), token.is_some()),
        token,
    );
}

/// For a click naming a window rather than the icon, which never hides it.
pub(crate) fn open(window: &gtk::Window, token: Option<&ActivationToken>) {
    let token = usable(window, token);
    carry_out(window, on_open(standing(window), token.is_some()), token);
}

fn standing(window: &gtk::Window) -> Standing {
    if !window.is_visible() {
        Standing::Hidden
    } else if window.is_active() {
        Standing::Active
    } else {
        Standing::Behind
    }
}

fn carry_out(window: &gtk::Window, answer: Answer, token: Option<&ActivationToken>) {
    if answer == Answer::Hide {
        window.set_visible(false);
        return;
    }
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
    fn a_click_hides_only_the_active_window() {
        for has_token in [false, true] {
            assert_eq!(on_icon_click(Standing::Active, has_token), Answer::Hide);
            assert_eq!(on_icon_click(Standing::Hidden, has_token), Answer::Present);
            assert_ne!(on_icon_click(Standing::Behind, has_token), Answer::Hide);
        }
    }

    #[test]
    fn open_never_hides() {
        for standing in [Standing::Hidden, Standing::Behind, Standing::Active] {
            for has_token in [false, true] {
                assert_ne!(on_open(standing, has_token), Answer::Hide);
            }
        }
    }

    #[test]
    fn a_window_is_remapped_only_to_raise_it_without_a_token() {
        assert_eq!(on_open(Standing::Behind, false), Answer::Remap);
        assert_eq!(on_open(Standing::Behind, true), Answer::Present);
        assert_eq!(on_open(Standing::Hidden, false), Answer::Present);
        assert_eq!(on_open(Standing::Active, false), Answer::Present);
    }

    #[test]
    fn a_wayland_token_raises_nothing_on_x11() {
        assert!(can_raise("kwin-1", true));
        assert!(!can_raise("kwin-1", false));
        assert!(can_raise("gnome-shell-1_TIME123", false));
    }
}
