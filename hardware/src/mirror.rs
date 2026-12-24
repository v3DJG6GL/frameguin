//! A mirror: the last write the hardware took, for a value it cannot read
//! back, believed for the lifetime of whatever holds it.

use std::sync::Arc;

use frameguin_contract::DeviceResult;

use crate::lifetime::{Evidence, Holders, Lifetime};
use crate::restore::{Restore, Wanted};
use crate::state::{Setting, Store, Stored};

/// Where a device's mirrors, wanted values and settings are cut from.
pub struct Mirrors {
    store: Arc<dyn Store>,
    holders: Holders,
}

impl Mirrors {
    pub(crate) fn new(store: Arc<dyn Store>, holders: Holders) -> Self {
        Self { store, holders }
    }

    /// For a record that is neither a mirror nor a wanted value.
    pub(crate) fn store(&self) -> Arc<dyn Store> {
        self.store.clone()
    }

    pub fn restore(&self) -> Restore {
        Restore::new(self.store.clone())
    }

    pub(crate) fn wanted<V: Stored>(&self, name: &str) -> Wanted<V> {
        self.restore().wanted(name)
    }

    pub(crate) fn setting<V: Stored>(&self, key: &'static str) -> Setting<V> {
        Setting::new(self.store.clone(), key)
    }

    pub(crate) fn value<V: Stored>(&self, key: &str, lifetime: Lifetime) -> Mirror<V> {
        Mirror {
            store: self.store.clone(),
            holders: self.holders.clone(),
            key: key.to_owned(),
            lifetime,
            _value: std::marker::PhantomData,
        }
    }
}

/// Where a mirror keeps the evidence for the value under `key`.
pub(crate) fn evidence_key(key: &str) -> String {
    format!("{key}_evidence")
}

pub(crate) struct Mirror<V> {
    store: Arc<dyn Store>,
    holders: Holders,
    key: String,
    lifetime: Lifetime,
    _value: std::marker::PhantomData<V>,
}

impl<V: Stored + Copy> Mirror<V> {
    /// Makes the write and remembers `value` once the hardware has taken it.
    /// Evidence is witnessed before the write, so a holder's life ending
    /// between the two withdraws the record rather than vouching for it.
    pub(crate) fn record(
        &self,
        value: V,
        write: impl FnOnce() -> DeviceResult<()>,
    ) -> DeviceResult<()> {
        let evidence = self.lifetime.witness(&self.holders);
        write()?;
        self.hold(evidence.as_ref().map(|evidence| (&value, evidence)));
        Ok(())
    }

    /// Makes the write and drops the record, for a write that returns the
    /// value to the state the hardware comes up in.
    pub(crate) fn clear(&self, write: impl FnOnce() -> DeviceResult<()>) -> DeviceResult<()> {
        write()?;
        self.hold(None);
        Ok(())
    }

    pub(crate) fn put(
        &self,
        value: Option<V>,
        write: impl FnOnce() -> DeviceResult<()>,
    ) -> DeviceResult<()> {
        match value {
            Some(value) => self.record(value, write),
            None => self.clear(write),
        }
    }

    pub(crate) fn current(&self) -> Option<V> {
        let value = V::load(self.store.as_ref(), &self.key)?;
        let evidence = self
            .lifetime
            .recall(self.store.get(&evidence_key(&self.key)).as_deref())?;
        evidence.proves(&self.holders).then_some(value)
    }

    fn hold(&self, held: Option<(&V, &Evidence)>) {
        self.store
            .set(&self.key, held.map(|(value, _)| value.stored()));
        self.store.set(
            &evidence_key(&self.key),
            held.and_then(|(_, evidence)| evidence.stored()),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::sync::Arc;

    use super::evidence_key;
    use crate::lifetime::{EcBoot, Lifetime};
    use crate::state::Store;
    use crate::testing::{EC_BOOT, EC_RESTARTED, Memory, mirrors};

    const THREE: NonZeroU32 = NonZeroU32::new(3).unwrap();

    #[test]
    fn a_permanent_value_keeps_no_evidence() {
        let store = Arc::new(Memory::default());
        let mirror = mirrors(&store, None, None).value::<bool>("held", Lifetime::Permanent);
        mirror.record(true, || Ok(())).unwrap();
        assert_eq!(mirror.current(), Some(true));
        assert_eq!(store.get("held").as_deref(), Some("true"));
        assert_eq!(store.get(&evidence_key("held")), None);
    }

    #[test]
    fn a_value_of_the_ecs_lifetime_outlives_a_reload_and_not_a_restart() {
        let store = Arc::new(Memory::default());
        let written = EC_BOOT;
        mirrors(&store, Some(written), None)
            .value::<NonZeroU32>("cap", Lifetime::Ec)
            .record(THREE, || Ok(()))
            .unwrap();
        let same_boot = EcBoot::from_clocks(500_010, 1_000_010);
        let reloaded =
            mirrors(&store, Some(same_boot), None).value::<NonZeroU32>("cap", Lifetime::Ec);
        assert_eq!(reloaded.current(), Some(THREE));
        let restarted = EC_RESTARTED;
        let reloaded =
            mirrors(&store, Some(restarted), None).value::<NonZeroU32>("cap", Lifetime::Ec);
        assert_eq!(reloaded.current(), None);
    }
}
