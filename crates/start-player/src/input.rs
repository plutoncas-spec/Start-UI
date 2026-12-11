//! Entrada `evdev` exclusiva del player, construida sobre el lector de Start-UI.
//!
//! La tabla de códigos de la RG34XX vive en `start-platform`; aquí se traduce
//! `start_core::Button` a `RETRO_DEVICE_JOYPAD`, se gestionan los botones de
//! sistema (Menú, VOL+, VOL-, Power), los 16 mapeos y los ejes analógicos.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use start_core::input::Button;
use start_platform::device::{evdev::EvdevInput, HardwareCaps};

use crate::core::ButtonMask;

pub use start_core::input::Button as PadButton;

/// Volumen del sistema H700, 0..20, igual que `start_platform::Hal`.
pub const DEFAULT_VOLUME: u8 = 12;
pub const MAX_VOLUME: u8 = 20;

/// Número de botones mapeados: los 14 históricos más `L3`/`R3`.
pub const MAPPING_SLOTS: usize = 16;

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
            Button::L3 => ButtonMask::L3,
            Button::R3 => ButtonMask::R3,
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
        Button::L3 => "L3",
        Button::R3 => "R3",
        Button::Start => "Start",
        Button::Select => "Select",
        Button::Menu => "Menu",
        Button::Power => "Power",
        Button::VolumeUp => "Vol+",
        Button::VolumeDown => "Vol-",
    }
}

/// Un botón físico puede enviar un ID lógico distinto, exigir `M` pulsado
/// (`modifier`) y repetirse automáticamente mientras se mantiene (`turbo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mapping {
    pub physical: Button,
    pub logical: Button,
    #[serde(default)]
    pub modifier: bool,
    #[serde(default)]
    pub turbo: bool,
}

impl Mapping {
    pub const fn plain(physical: Button, logical: Button) -> Self {
        Self {
            physical,
            logical,
            modifier: false,
            turbo: false,
        }
    }
}

/// Los 14 mapeos históricos, exactamente como hasta ahora.
pub const DEFAULT_MAPPINGS: [Mapping; 14] = [
    Mapping::plain(Button::A, Button::A),
    Mapping::plain(Button::B, Button::B),
    Mapping::plain(Button::X, Button::X),
    Mapping::plain(Button::Y, Button::Y),
    Mapping::plain(Button::L1, Button::L1),
    Mapping::plain(Button::R1, Button::R1),
    Mapping::plain(Button::L2, Button::L2),
    Mapping::plain(Button::R2, Button::R2),
    Mapping::plain(Button::Start, Button::Start),
    Mapping::plain(Button::Select, Button::Select),
    Mapping::plain(Button::Up, Button::Up),
    Mapping::plain(Button::Down, Button::Down),
    Mapping::plain(Button::Left, Button::Left),
    Mapping::plain(Button::Right, Button::Right),
];

/// Los mismos 14 más los dos clicks de stick, que sólo se muestran en hardware
/// que realmente los expone.
pub const fn default_mappings() -> [Mapping; MAPPING_SLOTS] {
    let mut out = [Mapping::plain(Button::A, Button::A); MAPPING_SLOTS];
    let mut i = 0;
    while i < DEFAULT_MAPPINGS.len() {
        out[i] = DEFAULT_MAPPINGS[i];
        i += 1;
    }
    out[14] = Mapping::plain(Button::L3, Button::L3);
    out[15] = Mapping::plain(Button::R3, Button::R3);
    out
}

/// Configuración de mandos persistida dentro de `OptionsConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlValues {
    pub mappings: [Mapping; MAPPING_SLOTS],
    /// En consolas con analógicos, el stick izquierdo se entrega al core.
    pub left_stick: bool,
    /// En consolas con analógicos, el stick derecho se entrega al core.
    pub right_stick: bool,
    /// Sólo para consolas sin sticks: la cruceta alimenta el stick izquierdo.
    pub dpad_as_left_stick: bool,
    /// 0 = sin zona muerta; los demás valores descartan `n * 512` de radio.
    pub deadzone: u8,
}

impl Default for ControlValues {
    fn default() -> Self {
        Self {
            mappings: default_mappings(),
            left_stick: true,
            right_stick: true,
            dpad_as_left_stick: false,
            deadzone: 0,
        }
    }
}

impl ControlValues {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Migración del archivo histórico `.system/h700/controls/<system>.toml`.
    pub fn from_legacy(legacy: [Button; 14]) -> Self {
        let mut values = Self::default();
        for (slot, logical) in legacy.into_iter().enumerate() {
            values.mappings[slot].logical = logical;
        }
        values
    }

    pub fn logicals(&self) -> [Button; MAPPING_SLOTS] {
        self.mappings.map(|mapping| mapping.logical)
    }

    /// El valor efectivo de «D-Pad as Left Stick» solo puede ser
    /// `true` en sistemas con stick analógico (hoy solo PS1): en
    /// sistemas puramente digitales se fuerza a `false` para no
    /// alterar la cruceta por accidente (p. ej. TOML heredado).
    pub fn sanitize_for_tag(&mut self, tag: &str) {
        if !tag.eq_ignore_ascii_case("PS") {
            self.dpad_as_left_stick = false;
        }
    }

    pub fn visible_slots(&self, caps: HardwareCaps) -> usize {
        // Sin ejes analógicos (RG34XX) no hay L3/R3 que exponer: el
        // driver puede anunciar los botones aunque no haya sticks.
        if caps.has_analog() {
            MAPPING_SLOTS
        } else {
            14
        }
    }
}

fn read_system_volume() -> Result<u8, String> {
    // Native ALSA mixer read; no `amixer` subprocess and no text parsing.
    start_platform::system_volume()
        .map(|level| level.min(MAX_VOLUME))
        .ok_or_else(|| "lineout volume is not available".to_string())
}

/// Período del turbo por botón (30 Hz); sincronizado con el bucle de juego.
const TURBO_PERIOD: Duration = Duration::from_millis(33);

/// Pad libretro con estado propio, sin depender del bucle del menú.
pub struct Pad {
    devices: EvdevInput,
    samples: Vec<(Button, bool)>,
    base: ButtonMask,
    mask: ButtonMask,
    hotkeys: Hotkeys,
    volume: u8,
    controls: ControlValues,
    axes: [[i16; 2]; 2],
    modifier_held: bool,
    turbo_on: bool,
    turbo_next: Instant,
    last_rescan: Instant,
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
        let caps = devices.caps();
        let axes = devices.analog_axes();
        let mut pad = Self {
            devices,
            samples: Vec::new(),
            base: ButtonMask::default(),
            mask: ButtonMask::default(),
            hotkeys: Hotkeys::default(),
            volume: DEFAULT_VOLUME,
            controls: ControlValues::default(),
            axes,
            modifier_held: false,
            turbo_on: true,
            turbo_next: Instant::now() + TURBO_PERIOD,
            last_rescan: Instant::now(),
        };
        pad.set_caps(caps);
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
        default_mappings()
            .iter()
            .position(|m| m.physical == physical)
    }

    pub fn controls(&self) -> &ControlValues {
        &self.controls
    }

    pub fn set_controls(&mut self, controls: ControlValues) {
        self.controls = controls;
        self.recompute();
    }

    pub fn reset_mappings(&mut self) {
        self.controls = ControlValues::default();
        self.base = ButtonMask::default();
        self.recompute();
    }

    pub fn logical_for(&self, physical: Button) -> Button {
        Self::mapping_index(physical)
            .map(|idx| self.controls.mappings[idx].logical)
            .unwrap_or(physical)
    }

    /// Capacidades detectadas por `EVIOCGBIT` en `start-platform`.
    pub fn caps(&self) -> HardwareCaps {
        self.devices.caps()
    }

    pub fn set_caps(&mut self, caps: HardwareCaps) {
        self.devices.set_caps(caps);
    }

    /// Copia de los ejes leídos del `evdev` prestado por `start-app`.
    pub fn set_analog_axes(&mut self, axes: [[i16; 2]; 2]) {
        self.axes = axes;
    }

    /// Ejes ya filtrados por zona muerta y por `D-Pad as Left Stick`.
    pub fn analog_axes(&self) -> [[i16; 2]; 2] {
        let mut axes = self.axes;
        if !self.controls.left_stick {
            axes[0] = [0, 0];
        }
        if !self.controls.right_stick {
            axes[1] = [0, 0];
        }
        if self.controls.dpad_as_left_stick && !self.devices.caps().left_stick {
            let mut x = 0;
            let mut y = 0;
            if self.base.has(ButtonMask::LEFT) {
                x = -0x7fff;
            }
            if self.base.has(ButtonMask::RIGHT) {
                x = 0x7fff;
            }
            if self.base.has(ButtonMask::UP) {
                y = -0x7fff;
            }
            if self.base.has(ButtonMask::DOWN) {
                y = 0x7fff;
            }
            axes[0] = [x, y];
        }
        let cut = i32::from(self.controls.deadzone.min(8)) * 512;
        for stick in &mut axes {
            for axis in stick {
                let value = i32::from(*axis);
                *axis = if value.abs() <= cut { 0 } else { *axis };
            }
        }
        axes
    }

    /// Actualiza el modificador `M` sin reenviar eventos al core.
    pub fn set_modifier(&mut self, held: bool) {
        self.modifier_held = held;
        self.recompute();
    }

    /// Alterna la fase del turbo. Llamado una vez por ciclo del `Pacer`, sin
    /// hilos ni temporizadores externos.
    pub fn tick_turbo(&mut self, now: Instant) {
        if now < self.turbo_next {
            return;
        }
        self.turbo_next = now + TURBO_PERIOD;
        self.turbo_on = !self.turbo_on;
        self.recompute();
    }

    fn recompute(&mut self) {
        let mut mask = self.base;
        for (physical, mapping) in default_mappings().iter().zip(self.controls.mappings.iter()) {
            let bit = retro_mask_for(physical.physical, mapping.logical);
            if bit == ButtonMask::default() {
                continue;
            }
            if !self.base.has(bit) {
                continue;
            }
            if (mapping.modifier && !self.modifier_held) || (mapping.turbo && !self.turbo_on) {
                mask = ButtonMask(mask.0 & !bit.0);
            }
        }
        self.mask = mask;
    }

    fn apply(&mut self, button: Button, down: bool) {
        match button {
            Button::Menu => {
                self.hotkeys.menu_toggle = down && !self.hotkeys.menu;
                self.hotkeys.menu = down;
                self.modifier_held = down;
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
                    self.base = self.base.with(bit);
                } else {
                    self.base = ButtonMask(self.base.0 & !bit.0);
                }
            }
        }
        self.recompute();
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
        // Mandos BT en caliente: el kernel crea su nodo evdev al conectar;
        // reescaneo ligero a 1 Hz (sin cambios = coste de un read_dir).
        let now = Instant::now();
        if now.duration_since(self.last_rescan) >= Duration::from_secs(1) {
            self.last_rescan = now;
            if self.devices.rescan() {
                let caps = self.devices.caps();
                self.set_caps(caps);
            }
        }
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

    /// Quita de la máscara los botones que un atajo acaba de consumir.
    pub fn clear_bits(&mut self, bits: ButtonMask) {
        self.base = ButtonMask(self.base.0 & !bits.0);
        self.recompute();
    }

    /// Quita el botón físico pulsado junto a `M`, usando su ID lógico real
    /// aunque el usuario haya remapeado ese botón.
    pub fn clear_button(&mut self, physical: Button) {
        let logical = self.logical_for(physical);
        self.clear_bits(retro_mask_for(physical, logical));
    }

    /// Quita las direcciones de la máscara cuando `M` pasa a ser modificador.
    /// Así el core no sigue moviéndose si el D-pad ya estaba pulsado.
    pub fn clear_directionals(&mut self) {
        for button in [Button::Up, Button::Down, Button::Left, Button::Right] {
            let bit = retro_mask_for(button, self.logical_for(button));
            self.base = ButtonMask(self.base.0 & !bit.0);
        }
        self.recompute();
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
        self.base = ButtonMask::default();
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
        assert_eq!(retro_mask(Button::L3), ButtonMask::L3);
        assert_eq!(retro_mask(Button::R3), ButtonMask::R3);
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

    #[test]
    fn first_fourteen_defaults_are_unchanged() {
        let defaults = default_mappings();
        for (index, expected) in DEFAULT_MAPPINGS.iter().enumerate() {
            assert_eq!(defaults[index].physical, expected.physical);
            assert_eq!(defaults[index].logical, expected.logical);
            assert!(!defaults[index].modifier);
            assert!(!defaults[index].turbo);
        }
        assert_eq!(defaults[14].logical, Button::L3);
        assert_eq!(defaults[15].logical, Button::R3);
    }

    #[test]
    fn modifier_mapping_only_reaches_the_core_with_m_held() {
        let mut controls = ControlValues::default();
        controls.mappings[0].modifier = true;
        let mut pad = Pad::empty();
        pad.set_controls(controls);
        pad.apply_event(Button::A, true);
        assert_eq!(pad.mask(), ButtonMask::default());
        pad.apply_event(Button::Menu, true);
        assert_eq!(pad.mask(), ButtonMask::A);
        pad.apply_event(Button::Menu, false);
        assert_eq!(pad.mask(), ButtonMask::default());
    }

    #[test]
    fn visible_slots_hide_stick_buttons_without_analog_axes() {
        let no_axes = crate::input::HardwareCaps {
            left_stick: false,
            right_stick: false,
            l3: true,
            r3: true,
        };
        assert_eq!(
            ControlValues::default().visible_slots(no_axes),
            14,
            "RG34XX: sin ejes no hay L3/R3 aunque el driver anuncie los botones"
        );
        let with_axes = crate::input::HardwareCaps {
            left_stick: true,
            right_stick: false,
            l3: true,
            r3: true,
        };
        assert_eq!(
            ControlValues::default().visible_slots(with_axes),
            MAPPING_SLOTS
        );
    }

    #[test]
    fn sanitize_for_tag_clears_dpad_stick_off_ps() {
        let mut controls = ControlValues {
            dpad_as_left_stick: true,
            ..ControlValues::default()
        };
        controls.sanitize_for_tag("GBA");
        assert!(!controls.dpad_as_left_stick, "GBA fuerza false");
        controls.dpad_as_left_stick = true;
        controls.sanitize_for_tag("SG");
        assert!(!controls.dpad_as_left_stick, "SG fuerza false");
        controls.dpad_as_left_stick = true;
        controls.sanitize_for_tag("PS");
        assert!(controls.dpad_as_left_stick, "PS conserva el valor");
        controls.sanitize_for_tag("ps");
        assert!(controls.dpad_as_left_stick, "case-insensitive");
    }

    #[test]
    fn turbo_mapping_folds_at_every_pacer_tick() {
        let mut controls = ControlValues::default();
        controls.mappings[0].turbo = true;
        let mut pad = Pad::empty();
        pad.set_controls(controls);
        pad.apply_event(Button::A, true);
        assert_eq!(pad.mask(), ButtonMask::A);
        let now = Instant::now();
        pad.tick_turbo(now + TURBO_PERIOD);
        assert_eq!(pad.mask(), ButtonMask::default());
        pad.tick_turbo(now + TURBO_PERIOD * 2);
        assert_eq!(pad.mask(), ButtonMask::A);
    }

    #[test]
    fn dpad_can_feed_the_left_analog_stick() {
        let mut pad = Pad::empty();
        pad.apply_event(Button::Left, true);
        assert_eq!(pad.analog_axes()[0], [0, 0]);
        let mut controls = pad.controls().clone();
        controls.dpad_as_left_stick = true;
        pad.set_controls(controls);
        assert_eq!(pad.analog_axes()[0], [-0x7fff, 0]);
    }

    #[test]
    fn l3_r3_slots_use_their_remapped_logical_buttons() {
        use start_core::input::Button;

        let mut pad = Pad::empty();
        let mut controls = ControlValues::default();
        controls.mappings[14].logical = Button::X;
        controls.mappings[15].logical = Button::Y;
        pad.set_controls(controls);

        pad.apply_event(Button::L3, true);
        assert!(pad.mask().has(retro_mask(Button::X)));
        assert!(!pad.mask().has(retro_mask(Button::L3)));
        pad.apply_event(Button::R3, true);
        assert!(pad.mask().has(retro_mask(Button::Y)));
        assert!(!pad.mask().has(retro_mask(Button::R3)));

        pad.clear_button(Button::L3);
        assert!(!pad.mask().has(retro_mask(Button::X)));
    }
}
