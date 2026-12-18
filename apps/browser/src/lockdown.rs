//! Focus lockdown: once someone locks themselves into a Focus session, the window fills
//! the screen with no way out but a set key sequence followed by their password (or
//! Windows Hello, Touch ID). Someone mashing keys to get out is shown the sequence.
//!
//! This file only reads key presses; the window, the system keys and the password
//! prompt are handled by the app and the `platform` crate.

use std::time::{Duration, Instant};

/// The letters typed while holding Ctrl and Shift (Command and Shift on the Mac).
pub const SEQUENCE: &str = "UNLOCK";
/// How the sequence is told to people, for each system.
pub fn sequence_text() -> &'static str {
    if cfg!(target_os = "macos") {
        "Hold \u{2318} Command and \u{21E7} Shift, then type U N L O C K"
    } else {
        "Hold Ctrl and Shift, then type U N L O C K"
    }
}

/// Tries at getting out this close together count as mashing keys.
const MASH_WINDOW: Duration = Duration::from_secs(5);
/// How many tries in [`MASH_WINDOW`] show the way out.
const MASH_TRIES: usize = 5;

/// One key going down, as the system reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Press {
    /// A letter in upper case, or a key's name (`Escape`, `F4`, `Tab`, `Meta`, `Other`).
    pub key: String,
    /// Ctrl, or Command on the Mac.
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// The system key was swallowed (Alt+Tab, the Windows key, Command+Q).
    pub blocked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// An ordinary key, or nothing to do.
    Nothing,
    /// The sequence is under way: this many letters typed right.
    Progress(usize),
    /// The whole sequence was typed: ask for the password.
    Unlock,
    /// Someone is mashing keys to get out: show them the sequence.
    ShowWay,
}

#[derive(Debug, Default)]
pub struct Lockdown {
    progress: usize,
    tries: Vec<Instant>,
    /// The password prompt is up.
    pub verifying: bool,
    /// The way out is showing, since when.
    pub way_shown: Option<Instant>,
}

impl Lockdown {
    /// Lockdown lasts while Focus blocks sites: to the end of a plain session, or of
    /// a pomodoro work round (a break lets people out).
    pub fn new() -> Self {
        Self::default()
    }

    /// How many letters of the sequence have been typed right so far.
    pub fn progress(&self) -> usize {
        self.progress
    }

    /// A try at leaving that isn't the sequence: a swallowed system key, a close.
    pub fn tried_to_leave(&mut self, now: Instant) -> Outcome {
        self.tries
            .retain(|at| now.duration_since(*at) < MASH_WINDOW);
        self.tries.push(now);
        if self.tries.len() >= MASH_TRIES {
            self.tries.clear();
            self.way_shown = Some(now);
            return Outcome::ShowWay;
        }
        Outcome::Nothing
    }

    /// Reads one key press.
    pub fn key(&mut self, press: &Press, now: Instant) -> Outcome {
        let modifier = matches!(press.key.as_str(), "Control" | "Shift" | "Alt" | "Command");
        if modifier {
            return Outcome::Nothing;
        }
        let letter = press.key.len() == 1 && press.key.as_bytes()[0].is_ascii_alphabetic();
        if letter && press.ctrl && press.shift && !press.alt {
            let typed = press.key.as_bytes()[0].to_ascii_uppercase();
            let want = SEQUENCE.as_bytes();
            if typed == want[self.progress] {
                self.progress += 1;
                if self.progress == want.len() {
                    self.progress = 0;
                    self.tries.clear();
                    return Outcome::Unlock;
                }
                return Outcome::Progress(self.progress);
            }
            self.progress = usize::from(typed == want[0]);
            return self.tried_to_leave(now);
        }
        // Plain typing (and Shift for capitals) is work, not a try at leaving.
        let plain = !press.ctrl && !press.alt && !press.blocked;
        let leaving_key = matches!(press.key.as_str(), "Escape" | "Meta" | "F4" | "F11");
        if plain && !leaving_key {
            return Outcome::Nothing;
        }
        self.progress = 0;
        // Ctrl with ordinary keys (copy, paste) is work; Ctrl+W, Ctrl+Q and Ctrl+Tab
        // are tries at leaving.
        let counts = press.blocked
            || leaving_key
            || press.alt
            || (press.ctrl && matches!(press.key.as_str(), "W" | "Q" | "Tab"));
        if counts {
            return self.tried_to_leave(now);
        }
        Outcome::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: &str, ctrl: bool, shift: bool) -> Press {
        Press {
            key: key.into(),
            ctrl,
            shift,
            alt: false,
            blocked: false,
        }
    }

    #[test]
    fn the_sequence_unlocks() {
        let now = Instant::now();
        let mut lock = Lockdown::new();
        let mut last = Outcome::Nothing;
        for letter in "UNLOCK".chars() {
            assert_eq!(lock.key(&press("Shift", true, true), now), Outcome::Nothing);
            last = lock.key(&press(&letter.to_string(), true, true), now);
        }
        assert_eq!(last, Outcome::Unlock);
        assert_eq!(lock.progress(), 0);
    }

    #[test]
    fn a_wrong_letter_starts_over() {
        let now = Instant::now();
        let mut lock = Lockdown::new();
        lock.key(&press("U", true, true), now);
        lock.key(&press("N", true, true), now);
        lock.key(&press("X", true, true), now);
        assert_eq!(lock.progress(), 0);
        lock.key(&press("U", true, true), now);
        assert_eq!(lock.progress(), 1);
        // Without Shift held it isn't the sequence.
        lock.key(&press("N", true, false), now);
        assert_eq!(lock.progress(), 0);
    }

    #[test]
    fn typing_is_not_trying_to_leave() {
        let now = Instant::now();
        let mut lock = Lockdown::new();
        for key in ["H", "E", "L", "L", "O", "Other", "Other"] {
            assert_eq!(lock.key(&press(key, false, false), now), Outcome::Nothing);
        }
        for key in ["C", "V", "Z"] {
            assert_eq!(lock.key(&press(key, true, false), now), Outcome::Nothing);
        }
    }

    #[test]
    fn mashing_keys_shows_the_way_out() {
        let now = Instant::now();
        let mut lock = Lockdown::new();
        let mut shown = false;
        for _ in 0..5 {
            shown |= lock.key(&press("Escape", false, false), now) == Outcome::ShowWay;
        }
        assert!(shown);
        // Spread out, the same tries don't.
        let mut lock = Lockdown::new();
        for n in 0..10 {
            let at = now + Duration::from_secs(n * 3);
            assert_ne!(
                lock.key(&press("Escape", false, false), at),
                Outcome::ShowWay
            );
        }
        // Swallowed system keys count.
        let mut lock = Lockdown::new();
        let tab = Press {
            key: "Tab".into(),
            ctrl: false,
            shift: false,
            alt: true,
            blocked: true,
        };
        let outcomes: Vec<_> = (0..5).map(|_| lock.key(&tab, now)).collect();
        assert_eq!(outcomes.last(), Some(&Outcome::ShowWay));
    }
}
