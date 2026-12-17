//! Focus mode's timer: a plain session of a chosen length, or pomodoro rounds (25 minutes
//! of focus, then a 5 minute break, a 15 minute break after every fourth round). The
//! person's last choice is kept in `focus.json` in the browser's data folder.

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Minutes of focus in one pomodoro round.
pub const POMODORO_WORK: u32 = 25;
/// The break after a round.
pub const POMODORO_BREAK: u32 = 5;
/// The break after every [`POMODORO_ROUNDS`]th round.
pub const POMODORO_LONG_BREAK: u32 = 15;
pub const POMODORO_ROUNDS: u32 = 4;
/// The shortest and longest plain session the interface offers.
pub const MIN_MINUTES: u32 = 1;
pub const MAX_MINUTES: u32 = 240;

/// How the next session runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// A plain session's length.
    pub minutes: u32,
    /// Pomodoro rounds instead of one plain session.
    pub pomodoro: bool,
}

/// Where a running session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Distracting sites are blocked.
    Focus,
    /// A pomodoro break: nothing is blocked until it ends.
    Break,
}

#[derive(Debug, Clone, Copy)]
struct Session {
    phase: Phase,
    /// When this phase ends.
    until: Instant,
    /// Pomodoro rounds started, counting this one; 1 for a plain session.
    round: u32,
}

pub struct Timer {
    plan: Cell<Plan>,
    session: Cell<Option<Session>>,
    /// Set when a pomodoro phase changes by itself, for the toolbar to say so once.
    news: Cell<Option<Phase>>,
    /// Where the plan is kept; `None` keeps it for this run only (tests).
    file: Option<PathBuf>,
}

impl Timer {
    /// A timer whose plan is the saved one, or a plain session of `default` minutes.
    pub fn load(default: Duration) -> Self {
        let file = platform::data_dir().map(|dir| dir.join("focus.json"));
        let saved = file
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str::<Plan>(&text).ok())
            .map(|plan| Plan {
                minutes: plan.minutes.clamp(MIN_MINUTES, MAX_MINUTES),
                ..plan
            });
        let mut timer = Self::new(default);
        if let Some(plan) = saved {
            timer.plan.set(plan);
        }
        timer.file = file;
        timer
    }

    /// A timer that keeps nothing on disk.
    pub fn new(default: Duration) -> Self {
        let minutes = (default.as_secs().div_ceil(60) as u32).clamp(MIN_MINUTES, MAX_MINUTES);
        Self {
            plan: Cell::new(Plan {
                minutes,
                pomodoro: false,
            }),
            session: Cell::new(None),
            news: Cell::new(None),
            file: None,
        }
    }

    pub fn plan(&self) -> Plan {
        self.plan.get()
    }

    /// Starts a session with the saved plan, unless one is running.
    pub fn start(&self) {
        if self.current().is_none() {
            self.begin(Instant::now());
        }
    }

    /// Starts a new session with `plan`, replacing any running one, and keeps the plan
    /// for next time.
    pub fn start_with(&self, plan: Plan) {
        let plan = Plan {
            minutes: plan.minutes.clamp(MIN_MINUTES, MAX_MINUTES),
            ..plan
        };
        if plan != self.plan.get() {
            self.plan.set(plan);
            self.save();
        }
        self.begin(Instant::now());
    }

    fn begin(&self, now: Instant) {
        let plan = self.plan.get();
        let minutes = if plan.pomodoro {
            POMODORO_WORK
        } else {
            plan.minutes
        };
        self.session.set(Some(Session {
            phase: Phase::Focus,
            until: now + minutes_of(minutes),
            round: 1,
        }));
        self.news.set(None);
        if plan.pomodoro {
            log::info!("Focus: pomodoro started");
        } else {
            log::info!("Focus session started: distracting sites blocked for {minutes} minutes");
        }
    }

    pub fn end(&self) {
        if self.session.take().is_some() {
            log::info!("Focus session ended");
        }
        self.news.set(None);
    }

    /// The running session, moved on to its current pomodoro phase.
    fn current(&self) -> Option<Session> {
        self.current_at(Instant::now())
    }

    fn current_at(&self, now: Instant) -> Option<Session> {
        let mut session = self.session.get()?;
        if now < session.until {
            return Some(session);
        }
        if !self.plan.get().pomodoro {
            self.session.set(None);
            log::info!("Focus session finished");
            return None;
        }
        // Pomodoro: step through every phase that ended, in case the browser slept.
        while now >= session.until {
            session = match session.phase {
                Phase::Focus => {
                    let long = session.round % POMODORO_ROUNDS == 0;
                    let minutes = if long {
                        POMODORO_LONG_BREAK
                    } else {
                        POMODORO_BREAK
                    };
                    Session {
                        phase: Phase::Break,
                        until: session.until + minutes_of(minutes),
                        ..session
                    }
                }
                Phase::Break => Session {
                    phase: Phase::Focus,
                    until: session.until + minutes_of(POMODORO_WORK),
                    round: session.round + 1,
                },
            };
        }
        log::info!(
            "Focus: pomodoro {:?}, round {}",
            session.phase,
            session.round
        );
        self.session.set(Some(session));
        self.news.set(Some(session.phase));
        Some(session)
    }

    /// Time left in the current phase, if a session is running.
    pub fn left(&self) -> Option<Duration> {
        let session = self.current()?;
        Some(session.until.saturating_duration_since(Instant::now()))
    }

    /// Whole minutes left in the current phase, rounded up.
    pub fn minutes_left(&self) -> Option<u32> {
        self.left()
            .map(|left| left.as_secs().div_ceil(60).max(1) as u32)
    }

    pub fn phase(&self) -> Option<Phase> {
        self.current().map(|session| session.phase)
    }

    /// The pomodoro round, while pomodoro runs.
    pub fn round(&self) -> Option<u32> {
        self.plan
            .get()
            .pomodoro
            .then(|| self.current().map(|session| session.round))
            .flatten()
    }

    /// Whether distracting sites are blocked now.
    pub fn blocking(&self) -> bool {
        self.phase() == Some(Phase::Focus)
    }

    /// The phase a pomodoro moved to by itself since last asked, once.
    pub fn take_news(&self) -> Option<Phase> {
        self.current();
        self.news.take()
    }

    fn save(&self) {
        let Some(path) = &self.file else { return };
        let Ok(text) = serde_json::to_string(&self.plan.get()) else {
            return;
        };
        if let Err(error) = std::fs::write(path, text) {
            log::warn!("couldn't save the Focus plan: {error}");
        }
    }
}

fn minutes_of(minutes: u32) -> Duration {
    Duration::from_secs(u64::from(minutes) * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_session_lasts_its_length_and_ends() {
        let timer = Timer::new(Duration::from_secs(50 * 60));
        assert_eq!(timer.plan().minutes, 50);
        timer.start_with(Plan {
            minutes: 15,
            pomodoro: false,
        });
        assert_eq!(timer.minutes_left(), Some(15));
        assert!(timer.blocking());
        let now = Instant::now();
        assert!(timer.current_at(now + minutes_of(16)).is_none());
        assert!(!timer.blocking());
    }

    #[test]
    fn lengths_are_kept_in_range() {
        let timer = Timer::new(Duration::from_secs(60));
        timer.start_with(Plan {
            minutes: 100_000,
            pomodoro: false,
        });
        assert_eq!(timer.plan().minutes, MAX_MINUTES);
        timer.start_with(Plan {
            minutes: 0,
            pomodoro: false,
        });
        assert_eq!(timer.plan().minutes, MIN_MINUTES);
    }

    #[test]
    fn pomodoro_alternates_focus_and_breaks_with_a_long_one_after_four() {
        let timer = Timer::new(Duration::from_secs(60));
        timer.start_with(Plan {
            minutes: 30,
            pomodoro: true,
        });
        let start = Instant::now();
        timer.begin(start);
        assert_eq!(timer.minutes_left(), Some(POMODORO_WORK));
        assert_eq!(timer.round(), Some(1));
        // Just after the first round: a short break, nothing blocked.
        let s = timer
            .current_at(start + minutes_of(25) + Duration::from_secs(1))
            .unwrap();
        assert_eq!((s.phase, s.round), (Phase::Break, 1));
        assert_eq!(s.until, start + minutes_of(30));
        assert_eq!(timer.news.take(), Some(Phase::Break));
        // Round two starts when the break ends.
        let s = timer.current_at(start + minutes_of(31)).unwrap();
        assert_eq!((s.phase, s.round), (Phase::Focus, 2));
        // After the fourth round, the long break: 4 rounds and 3 short breaks in.
        let fourth_ends = start + minutes_of(4 * 25 + 3 * 5);
        let s = timer
            .current_at(fourth_ends + Duration::from_secs(1))
            .unwrap();
        assert_eq!((s.phase, s.round), (Phase::Break, 4));
        assert_eq!(s.until, fourth_ends + minutes_of(POMODORO_LONG_BREAK));
        timer.end();
        assert!(timer.phase().is_none());
    }
}
