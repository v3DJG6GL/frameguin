//! Where the user left the main window, and the script `KWin` is given for it.

use std::fmt::Write;

use gtk4::glib;

use super::{INTERFACE, PATH};
use crate::APP_NAME;

const SCRIPT: &str = include_str!("script.js");
const GROUP: &str = "position";
const OUTPUT: &str = "output";
const MONITOR: &str = "monitor";
const X: &str = "x";
const Y: &str = "y";

/// A place on one output, in logical pixels from that output's corner.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Spot {
    output: String,
    monitor: String,
    x: f64,
    y: f64,
}

impl Spot {
    /// None for what `KWin` would not have sent: any client on the session bus
    /// can report a move, and anything can be written to the file. A spot off
    /// every screen passes, the script holding the window on one.
    pub(super) fn parse(output: &str, monitor: &str, x: &str, y: &str) -> Option<Self> {
        let name = |name: &str| {
            let plain = name.len() <= 256 && !name.contains(char::is_control);
            plain.then(|| name.to_owned())
        };
        let offset = |offset: &str| {
            let offset: f64 = offset.parse().ok()?;
            (offset.abs() <= 100_000.0).then_some(offset)
        };
        Some(Self {
            output: name(output)?,
            monitor: name(monitor)?,
            x: offset(x)?,
            y: offset(y)?,
        })
    }

    pub(super) fn read(file: &glib::KeyFile) -> Option<Self> {
        let value = |key| file.string(GROUP, key).ok();
        Self::parse(&value(OUTPUT)?, &value(MONITOR)?, &value(X)?, &value(Y)?)
    }

    pub(super) fn write(&self, file: &glib::KeyFile) {
        file.set_string(GROUP, OUTPUT, &self.output);
        file.set_string(GROUP, MONITOR, &self.monitor);
        file.set_string(GROUP, X, &self.x.to_string());
        file.set_string(GROUP, Y, &self.y.to_string());
    }
}

/// `service` is this process's own bus name, so a script outliving the app
/// reports to nobody.
pub(super) fn script(service: &str, spot: Option<&Spot>, from_icon: bool) -> String {
    let spot = spot.map_or_else(
        || "null".to_owned(),
        |spot| {
            let Spot {
                output,
                monitor,
                x,
                y,
            } = spot;
            let (output, monitor) = (literal(output), literal(monitor));
            format!("{{ output: {output}, monitor: {monitor}, x: {x}, y: {y} }}")
        },
    );
    format!(
        "const frameguin = {{ pid: {pid}, title: {title}, service: {service}, path: {path}, \
         interface: {interface}, spot: {spot}, fromIcon: {from_icon} }};\n{SCRIPT}",
        pid = std::process::id(),
        title = literal(APP_NAME),
        service = literal(service),
        path = literal(PATH),
        interface = literal(INTERFACE),
    )
}

/// Every character is escaped: `KWin` runs the script, and a monitor's name
/// comes from outside the app.
fn literal(text: &str) -> String {
    let mut literal = String::from("\"");
    for unit in text.encode_utf16() {
        let _ = write!(literal, "\\u{unit:04x}");
    }
    literal.push('"');
    literal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spot_reads_back_as_written() {
        let spot = Spot::parse("DP-3", "Dell U2720Q \"7\"", "-12.941176470588236", "640").unwrap();
        let file = glib::KeyFile::new();
        spot.write(&file);
        let saved = glib::KeyFile::new();
        saved
            .load_from_data(&file.to_data(), glib::KeyFileFlags::NONE)
            .unwrap();
        assert_eq!(Spot::read(&saved), Some(spot));
    }

    #[test]
    fn an_empty_file_holds_no_spot() {
        assert_eq!(Spot::read(&glib::KeyFile::new()), None);
    }

    #[test]
    fn a_report_kwin_would_not_send_is_refused() {
        let long = "x".repeat(257);
        for (output, monitor, x, y) in [
            ("DP-3", "", "NaN", "0"),
            ("DP-3", "", "0", "inf"),
            ("DP-3", "", "1e9", "0"),
            ("DP-3", "", "0", ""),
            ("DP-3", "", "0; quit()", "0"),
            ("DP\n3", "", "0", "0"),
            ("DP-3", long.as_str(), "0", "0"),
        ] {
            assert_eq!(Spot::parse(output, monitor, x, y), None, "{x} {y}");
        }
    }

    #[test]
    fn a_name_cannot_leave_its_literal() {
        assert_eq!(
            literal("a\"\\é😀"),
            r#""\u0061\u0022\u005c\u00e9\ud83d\ude00""#
        );
    }

    #[test]
    fn the_script_is_told_what_is_known() {
        let told = |spot, from_icon| {
            let script = script(":1.7", spot, from_icon);
            script.lines().next().unwrap().to_owned()
        };
        assert!(told(None, true).ends_with("spot: null, fromIcon: true };"));
        let spot = Spot::parse("", "", "1.5", "-2").unwrap();
        assert!(
            told(Some(&spot), false).ends_with(
                r#"spot: { output: "", monitor: "", x: 1.5, y: -2 }, fromIcon: false };"#
            )
        );
    }
}
