//! `io.github.valeronm.Frameguin1.EcLog`.

use frameguin_contract::{EcLog, EcLogControl};
use frameguin_hardware::device::ec_log::EcLogDevice;
use frameguin_wire::fdo_error;
use zbus::fdo;
use zbus::interface;

use crate::served::Served;

#[interface(name = "io.github.valeronm.Frameguin1.EcLog")]
impl Served<EcLogDevice> {
    /// No polkit check: reading the log sets nothing.
    async fn get_log(&self) -> fdo::Result<EcLog> {
        self.device().log().await.map_err(fdo_error)
    }
}
