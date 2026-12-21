//! The mainboard, as the firmware's DMI fields describe it: a part the
//! daemon reads and never sets, carrying the firmware it runs.

use frameguin_contract::Board;

use crate::build_info;
use crate::dmi;
use crate::ec::Ec;
use crate::esrt;
use crate::mei;
use crate::part::{Detail, Firmware, FirmwareKind, Identity, PartKind};
use crate::pd;

/// The board, named by its own part number, on any machine that
/// publishes one. `ec` is None where there is no Framework EC, which
/// costs the board its EC version and nothing else.
pub(crate) fn detect(board: &Board, ec: Option<&Ec>) -> Option<Identity> {
    let firmware = [bios(), ec_firmware(ec)]
        .into_iter()
        .flatten()
        .chain(pd_firmware(&ec.map_or_default(Ec::pd_versions)))
        .chain(esrt::retimers().into_iter().map(|(controller, version)| {
            Firmware::new(FirmwareKind::Retimer(controller), &version)
        }))
        .chain(
            mei::version().map(|version| Firmware::new(FirmwareKind::ManagementEngine, &version)),
        )
        .collect();
    Some(identity(
        &dmi::field("board_vendor").unwrap_or_default(),
        board.product(),
        &dmi::field("board_name")?,
        &dmi::field("board_serial").unwrap_or_default(),
        dmi::field("product_sku").filter(|sku| !sku.is_empty()),
        firmware,
    ))
}

/// `product` is the machine the board is sold for, which is how the
/// board's generation is spoken of.
fn identity(
    vendor: &str,
    product: &str,
    part_number: &str,
    serial: &str,
    sku: Option<String>,
    firmware: Vec<Firmware>,
) -> Identity {
    Identity {
        kind: PartKind::Mainboard,
        vendor: vendor.to_owned(),
        vendor_name: String::new(),
        model: product.to_owned(),
        part_number: part_number.to_owned(),
        serial: serial.to_owned(),
        id: format!("dmi-board:{part_number}"),
        firmware,
        details: sku.map(Detail::Sku).into_iter().collect(),
    }
}

/// The table names a vendor for the BIOS, and it is the firmware's author
/// rather than whoever built it.
fn bios() -> Option<Firmware> {
    Some(Firmware {
        kind: FirmwareKind::Bios,
        version: dmi::field("bios_version")?,
        built: dmi::bios_date().unwrap_or_default(),
        builder: String::new(),
    })
}

/// A version is never worth a failed detection, so an EC that will not
/// answer costs the board this firmware alone.
fn ec_firmware(ec: Option<&Ec>) -> Option<Firmware> {
    let build = build_info::parse(&ec?.version().ok()?);
    Some(Firmware {
        kind: FirmwareKind::Ec,
        version: build.version,
        built: build.built,
        builder: build.builder,
    })
}

/// The USB-C power delivery controllers, by the EC's controller number —
/// the same number the port index divides by, two ports to a
/// controller. They are soldered to the board like the EC itself, so they
/// are firmware it runs rather than parts of their own; the Laptop 16's
/// third rides on whichever module fills the expansion bay, and is the one
/// this misplaces.
///
/// A controller keeps its number when an earlier one has no version.
fn pd_firmware(versions: &[[u8; pd::VERSION_LEN]]) -> Vec<Firmware> {
    (0..=u8::MAX)
        .zip(versions)
        .filter_map(|(controller, blob)| {
            Some(Firmware::new(
                FirmwareKind::PowerDelivery(controller),
                &pd::version(*blob)?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::identity;
    use crate::part::{Detail, Firmware, FirmwareKind, PartKind};
    use crate::testing::PD_VERSION;

    #[test]
    fn a_board_is_identified_by_its_part_number_and_named_for_its_machine() {
        let identity = identity(
            "Framework",
            "Laptop 13 Pro (Intel Core Ultra Series 3)",
            "FRANMJCP07",
            "",
            Some("FRANVXCP07".to_owned()),
            vec![Firmware::new(FirmwareKind::Bios, "03.02")],
        );
        assert_eq!(identity.kind, PartKind::Mainboard);
        assert_eq!(identity.part_number, "FRANMJCP07");
        assert_eq!(identity.id, "dmi-board:FRANMJCP07");
        assert_eq!(identity.model, "Laptop 13 Pro (Intel Core Ultra Series 3)");
        assert_eq!(identity.firmware[0].kind, FirmwareKind::Bios);
        assert_eq!(identity.details, [Detail::Sku("FRANVXCP07".to_owned())]);
    }

    #[test]
    fn a_board_whose_firmware_states_no_sku_carries_no_detail() {
        let board = identity("Framework", "Laptop", "FRANFG000B", "", None, Vec::new());
        assert!(board.details.is_empty());
    }

    #[test]
    fn each_pd_controller_is_firmware_named_by_its_number() {
        assert_eq!(
            super::pd_firmware(&[PD_VERSION, PD_VERSION]),
            [
                Firmware::new(FirmwareKind::PowerDelivery(0), "1.0.0A"),
                Firmware::new(FirmwareKind::PowerDelivery(1), "1.0.0A"),
            ]
        );
    }

    #[test]
    fn a_controller_the_ec_never_saw_leaves_the_rest_their_numbers() {
        assert_eq!(
            super::pd_firmware(&[[0; 8], PD_VERSION]),
            [Firmware::new(FirmwareKind::PowerDelivery(1), "1.0.0A")]
        );
    }
}
