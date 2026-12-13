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

/// Auto-repeat cadence for the physical volume keys: first repeated step
/// at 300 ms, then every 90 ms while held (the caller releases the button
/// when the level hits a limit).
pub const VOLUME_REPEAT_DELAY: Duration = Duration::from_millis(300);
pub const VOLUME_REPEAT_RATE: Duration = Duration::from_millis(90);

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

    /// Buttons that auto-repeat while held: menu directionals (instance
    /// `delay`/`rate`) and the physical volume keys (fixed
    /// `VOLUME_REPEAT_DELAY`/`VOLUME_REPEAT_RATE` cadence).
    fn is_repeatable_button(button: Button) -> bool {
        button.is_directional() || matches!(button, Button::VolumeUp | Button::VolumeDown)
    }

    fn delay_for(&self, button: Button) -> Duration {
        if matches!(button, Button::VolumeUp | Button::VolumeDown) {
            VOLUME_REPEAT_DELAY
        } else {
            self.delay
        }
    }

    fn rate_for(&self, button: Button) -> Duration {
        if matches!(button, Button::VolumeUp | Button::VolumeDown) {
            VOLUME_REPEAT_RATE
        } else {
            self.rate
        }
    }

    /// Register a press. Returns true when the caller should act immediately.
    pub fn press(&mut self, button: Button, now: Instant) -> bool {
        if !Self::is_repeatable_button(button) {
            return true;
        }
        if self.held == Some(button) {
            return false;
        }
        self.held = Some(button);
        self.next = now + self.delay_for(button);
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
            self.next = now + self.rate_for(button);
            Some(button.action())
        } else {
            None
        }
    }

    /// Next instant at which `tick` may fire (`None` when nothing is held),
    /// so event loops can sleep exactly until the next repeat step.
    pub fn deadline(&self) -> Option<Instant> {
        self.held.map(|_| self.next)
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
    fn volume_press_repeats_after_300ms_every_90ms_until_released() {
        let mut repeat = Repeat::new();
        let now = Instant::now();
        // Pulsación inicial: paso inmediato (lo aplica el llamante).
        assert!(repeat.press(Button::VolumeUp, now));
        // Las repeticiones del SO (evdev/winit) no reactivan el paso ni
        // resetean el retardo inicial.
        assert!(!repeat.press(Button::VolumeUp, now));
        assert_eq!(repeat.deadline(), Some(now + VOLUME_REPEAT_DELAY));
        // Sin paso antes de los 300 ms (la cadencia direccional de 260 ms
        // no aplica al volumen).
        assert_eq!(repeat.tick(now + Duration::from_millis(260)), None);
        assert_eq!(repeat.tick(now + Duration::from_millis(299)), None);
        assert_eq!(
            repeat.tick(now + Duration::from_millis(300)),
            Some(Action::VolumeUp)
        );
        assert_eq!(repeat.deadline(), Some(now + Duration::from_millis(390)));
        assert_eq!(repeat.tick(now + Duration::from_millis(389)), None);
        assert_eq!(
            repeat.tick(now + Duration::from_millis(390)),
            Some(Action::VolumeUp)
        );
        // Al soltar se detiene del todo.
        repeat.release(Button::VolumeUp);
        assert_eq!(repeat.deadline(), None);
        assert_eq!(repeat.tick(now + Duration::from_secs(2)), None);
        // VolDown comparte la misma cadencia.
        assert!(repeat.press(Button::VolumeDown, now));
        assert_eq!(
            repeat.tick(now + Duration::from_millis(300)),
            Some(Action::VolumeDown)
        );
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
