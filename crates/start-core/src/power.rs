//! Shared timing for the Power button and the Power Off countdown.
//!
//! Both `start-app` and `start-player` use these helpers so a short Power tap,
//! the 1.5 s hold and the five-second Power Off countdown behave identically
//! in the launcher and in the in-game menu.

use std::time::{Duration, Instant};

/// Hold needed to open the Power screen instead of suspending.
pub const POWER_HOLD: Duration = Duration::from_millis(1500);

/// Hold needed to toggle the stats-card contextual panel in game lists
/// (long-press of `Start`). Short `Start` presses stay reserved no-ops.
pub const START_HOLD: Duration = Duration::from_millis(600);

/// Window after a real wake where the `Power` release (and any buffered
/// echo) must not open the Power screen or suspend again.
pub const POWER_RELEASE_GUARD: Duration = Duration::from_millis(1000);

/// True while the wake guard is active. `resume_tick` is set by the backend
/// only after the hardware has been restored.
pub fn in_resume_guard(resume_tick: Option<Instant>, now: Instant) -> bool {
    resume_tick.is_some_and(|tick| now.saturating_duration_since(tick) < POWER_RELEASE_GUARD)
}

/// Seconds shown by the Power Off countdown (`5`, `4`, `3`, `2`, `1`).
pub const POWER_OFF_COUNTDOWN_SECS: u8 = 5;

/// Selection of the shared Power screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerChoice {
    PowerOff,
    Reset,
}

impl PowerChoice {
    pub fn from_index(index: usize) -> Self {
        if index == 0 {
            Self::PowerOff
        } else {
            Self::Reset
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::PowerOff => 0,
            Self::Reset => 1,
        }
    }
}

/// Wrap Up/Down over the two Power screen options.
pub fn move_selection(current: usize, up: bool, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let delta = if up { count - 1 } else { 1 };
    (current.min(count - 1) + delta) % count
}

/// Deadline used while `Power Off` is focused. `Reset` has no countdown.
pub fn countdown_for(choice: PowerChoice, now: Instant) -> Option<Instant> {
    match choice {
        PowerChoice::PowerOff => {
            Some(now + Duration::from_secs(u64::from(POWER_OFF_COUNTDOWN_SECS)))
        }
        PowerChoice::Reset => None,
    }
}

/// Seconds to draw (`1..=5`), or `0` once the deadline has been reached.
/// `0` also means "no countdown visible" when the deadline is `None`.
pub fn countdown_seconds(deadline: Option<Instant>, now: Instant) -> u8 {
    let Some(deadline) = deadline else { return 0 };
    if now >= deadline {
        return 0;
    }
    let left = deadline.duration_since(now).as_secs_f64().ceil();
    (left as u8).clamp(1, POWER_OFF_COUNTDOWN_SECS)
}

/// Short Power release: suspend instead of returning to the main screen.
pub fn is_short_power_release(
    held_since: Option<Instant>,
    now: Instant,
    modal_triggered: bool,
) -> bool {
    !modal_triggered && held_since.is_some_and(|since| now.duration_since(since) < POWER_HOLD)
}

/// The hold is checked every frame, so it does not depend on a key repeat or
/// on the button being released.
pub fn hold_reached(held_since: Option<Instant>, now: Instant) -> bool {
    held_since.is_some_and(|since| now.duration_since(since) >= POWER_HOLD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_hold_is_one_and_a_half_seconds() {
        assert_eq!(POWER_HOLD, Duration::from_millis(1500));
        assert_eq!(POWER_OFF_COUNTDOWN_SECS, 5);
        assert_eq!(POWER_RELEASE_GUARD, Duration::from_millis(1000));
    }

    #[test]
    fn resume_guard_ignores_power_events_for_one_second() {
        let t0 = Instant::now();
        assert!(in_resume_guard(Some(t0), t0));
        assert!(in_resume_guard(Some(t0), t0 + Duration::from_millis(999)));
        assert!(!in_resume_guard(Some(t0), t0 + POWER_RELEASE_GUARD));
        assert!(!in_resume_guard(None, t0));
    }

    #[test]
    fn short_power_release_suspends_but_the_hold_opens_the_screen() {
        let t0 = Instant::now();
        assert!(is_short_power_release(
            Some(t0),
            t0 + Duration::from_millis(1499),
            false
        ));
        assert!(!is_short_power_release(Some(t0), t0 + POWER_HOLD, false));
        assert!(!is_short_power_release(
            Some(t0),
            t0 + Duration::from_millis(10),
            true
        ));
        assert!(!is_short_power_release(None, t0, false));
        assert!(!hold_reached(
            Some(t0),
            t0 + POWER_HOLD - Duration::from_millis(1)
        ));
        assert!(hold_reached(Some(t0), t0 + POWER_HOLD));
    }

    #[test]
    fn power_off_countdown_stops_on_reset_and_restarts_on_power_off() {
        let t0 = Instant::now();
        let mut deadline = countdown_for(PowerChoice::PowerOff, t0);
        assert_eq!(countdown_seconds(deadline, t0), 5);
        assert_eq!(countdown_seconds(deadline, t0 + Duration::from_secs(1)), 4);
        assert_eq!(countdown_seconds(deadline, t0 + Duration::from_secs(4)), 1);
        assert_eq!(countdown_seconds(deadline, t0 + Duration::from_secs(5)), 0);

        // Moving to Reset stops and hides it immediately.
        deadline = countdown_for(PowerChoice::Reset, t0 + Duration::from_secs(2));
        assert_eq!(deadline, None);
        assert_eq!(countdown_seconds(deadline, t0 + Duration::from_secs(2)), 0);

        // Coming back to Power Off restarts a fresh five seconds.
        let back = t0 + Duration::from_secs(3);
        deadline = countdown_for(PowerChoice::PowerOff, back);
        assert_eq!(countdown_seconds(deadline, back), 5);
        assert_eq!(
            countdown_seconds(deadline, back + Duration::from_secs(4)),
            1
        );
        assert_eq!(
            countdown_seconds(deadline, back + Duration::from_secs(5)),
            0
        );
    }

    #[test]
    fn power_screen_selection_wraps_between_the_two_options() {
        assert_eq!(move_selection(0, false, 2), 1);
        assert_eq!(move_selection(1, false, 2), 0);
        assert_eq!(move_selection(0, true, 2), 1);
        assert_eq!(move_selection(1, true, 2), 0);
        assert_eq!(PowerChoice::from_index(0), PowerChoice::PowerOff);
        assert_eq!(PowerChoice::from_index(1), PowerChoice::Reset);
        assert_eq!(PowerChoice::Reset.index(), 1);
    }
}
