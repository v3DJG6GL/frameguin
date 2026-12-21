//! What limits the charge rate, held steady from one reading to the next.

use frameguin_contract::{BatteryInfo, ChargeFlow, ChargeLimiter};

/// The readings in a row that have to agree before what limits the rate is
/// shown or changed. One alone can catch the pack's request, the charger's
/// setting and the current out of step, and a supply that just keeps up
/// moves across the rule's threshold from one reading to the next.
const AGREEING: u8 = 3;

/// The limiter to show, over the readings so far.
#[derive(Default)]
pub struct Settled {
    shown: Option<ChargeLimiter>,
    /// The last limiter read, and its readings in a row.
    run: Option<(ChargeLimiter, u8)>,
}

impl Settled {
    /// Takes one reading and answers with the limiter to show, None while the
    /// pack rests or has no charger, or nothing has settled since. A pack
    /// draining on a charger is limited by it, whatever `reading` holds, so a
    /// load that swings the current across zero keeps its limiter. A `reading`
    /// of None on a charging pack is one that missed and changes nothing.
    pub fn take(
        &mut self,
        info: &BatteryInfo,
        reading: Option<ChargeLimiter>,
    ) -> Option<ChargeLimiter> {
        let reading = match info.state.flow {
            ChargeFlow::Charging => reading,
            ChargeFlow::Discharging if info.charger_connected => Some(ChargeLimiter::Charger),
            ChargeFlow::Discharging | ChargeFlow::Idle => {
                *self = Self::default();
                return None;
            }
        };
        let Some(reading) = reading else {
            return self.shown;
        };
        let agreeing = match self.run {
            Some((last, agreeing)) if last == reading => agreeing.saturating_add(1),
            _ => 1,
        };
        self.run = Some((reading, agreeing));
        if agreeing >= AGREEING {
            self.shown = Some(reading);
        }
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use frameguin_contract::ChargeFlow::{Charging, Discharging, Idle};
    use frameguin_contract::ChargeLimiter::{self, Battery, Charger, Unclear};
    use frameguin_contract::{BatteryInfo, ChargeFlow};

    use super::Settled;
    use crate::testing::block;

    fn plugged_in(flow: ChargeFlow) -> BatteryInfo {
        let mut info = block();
        info.state.flow = flow;
        info
    }

    fn unplugged() -> BatteryInfo {
        BatteryInfo {
            charger_connected: false,
            ..plugged_in(Discharging)
        }
    }

    fn charging(settled: &mut Settled, reading: ChargeLimiter) -> Option<ChargeLimiter> {
        settled.take(&plugged_in(Charging), Some(reading))
    }

    fn draining(settled: &mut Settled) -> Option<ChargeLimiter> {
        settled.take(&plugged_in(Discharging), None)
    }

    fn settled_on(limiter: ChargeLimiter) -> Settled {
        let mut settled = Settled::default();
        for _ in 0..3 {
            charging(&mut settled, limiter);
        }
        settled
    }

    #[test]
    fn the_third_reading_in_a_row_settles_the_first_limiter() {
        let mut settled = Settled::default();
        assert_eq!(charging(&mut settled, Charger), None);
        assert_eq!(charging(&mut settled, Charger), None);
        assert_eq!(charging(&mut settled, Charger), Some(Charger));
    }

    #[test]
    fn a_limiter_that_alternates_with_another_does_not_replace_it() {
        let mut settled = settled_on(Charger);
        for reading in [
            Battery, Battery, Charger, Battery, Unclear, Battery, Battery,
        ] {
            assert_eq!(charging(&mut settled, reading), Some(Charger));
        }
        assert_eq!(charging(&mut settled, Battery), Some(Battery));
    }

    #[test]
    fn a_missed_reading_changes_nothing() {
        let mut settled = settled_on(Charger);
        assert_eq!(charging(&mut settled, Battery), Some(Charger));
        assert_eq!(charging(&mut settled, Battery), Some(Charger));
        assert_eq!(settled.take(&plugged_in(Charging), None), Some(Charger));
        assert_eq!(charging(&mut settled, Battery), Some(Battery));
    }

    #[test]
    fn a_pack_draining_on_a_charger_settles_on_the_charger() {
        let mut settled = settled_on(Battery);
        assert_eq!(draining(&mut settled), Some(Battery));
        assert_eq!(draining(&mut settled), Some(Battery));
        assert_eq!(draining(&mut settled), Some(Charger));
    }

    #[test]
    fn a_weak_charger_stays_the_limit_while_the_current_swings_across_zero() {
        let mut settled = Settled::default();
        assert_eq!(charging(&mut settled, Charger), None);
        assert_eq!(draining(&mut settled), None);
        for _ in 0..3 {
            assert_eq!(charging(&mut settled, Charger), Some(Charger));
            assert_eq!(draining(&mut settled), Some(Charger));
        }
    }

    #[test]
    fn a_pack_at_rest_or_off_its_charger_starts_over() {
        for stopped in [plugged_in(Idle), unplugged()] {
            let mut settled = settled_on(Charger);
            assert_eq!(settled.take(&stopped, Some(Charger)), None);
            assert_eq!(charging(&mut settled, Charger), None);
        }
    }
}
