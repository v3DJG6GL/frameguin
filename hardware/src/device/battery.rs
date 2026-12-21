//! The battery: the pack the EC's block answers for, the charger that shapes
//! what goes into it, and the mirror for the one limit that cannot be read
//! back.

use std::num::NonZeroU32;
use std::sync::Arc;

use frameguin_contract::{
    BatteryCondition, BatteryControl, BatteryFeature, BatteryInfo, ChargeCurrentLimit,
    ChargeLimiter, DeviceError, DeviceResult, ExtenderState, MIN_CHARGE_LIMIT, NO_CHARGE_LIMIT,
};

use crate::ec::{Charger, Ec, NO_CURRENT_LIMIT_MA, Pack};
use crate::lifetime::Lifetime;
use crate::mirror::{Mirror, Mirrors};
use crate::part::Identity;
use crate::restore::{Restorable, Wanted};

const KEY_CURRENT_LIMIT: &str = "charge_current_limit";
const KEY_CHARGE_LIMIT: &str = "charge_limit";

pub struct Battery {
    pack: Arc<dyn Pack>,
    charger: Arc<dyn Charger>,
    identity: Identity,
    features: Vec<BatteryFeature>,
    /// The cap last written, and nothing while there is none; the EC keeps
    /// it in RAM.
    current_limit: Mirror<NonZeroU32>,
    wanted_charge_limit: Wanted<u8>,
    wanted_current_limit: Wanted<NonZeroU32>,
}

impl Battery {
    /// The pack in the EC's block, if one answers there.
    pub(crate) fn detect(ec: &Arc<Ec>, mirrors: &Mirrors) -> Option<Self> {
        let identity = ec.identity()?;
        Some(Self::new(ec.clone(), ec.clone(), mirrors, identity))
    }

    /// What this battery offers is settled here, once. The condition is
    /// probed by the getter's own read — the only probe here that reaches
    /// the pack rather than the EC, and what it answers for is the I2C
    /// passthrough working, which nothing about a readable block promises.
    /// The current cap needs the command and the pack both: a limit is only
    /// ever expressed as a share of what the pack asks for, and the pack is
    /// what this device's presence already vouches for. The extender is
    /// probed by its getter's own read, and needs the charge limit too:
    /// what it does to the pack is weighed only against the limit's window.
    pub fn new(
        pack: Arc<dyn Pack>,
        charger: Arc<dyn Charger>,
        mirrors: &Mirrors,
        identity: Identity,
    ) -> Self {
        let mut features = Vec::new();
        if pack.condition().is_some() {
            features.push(BatteryFeature::Condition);
        }
        if charger.charge_limit().is_ok() {
            features.push(BatteryFeature::ChargeLimit);
        }
        if charger.charge_current_limit_supported() {
            features.push(BatteryFeature::ChargeCurrentLimit);
        }
        if features.contains(&BatteryFeature::ChargeLimit) && charger.extender().is_ok() {
            features.push(BatteryFeature::Extender);
        }
        if charger.charge_limiter_supported() && charger.charge_limiter().is_ok() {
            features.push(BatteryFeature::ChargeLimiter);
        }
        let current_limit_holder = if charger.current_limit_lifted_on_sleep() {
            Lifetime::HostAwake
        } else {
            Lifetime::Ec
        };
        Self {
            pack,
            charger,
            identity,
            features,
            current_limit: mirrors.value(KEY_CURRENT_LIMIT, current_limit_holder),
            wanted_charge_limit: mirrors.wanted(KEY_CHARGE_LIMIT),
            wanted_current_limit: mirrors.wanted(KEY_CURRENT_LIMIT),
        }
    }

    fn check_charge_limit(percent: u8) -> DeviceResult<()> {
        if (MIN_CHARGE_LIMIT..=NO_CHARGE_LIMIT).contains(&percent) {
            Ok(())
        } else {
            Err(DeviceError::InvalidArgs(format!(
                "charge limit must be {MIN_CHARGE_LIMIT}-{NO_CHARGE_LIMIT}"
            )))
        }
    }

    /// The EC reads the largest current as no limit at all, so a cap of it
    /// would be recorded as one the EC never applies.
    fn check_charge_current_limit(limit: ChargeCurrentLimit) -> DeviceResult<()> {
        if limit.milliamps().map(NonZeroU32::get) == Some(NO_CURRENT_LIMIT_MA) {
            Err(DeviceError::InvalidArgs(
                "the largest current is no limit; send no limit instead".into(),
            ))
        } else {
            Ok(())
        }
    }

    pub(crate) fn identity(&self) -> &Identity {
        &self.identity
    }
}

impl Restorable for Battery {
    async fn remember(&self) -> DeviceResult<()> {
        self.wanted_charge_limit
            .set(Some(&self.charger.charge_limit()?));
        self.wanted_current_limit
            .set(self.current_limit.current().as_ref());
        Ok(())
    }

    /// A write that fails leaves the other still made.
    async fn restore(&self) -> DeviceResult<()> {
        let ceiling = match self.wanted_charge_limit.current() {
            Some(percent) => self.set_charge_limit(percent).await.map(drop),
            None => Ok(()),
        };
        let cap = match self.wanted_current_limit.current() {
            Some(cap) => self
                .set_charge_current_limit(ChargeCurrentLimit::Limit(cap))
                .await
                .map(drop),
            None => Ok(()),
        };
        ceiling.and(cap)
    }
}

impl BatteryControl for Battery {
    /// Spelled apart from the condition below, which fails for a different
    /// reason and says so: a passthrough that stays silent is not an absent
    /// pack, and can happen with one fitted.
    async fn info(&self) -> DeviceResult<BatteryInfo> {
        self.pack
            .info()
            .ok_or_else(|| DeviceError::Failed("no battery present".into()))
    }

    async fn condition(&self) -> DeviceResult<BatteryCondition> {
        self.pack
            .condition()
            .ok_or_else(|| DeviceError::Failed("the battery did not answer".into()))
    }

    async fn features(&self) -> DeviceResult<Vec<BatteryFeature>> {
        Ok(self.features.clone())
    }

    async fn charge_limit(&self) -> DeviceResult<u8> {
        self.charger.charge_limit()
    }

    async fn set_charge_limit(&self, percent: u8) -> DeviceResult<bool> {
        Self::check_charge_limit(percent)?;
        let written = self.charger.charge_limit()? != percent;
        if written {
            self.charger.set_charge_limit(percent)?;
        }
        self.wanted_charge_limit.set(Some(&percent));
        Ok(written)
    }

    async fn charge_current_limit(&self) -> DeviceResult<ChargeCurrentLimit> {
        Ok(self.current_limit.current().into())
    }

    async fn set_charge_current_limit(&self, limit: ChargeCurrentLimit) -> DeviceResult<bool> {
        Self::check_charge_current_limit(limit)?;
        // The mirror holds nothing for a cap written without evidence as
        // much as for no cap.
        let written =
            limit == ChargeCurrentLimit::NoLimit || self.charge_current_limit().await? != limit;
        if written {
            self.current_limit.put(limit.milliamps(), || {
                self.charger.set_charge_current_limit(limit)
            })?;
        }
        self.wanted_current_limit.set(limit.milliamps().as_ref());
        Ok(written)
    }

    async fn extender(&self) -> DeviceResult<ExtenderState> {
        self.charger.extender()
    }

    async fn charge_limiter(&self) -> DeviceResult<ChargeLimiter> {
        self.charger.charge_limiter()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use frameguin_contract::{
        BatteryControl, BatteryFeature, ChargeCurrentLimit, ChargeLimiter, DeviceError,
    };

    use super::{Battery, KEY_CURRENT_LIMIT, Restorable};
    use crate::ec::Pack;
    use crate::lifetime::EcBoot;
    use crate::mirror::{Mirrors, evidence_key};
    use crate::state::Store;
    use crate::testing::{
        EC_BOOT, EC_RESTARTED, EXTENDER, EcCharger, Gauge, HOST_BOOT, HOST_EARLIER, Memory, block,
        cap, mirrors, ready,
    };

    #[allow(
        clippy::struct_excessive_bools,
        reason = "each flag is one probe the stub answers or refuses; every combination is a board"
    )]
    struct Machine {
        condition: bool,
        caps: bool,
        extender: bool,
        limiter: bool,
        refusing: bool,
        ec_boot: Option<EcBoot>,
        host_boot: &'static str,
        lifted_on_sleep: bool,
    }

    const FULL: Machine = Machine {
        condition: true,
        caps: true,
        extender: true,
        limiter: true,
        refusing: false,
        ec_boot: Some(EC_BOOT),
        host_boot: HOST_BOOT,
        lifted_on_sleep: false,
    };

    const LIFTED_ON_SLEEP: Machine = Machine {
        lifted_on_sleep: true,
        ..FULL
    };

    const RESTARTED: Machine = Machine {
        ec_boot: Some(EC_RESTARTED),
        ..FULL
    };

    struct Bench {
        battery: Battery,
        ec: Arc<EcCharger>,
    }

    fn over(machine: &Machine, store: &Arc<Memory>) -> Bench {
        over_mirrors(
            machine,
            &mirrors(store, machine.ec_boot, Some(machine.host_boot)),
        )
    }

    fn restoring(machine: &Machine, store: &Arc<Memory>) -> Bench {
        let mirrors = mirrors(store, machine.ec_boot, Some(machine.host_boot));
        mirrors.restore().set_enabled(true);
        over_mirrors(machine, &mirrors)
    }

    fn over_mirrors(machine: &Machine, mirrors: &Mirrors) -> Bench {
        let pack = Arc::new(Gauge {
            answering: machine.condition,
        });
        let ec = Arc::new(EcCharger {
            caps: machine.caps,
            extender: machine.extender,
            limiter: machine.limiter.then_some(ChargeLimiter::Charger),
            lifted_on_sleep: machine.lifted_on_sleep,
            refusing: machine.refusing,
            ..EcCharger::default()
        });
        let identity = pack.identity().unwrap();
        Bench {
            battery: Battery::new(pack, ec.clone(), mirrors, identity),
            ec,
        }
    }

    #[test]
    fn the_features_are_what_each_probe_answered() {
        let store = Arc::new(Memory::default());
        let full = over(&FULL, &store);
        assert_eq!(
            ready(full.battery.features()),
            Ok(vec![
                BatteryFeature::Condition,
                BatteryFeature::ChargeLimit,
                BatteryFeature::ChargeCurrentLimit,
                BatteryFeature::Extender,
                BatteryFeature::ChargeLimiter
            ])
        );
        let bare = over(
            &Machine {
                condition: false,
                caps: false,
                extender: false,
                limiter: false,
                ..FULL
            },
            &store,
        );
        assert_eq!(
            ready(bare.battery.features()),
            Ok(vec![BatteryFeature::ChargeLimit])
        );
        assert!(ready(bare.battery.condition()).is_err());
        assert!(ready(bare.battery.extender()).is_err());
        assert!(ready(bare.battery.charge_limiter()).is_err());
    }

    #[test]
    fn the_extender_is_read_from_the_charger() {
        let store = Arc::new(Memory::default());
        let Bench { battery, .. } = over(&FULL, &store);
        assert_eq!(ready(battery.extender()), Ok(EXTENDER));
    }

    #[test]
    fn the_limiter_is_read_from_the_charger() {
        let store = Arc::new(Memory::default());
        let Bench { battery, .. } = over(&FULL, &store);
        assert_eq!(ready(battery.charge_limiter()), Ok(ChargeLimiter::Charger));
    }

    #[test]
    fn the_block_and_the_condition_come_from_the_pack() {
        let store = Arc::new(Memory::default());
        let Bench { battery, .. } = over(&FULL, &store);
        assert_eq!(ready(battery.info()), Ok(block()));
        assert_eq!(ready(battery.condition()).map(|c| c.decicelsius), Ok(301));
    }

    #[test]
    fn a_ceiling_is_written_and_read_from_the_charger() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = over(&FULL, &store);
        assert_eq!(ready(battery.set_charge_limit(80)), Ok(true));
        assert_eq!(*ec.limit.lock().unwrap(), 80);
        assert_eq!(ready(battery.charge_limit()), Ok(80));
    }

    #[test]
    fn a_cap_spelling_no_limit_is_refused_before_the_ec_is_asked() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = over(&FULL, &store);
        assert!(matches!(
            ready(battery.set_charge_current_limit(cap(u32::MAX))),
            Err(DeviceError::InvalidArgs(_))
        ));
        assert!(ec.written.lock().unwrap().is_empty());
    }

    #[test]
    fn a_ceiling_off_the_range_is_refused_before_the_charger_is_asked() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = over(&FULL, &store);
        for percent in [19, 101] {
            assert!(matches!(
                ready(battery.set_charge_limit(percent)),
                Err(DeviceError::InvalidArgs(_))
            ));
        }
        assert_eq!(*ec.limit.lock().unwrap(), 100);
    }

    #[test]
    fn a_ceiling_already_in_force_is_left_alone() {
        let store = Arc::new(Memory::default());
        let Bench { battery, .. } = over(&FULL, &store);
        assert_eq!(ready(battery.set_charge_limit(100)), Ok(false));
    }

    #[test]
    fn a_ceiling_found_in_force_is_still_the_one_asked_for() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = restoring(&FULL, &store);
        ready(battery.set_charge_limit(80)).unwrap();
        *ec.limit.lock().unwrap() = 100;
        assert_eq!(ready(battery.set_charge_limit(100)), Ok(false));
        let restarted = over(&RESTARTED, &store);
        ready(restarted.battery.restore()).unwrap();
        assert_eq!(*restarted.ec.limit.lock().unwrap(), 100);
    }

    #[test]
    fn an_empty_store_answers_no_current_limit() {
        let store = Arc::new(Memory::default());
        let Bench { battery, .. } = over(&FULL, &store);
        assert_eq!(
            ready(battery.charge_current_limit()),
            Ok(ChargeCurrentLimit::NoLimit)
        );
    }

    #[test]
    fn a_cap_the_ec_takes_is_mirrored_stored_and_reloaded() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = over(&FULL, &store);
        assert_eq!(
            ready(battery.set_charge_current_limit(cap(1_500))),
            Ok(true)
        );
        assert_eq!(*ec.written.lock().unwrap(), [cap(1_500)]);
        assert_eq!(ready(battery.charge_current_limit()), Ok(cap(1_500)));
        assert_eq!(store.get(KEY_CURRENT_LIMIT).as_deref(), Some("1500"));
        assert!(store.get(&evidence_key(KEY_CURRENT_LIMIT)).is_some());
        let reloaded = over(&FULL, &store);
        assert_eq!(
            ready(reloaded.battery.charge_current_limit()),
            Ok(cap(1_500))
        );
    }

    #[test]
    fn a_cap_the_ec_refuses_leaves_the_mirror_standing() {
        let store = Arc::new(Memory::default());
        let Bench { battery, .. } = over(
            &Machine {
                refusing: true,
                ..FULL
            },
            &store,
        );
        assert!(ready(battery.set_charge_current_limit(cap(1_500))).is_err());
        assert_eq!(
            ready(battery.charge_current_limit()),
            Ok(ChargeCurrentLimit::NoLimit)
        );
        assert_eq!(store.get(KEY_CURRENT_LIMIT), None);
    }

    #[test]
    fn a_cap_already_in_force_is_left_alone() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = over(&FULL, &store);
        assert_eq!(
            ready(battery.set_charge_current_limit(cap(1_500))),
            Ok(true)
        );
        assert_eq!(
            ready(battery.set_charge_current_limit(cap(1_500))),
            Ok(false)
        );
        assert_eq!(*ec.written.lock().unwrap(), [cap(1_500)]);
    }

    #[test]
    fn a_cap_found_lifted_is_still_the_lift_asked_for() {
        let store = Arc::new(Memory::default());
        let first = restoring(&FULL, &store);
        ready(first.battery.set_charge_current_limit(cap(1_500))).unwrap();
        let Bench { battery, ec } = over(&RESTARTED, &store);
        ready(battery.set_charge_current_limit(ChargeCurrentLimit::NoLimit)).unwrap();
        ready(battery.restore()).unwrap();
        assert_eq!(*ec.written.lock().unwrap(), [ChargeCurrentLimit::NoLimit]);
    }

    /// An EC that restarted has dropped the cap, whatever the mirror says.
    #[test]
    fn a_cap_from_another_ec_boot_reads_as_no_limit() {
        let store = Arc::new(Memory::default());
        ready(
            over(&FULL, &store)
                .battery
                .set_charge_current_limit(cap(1_500)),
        )
        .unwrap();
        let Bench { battery, .. } = over(&RESTARTED, &store);
        assert_eq!(
            ready(battery.charge_current_limit()),
            Ok(ChargeCurrentLimit::NoLimit)
        );
    }

    #[test]
    fn a_cap_the_ec_keeps_outlives_the_hosts_boot() {
        let store = Arc::new(Memory::default());
        ready(
            over(&FULL, &store)
                .battery
                .set_charge_current_limit(cap(1_500)),
        )
        .unwrap();
        let Bench { battery, .. } = over(
            &Machine {
                host_boot: HOST_EARLIER,
                ..FULL
            },
            &store,
        );
        assert_eq!(ready(battery.charge_current_limit()), Ok(cap(1_500)));
    }

    #[test]
    fn a_cap_lifted_on_sleep_ends_with_the_hosts_boot() {
        let store = Arc::new(Memory::default());
        ready(
            over(&LIFTED_ON_SLEEP, &store)
                .battery
                .set_charge_current_limit(cap(1_500)),
        )
        .unwrap();
        assert_eq!(
            ready(
                over(&LIFTED_ON_SLEEP, &store)
                    .battery
                    .charge_current_limit()
            ),
            Ok(cap(1_500))
        );
        let Bench { battery, .. } = over(
            &Machine {
                host_boot: HOST_EARLIER,
                ..LIFTED_ON_SLEEP
            },
            &store,
        );
        assert_eq!(
            ready(battery.charge_current_limit()),
            Ok(ChargeCurrentLimit::NoLimit)
        );
    }

    /// A cap the EC will not witness is still written, and forgotten: with
    /// no evidence, nothing could say later whether it still stands.
    #[test]
    fn a_cap_with_no_evidence_is_written_and_not_remembered() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = over(
            &Machine {
                ec_boot: None,
                ..FULL
            },
            &store,
        );
        assert_eq!(
            ready(battery.set_charge_current_limit(cap(1_500))),
            Ok(true)
        );
        assert_eq!(*ec.written.lock().unwrap(), [cap(1_500)]);
        assert_eq!(store.get(KEY_CURRENT_LIMIT), None);
        assert_eq!(
            ready(battery.charge_current_limit()),
            Ok(ChargeCurrentLimit::NoLimit)
        );
    }

    #[test]
    fn a_lift_reaches_the_ec_after_a_cap_with_no_evidence() {
        let store = Arc::new(Memory::default());
        let Bench { battery, ec } = over(
            &Machine {
                ec_boot: None,
                ..FULL
            },
            &store,
        );
        ready(battery.set_charge_current_limit(cap(1_500))).unwrap();
        assert_eq!(
            ready(battery.set_charge_current_limit(ChargeCurrentLimit::NoLimit)),
            Ok(true)
        );
        assert_eq!(
            *ec.written.lock().unwrap(),
            [cap(1_500), ChargeCurrentLimit::NoLimit]
        );
    }

    #[test]
    fn lifting_the_cap_clears_the_mirror_and_the_store() {
        let store = Arc::new(Memory::default());
        let Bench { battery, .. } = over(&FULL, &store);
        ready(battery.set_charge_current_limit(cap(1_500))).unwrap();
        assert_eq!(
            ready(battery.set_charge_current_limit(ChargeCurrentLimit::NoLimit)),
            Ok(true)
        );
        assert_eq!(store.get(KEY_CURRENT_LIMIT), None);
        assert_eq!(store.get(&evidence_key(KEY_CURRENT_LIMIT)), None);
        assert_eq!(
            ready(battery.charge_current_limit()),
            Ok(ChargeCurrentLimit::NoLimit)
        );
    }

    #[test]
    fn the_limits_asked_for_are_written_back_on_a_restore() {
        let store = Arc::new(Memory::default());
        let first = restoring(&FULL, &store);
        ready(first.battery.set_charge_limit(80)).unwrap();
        ready(first.battery.set_charge_current_limit(cap(1_500))).unwrap();
        let Bench { battery, ec } = over(&RESTARTED, &store);
        *ec.limit.lock().unwrap() = 100;
        ready(battery.restore()).unwrap();
        assert_eq!(*ec.limit.lock().unwrap(), 80);
        assert_eq!(*ec.written.lock().unwrap(), [cap(1_500)]);
        assert_eq!(ready(battery.charge_current_limit()), Ok(cap(1_500)));
    }

    #[test]
    fn the_limits_in_force_are_remembered_when_the_switch_goes_on() {
        let store = Arc::new(Memory::default());
        let before = over(&FULL, &store);
        ready(before.battery.set_charge_limit(80)).unwrap();
        ready(before.battery.set_charge_current_limit(cap(1_500))).unwrap();
        let mirrors = mirrors(&store, Some(EC_BOOT), None);
        let Bench { battery, ec } = over_mirrors(&FULL, &mirrors);
        *ec.limit.lock().unwrap() = 80;
        mirrors.restore().set_enabled(true);
        ready(battery.remember()).unwrap();
        let Bench { battery, ec } = over(&RESTARTED, &store);
        ready(battery.restore()).unwrap();
        assert_eq!(*ec.limit.lock().unwrap(), 80);
        assert_eq!(*ec.written.lock().unwrap(), [cap(1_500)]);
    }

    #[test]
    fn a_lifted_cap_is_not_asked_for_again() {
        let store = Arc::new(Memory::default());
        let first = restoring(&FULL, &store);
        ready(first.battery.set_charge_current_limit(cap(1_500))).unwrap();
        ready(
            first
                .battery
                .set_charge_current_limit(ChargeCurrentLimit::NoLimit),
        )
        .unwrap();
        let Bench { battery, ec } = over(&RESTARTED, &store);
        ready(battery.restore()).unwrap();
        assert!(ec.written.lock().unwrap().is_empty());
        assert_eq!(*ec.limit.lock().unwrap(), 100);
    }

    #[test]
    fn a_stored_zero_reads_as_no_limit() {
        let store = Arc::new(Memory::default());
        store.set(KEY_CURRENT_LIMIT, Some("0".into()));
        store.set(&evidence_key(KEY_CURRENT_LIMIT), Some("500000".into()));
        let Bench { battery, .. } = over(&FULL, &store);
        assert_eq!(
            ready(battery.charge_current_limit()),
            Ok(ChargeCurrentLimit::NoLimit)
        );
    }
}
