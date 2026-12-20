//! The EC's LEDs through the kernel's LED class, which is how either is
//! switched off and how the power LED is blinked.
//!
//! Nothing here talks to `framework_lib`: the EC has no off for the power
//! LED (its level command rejects 0, and its BBRAM slot reads a 0 back as
//! full brightness), so off is the kernel holding the LED instead.
//!
//! What a device needs of it is [`LedClass`]; [`Sysfs`] is the class
//! itself.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use frameguin_contract::{DeviceError, DeviceResult};

/// The kernel's account of one LED and the two writes that move it.
pub trait LedClass: Send + Sync {
    /// Whether the kernel has a node for this LED that can be taken and given
    /// back, whatever state it is in now.
    fn controllable(&self) -> bool;
    /// Whether the kernel is holding the LED dark in the exact arrangement
    /// [`LedClass::darken`] leaves.
    fn held_dark(&self) -> bool;
    /// Whether the kernel holds the LED off the EC's policy at all, lit or
    /// dark.
    fn held(&self) -> bool;
    /// Takes the LED off the EC's policy and darkens it, putting back any
    /// colors [`LedClass::flash`] moved; refused where the kernel has no
    /// node to hold the LED with.
    fn darken(&self) -> DeviceResult<()>;
    /// One phase of a blink: takes the LED off the EC's policy where it is
    /// still on it, and lights it on white or darkens it. Refused where
    /// [`LedClass::darken`] is.
    fn flash(&self, lit: bool) -> DeviceResult<()>;
    /// Gives an LED held dark back to the EC; leaves one parked lit on another
    /// trigger alone.
    fn release(&self) -> DeviceResult<()>;
}

/// One of the EC's LEDs under `/sys/class/leds`, None where the kernel has
/// no node for it that could be darkened and handed back.
///
/// Found once: the kernel names the node when its driver probes, and the only
/// re-probe is a reboot, which the daemon does not outlive.
pub(crate) struct Sysfs {
    dir: Option<PathBuf>,
    /// The node's `multi_intensity` as found, while a flash has it on
    /// white alone.
    tint: Mutex<Option<String>>,
}

impl Sysfs {
    pub(crate) fn power() -> Self {
        Self::find("power")
    }

    pub(crate) fn charging() -> Self {
        Self::find("charging")
    }

    /// The node's name carries the LED's color, which varies by board. A node
    /// offering no auto trigger is not a control: it could be darkened and
    /// never released.
    fn find(function: &str) -> Self {
        let suffix = format!(":{function}");
        let dir = std::fs::read_dir("/sys/class/leds")
            .ok()
            .and_then(|entries| {
                entries.filter_map(Result::ok).find_map(|entry| {
                    let name = entry.file_name();
                    let name = name.to_str()?;
                    (name.starts_with("chromeos:") && name.ends_with(&suffix)).then(|| entry.path())
                })
            })
            .filter(|dir| {
                dir.join("brightness").exists()
                    && std::fs::read_to_string(dir.join("trigger"))
                        .is_ok_and(|listed| triggers(&listed).any(|(name, _)| name == AUTO_TRIGGER))
            });
        Self {
            dir,
            tint: Mutex::new(None),
        }
    }

    fn node(&self) -> DeviceResult<&Path> {
        self.dir.as_deref().ok_or_else(|| {
            DeviceError::NotSupported("the kernel has no node to hold this LED with".into())
        })
    }

    fn active(&self) -> Option<String> {
        let listed = std::fs::read_to_string(self.dir.as_ref()?.join("trigger")).ok()?;
        active_in(&listed).map(str::to_owned)
    }

    /// The driver's default intensities light the first color the EC
    /// lists, red where the LED has it, so a multicolor LED is put on white
    /// alone before a flash lights it.
    fn whiten(&self, dir: &Path, full: &str) -> DeviceResult<()> {
        let Ok(index) = std::fs::read_to_string(dir.join("multi_index")) else {
            return Ok(());
        };
        let Some(white) = whitened(&index, full) else {
            return Ok(());
        };
        let found = std::fs::read_to_string(dir.join("multi_intensity"))?;
        if found.split_whitespace().eq(white.split_whitespace()) {
            return Ok(());
        }
        let mut tint = self.tint.lock().unwrap_or_else(PoisonError::into_inner);
        if tint.is_none() {
            *tint = Some(found.trim().to_owned());
        }
        std::fs::write(dir.join("multi_intensity"), white)?;
        Ok(())
    }
}

impl LedClass for Sysfs {
    fn controllable(&self) -> bool {
        self.dir.is_some()
    }

    /// A LED parked on some third trigger is somebody else's and not ours to
    /// read as off.
    ///
    /// This is the kernel's record of what it last commanded rather than a
    /// reading: the driver implements no `brightness_get`, and the EC's LED
    /// command answers only with which colors exist. So a write that goes
    /// straight to the EC (`ectool led`) passes unseen, while a host reboot
    /// re-probes the driver and re-attaches the trigger, which reads as on.
    fn held_dark(&self) -> bool {
        let Some(dir) = &self.dir else {
            return false;
        };
        self.held()
            && std::fs::read_to_string(dir.join("brightness"))
                .is_ok_and(|value| value.trim() == "0")
    }

    fn held(&self) -> bool {
        self.active().as_deref() == Some(NO_TRIGGER)
    }

    /// Through the kernel rather than by sending `EC_CMD_LED_CONTROL` to the
    /// EC directly, which would work and which the daemon is otherwise
    /// equipped to do: the EC keeps no readable record of who owns the LED,
    /// so the driver's is the only one there is, and a command issued behind
    /// its back would leave it describing a policy the EC had already stopped
    /// following. Detaching the trigger before the brightness write is that
    /// same argument a level down — the trigger has no deactivate handler and
    /// never re-asserts, so a write underneath one leaves the file naming a
    /// policy no longer in force.
    fn darken(&self) -> DeviceResult<()> {
        let dir = self.node()?;
        std::fs::write(dir.join("trigger"), NO_TRIGGER)?;
        std::fs::write(dir.join("brightness"), "0")?;
        // Written dark: an intensity write re-sends the brightness standing.
        let found = self
            .tint
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(found) = found {
            std::fs::write(dir.join("multi_intensity"), found)?;
        }
        Ok(())
    }

    /// The trigger is written only where another is attached: each write
    /// here is an EC command, and a blink makes four a second.
    fn flash(&self, lit: bool) -> DeviceResult<()> {
        let dir = self.node()?;
        if !self.held() {
            std::fs::write(dir.join("trigger"), NO_TRIGGER)?;
        }
        if !lit {
            std::fs::write(dir.join("brightness"), "0")?;
            return Ok(());
        }
        let full = std::fs::read_to_string(dir.join("max_brightness"))?;
        let full = full.trim();
        self.whiten(dir, full)?;
        std::fs::write(dir.join("brightness"), full)?;
        Ok(())
    }

    fn release(&self) -> DeviceResult<()> {
        if !self.held_dark() {
            return Ok(());
        }
        if let Some(dir) = &self.dir {
            std::fs::write(dir.join("trigger"), AUTO_TRIGGER)?;
        }
        Ok(())
    }
}

/// The EC's own LED policy, under the name the kernel's LED class gives it.
/// Handing the LED back is done by activating this trigger: the activate
/// handler is what sends the EC its auto flag.
const AUTO_TRIGGER: &str = "chromeos-auto";

/// No policy at all — the LED left to whatever brightness was last written.
const NO_TRIGGER: &str = "none";

/// A `trigger` file's listing: every trigger the kernel offers, each paired
/// with whether it is the one in effect — which the file marks, and marks
/// only, by bracketing it. One decoding of that convention, so no two
/// questions asked of the file can come to disagree about it.
fn triggers(listed: &str) -> impl Iterator<Item = (&str, bool)> {
    listed.split_whitespace().map(|token| {
        token
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
            .map_or((token, false), |name| (name, true))
    })
}

fn active_in(listed: &str) -> Option<&str> {
    triggers(listed).find_map(|(name, active)| active.then_some(name))
}

/// The intensities lighting white alone at `full`, in the order a
/// `multi_index` listing names the colors; None where it names no white.
fn whitened(index: &str, full: &str) -> Option<String> {
    let colors: Vec<&str> = index.split_whitespace().collect();
    colors.contains(&"white").then(|| {
        colors
            .iter()
            .map(|color| if *color == "white" { full } else { "0" })
            .collect::<Vec<_>>()
            .join(" ")
    })
}

#[cfg(test)]
mod tests {
    use super::{AUTO_TRIGGER, NO_TRIGGER, active_in, triggers, whitened};

    /// A `trigger` file as the kernel writes it, shortened. Which trigger is
    /// in effect is carried by brackets and nothing else, so the parsing is
    /// all that stands between a LED handed back to the EC and one only
    /// believed to be.
    const LISTED: &str = "none default rfkill-any panic chromeos-auto phy0rx";

    #[test]
    fn the_active_trigger_is_the_bracketed_one() {
        assert_eq!(
            active_in(&LISTED.replace("chromeos-auto", "[chromeos-auto]")),
            Some(AUTO_TRIGGER)
        );
        assert_eq!(
            active_in(&LISTED.replace("none", "[none]")),
            Some(NO_TRIGGER)
        );
    }

    /// Nothing bracketed means the kernel named no trigger, which is not the
    /// same as it naming the one called "none".
    #[test]
    fn a_listing_marking_nothing_has_no_active_trigger() {
        assert_eq!(active_in(LISTED), None);
    }

    #[test]
    fn a_trigger_is_offered_whether_or_not_it_is_the_active_one() {
        let active = LISTED.replace("chromeos-auto", "[chromeos-auto]");
        assert!(triggers(&active).any(|(name, _)| name == AUTO_TRIGGER));
        assert!(triggers(LISTED).any(|(name, _)| name == AUTO_TRIGGER));
    }

    #[test]
    fn white_alone_is_lit_in_the_order_the_node_lists_its_colors() {
        assert_eq!(
            whitened("red green blue yellow white amber\n", "100").as_deref(),
            Some("0 0 0 0 100 0")
        );
        assert_eq!(whitened("white", "100").as_deref(), Some("100"));
    }

    #[test]
    fn a_node_with_no_white_is_left_its_colors() {
        assert_eq!(whitened("red green blue", "100"), None);
    }
}
