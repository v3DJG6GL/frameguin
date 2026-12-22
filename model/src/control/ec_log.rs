//! What the EC remembers of its restarts and the power-offs it forced: one
//! read.

use std::rc::Rc;

use frameguin_contract::{self as contract, DeviceResult as Result, EcLogControl};

use super::present;

pub struct EcLog<C> {
    control: Rc<C>,
}

impl<C: EcLogControl> EcLog<C> {
    pub async fn detect(control: &Rc<C>) -> Result<Option<Self>> {
        Ok(present(control.log().await)?.map(|_| Self {
            control: control.clone(),
        }))
    }

    pub async fn read(&self) -> Result<contract::EcLog> {
        self.control.log().await
    }
}
