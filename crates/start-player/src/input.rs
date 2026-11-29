//! Entrada `evdev` exclusiva del player, construida sobre el lector de Start-UI.
//!
//! La tabla de códigos de la RG34XX vive en `start-platform`; aquí sólo se
//! traduce `start_core::Button` a `RETRO_DEVICE_JOYPAD` y se gestionan los
//! botones de sistema (Menú, VOL+, VOL-, Power).

use start_core::input::Button;
use start_platform::device::evdev::EvdevInput;

use crate::core::ButtonMask;

pub use start_core::input::Button as PadButton;

/// Volumen del sistema H700, 0..20, igual que `start_platform::Hal`.
pub const DEFAULT_VOLUME: u8 = 12;
pub const MAX_VOLUME: u8 = 20;

/// Eventos de sistema que no pertenecen al pad libretro.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hotkeys {
    pub menu: bool,
    /// Flanco de subida de Menú: alterna el menú in-game.
    pub menu_toggle: bool,
    pub volume_up: bool,
    pub volume_down: bool,
    pub power: bool,
}

/// Traducción a los bits `RETRO_DEVICE_ID_JOYPAD_*`.
pub fn retro_mask(button: Button) -> ButtonMask {
    retro_mask_for(button, button)
}

/// Aplica una reasignación: `physical` es el botón pulsado en la consola y
/// `logical` es el ID RETRO_DEVICE_JOYPAD que se entrega al core.
pub fn retro_mask_for(physical: Button, logical: Button) -> ButtonMask {
    match physical {
        Button::Menu | Button::VolumeUp | Button::VolumeDown | Button::Power => {
            ButtonMask::default()
        }
        _ => match logical {
            Button::Up => ButtonMask::UP,
            Button::Down => ButtonMask::DOWN,
            Button::Left => ButtonMask::LEFT,
            Button::Right => ButtonMask::RIGHT,
            Button::A => ButtonMask::A,
            Button::B => ButtonMask::B,
            Button::X => ButtonMask::X,
            Button::Y => ButtonMask::Y,
            Button::L1 => ButtonMask::L,
            Button::R1 => ButtonMask::R,
            Button::L2 => ButtonMask::L2,
            Button::R2 => ButtonMask::R2,
            Button::Select => ButtonMask::SELECT,
            Button::Start => ButtonMask::START,
            Button::Menu | Button::VolumeUp | Button::VolumeDown | Button::Power => {
                ButtonMask::default()
            }
        },
    }
}

pub fn button_name(button: Button) -> &'static str {
    match button {
        Button::Up => "Up",
        Button::Down => "Down",
        Button::Left => "Left",
        Button::Right => "Right",
        Button::A => "A",
        Button::B => "B",
        Button::X => "X",
        Button::Y => "Y",
        Button::L1 => "L1",
        Button::R1 => "R1",
        Button::L2 => "L2",
        Button::R2 => "R2",
        Button::Start => "Start",
        Button::Select => "Select",
        Button::Menu => "Menu",
        Button::Power => "Power",
        Button::VolumeUp => "Vol+",
        Button::VolumeDown => "Vol-",
    }
}

/// Pad libretro con estado propio, sin depender del bucle del menú.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    pub physical: Button,
    pub logical: Button,
}

pub const DEFAULT_MAPPINGS: [Mapping; 14] = [
    Mapping {
        physical: Button::A,
        logical: Button::A,
    },
    Mapping {
        physical: Button::B,
        logical: Button::B,
    },
    Mapping {
        physical: Button::X,
        logical: Button::X,
    },
    Mapping {
        physical: Button::Y,
        logical: Button::Y,
    },
    Mapping {
        physical: Button::L1,
        logical: Button::L1,
    },
    Mapping {
        physical: Button::R1,
        logical: Button::R1,
    },
    Mapping {
        physical: Button::L2,
        logical: Button::L2,
    },
    Mapping {
        physical: Button::R2,
        logical: Button::R2,
    },
    Mapping {
        physical: Button::Start,
        logical: Button::Start,
    },
    Mapping {
        physical: Button::Select,
        logical: Button::Select,
    },
    Mapping {
        physical: Button::Up,
        logical: Button::Up,
    },
    Mapping {
        physical: Button::Down,
        logical: Button::Down,
    },
    Mapping {
        physical: Button::Left,
        logical: Button::Left,
    },
    Mapping {
        physical: Button::Right,
        logical: Button::Right,
    },
];

fn read_system_volume() -> Result<u8, String> {
    // Native ALSA mixer read; no `amixer` subprocess and no text parsing.
    start_platform::system_volume()
        .map(|level| level.min(MAX_VOLUME))
        .ok_or_else(|| "lineout volume is not available".to_string())
}

pub struct Pad {
    devices: EvdevInput,
    samples: Vec<(Button, bool)>,
    mask: ButtonMask,
    hotkeys: Hotkeys,
    volume: u8,
    mappings: [Button; 14],
}

impl Pad {
    /// Abre todos los dispositivos relevantes y siembra el estado con las
    /// teclas ya pulsadas (`EVIOCGKEY`), para no heredar botones "pegados".
    pub fn open() -> Self {
        let devices = match EvdevInput::open() {
            Ok(devices) => devices,
            Err(error) => {
                eprintln!("start-player: evdev: {error}");
                EvdevInput::empty()
            }
        };
        Self::from_devices(devices)
    }

    fn from_devices(devices: EvdevInput) -> Self {
        let mut pad = Self {
            devices,
            samples: Vec::new(),
            mask: ButtonMask::default(),
            hotkeys: Hotkeys::default(),
            volume: DEFAULT_VOLUME,
            mappings: DEFAULT_MAPPINGS.map(|m| m.logical),
        };
        for button in pad.devices.pressed_keys() {
            pad.apply(button, true);
        }
        pad.hotkeys.menu_toggle = false;
        pad
    }

    /// Sin dispositivos: útil para pruebas y para ejecuciones headless.
    pub fn empty() -> Self {
        Self::from_devices(EvdevInput::empty())
    }

    fn mapping_index(physical: Button) -> Option<usize> {
        DEFAULT_MAPPINGS.iter().position(|m| m.physical == physical)
    }

    pub fn mappings(&self) -> &[Button; 14] {
        &self.mappings
    }

    pub fn set_mappings(&mut self, mappings: [Button; 14]) {
        self.mappings = mappings;
        self.mask = ButtonMask::default();
    }

    pub fn reset_mappings(&mut self) {
        self.mappings = DEFAULT_MAPPINGS.map(|m| m.logical);
        self.mask = ButtonMask::default();
    }

    pub fn logical_for(&self, physical: Button) -> Button {
        Self::mapping_index(physical)
            .map(|idx| self.mappings[idx])
            .unwrap_or(physical)
    }

    fn apply(&mut self, button: Button, down: bool) {
        match button {
            Button::Menu => {
                self.hotkeys.menu_toggle = down && !self.hotkeys.menu;
                self.hotkeys.menu = down;
            }
            Button::VolumeUp => {
                self.hotkeys.volume_up = down;
                if down {
                    self.adjust_volume(1);
                }
            }
            Button::VolumeDown => {
                self.hotkeys.volume_down = down;
                if down {
                    self.adjust_volume(-1);
                }
            }
            Button::Power => self.hotkeys.power = down,
            other => {
                let logical = self.logical_for(other);
                let bit = retro_mask_for(other, logical);
                if down {
                    self.mask = self.mask.with(bit);
                } else {
                    self.mask = ButtonMask(self.mask.0 & !bit.0);
                }
            }
        }
    }

    fn adjust_volume(&mut self, delta: i8) {
        let next =
            (i16::from(self.volume) + i16::from(delta)).clamp(0, i16::from(MAX_VOLUME)) as u8;
        if next == self.volume {
            return;
        }
        let _ = start_platform::set_system_volume(next);
        self.volume = next;
    }

    pub fn sync_volume(&mut self) {
        if let Ok(vol) = read_system_volume() {
            self.volume = vol.min(MAX_VOLUME);
        }
    }

    pub fn set_volume(&mut self, volume: u8) {
        let next = volume.min(MAX_VOLUME);
        self.volume = next;
    }

    /// Drena los eventos pendientes y devuelve los cambios de sistema.
    pub fn poll(&mut self) -> Hotkeys {
        self.hotkeys.menu_toggle = false;
        self.devices.poll(&mut self.samples);
        for index in 0..self.samples.len() {
            let (button, down) = self.samples[index];
            self.apply(button, down);
        }
        self.hotkeys
    }

    /// Eventos `(botón, pulsado)` del último `poll`, en orden.
    pub fn events(&self) -> &[(Button, bool)] {
        &self.samples
    }

    /// Inyecta un evento externo (útil cuando otro módulo posee el evdev).
    pub fn apply_event(&mut self, button: Button, down: bool) {
        self.apply(button, down);
    }

    /// Quita las direcciones de la máscara cuando `M` pasa a ser modificador.
    /// Así el core no sigue moviéndose si el D-pad ya estaba pulsado.
    pub fn clear_directionals(&mut self) {
        for button in [Button::Up, Button::Down, Button::Left, Button::Right] {
            let bit = retro_mask_for(button, self.logical_for(button));
            self.mask = ButtonMask(self.mask.0 & !bit.0);
        }
    }

    /// Máscara actual de `RETRO_DEVICE_JOYPAD` para el puerto 0.
    pub fn mask(&self) -> ButtonMask {
        self.mask
    }

    pub fn hotkeys(&self) -> Hotkeys {
        self.hotkeys
    }

    pub fn volume(&self) -> u8 {
        self.volume
    }

    /// Limpieza al abrir/cerrar el menú in-game: evita botones sostenidos.
    pub fn clear(&mut self) {
        self.mask = ButtonMask::default();
        self.hotkeys = Hotkeys::default();
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_platform::device::evdev::map_key;

    #[test]
    fn maps_every_retro_button() {
        assert_eq!(retro_mask(Button::A), ButtonMask::A);
        assert_eq!(retro_mask(Button::B), ButtonMask::B);
        assert_eq!(retro_mask(Button::X), ButtonMask::X);
        assert_eq!(retro_mask(Button::Y), ButtonMask::Y);
        assert_eq!(retro_mask(Button::L1), ButtonMask::L);
        assert_eq!(retro_mask(Button::R1), ButtonMask::R);
        assert_eq!(retro_mask(Button::L2), ButtonMask::L2);
        assert_eq!(retro_mask(Button::R2), ButtonMask::R2);
        assert_eq!(retro_mask(Button::Select), ButtonMask::SELECT);
        assert_eq!(retro_mask(Button::Start), ButtonMask::START);
        assert_eq!(retro_mask(Button::Menu), ButtonMask::default());
    }

    #[test]
    fn shared_rg34xx_table_includes_triggers_and_power() {
        assert_eq!(map_key(true, 314), Some(Button::L2));
        assert_eq!(map_key(true, 315), Some(Button::R2));
        assert_eq!(map_key(false, 312), Some(Button::L2));
        assert_eq!(map_key(false, 313), Some(Button::R2));
        assert_eq!(map_key(true, 116), Some(Button::Power));
        assert_eq!(map_key(false, 304), Some(Button::A));
    }

    #[test]
    fn menu_toggle_is_an_edge_and_clear_removes_stuck_buttons() {
        let mut pad = Pad::empty();
        pad.apply(Button::A, true);
        pad.apply(Button::Menu, true);
        assert_eq!(pad.mask(), ButtonMask::A);
        assert!(pad.hotkeys.menu_toggle);
        pad.apply(Button::Menu, true);
        assert!(!pad.hotkeys.menu_toggle);
        pad.clear();
        assert_eq!(pad.mask(), ButtonMask::default());
        assert_eq!(pad.hotkeys, Hotkeys::default());
    }

    #[test]
    fn releasing_a_button_removes_only_its_bit() {
        let mut pad = Pad::empty();
        pad.apply(Button::A, true);
        pad.apply(Button::Start, true);
        pad.apply(Button::A, false);
        assert_eq!(pad.mask(), ButtonMask::START);
    }
}
