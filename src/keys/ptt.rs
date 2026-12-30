//! Holds the game's push-to-talk key while friends speak.
use super::{Key, hooks::down_in_windows};
use std::time::{Duration, Instant};

/// How long the local voice already sent to the cable may still reach the game.
const DRAIN: Duration = Duration::from_millis(20);
/// How long the game may still listen after the key is released.
const RELEASE_TAIL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy)]
enum Hold {
    Idle,
    /// Friends speak, the mic is muted, the key is not pressed yet.
    Draining(Instant),
    /// Friends speak and the key is down, by us or by the user.
    Down,
    /// We released the key, the mic is still muted.
    Released(Instant),
}

impl Hold {
    /// Returns the next state and the key event to send (true = press).
    /// `held`: the user physically holds the key. `down`: the game sees it as down.
    fn step(self, speaking: bool, held: bool, down: bool, now: Instant) -> (Self, Option<bool>) {
        match (speaking, self) {
            // The key is the user's: their own release will end it.
            (true, _) if held => (Self::Down, None),
            (false, _) if held => (Self::Idle, None),
            (true, Self::Idle) => (Self::Draining(now), None),
            (true, Self::Draining(since)) if now - since < DRAIN => (self, None),
            // Also presses again after the user's own release of the key.
            (true, _) => (Self::Down, (!down).then_some(true)),
            (false, Self::Down) => (Self::Released(now), Some(false)),
            (false, Self::Released(since)) if now - since < RELEASE_TAIL => (self, None),
            (false, _) => (Self::Idle, None),
        }
    }

    /// While only we hold the key, the user does not know that the game is listening.
    fn mic_open(self, held: bool) -> bool {
        held || matches!(self, Self::Idle)
    }
}

/// Holds the game's push-to-talk key while friends speak.
pub struct Ptt {
    key: Key,
    hold: Hold,
}

impl Ptt {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            hold: Hold::Idle,
        }
    }

    /// Call every few milliseconds. Returns false while the game listens only because of friends.
    pub fn tick(&mut self, friends_speaking: bool, now: Instant) -> bool {
        let held = self.key.held();
        let down = down_in_windows(self.key.0);
        let (next, event) = self.hold.step(friends_speaking, held, down, now);
        // Windows refuses input on the lock screen. Stay in the old state to try again.
        if event.is_none_or(|press| self.key.send(press)) {
            self.hold = next;
        }
        self.hold.mic_open(held)
    }
}

impl Drop for Ptt {
    fn drop(&mut self) {
        if matches!(self.hold, Hold::Down) && !self.key.held() {
            self.key.send(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game's view of the key, driven by the user and by `Hold`.
    struct Game {
        start: Instant,
        hold: Hold,
        held: bool,
        down: bool,
    }

    impl Game {
        fn new() -> Self {
            Self {
                start: Instant::now(),
                hold: Hold::Idle,
                held: false,
                down: false,
            }
        }

        fn user(&mut self, holds: bool) {
            self.held = holds;
            self.down = holds;
        }

        /// Returns the event sent and whether the mic is open.
        fn at(&mut self, ms: u64, speaking: bool) -> (Option<bool>, bool) {
            let now = self.start + Duration::from_millis(ms);
            let (next, event) = self.hold.step(speaking, self.held, self.down, now);
            self.hold = next;
            self.down = event.unwrap_or(self.down);
            (event, self.hold.mic_open(self.held))
        }
    }

    const PRESS: Option<bool> = Some(true);
    const RELEASE: Option<bool> = Some(false);

    #[test]
    fn mutes_then_presses_and_releases_then_opens() {
        let mut game = Game::new();
        assert_eq!(game.at(0, false), (None, true));
        assert_eq!(game.at(5, true), (None, false));
        assert_eq!(game.at(24, true), (None, false));
        assert_eq!(game.at(25, true), (PRESS, false));
        assert_eq!(game.at(30, true), (None, false));
        assert_eq!(game.at(100, false), (RELEASE, false));
        assert_eq!(game.at(149, false), (None, false));
        assert_eq!(game.at(150, false), (None, true));
    }

    #[test]
    fn short_noise_never_presses() {
        let mut game = Game::new();
        assert_eq!(game.at(0, true), (None, false));
        assert_eq!(game.at(10, false), (None, true));
    }

    #[test]
    fn friends_resume_while_the_mic_is_still_muted() {
        let mut game = Game::new();
        game.at(0, true);
        game.at(20, true);
        assert_eq!(game.at(100, false), (RELEASE, false));
        assert_eq!(game.at(110, true), (PRESS, false));
    }

    #[test]
    fn users_own_hold_is_kept_and_replaced_when_it_ends() {
        let mut game = Game::new();
        game.user(true);
        assert_eq!(game.at(0, false), (None, true));
        assert_eq!(game.at(5, true), (None, true));
        assert_eq!(game.at(50, true), (None, true));
        game.user(false);
        assert_eq!(game.at(55, true), (PRESS, false));
        assert_eq!(game.at(60, false), (RELEASE, false));
    }

    #[test]
    fn user_joins_our_hold_and_outlasts_it() {
        let mut game = Game::new();
        game.at(0, true);
        assert_eq!(game.at(20, true), (PRESS, false));
        game.user(true);
        assert_eq!(game.at(25, true), (None, true));
        assert_eq!(game.at(30, false), (None, true));
        game.user(false);
        assert_eq!(game.at(35, false), (None, true));
    }

    #[test]
    fn user_joins_our_hold_and_leaves_first() {
        let mut game = Game::new();
        game.at(0, true);
        game.at(20, true);
        game.user(true);
        assert_eq!(game.at(25, true), (None, true));
        game.user(false);
        assert_eq!(game.at(30, true), (PRESS, false));
    }
}
