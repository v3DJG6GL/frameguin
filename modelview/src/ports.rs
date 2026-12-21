//! The USB-C ports: the words a reader needs for one.

use frameguin_contract::{
    ActiveLatency, ActiveVbus, Cable, CableKind, CableLatency, CableRating, CableSpeed, DataRole,
    Epr, OffRefusal, PassiveLatency, PdContract, PeakCurrent, PortMask, PortPartner, PortReading,
    PortState, PowerRole, SupplyKind,
};
use frameguin_model::control::ports::{
    BusVoltage, Flow, VoltageWindow, attached, carries_power, flow, powering,
};
use frameguin_model::port::Placement;

use crate::port;
use crate::track::{Mark, Track, position};
use crate::units::{Kind, tenth_volts, volt_figure, volt_span, volts, watts};
use crate::words::{NO_SUPPLY, joined, yes_no};

/// An empty port, worded as the absence it is rather than as a kind of
/// partner.
const NOTHING_ATTACHED: &str = "Empty";

/// What an attached partner is to the machine's power, and what it is where
/// it takes no part in it.
fn role(reading: &PortReading) -> &'static str {
    if flow(reading) == Some(Flow::In) {
        return POWERING;
    }
    match reading.partner {
        PortPartner::Nothing => NOTHING_ATTACHED,
        PortPartner::Sink => POWERED,
        PortPartner::Source => AVAILABLE,
        PortPartner::Debug => "Debug accessory",
        PortPartner::Audio => "Audio accessory",
        PortPartner::PoweredAccessory => "Powered accessory",
        PortPartner::Unsupported => "Unsupported",
        PortPartner::Invalid => "Not recognized",
    }
}

/// What the link may carry as a person reads it — the watts as a ceiling
/// rather than the power flowing now, the volts they come at and whether
/// extended power range is in play. A port with no power delivery contract
/// still carries what Type-C's own resistors advertise. None where the
/// port settled on nothing.
#[must_use]
pub fn carried(port: &PortReading) -> Option<String> {
    if !carries_power(port) {
        return None;
    }
    Some(joined(
        [
            format!("{} max", power(port)),
            volts(port.millivolts.into(), Kind::Static),
        ]
        .into_iter()
        .chain(epr_label(port.epr).map(str::to_owned)),
    ))
}

#[must_use]
pub fn measured_label(voltage: BusVoltage) -> String {
    tenth_volts(voltage.measured_millivolts().into())
}

/// The port the machine draws its power through, named as that rather than as
/// one more charger among those that may be attached.
const POWERING: &str = "Powering";

/// A charger the machine is not drawing from, which still holds its contract
/// because the EC draws through one port at a time.
const AVAILABLE: &str = "Available";

/// A partner drawing power from the machine.
const POWERED: &str = "Powered";

pub const DISPLAY_PORT: &str = "DisplayPort";

/// A port its controller has disabled, worded over what it last reported.
const TURNED_OFF: &str = "Turned off";

/// A port's lines beside the machine: the watts it carries and under them
/// what is attached, or the words alone where it carries none.
#[derive(Debug, PartialEq, Eq)]
pub struct PortLine {
    pub main: String,
    /// Where the port is, where no drawn socket shows it.
    name: Option<String>,
    lead: Option<&'static str>,
    /// Where the port is in `DisplayPort` alternate mode.
    pub display: bool,
}

impl PortLine {
    /// The line under the main one, empty where it has nothing to say.
    #[must_use]
    pub fn caption(&self) -> String {
        joined([self.name.as_deref(), self.lead].into_iter().flatten())
    }
}

/// [`line`], naming the port in its caption unless `arrowed`: a socket drawn
/// with an arrow for its [`Flow`] shows where the port is.
#[must_use]
pub fn port_line(placement: Placement, port: &PortState, arrowed: bool) -> PortLine {
    PortLine {
        name: (!arrowed).then(|| port::label(placement, port.index)),
        ..line(port, arrowed)
    }
}

/// What a screen reader says for a port: where it is, then its lines, the
/// way power goes worded on the watts since no arrow is heard.
#[must_use]
pub fn spoken(placement: Placement, port: &PortState) -> String {
    let line = line(port, false);
    let label = port::label(placement, port.index);
    [
        Some(label.as_str()),
        Some(line.main.as_str()),
        line.display.then_some(DISPLAY_PORT),
        line.lead,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ")
}

/// Why a port's switch cannot turn it off.
#[must_use]
pub fn refusal_label(refusal: OffRefusal) -> &'static str {
    match refusal {
        OffRefusal::LastPort => "Can't be turned off to allow charging",
        OffRefusal::Unchecked => "Can't be turned off while a port can't be checked",
        OffRefusal::LastDisplay => "Can't be turned off while it drives the only display",
    }
}

/// What a port holds, which its socket and its line are both drawn from.
enum Holding<'a> {
    Off,
    Empty,
    Attached(&'a PortReading),
}

fn holding(port: &PortState) -> Holding<'_> {
    match &port.mask {
        PortMask::Off => Holding::Off,
        PortMask::On(reading, _) | PortMask::Unchecked(reading, _) => {
            if attached(reading) {
                Holding::Attached(reading)
            } else {
                Holding::Empty
            }
        }
    }
}

/// The watts a port carries and what the EC reports attached, named for
/// powering the machine where it does. The way worded beside the watts is
/// the attached thing's, not the machine's.
fn line(port: &PortState, arrowed: bool) -> PortLine {
    let bare = |main: &str| PortLine {
        main: main.to_owned(),
        name: None,
        lead: None,
        display: false,
    };
    let reading = match holding(port) {
        Holding::Off => return bare(TURNED_OFF),
        Holding::Empty => return bare(NOTHING_ATTACHED),
        Holding::Attached(reading) => reading,
    };
    let verbed = flow(reading).filter(|_| !arrowed);
    let role = role(reading);
    let (main, lead) = if carries_power(reading) {
        let watts = power(reading);
        let main = match verbed {
            Some(Flow::In) => format!("Supplying {watts}"),
            Some(Flow::Out) => format!("Drawing {watts}"),
            None => watts,
        };
        // Drawing on the watts already says what Powered would.
        (main, (verbed != Some(Flow::Out)).then_some(role))
    } else {
        (role.to_owned(), None)
    };
    PortLine {
        main,
        name: None,
        lead,
        display: reading.video,
    }
}

/// What a port's socket shows of it where the machine is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Socket {
    Off,
    /// Where [`port_line`]'s main line reads that nothing is attached.
    Empty,
    InUse(Option<Flow>),
}

#[must_use]
pub fn socket(port: &PortState) -> Socket {
    match holding(port) {
        Holding::Off => Socket::Off,
        Holding::Empty => Socket::Empty,
        Holding::Attached(reading) => Socket::InUse(flow(reading)),
    }
}

fn power(port: &PortReading) -> String {
    watts(port.millivolts.into(), port.milliamps.into(), Kind::Static)
}

/// What the machine is being powered with, for a row that has one line for
/// it: the watts where a port is supplying them, and the absence named
/// where none is.
///
/// Named for the supply rather than the charger,
/// [`crate::battery::reading::charger_label`] being the word for whether the
/// EC sees one attached at all — two answers about a charger, and a shared
/// name would leave which one a row shows decided by its import. The word
/// for the absence they do share.
#[must_use]
pub fn supply_label(ports: &[PortState]) -> String {
    supply_watts(ports).unwrap_or_else(|| NO_SUPPLY.to_owned())
}

/// The watts of the contract the machine is powered under, and None where no
/// port is supplying.
pub(crate) fn supply_watts(ports: &[PortState]) -> Option<String> {
    powering(ports).map(|(_, port)| power(port))
}

/// Where the power is coming in, to sit under [`supply_label`]. None where
/// nothing is supplying — a port named under "Not connected" would name the
/// one that stopped.
#[must_use]
pub fn supply_port(ports: &[PortState], placement: Placement) -> Option<String> {
    powering(ports).map(|(index, _)| port::label(placement, index))
}

/// The supply and where it comes in, joined for a caller with one line to
/// put both on, and None where nothing is supplying — an unmeasured board
/// still joins, its port named by number.
///
/// The words only; what the line is *about* is the caller's to say, as a row
/// title is everywhere else.
#[must_use]
pub fn powered_from(ports: &[PortState], placement: Placement) -> Option<String> {
    powering(ports).map(|(index, port)| joined([power(port), port::label(placement, index)]))
}

/// [`powered_from`], with the absence named where nothing is supplying.
#[must_use]
pub fn supply_summary(ports: &[PortState], placement: Placement) -> String {
    powered_from(ports, placement).unwrap_or_else(|| NO_SUPPLY.to_owned())
}

/// `DisplayPort` alternate mode, and None where the port is not in it.
#[must_use]
pub fn display_port_label(port: &PortReading) -> Option<&'static str> {
    port.video.then_some("Connected")
}

/// Whether the link negotiated power delivery or is carrying power on
/// Type-C's own terms.
#[must_use]
pub fn contract_type_label(contract: bool) -> &'static str {
    if contract {
        "Power delivery"
    } else {
        "Type-C only"
    }
}

/// What the far end does with power, read off the machine's own role, the
/// two ends of a link being opposites. None where the partner's kind already
/// gives it.
#[must_use]
pub fn power_role_label(partner: PortPartner, role: PowerRole) -> Option<&'static str> {
    if matches!(
        (partner, role),
        (PortPartner::Sink, PowerRole::Source) | (PortPartner::Source, PowerRole::Sink)
    ) {
        return None;
    }
    Some(match role {
        PowerRole::Sink => "Supplying power",
        PowerRole::Source => "Drawing power",
        PowerRole::Unknown => "Unknown",
    })
}

/// Which end drives the data link, said of the far end, the machine's own
/// role being what the EC reports. None where the far end is a peripheral,
/// the usual case.
#[must_use]
pub fn data_role_label(role: DataRole) -> Option<&'static str> {
    match role {
        DataRole::UpstreamFacing => Some("Host"),
        DataRole::DownstreamFacing => None,
        DataRole::Disconnected => Some("Disconnected"),
        DataRole::Unknown => Some("Unknown"),
    }
}

/// None where this machine is not supplying VCONN, which leaves open whether
/// the far end is or nothing draws it.
#[must_use]
pub fn vconn_label(vconn: bool) -> Option<&'static str> {
    vconn.then_some("From this machine")
}

/// The kind of supply the offer is, and None for a fixed one, the kind
/// nearly every contract is.
#[must_use]
pub fn supply_kind_label(kind: SupplyKind) -> Option<&'static str> {
    match kind {
        // A reserved type code says nothing of the supply to word either.
        SupplyKind::Fixed | SupplyKind::Reserved => None,
        SupplyKind::Battery => Some("Battery"),
        SupplyKind::Variable => Some("Variable"),
        SupplyKind::Pps => Some("Programmable (PPS)"),
        SupplyKind::SprAvs => Some("Adjustable (AVS)"),
        SupplyKind::EprAvs => Some("Adjustable, extended range (AVS)"),
    }
}

/// None where the sink found an offer enough.
#[must_use]
pub fn mismatch_label(contract: &PdContract) -> Option<&'static str> {
    contract.capability_mismatch.then_some(yes_no(true))
}

/// How far past its rating the attached source lets a draw go for a moment,
/// and None where it is not the source or declares none past the rating.
#[must_use]
pub fn peak_label(contract: &PdContract, partner: PortPartner) -> Option<&'static str> {
    if partner != PortPartner::Source {
        return None;
    }
    Some(match contract.peak? {
        PeakCurrent::Overload150 => "Up to 150% briefly",
        PeakCurrent::Overload200 => "Up to 200% briefly",
        PeakCurrent::Overload200Sustained => "Up to 200% briefly, 150% for 10 ms",
    })
}

/// Whether the attached programmable source can give its full current
/// across its whole range, and None where it is no such source.
#[must_use]
pub fn power_limited_label(contract: &PdContract, partner: PortPartner) -> Option<&'static str> {
    if partner != PortPartner::Source {
        return None;
    }
    contract.power_limited.map(yes_no)
}

fn expected_label(window: VoltageWindow) -> String {
    format!(
        "Expected {}",
        volt_span(window.low_millivolts(), window.high_millivolts())
    )
}

/// None where no window applies. The scale runs half the window's width past
/// each of its ends, and a reading past the scale sits at its end.
#[must_use]
pub fn bus_track(voltage: BusVoltage) -> Option<Track> {
    let window = voltage.window()?;
    let (low, target, high) = (
        window.low_millivolts(),
        window.target_millivolts(),
        window.high_millivolts(),
    );
    let margin = (high - low) / 2;
    let (start, end) = (low.saturating_sub(margin), high + margin);
    let at = |millivolts: u32| position(millivolts, start, end);
    Some(Track {
        band: Some((at(low), at(high))),
        marks: vec![(at(target), Mark::Target)],
        dot: Some(at(voltage.measured_millivolts().into())),
        ticks: [low, high, target]
            .into_iter()
            .map(|millivolts| (at(millivolts), volt_figure(millivolts)))
            .collect(),
        description: expected_label(window),
    })
}

/// None where the measured bus voltage is within its window or no window
/// applies.
#[must_use]
pub fn out_of_range_label(voltage: BusVoltage) -> Option<&'static str> {
    voltage.out_of_range().then_some("Out of range")
}

/// None for a passive cable, the kind nearly every cable is.
#[must_use]
pub fn cable_type_label(kind: CableKind) -> Option<&'static str> {
    matches!(kind, CableKind::Active { .. }).then_some("Active cable")
}

fn epr_label(epr: Epr) -> Option<&'static str> {
    match epr {
        Epr::Unsupported => None,
        Epr::Supported => Some("EPR available"),
        Epr::Active => Some("EPR"),
    }
}

/// The cable as one line: its rate, its rating and its length, each left
/// out where the e-marker did not report it, and None where it reported none.
#[must_use]
pub fn cable_label(cable: &Cable) -> Option<String> {
    let line = joined(
        [
            cable.speed.map(|speed| cable_speed_label(speed).to_owned()),
            cable_rating_label(cable.kind),
            cable_length_label(cable.kind).map(str::to_owned),
        ]
        .into_iter()
        .flatten(),
    );
    (!line.is_empty()).then_some(line)
}

/// The rate a cable is certified for: per lane through USB 3.2, whose links
/// use one, and over both lanes for USB4, whose links use two.
#[must_use]
fn cable_speed_label(speed: CableSpeed) -> &'static str {
    match speed {
        CableSpeed::Usb2 => "480 Mbps",
        CableSpeed::Gen1 => "5 Gbps",
        CableSpeed::Gen2 => "10 Gbps",
        CableSpeed::Gen3 => "40 Gbps",
        CableSpeed::Gen4 => "80 Gbps",
    }
}

/// The watts a cable is sold by, or for an active cable with no rating,
/// what its VBUS does instead; None where an active cable's e-marker left the
/// current at an invalid code.
#[must_use]
fn cable_rating_label(kind: CableKind) -> Option<String> {
    let rating = match kind {
        CableKind::Passive { rating, .. } => rating,
        CableKind::Active { vbus, .. } => match vbus? {
            ActiveVbus::Rated(rating) => rating,
            ActiveVbus::NotCarried => return Some("No power".to_owned()),
            ActiveVbus::DefaultCurrent => return Some("Default USB power".to_owned()),
        },
    };
    let (millivolts, milliamps) = match rating {
        CableRating::ThreeAmps => (20_000, 3000),
        CableRating::FiveAmps => (20_000, 5000),
        CableRating::FiveAmpsEpr => (48_000, 5000),
    };
    Some(watts(millivolts, milliamps, Kind::Static))
}

/// The length the PD specification ties to each latency class, and None
/// where the e-marker gave a code it reserves.
#[must_use]
fn cable_length_label(kind: CableKind) -> Option<&'static str> {
    let latency = match kind {
        CableKind::Passive { latency, .. } => match latency? {
            PassiveLatency::Within(latency) => latency,
            PassiveLatency::Over70Ns => return Some("Over 7 m"),
        },
        CableKind::Active { latency, .. } => match latency? {
            ActiveLatency::Within(latency) => latency,
            ActiveLatency::About1000Ns => return Some("About 100 m"),
            ActiveLatency::About2000Ns => return Some("About 200 m"),
            ActiveLatency::About3000Ns => return Some("About 300 m"),
        },
    };
    Some(match latency {
        CableLatency::Under10Ns => "About 1 m",
        CableLatency::Under20Ns => "About 2 m",
        CableLatency::Under30Ns => "About 3 m",
        CableLatency::Under40Ns => "About 4 m",
        CableLatency::Under50Ns => "About 5 m",
        CableLatency::Under60Ns => "About 6 m",
        CableLatency::Under70Ns => "About 7 m",
    })
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{
        ActiveLatency, ActiveVbus, Cable, CableKind, CableLatency, CableRating, CableSpeed,
        DataRole, Epr, PassiveLatency, PdContract, PeakCurrent, Platform, PortMask, PortPartner,
        PortReading, PortState, PowerRole, SupplyKind,
    };
    use frameguin_model::port::Placement;

    use frameguin_model::control::ports::{BusVoltage, Flow, bus_voltage};

    use super::{
        NOTHING_ATTACHED, PortLine, Socket, bus_track, cable_label, cable_length_label,
        cable_rating_label, cable_speed_label, cable_type_label, carried, data_role_label,
        display_port_label, line, measured_label, mismatch_label, out_of_range_label, peak_label,
        port_line, power_limited_label, power_role_label, powered_from, socket, spoken,
        supply_kind_label, supply_label, supply_summary,
    };
    use frameguin_model::fixtures::{cable, measured, offer, on, passive, port, reading};

    use crate::track::Mark;

    #[test]
    fn a_measured_voltage_reads_to_a_tenth_of_a_volt() {
        assert_eq!(measured_label(measuring(&reading(0), 20_100)), "20.1 V");
    }

    #[test]
    fn what_a_link_may_carry_reads_as_a_ceiling_in_watts_and_volts() {
        assert_eq!(carried(&reading(0)).as_deref(), Some("100 W max · 20 V"));
    }

    #[test]
    fn a_link_in_extended_power_range_says_so_after_the_volts() {
        let epr = PortReading {
            millivolts: 28_000,
            epr: Epr::Active,
            ..reading(0)
        };
        assert_eq!(carried(&epr).as_deref(), Some("140 W max · 28 V · EPR"));
    }

    #[test]
    fn a_charger_offering_extended_power_range_shows_it_available() {
        let offered = PortReading {
            epr: Epr::Supported,
            ..reading(0)
        };
        assert_eq!(
            carried(&offered).as_deref(),
            Some("100 W max · 20 V · EPR available")
        );
    }

    fn measuring(reading: &PortReading, millivolts: u16) -> BusVoltage {
        bus_voltage(&measured(reading, Some(SupplyKind::Fixed), millivolts))
            .expect("registers read")
    }

    #[test]
    fn a_bus_voltage_within_its_window_is_not_flagged() {
        assert_eq!(out_of_range_label(measuring(&reading(0), 19_800)), None);
    }

    #[test]
    fn a_bus_voltage_outside_its_window_is_flagged() {
        let low = measuring(&reading(0), 17_000);
        assert_eq!(out_of_range_label(low), Some("Out of range"));
    }

    #[test]
    fn an_unchecked_bus_voltage_is_not_flagged() {
        let unknown = PortReading {
            power_role: PowerRole::Unknown,
            ..reading(0)
        };
        assert_eq!(out_of_range_label(measuring(&unknown, 9_000)), None);
    }

    #[test]
    fn a_bus_voltage_is_drawn_on_a_scale_half_its_window_wider_each_side() {
        let track = bus_track(measuring(&reading(0), 19_900)).expect("a window applies");
        assert_eq!(track.band, Some((250, 750)));
        assert_eq!(track.marks, [(568, Mark::Target)]);
        assert_eq!(track.dot, Some(550));
        assert_eq!(
            track.ticks,
            [
                (250, "18.25".to_owned()),
                (750, "21".to_owned()),
                (568, "20".to_owned())
            ]
        );
        assert_eq!(track.description, "Expected 18.25–21 V");
    }

    #[test]
    fn a_bus_voltage_past_the_scale_sits_at_its_end() {
        let below = bus_track(measuring(&reading(0), 15_000)).expect("a window applies");
        assert_eq!(below.dot, Some(0));
        let above = bus_track(measuring(&reading(0), 23_000)).expect("a window applies");
        assert_eq!(above.dot, Some(1000));
    }

    #[test]
    fn an_unchecked_bus_voltage_has_no_track() {
        let unknown = PortReading {
            power_role: PowerRole::Unknown,
            ..reading(0)
        };
        assert_eq!(bus_track(measuring(&unknown, 9_000)), None);
    }

    #[test]
    fn a_contract_short_of_a_whole_watt_keeps_its_tenth() {
        let usb = PortReading {
            millivolts: 5_000,
            milliamps: 1_500,
            ..reading(0)
        };
        assert_eq!(carried(&usb).as_deref(), Some("7.5 W max · 5 V"));
        assert_eq!(supply_label(&[on(usb)]), "7.5 W");
    }

    #[test]
    fn a_port_that_settled_on_nothing_carries_nothing_to_show() {
        assert_eq!(carried(&reading(1)), None);
    }

    #[test]
    fn the_charger_row_names_the_watts_of_the_port_supplying_them() {
        let ports: Vec<_> = (0..4).map(port).collect();
        assert_eq!(supply_label(&ports), "100 W");
    }

    #[test]
    fn nothing_supplying_reads_as_not_connected_rather_than_zero_watts() {
        let ports: Vec<_> = (1..4).map(port).collect();
        assert_eq!(supply_label(&ports), "Not connected");
        assert_eq!(supply_label(&[]), "Not connected");
    }

    #[test]
    fn the_joined_line_carries_the_supply_and_its_port() {
        let ports: Vec<_> = (0..4).map(port).collect();
        let line = |platform| powered_from(&ports, Placement::of(platform));
        assert_eq!(
            line(Platform::Laptop13ProUltra3).as_deref(),
            Some("100 W · Right front")
        );
        assert_eq!(line(Platform::Unknown).as_deref(), Some("100 W · Port 0"));
        assert_eq!(
            line(Platform::Laptop13AmdAi300).as_deref(),
            Some("100 W · Right, port 0")
        );
    }

    #[test]
    fn nothing_supplying_leaves_no_joined_line() {
        let ports: Vec<_> = (1..4).map(port).collect();
        assert_eq!(powered_from(&ports, Placement::default()), None);
    }

    #[test]
    fn a_line_with_nothing_supplying_names_no_port() {
        assert_eq!(supply_summary(&[], Placement::default()), "Not connected");
    }

    fn worded(main: &str, lead: Option<&'static str>) -> PortLine {
        PortLine {
            main: main.to_owned(),
            name: None,
            lead,
            display: false,
        }
    }

    #[test]
    fn a_charger_the_machine_is_not_drawing_from_is_available() {
        let second_charger = on(PortReading {
            charging: false,
            ..reading(0)
        });
        assert_eq!(
            line(&second_charger, true),
            worded("100 W", Some("Available"))
        );
        assert_eq!(socket(&second_charger), Socket::InUse(None));
    }

    #[test]
    fn a_port_the_ec_charges_from_powers_the_machine_before_its_watts_arrive() {
        let negotiating = on(PortReading {
            millivolts: 0,
            milliamps: 0,
            ..reading(0)
        });
        assert_eq!(socket(&negotiating), Socket::InUse(Some(Flow::In)));
        assert_eq!(line(&negotiating, true), worded("Powering", None));
    }

    #[test]
    fn a_port_the_ec_charges_from_is_attached_whatever_its_partner() {
        let unnamed = on(PortReading {
            partner: PortPartner::Nothing,
            ..reading(0)
        });
        assert_eq!(socket(&unnamed), Socket::InUse(Some(Flow::In)));
        assert_eq!(line(&unnamed, true), worded("100 W", Some("Powering")));
    }

    #[test]
    fn a_port_is_spoken_by_place_then_its_lines() {
        let measured = Placement::of(Platform::Laptop13ProUltra3);
        assert_eq!(
            spoken(measured, &port(0)),
            "Right front, Supplying 100 W, Powering"
        );
        let monitor = PortState {
            index: 1,
            ..on(PortReading {
                partner: PortPartner::Sink,
                charging: false,
                video: true,
                millivolts: 5_000,
                milliamps: 400,
                ..reading(1)
            })
        };
        assert_eq!(
            spoken(measured, &monitor),
            "Right rear, Drawing 2 W, DisplayPort"
        );
    }

    #[test]
    fn a_port_driving_a_display_says_so_beside_its_words() {
        let monitor = on(PortReading {
            partner: PortPartner::Sink,
            charging: false,
            video: true,
            millivolts: 5_000,
            milliamps: 400,
            ..reading(0)
        });
        assert_eq!(
            line(&monitor, true),
            PortLine {
                display: true,
                ..worded("2 W", Some("Powered"))
            }
        );
        assert!(!line(&port(0), true).display);
    }

    #[test]
    fn a_partner_is_named_where_the_watts_carry_no_verb() {
        let sink = on(PortReading {
            partner: PortPartner::Sink,
            charging: false,
            millivolts: 5_000,
            milliamps: 1_500,
            ..reading(0)
        });
        assert_eq!(line(&sink, true), worded("7.5 W", Some("Powered")));
        assert_eq!(line(&sink, false), worded("Drawing 7.5 W", None));
        assert_eq!(line(&port(1), false), worded("Empty", None));
    }

    #[test]
    fn an_arrow_at_the_socket_leaves_the_watts_bare() {
        assert_eq!(line(&port(0), true), worded("100 W", Some("Powering")));
    }

    #[test]
    fn a_port_with_no_drawn_socket_is_named_in_its_caption() {
        let sided = Placement::of(Platform::Laptop13AmdAi300);
        let listed = port_line(sided, &port(0), false);
        assert_eq!(listed.caption(), "Right, port 0 · Powering");
        assert_eq!(listed.main, "Supplying 100 W");
        let empty = port_line(sided, &port(1), false);
        assert_eq!(empty.main, NOTHING_ATTACHED);
        assert_eq!(empty.caption(), "Right, port 1");
        let measured = Placement::of(Platform::Laptop13ProUltra3);
        assert_eq!(port_line(measured, &port(0), true).caption(), "Powering");
    }

    #[test]
    fn the_port_the_machine_draws_from_is_named_for_that_among_chargers() {
        assert_eq!(
            line(&port(0), false),
            worded("Supplying 100 W", Some("Powering"))
        );
    }

    #[test]
    fn a_partner_with_no_contract_is_named_without_watts() {
        let accessory = on(PortReading {
            partner: PortPartner::Audio,
            ..reading(1)
        });
        assert_eq!(line(&accessory, false), worded("Audio accessory", None));
    }

    #[test]
    fn a_port_turned_off_says_only_that() {
        let off = PortState {
            index: 0,
            mask: PortMask::Off,
        };
        assert_eq!(line(&off, false), worded("Turned off", None));
    }

    #[test]
    fn a_power_role_the_partner_already_gave_is_left_unsaid() {
        assert_eq!(power_role_label(PortPartner::Sink, PowerRole::Source), None);
        assert_eq!(power_role_label(PortPartner::Source, PowerRole::Sink), None);
    }

    #[test]
    fn a_power_role_names_what_the_far_end_does_and_not_the_machine() {
        assert_eq!(
            power_role_label(PortPartner::Sink, PowerRole::Sink),
            Some("Supplying power")
        );
        assert_eq!(
            power_role_label(PortPartner::Audio, PowerRole::Source),
            Some("Drawing power")
        );
        assert_eq!(
            power_role_label(PortPartner::Sink, PowerRole::Unknown),
            Some("Unknown")
        );
    }

    #[test]
    fn a_data_role_names_what_the_far_end_is_and_not_the_machine() {
        assert_eq!(data_role_label(DataRole::DownstreamFacing), None);
        assert_eq!(data_role_label(DataRole::UpstreamFacing), Some("Host"));
        assert_eq!(
            data_role_label(DataRole::Disconnected),
            Some("Disconnected")
        );
        assert_eq!(data_role_label(DataRole::Unknown), Some("Unknown"));
    }

    #[test]
    fn only_a_port_in_display_port_mode_says_so() {
        let video = PortReading {
            video: true,
            ..reading(1)
        };
        assert_eq!(display_port_label(&video), Some("Connected"));
        assert_eq!(display_port_label(&reading(1)), None);
    }

    #[test]
    fn a_cable_reads_as_the_rate_it_is_certified_for() {
        assert_eq!(cable_speed_label(CableSpeed::Usb2), "480 Mbps");
        assert_eq!(cable_speed_label(CableSpeed::Gen1), "5 Gbps");
        assert_eq!(cable_speed_label(CableSpeed::Gen2), "10 Gbps");
        assert_eq!(cable_speed_label(CableSpeed::Gen3), "40 Gbps");
        assert_eq!(cable_speed_label(CableSpeed::Gen4), "80 Gbps");
    }

    #[test]
    fn a_cables_rating_reads_in_the_watts_it_is_sold_by() {
        assert_eq!(
            cable_rating_label(passive(CableRating::ThreeAmps)).as_deref(),
            Some("60 W")
        );
        assert_eq!(
            cable_rating_label(passive(CableRating::FiveAmps)).as_deref(),
            Some("100 W")
        );
        assert_eq!(
            cable_rating_label(passive(CableRating::FiveAmpsEpr)).as_deref(),
            Some("240 W")
        );
    }

    #[test]
    fn a_current_the_e_marker_left_invalid_has_no_rating() {
        assert_eq!(cable_rating_label(RESERVED_ACTIVE), None);
    }

    #[test]
    fn a_cables_length_is_worded_as_the_approximation_it_is() {
        assert_eq!(
            cable_length_label(CableKind::Passive {
                latency: Some(PassiveLatency::Within(CableLatency::Under30Ns)),
                rating: CableRating::ThreeAmps,
            }),
            Some("About 3 m")
        );
        assert_eq!(
            cable_length_label(CableKind::Passive {
                latency: Some(PassiveLatency::Over70Ns),
                rating: CableRating::ThreeAmps,
            }),
            Some("Over 7 m")
        );
        assert_eq!(cable_length_label(active(None).kind), Some("About 100 m"));
        assert_eq!(cable_length_label(RESERVED_ACTIVE), None);
    }

    #[test]
    fn only_an_active_cable_is_named_for_its_kind() {
        assert_eq!(cable_type_label(passive(CableRating::ThreeAmps)), None);
        assert_eq!(cable_type_label(RESERVED_ACTIVE), Some("Active cable"));
    }

    #[test]
    fn a_cable_reads_as_one_line_of_what_its_e_marker_reported() {
        assert_eq!(
            cable_label(&cable(passive(CableRating::FiveAmpsEpr))).as_deref(),
            Some("480 Mbps · 240 W · About 1 m")
        );
        assert_eq!(
            cable_label(&active(None)).as_deref(),
            Some("480 Mbps · About 100 m")
        );
        let reserved = Cable {
            speed: None,
            ..cable(RESERVED_ACTIVE)
        };
        assert_eq!(cable_label(&reserved), None);
    }

    fn active(vbus: Option<ActiveVbus>) -> Cable {
        cable(CableKind::Active {
            latency: Some(ActiveLatency::About1000Ns),
            vbus,
        })
    }

    #[test]
    fn an_active_cable_that_carries_no_vbus_is_rated_for_no_power() {
        assert_eq!(
            cable_label(&active(Some(ActiveVbus::NotCarried))).as_deref(),
            Some("480 Mbps · No power · About 100 m")
        );
    }

    #[test]
    fn an_active_cable_at_the_default_current_is_rated_for_default_usb_power() {
        assert_eq!(
            cable_label(&active(Some(ActiveVbus::DefaultCurrent))).as_deref(),
            Some("480 Mbps · Default USB power · About 100 m")
        );
    }

    #[test]
    fn an_active_cable_carrying_a_rated_current_reads_in_watts() {
        assert_eq!(
            cable_label(&active(Some(ActiveVbus::Rated(CableRating::FiveAmpsEpr)))).as_deref(),
            Some("480 Mbps · 240 W · About 100 m")
        );
    }

    const RESERVED_ACTIVE: CableKind = CableKind::Active {
        latency: None,
        vbus: None,
    };

    fn fixed() -> PdContract {
        offer(SupplyKind::Fixed)
    }

    #[test]
    fn a_programmable_source_says_whether_it_is_power_limited() {
        let pps = PdContract {
            kind: SupplyKind::Pps,
            power_limited: Some(true),
            ..fixed()
        };
        assert_eq!(power_limited_label(&pps, PortPartner::Source), Some("Yes"));
        assert_eq!(power_limited_label(&pps, PortPartner::Sink), None);
        assert_eq!(supply_kind_label(pps.kind), Some("Programmable (PPS)"));
    }

    #[test]
    fn only_a_source_declaring_overload_has_a_peak_row() {
        assert_eq!(peak_label(&fixed(), PortPartner::Source), None);
        let overloading = PdContract {
            peak: Some(PeakCurrent::Overload150),
            ..fixed()
        };
        assert_eq!(
            peak_label(&overloading, PortPartner::Source),
            Some("Up to 150% briefly")
        );
        assert_eq!(peak_label(&overloading, PortPartner::Sink), None);
    }

    #[test]
    fn a_mismatch_is_named_only_where_flagged() {
        assert_eq!(mismatch_label(&fixed()), None);
        let short = PdContract {
            capability_mismatch: true,
            ..fixed()
        };
        assert_eq!(mismatch_label(&short), Some("Yes"));
    }

    #[test]
    fn a_socket_shows_what_its_port_holds() {
        let accessory = PortState {
            index: 2,
            ..on(PortReading {
                partner: PortPartner::Audio,
                ..reading(2)
            })
        };
        let off = PortState {
            index: 3,
            mask: PortMask::Off,
        };
        let ports = [port(0), port(1), accessory, off];
        assert_eq!(socket(&ports[0]), Socket::InUse(Some(Flow::In)));
        assert_eq!(socket(&ports[1]), Socket::Empty);
        assert_eq!(socket(&ports[2]), Socket::InUse(None));
        assert_eq!(socket(&ports[3]), Socket::Off);
    }
}
