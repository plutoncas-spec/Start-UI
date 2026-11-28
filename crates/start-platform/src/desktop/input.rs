use gilrs::{Axis, Button as PadButton, EventType, Gilrs};
use start_core::Button;
use winit::keyboard::KeyCode;

/// Keyboard mapping for desktop preview.
pub fn map_key(code: KeyCode) -> Option<Button> {
    use KeyCode::*;
    match code {
        ArrowUp => Some(Button::Up),
        ArrowDown => Some(Button::Down),
        ArrowLeft => Some(Button::Left),
        ArrowRight => Some(Button::Right),
        KeyZ | Enter | NumpadEnter => Some(Button::A),
        KeyX | Backspace => Some(Button::B),
        KeyA => Some(Button::X),
        KeyS => Some(Button::Y),
        KeyQ => Some(Button::L1),
        KeyW => Some(Button::R1),
        KeyM | Tab => Some(Button::Menu),
        Space | ShiftRight => Some(Button::Select),
        PageUp | Equal => Some(Button::VolumeUp),
        PageDown | Minus => Some(Button::VolumeDown),
        KeyP | Power => Some(Button::Power),
        // Escape is handled by the desktop window as close-preview.
        _ => None,
    }
}

pub fn map_pad_button(button: PadButton) -> Option<Button> {
    use PadButton as P;
    match button {
        P::DPadUp => Some(Button::Up),
        P::DPadDown => Some(Button::Down),
        P::DPadLeft => Some(Button::Left),
        P::DPadRight => Some(Button::Right),
        P::South => Some(Button::A),
        P::East => Some(Button::B),
        P::North => Some(Button::X),
        P::West => Some(Button::Y),
        P::LeftTrigger | P::LeftTrigger2 => Some(Button::L1),
        P::RightTrigger | P::RightTrigger2 => Some(Button::R1),
        P::Start => Some(Button::Start),
        P::Select => Some(Button::Select),
        P::Mode => Some(Button::Menu),
        _ => None,
    }
}

/// D-pad axis edge detection for controllers that expose it as an axis.
#[derive(Debug, Default)]
pub struct GamepadState {
    dpad_x: i8,
    dpad_y: i8,
}

impl GamepadState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.dpad_x = 0;
        self.dpad_y = 0;
    }
}

/// Drain gilrs events into the shared input queue.
pub fn poll_gamepad(gilrs: &mut Gilrs, state: &mut GamepadState, out: &mut Vec<(Button, bool)>) {
    while let Some(event) = gilrs.next_event() {
        match event.event {
            EventType::ButtonPressed(button, _) => {
                if let Some(mapped) = map_pad_button(button) {
                    out.push((mapped, true));
                }
            }
            EventType::ButtonReleased(button, _) => {
                if let Some(mapped) = map_pad_button(button) {
                    out.push((mapped, false));
                }
            }
            EventType::AxisChanged(axis, value, _) => match axis {
                Axis::DPadX => {
                    let next = axis_edge(value);
                    emit_axis(&mut state.dpad_x, next, Button::Left, Button::Right, out);
                }
                Axis::DPadY => {
                    let next = axis_edge(value);
                    emit_axis(&mut state.dpad_y, next, Button::Down, Button::Up, out);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

fn axis_edge(value: f32) -> i8 {
    if value > 0.5 {
        1
    } else if value < -0.5 {
        -1
    } else {
        0
    }
}

fn emit_axis(
    current: &mut i8,
    next: i8,
    negative: Button,
    positive: Button,
    out: &mut Vec<(Button, bool)>,
) {
    if *current == next {
        return;
    }
    if *current < 0 {
        out.push((negative, false));
    } else if *current > 0 {
        out.push((positive, false));
    }
    if next < 0 {
        out.push((negative, true));
    } else if next > 0 {
        out.push((positive, true));
    }
    *current = next;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_keyboard_controls() {
        assert_eq!(map_key(KeyCode::ArrowUp), Some(Button::Up));
        assert_eq!(map_key(KeyCode::KeyZ), Some(Button::A));
        assert_eq!(map_key(KeyCode::Enter), Some(Button::A));
        assert_eq!(map_key(KeyCode::KeyX), Some(Button::B));
        assert_eq!(map_key(KeyCode::Backspace), Some(Button::B));
        assert_eq!(map_key(KeyCode::KeyA), Some(Button::X));
        assert_eq!(map_key(KeyCode::KeyS), Some(Button::Y));
        assert_eq!(map_key(KeyCode::Space), Some(Button::Select));
        assert_eq!(map_key(KeyCode::ShiftRight), Some(Button::Select));
        assert_eq!(map_key(KeyCode::KeyM), Some(Button::Menu));
        assert_eq!(map_key(KeyCode::Tab), Some(Button::Menu));
        assert_eq!(map_key(KeyCode::PageUp), Some(Button::VolumeUp));
        assert_eq!(map_key(KeyCode::PageDown), Some(Button::VolumeDown));
        assert_eq!(map_key(KeyCode::Equal), Some(Button::VolumeUp));
        assert_eq!(map_key(KeyCode::Minus), Some(Button::VolumeDown));
        assert_eq!(map_key(KeyCode::Escape), None);
        assert_eq!(map_key(KeyCode::KeyP), Some(Button::Power));
        assert_eq!(map_key(KeyCode::Power), Some(Button::Power));
    }

    #[test]
    fn dpad_axis_emits_press_and_release() {
        let mut state = GamepadState::new();
        let mut out = Vec::new();
        emit_axis(&mut state.dpad_x, -1, Button::Left, Button::Right, &mut out);
        assert_eq!(out, vec![(Button::Left, true)]);
        out.clear();
        emit_axis(&mut state.dpad_x, 0, Button::Left, Button::Right, &mut out);
        assert_eq!(out, vec![(Button::Left, false)]);
    }
}
