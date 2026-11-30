use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Logical buttons shared by every backend (keyboard, evdev, gamepad).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    X,
    Y,
    L1,
    R1,
    L2,
    R2,
    /// Physical left stick click (`BTN_THUMBL`).
    L3,
    /// Physical right stick click (`BTN_THUMBR`).
    R3,
    Start,
    Select,
    Menu,
    Power,
    VolumeUp,
    VolumeDown,
}

impl Button {
    pub fn action(self) -> Action {
        match self {
            Button::Up => Action::Up,
            Button::Down => Action::Down,
            Button::Left => Action::Left,
            Button::Right => Action::Right,
            Button::A => Action::Confirm,
            Button::B => Action::Back,
            Button::X => Action::X,
            Button::Y => Action::Y,
            Button::L1 | Button::L2 | Button::L3 => Action::L1,
            Button::R1 | Button::R2 | Button::R3 => Action::R1,
            Button::Start => Action::Start,
            Button::Select => Action::Select,
            Button::Menu => Action::Menu,
            Button::VolumeUp => Action::VolumeUp,
            Button::VolumeDown => Action::VolumeDown,
            Button::Power => Action::Quit,
        }
    }

    pub fn is_directional(self) -> bool {
        matches!(
            self,
            Button::Up | Button::Down | Button::Left | Button::Right
        )
    }
}

/// Intent produced by a button press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    Start,
    Select,
    Menu,
    L1,
    R1,
    Quit,
    VolumeUp,
    VolumeDown,
    X,
    Y,
}

/// Key/button auto-repeat with an initial delay.
///
/// The OS repeat rate is ignored so keyboard, gamepad and evdev behave the
/// same way and so the UI only reacts once per physical press.
#[derive(Debug, Clone)]
pub struct Repeat {
    held: Option<Button>,
    next: Instant,
    delay: Duration,
    rate: Duration,
}

impl Default for Repeat {
    fn default() -> Self {
        Self::new()
    }
}

impl Repeat {
    pub fn new() -> Self {
        Self {
            held: None,
            next: Instant::now(),
            delay: Duration::from_millis(260),
            rate: Duration::from_millis(90),
        }
    }

    /// Register a press. Returns true when the caller should act immediately.
    pub fn press(&mut self, button: Button, now: Instant) -> bool {
        if !button.is_directional() {
            return true;
        }
        if self.held == Some(button) {
            return false;
        }
        self.held = Some(button);
        self.next = now + self.delay;
        true
    }

    pub fn release(&mut self, button: Button) {
        if self.held == Some(button) {
            self.held = None;
        }
    }

    pub fn tick(&mut self, now: Instant) -> Option<Action> {
        let button = self.held?;
        if now >= self.next {
            self.next = now + self.rate;
            Some(button.action())
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.held = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_press_is_immediate_then_repeats() {
        let mut repeat = Repeat::new();
        let now = Instant::now();
        assert!(repeat.press(Button::Down, now));
        assert!(!repeat.press(Button::Down, now));
        assert_eq!(repeat.tick(now), None);
        assert_eq!(
            repeat.tick(now + Duration::from_millis(300)),
            Some(Action::Down)
        );
        assert_eq!(repeat.tick(now + Duration::from_millis(300)), None);
        repeat.release(Button::Down);
        assert_eq!(repeat.tick(now + Duration::from_secs(2)), None);
    }

    #[test]
    fn face_buttons_do_not_repeat() {
        let mut repeat = Repeat::new();
        let now = Instant::now();
        assert!(repeat.press(Button::A, now));
        assert!(repeat.press(Button::A, now));
        assert_eq!(repeat.tick(now + Duration::from_secs(1)), None);
    }
}
