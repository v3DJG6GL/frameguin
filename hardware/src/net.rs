//! The kernel's net class: an interface's address and its link.

use std::path::Path;

use frameguin_contract::{LinkState, NetworkLink};

use crate::sysfs::{attribute, name};

pub(crate) fn link(interface: &Path) -> NetworkLink {
    let (state, megabits) = state(attribute(interface, "carrier").as_deref(), || {
        attribute(interface, "speed")
    });
    NetworkLink {
        interface: name(interface),
        mac: attribute(interface, "address").unwrap_or_default(),
        state,
        megabits,
    }
}

/// A `carrier` that does not read is an interface that is down; `speed` is
/// answered by the driver rather than the kernel's own record.
fn state(carrier: Option<&str>, speed: impl FnOnce() -> Option<String>) -> (LinkState, u32) {
    match carrier {
        None => (LinkState::Down, 0),
        Some("1") => (
            LinkState::Up,
            speed().and_then(|text| text.parse().ok()).unwrap_or(0),
        ),
        Some(_) => (LinkState::NoCarrier, 0),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use frameguin_contract::LinkState;

    use super::{link, state};

    fn unread() -> Option<String> {
        panic!("the rate was asked of a link that is not up")
    }

    #[test]
    fn an_interface_is_named_after_its_directory() {
        assert_eq!(link(Path::new("/nonexistent/enp0s1")).interface, "enp0s1");
    }

    #[test]
    fn an_interface_that_is_down_has_no_link() {
        assert_eq!(state(None, unread), (LinkState::Down, 0));
    }

    #[test]
    fn a_link_without_a_carrier_is_not_asked_its_rate() {
        assert_eq!(state(Some("0"), unread), (LinkState::NoCarrier, 0));
    }

    #[test]
    fn a_carried_link_reports_its_rate() {
        assert_eq!(
            state(Some("1"), || Some("1000".to_owned())),
            (LinkState::Up, 1000)
        );
    }

    #[test]
    fn a_rate_the_driver_does_not_know_is_zero() {
        assert_eq!(
            state(Some("1"), || Some("-1".to_owned())),
            (LinkState::Up, 0)
        );
        assert_eq!(state(Some("1"), || None), (LinkState::Up, 0));
    }
}
