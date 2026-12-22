//! What the EC remembers of its last restart and of the power-offs it
//! forced, read and never set.

use std::sync::Arc;

use frameguin_contract::{DeviceResult, EcLog, EcLogControl};

use crate::ec::{Ec, EcLogEc, unix_now};
use crate::ec_log::decode;

pub struct EcLogDevice {
    ec: Arc<dyn EcLogEc>,
}

impl EcLogDevice {
    pub(crate) fn detect(ec: &Arc<Ec>) -> Option<Self> {
        Self::new(ec.clone())
    }

    /// None where the EC refuses the uptime command. A refused crash read
    /// costs that value alone.
    pub fn new(ec: Arc<dyn EcLogEc>) -> Option<Self> {
        ec.uptime().ok().map(|_| Self { ec })
    }
}

impl EcLogControl for EcLogDevice {
    async fn log(&self) -> DeviceResult<EcLog> {
        let raw = self.ec.uptime()?;
        let now = unix_now();
        Ok(decode(&raw, self.ec.panic_recorded().ok(), now))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use frameguin_contract::EcLogControl;

    use super::EcLogDevice;
    use crate::testing::{Uptime, ready};

    #[test]
    fn an_ec_refusing_the_uptime_command_has_no_log() {
        let ec = Uptime {
            refusing: true,
            ..Uptime::default()
        };
        assert!(EcLogDevice::new(Arc::new(ec)).is_none());
    }

    #[test]
    fn a_refused_panic_read_costs_the_crash_alone() {
        let ec = Uptime {
            panic: None,
            ..Uptime::default()
        };
        let log = ready(EcLogDevice::new(Arc::new(ec)).unwrap().log()).unwrap();
        assert_eq!(log.crashed, None);
        assert_eq!(log.power_offs.len(), 1);
    }
}
