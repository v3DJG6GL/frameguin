//! When a fingerprint reader waiting for a finger has the power LED lit or
//! dark, and when a run of that ends, apart from the LED so the schedule is
//! testable without one or a clock.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long each phase of a blink lasts.
pub const PHASE: Duration = Duration::from_millis(250);

/// The longest a run lasts: a prompt left open on a screen nobody is
/// looking at should not keep the button flashing.
pub const CAP: Duration = Duration::from_secs(60);

/// What the reader service says, as the daemon hears it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A reader's properties changed, each None where the signal did not
    /// carry it.
    Reader {
        path: String,
        finger_needed: Option<bool>,
        finger_present: Option<bool>,
    },
    /// The service's name changed owner, so whatever any reader was waiting
    /// for is over.
    Restarted,
    /// The switch moved, which says nothing of the readers but is worth
    /// waking for.
    Switched,
}

/// What the LED is to do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Start,
    Phase(bool),
    End,
}

#[derive(Default, Clone, Copy)]
struct Reader {
    needed: bool,
    present: bool,
}

struct Run {
    since: Instant,
    lit: bool,
    next: Instant,
}

/// The readers' state as their signals left it, and the run it calls for.
#[derive(Default)]
pub struct Schedule {
    readers: BTreeMap<String, Reader>,
    run: Option<Run>,
    /// This wait has had its run, so a run cut short — by the cap, a level
    /// written, a sleep — is not started again until the wait ends.
    spent: bool,
    /// The cap ended this wait's run, which the switch going off and on
    /// again does not undo.
    capped: bool,
}

impl Schedule {
    pub fn hear(&mut self, event: Event) {
        match event {
            Event::Reader {
                path,
                finger_needed,
                finger_present,
            } => {
                let reader = self.readers.entry(path).or_default();
                reader.needed = finger_needed.unwrap_or(reader.needed);
                reader.present = finger_present.unwrap_or(reader.present);
            }
            Event::Restarted => self.readers.clear(),
            Event::Switched => {}
        }
        self.readers
            .retain(|_, reader| reader.needed || reader.present);
        if !self.waiting() {
            self.spent = false;
            self.capped = false;
        }
    }

    /// Asked until it answers None, since one instant can owe a start and
    /// the phase after it.
    pub fn due(&mut self, now: Instant) -> Option<Due> {
        let waiting = self.waiting();
        match &mut self.run {
            None if waiting && !self.spent => {
                self.spent = true;
                self.run = Some(Run {
                    since: now,
                    lit: false,
                    next: now,
                });
                Some(Due::Start)
            }
            Some(run) if !waiting || now >= run.since + CAP => {
                self.capped = waiting;
                self.run = None;
                Some(Due::End)
            }
            Some(run) if now >= run.next => {
                run.lit = !run.lit;
                run.next = now + PHASE;
                Some(Due::Phase(run.lit))
            }
            _ => None,
        }
    }

    /// When [`Schedule::due`] next has something to answer, None while
    /// nothing runs.
    pub fn next(&self) -> Option<Instant> {
        self.run.as_ref().map(|run| run.next.min(run.since + CAP))
    }

    /// The LED's run was ended by something other than this schedule.
    pub fn interrupted(&mut self) {
        self.run = None;
    }

    /// The start just answered was not let through, so the wait is still
    /// owed its run.
    pub fn deferred(&mut self) {
        self.run = None;
        self.spent = false;
    }

    /// The switch is off: no run goes on, and the wait may have one when it
    /// comes back on unless the cap ended the last, since turning it on is
    /// asking for the prompt already waiting.
    pub fn switched_off(&mut self) {
        self.run = None;
        self.spent = self.capped;
    }

    fn waiting(&self) -> bool {
        self.readers
            .values()
            .any(|reader| reader.needed && !reader.present)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{CAP, Due, Event, PHASE, Schedule};

    const READER: &str = "/net/reactivated/Fprint/Device/0";

    fn reader(needed: Option<bool>, present: Option<bool>) -> Event {
        Event::Reader {
            path: READER.into(),
            finger_needed: needed,
            finger_present: present,
        }
    }

    fn all_due(schedule: &mut Schedule, now: Instant) -> Vec<Due> {
        std::iter::from_fn(|| schedule.due(now)).collect()
    }

    #[test]
    fn a_finger_needed_starts_a_run_lit_and_each_phase_turns_it_over() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        assert!(all_due(&mut schedule, t0).is_empty());
        schedule.hear(reader(Some(true), None));
        assert_eq!(all_due(&mut schedule, t0), [Due::Start, Due::Phase(true)]);
        assert_eq!(schedule.next(), Some(t0 + PHASE));
        assert!(all_due(&mut schedule, t0 + PHASE / 2).is_empty());
        assert_eq!(all_due(&mut schedule, t0 + PHASE), [Due::Phase(false)]);
        assert_eq!(all_due(&mut schedule, t0 + PHASE * 2), [Due::Phase(true)]);
    }

    #[test]
    fn a_finger_on_the_reader_ends_the_run_and_lifting_it_starts_another() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), Some(false)));
        all_due(&mut schedule, t0);
        schedule.hear(reader(None, Some(true)));
        assert_eq!(all_due(&mut schedule, t0 + PHASE), [Due::End]);
        assert_eq!(schedule.next(), None);
        schedule.hear(reader(None, Some(false)));
        assert_eq!(
            all_due(&mut schedule, t0 + PHASE * 2),
            [Due::Start, Due::Phase(true)]
        );
    }

    #[test]
    fn a_finger_no_longer_needed_ends_the_run() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        all_due(&mut schedule, t0);
        schedule.hear(reader(Some(false), None));
        assert_eq!(all_due(&mut schedule, t0), [Due::End]);
    }

    #[test]
    fn a_run_ends_at_the_cap_and_waits_for_the_next_prompt() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        all_due(&mut schedule, t0);
        assert_eq!(schedule.next(), Some(t0 + PHASE));
        assert_eq!(all_due(&mut schedule, t0 + CAP), [Due::End]);
        assert!(all_due(&mut schedule, t0 + CAP * 2).is_empty());
        schedule.hear(reader(Some(false), None));
        schedule.hear(reader(Some(true), None));
        assert_eq!(
            all_due(&mut schedule, t0 + CAP * 2),
            [Due::Start, Due::Phase(true)]
        );
    }

    #[test]
    fn the_service_going_away_ends_every_wait() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        all_due(&mut schedule, t0);
        schedule.hear(Event::Restarted);
        assert_eq!(all_due(&mut schedule, t0), [Due::End]);
        assert!(all_due(&mut schedule, t0 + PHASE).is_empty());
    }

    #[test]
    fn a_run_cut_short_elsewhere_is_not_started_again_for_the_same_wait() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        all_due(&mut schedule, t0);
        schedule.interrupted();
        assert!(all_due(&mut schedule, t0 + PHASE).is_empty());
        assert_eq!(schedule.next(), None);
    }

    #[test]
    fn a_start_not_let_through_is_owed_again() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        assert_eq!(schedule.due(t0), Some(Due::Start));
        schedule.deferred();
        assert_eq!(schedule.next(), None);
        assert_eq!(
            all_due(&mut schedule, t0 + PHASE),
            [Due::Start, Due::Phase(true)]
        );
    }

    #[test]
    fn a_wait_the_switch_was_off_for_runs_once_it_is_on() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        all_due(&mut schedule, t0);
        schedule.switched_off();
        assert_eq!(schedule.next(), None);
        assert_eq!(
            all_due(&mut schedule, t0 + PHASE),
            [Due::Start, Due::Phase(true)]
        );
    }

    #[test]
    fn a_wait_the_cap_ended_stays_dark_through_the_switch() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        all_due(&mut schedule, t0);
        all_due(&mut schedule, t0 + CAP);
        schedule.switched_off();
        assert!(all_due(&mut schedule, t0 + CAP * 2).is_empty());
        schedule.hear(reader(Some(false), None));
        schedule.hear(reader(Some(true), None));
        schedule.switched_off();
        assert_eq!(
            all_due(&mut schedule, t0 + CAP * 2),
            [Due::Start, Due::Phase(true)]
        );
    }

    #[test]
    fn one_reader_waiting_is_enough_whatever_another_does() {
        let t0 = Instant::now();
        let mut schedule = Schedule::default();
        schedule.hear(reader(Some(true), None));
        schedule.hear(Event::Reader {
            path: "/net/reactivated/Fprint/Device/1".into(),
            finger_needed: Some(false),
            finger_present: Some(true),
        });
        assert_eq!(
            all_due(&mut schedule, t0 + Duration::from_secs(1)),
            [Due::Start, Due::Phase(true)]
        );
    }
}
