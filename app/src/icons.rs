//! The icons the app carries in its own binary, for what no icon theme is sure
//! to draw: Adwaita has no fan, and Breeze lacks most of Adwaita's names.

use gtk4 as gtk;
use gtk4::{gdk, gio};

/// The Fans tab's icon, named under the app's id so no theme's icon takes its
/// place.
pub(crate) const FAN: &str = "io.github.valeronm.Frameguin-fan-symbolic";

const ICONS: &str = "/io/github/valeronm/Frameguin/icons";

/// Puts the carried icons where the display's icon theme looks, ahead of any
/// window that names one.
pub(crate) fn register() {
    // The bundle is compiled from files in the tree, so it cannot fail to load.
    let _ = gio::resources_register_include!("frameguin.gresource");
    if let Some(display) = gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_resource_path(ICONS);
    }
}
