//! Motor de combinaciones `M + botón` del menú in-game.
//!
//! Estado puro: decide qué pulsaciones se entregan al core y cuáles se
//! consumen como atajo. `consumed_mask` evita que un botón usado por un atajo
//! quede "pegado" en la máscara libretro, y `menu_combo_used` impide que soltar
//! `M` abra el menú justo después de ejecutar un atajo.

use serde::{Deserialize, Serialize};
use start_core::input::Button;

use crate::core::ButtonMask;
use crate::input::{button_name, retro_mask, MAPPING_SLOTS};

/// Las diez acciones configurables, en el orden de la subpantalla `Shortcuts`.
pub const SHORTCUT_ITEMS: [&str; 10] = [
    "Save State",
    "Load State",
    "Reset",
    "Save & Quit",
    "Cycle Scaling",
    "Cycle Effect",
    "Toggle FF",
    "Hold FF",
    "Screenshot",
    "Rewind",
];

/// Botones que pueden asignarse a un atajo (los 14 clásicos más L3/R3).
pub const BINDABLE_BUTTONS: [Button; MAPPING_SLOTS] = [
    Button::A,
    Button::B,
    Button::X,
    Button::Y,
    Button::L1,
    Button::R1,
    Button::L2,
    Button::R2,
    Button::Start,
    Button::Select,
    Button::Up,
    Button::Down,
    Button::Left,
    Button::Right,
    Button::L3,
    Button::R3,
];

/// Acciones que puede ejecutar el motor. Las cuatro de brillo/temperatura son
/// los atajos históricos de la cruceta y no aparecen como filas configurables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutAction {
    None,
    BrightnessUp,
    BrightnessDown,
    TemperatureUp,
    TemperatureDown,
    SaveState,
    LoadState,
    ResetGame,
    SaveAndQuit,
    CycleScaling,
    CycleEffect,
    ToggleFf,
    HoldFf,
    Screenshot,
    /// Retrocede estados del anillo de rewind mientras se mantiene.
    Rewind,
}

impl ShortcutAction {
    /// Los niveles de brillo/temperatura se repiten mientras se mantienen.
    pub fn is_repeatable(self) -> bool {
        matches!(
            self,
            Self::BrightnessUp
                | Self::BrightnessDown
                | Self::TemperatureUp
                | Self::TemperatureDown
                | Self::Rewind
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::BrightnessUp => "Brightness +",
            Self::BrightnessDown => "Brightness -",
            Self::TemperatureUp => "Temperature +",
            Self::TemperatureDown => "Temperature -",
            Self::SaveState => "Save State",
            Self::LoadState => "Load State",
            Self::ResetGame => "Reset",
            Self::SaveAndQuit => "Save & Quit",
            Self::CycleScaling => "Cycle Scaling",
            Self::CycleEffect => "Cycle Effect",
            Self::ToggleFf => "Toggle FF",
            Self::HoldFf => "Hold FF",
            Self::Screenshot => "Screenshot",
            Self::Rewind => "Rewind",
        }
    }
}

/// Acción y botón de cada fila. Se guardan como dos arrays (sin `Option`) para
/// que TOML pueda serializarlos sin valores nulos. El orden es `SHORTCUT_ITEMS`.
/// Los arrays son `Vec` para admitir filas nuevas (p.ej. `Rewind`) sin romper los
/// TOML guardados con menos entradas que la lista actual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutValues {
    pub actions: Vec<ShortcutAction>,
    pub buttons: Vec<Button>,
    /// Audio durante la aceleración; desactivado por defecto para no saturar ALSA.
    pub ff_audio: bool,
}

impl Default for ShortcutValues {
    fn default() -> Self {
        let mut actions = vec![ShortcutAction::None; 10];
        let mut buttons = vec![Button::A; 10];
        // `M + Y` es históricamente "salir"; equivale a `Save & Quit`.
        actions[3] = ShortcutAction::SaveAndQuit;
        buttons[3] = Button::Y;
        Self {
            actions,
            buttons,
            ff_audio: false,
        }
    }
}

impl ShortcutValues {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Alinea las filas con `SHORTCUT_ITEMS`: una TOML vieja puede persistir
    /// menos filas que la lista actual y la nueva (`Rewind`) arranca desatada.
    pub fn normalize(&mut self) {
        while self.actions.len() < SHORTCUT_ITEMS.len() {
            self.actions.push(ShortcutAction::None);
            self.buttons.push(Button::A);
        }
        self.actions.truncate(SHORTCUT_ITEMS.len());
        self.buttons.truncate(SHORTCUT_ITEMS.len());
    }

    /// Etiqueta de la fila configurada: `Off` o `M + <botón>`.
    pub fn label(&self, index: usize) -> String {
        match self.actions.get(index) {
            Some(ShortcutAction::None) | None => "Off".to_owned(),
            Some(_) => format!("M + {}", button_name(self.buttons[index])),
        }
    }

    /// Recorre `Off -> M + A -> ... -> M + R3 -> Off` con envolvente.
    pub fn cycle(&mut self, index: usize, delta: i32) {
        if index >= self.actions.len() {
            return;
        }
        let current = if self.actions[index] == ShortcutAction::None {
            0
        } else {
            BINDABLE_BUTTONS
                .iter()
                .position(|button| *button == self.buttons[index])
                .map(|position| position as i32 + 1)
                .unwrap_or(0)
        };
        let len = BINDABLE_BUTTONS.len() as i32 + 1;
        let next = (current + delta).rem_euclid(len);
        if next == 0 {
            self.actions[index] = ShortcutAction::None;
        } else {
            let chosen = BINDABLE_BUTTONS[(next - 1) as usize];
            // Un botón sólo puede tener una acción: si ya estaba asignado,
            // la fila anterior queda en Off en lugar de competir en silencio.
            for (other, button) in self.buttons.iter_mut().enumerate() {
                if other != index && *button == chosen {
                    self.actions[other] = ShortcutAction::None;
                }
            }
            self.actions[index] = action_for_index(index);
            self.buttons[index] = chosen;
        }
    }

    /// Acción configurada para un botón físico pulsado junto a `M`.
    pub fn action_for(&self, button: Button) -> Option<ShortcutAction> {
        self.buttons
            .iter()
            .enumerate()
            .find(|(index, bound)| {
                **bound == button && self.actions[*index] != ShortcutAction::None
            })
            .map(|(index, _)| self.actions[index])
    }
}

/// Traducción de la fila de la subpantalla a la acción del motor.
pub const fn action_for_index(index: usize) -> ShortcutAction {
    match index {
        0 => ShortcutAction::SaveState,
        1 => ShortcutAction::LoadState,
        2 => ShortcutAction::ResetGame,
        3 => ShortcutAction::SaveAndQuit,
        4 => ShortcutAction::CycleScaling,
        5 => ShortcutAction::CycleEffect,
        6 => ShortcutAction::ToggleFf,
        7 => ShortcutAction::HoldFf,
        8 => ShortcutAction::Screenshot,
        9 => ShortcutAction::Rewind,
        _ => ShortcutAction::None,
    }
}

/// Atajos históricos de la cruceta mientras `M` está sostenido.
const fn legacy_direction(button: Button) -> ShortcutAction {
    match button {
        Button::Up => ShortcutAction::BrightnessUp,
        Button::Down => ShortcutAction::BrightnessDown,
        Button::Left => ShortcutAction::TemperatureDown,
        Button::Right => ShortcutAction::TemperatureUp,
        _ => ShortcutAction::None,
    }
}

/// Estado del modificador y de las pulsaciones ya consumidas por atajos.
#[derive(Debug, Clone, Default)]
pub struct ComboEngine {
    values: ShortcutValues,
    modifier_held: bool,
    consumed: ButtonMask,
    menu_combo_used: bool,
}

impl ComboEngine {
    pub fn new(values: ShortcutValues) -> Self {
        let mut engine = Self {
            values,
            ..Self::default()
        };
        engine.values.normalize();
        engine
    }

    pub fn values(&self) -> &ShortcutValues {
        &self.values
    }

    pub fn set_values(&mut self, values: ShortcutValues) {
        self.values = values;
        self.values.normalize();
        self.clear();
    }

    pub fn modifier_held(&self) -> bool {
        self.modifier_held
    }

    pub fn menu_combo_used(&self) -> bool {
        self.menu_combo_used
    }

    /// Máscara de botones físicos absorbidos por un atajo en este ciclo.
    pub fn consumed_mask(&self) -> ButtonMask {
        self.consumed
    }

    pub fn is_consumed(&self, button: Button) -> bool {
        let bit = retro_mask(button);
        bit != ButtonMask::default() && self.consumed.has(bit)
    }

    pub fn clear(&mut self) {
        self.modifier_held = false;
        self.consumed = ButtonMask::default();
        self.menu_combo_used = false;
    }

    /// Procesa un evento físico. Devuelve `(acción, pulsado)` cuando el botón
    /// forma parte de un atajo; el session puede distinguir pulsaciones de
    /// liberaciones para `Hold FF` y repeticiones de brillo/temperatura.
    pub fn process(&mut self, button: Button, down: bool) -> Option<(ShortcutAction, bool)> {
        let bit = retro_mask(button);
        if button == Button::Menu {
            self.modifier_held = down;
            if down {
                self.menu_combo_used = false;
            }
            return None;
        }
        if !self.modifier_held {
            if bit != ButtonMask::default() {
                self.consumed = ButtonMask(self.consumed.0 & !bit.0);
            }
            return None;
        }
        let action = self
            .values
            .action_for(button)
            .filter(|action| *action != ShortcutAction::None)
            .or_else(|| {
                let legacy = legacy_direction(button);
                (legacy != ShortcutAction::None).then_some(legacy)
            })?;
        if bit != ButtonMask::default() {
            if down {
                self.consumed = self.consumed.with(bit);
                self.menu_combo_used = true;
            } else {
                self.consumed = ButtonMask(self.consumed.0 & !bit.0);
            }
        } else {
            self.menu_combo_used |= down;
        }
        Some((action, down))
    }

    /// Acción que se debe repetir mientras el atajo sigue pulsado.
    pub fn repeat_action(&self, button: Button) -> ShortcutAction {
        self.values
            .action_for(button)
            .unwrap_or_else(|| legacy_direction(button))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_keep_menu_exit_and_dpad_levels() {
        let values = ShortcutValues::default();
        assert_eq!(values.actions.len(), SHORTCUT_ITEMS.len());
        assert_eq!(values.buttons.len(), SHORTCUT_ITEMS.len());
        assert_eq!(values.actions[3], ShortcutAction::SaveAndQuit);
        assert_eq!(values.buttons[3], Button::Y);
        assert!(!values.ff_audio);
        assert_eq!(values.label(3), "M + Y");
        assert_eq!(values.label(0), "Off");
        assert_eq!(values.label(SHORTCUT_ITEMS.len() - 1), "Off");

        let mut engine = ComboEngine::new(values);
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::Y, true),
            Some((ShortcutAction::SaveAndQuit, true))
        );
        assert!(engine.menu_combo_used());
        assert!(engine.is_consumed(Button::Y));
        assert_eq!(engine.consumed_mask(), ButtonMask::Y);

        engine.clear();
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::Up, true),
            Some((ShortcutAction::BrightnessUp, true))
        );
        assert_eq!(
            engine.repeat_action(Button::Down),
            ShortcutAction::BrightnessDown
        );
        assert_eq!(
            engine.repeat_action(Button::Left),
            ShortcutAction::TemperatureDown
        );
        assert_eq!(
            engine.repeat_action(Button::Right),
            ShortcutAction::TemperatureUp
        );
    }

    #[test]
    fn plain_button_reaches_the_game_and_does_not_open_menu_later() {
        let mut engine = ComboEngine::new(ShortcutValues::default());
        assert_eq!(engine.process(Button::Menu, true), None);
        assert_eq!(engine.process(Button::A, true), None);
        assert_eq!(engine.consumed_mask(), ButtonMask::default());
        assert!(!engine.is_consumed(Button::A));
        assert!(!engine.menu_combo_used());
    }

    #[test]
    fn cycling_bindings_wraps_through_off() {
        let mut values = ShortcutValues::default();
        values.cycle(0, 1);
        assert_eq!(values.actions[0], ShortcutAction::SaveState);
        assert_eq!(values.buttons[0], Button::A);
        values.cycle(0, -1);
        assert_eq!(values.actions[0], ShortcutAction::None);
        values.cycle(0, -1);
        assert_eq!(values.buttons[0], Button::R3);
    }

    #[test]
    fn hold_action_reports_release_too() {
        let mut values = ShortcutValues::default();
        values.actions[7] = ShortcutAction::HoldFf;
        values.buttons[7] = Button::B;
        let mut engine = ComboEngine::new(values);
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::B, true),
            Some((ShortcutAction::HoldFf, true))
        );
        assert_eq!(
            engine.process(Button::B, false),
            Some((ShortcutAction::HoldFf, false))
        );
    }

    #[test]
    fn assigning_a_duplicate_button_clears_the_previous_shortcut() {
        let mut values = ShortcutValues::default();
        // Screenshot (fila 8) se asigna a `Y`: Save & Quit deja de usarla.
        for _ in 0..4 {
            values.cycle(8, 1);
        }
        assert_eq!(values.buttons[8], Button::Y);
        assert_eq!(values.actions[8], ShortcutAction::Screenshot);
        assert_eq!(values.actions[3], ShortcutAction::None);
        assert_eq!(values.label(3), "Off");

        let mut engine = ComboEngine::new(values);
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::Y, true),
            Some((ShortcutAction::Screenshot, true))
        );
    }
}

#[cfg(test)]
mod rewind_tests {
    use super::*;

    #[test]
    fn rewind_action_is_assignable_repeatable_and_serde_safe() {
        let a = ShortcutAction::Rewind;
        assert_eq!(a.label(), "Rewind");
        assert!(a.is_repeatable(), "rewind while held");
        // serde snake_case additive: no rompe TOML guardado
        let sv = ShortcutValues {
            actions: vec![ShortcutAction::Rewind; SHORTCUT_ITEMS.len()],
            buttons: vec![Button::Left; SHORTCUT_ITEMS.len()],
            ff_audio: false,
        };
        let toml = toml::to_string(&sv).unwrap();
        let back: ShortcutValues = toml::from_str(&toml).unwrap();
        assert_eq!(back.actions[0], ShortcutAction::Rewind);
    }

    #[test]
    fn rewind_row_cycles_through_off_and_bindable_buttons() {
        let mut values = ShortcutValues::default();
        // La fila `Rewind` (última) arranca en Off y se cicla como el resto.
        assert_eq!(values.label(SHORTCUT_ITEMS.len() - 1), "Off");
        values.cycle(SHORTCUT_ITEMS.len() - 1, 1);
        assert_eq!(
            values.actions[SHORTCUT_ITEMS.len() - 1],
            ShortcutAction::Rewind
        );
        assert_eq!(
            values.label(SHORTCUT_ITEMS.len() - 1),
            "M + A",
            "rewinding is bound to M + A by default when cycled"
        );
        // `M` + A con la fila Rewind dispararía el atajo: la acción correcta.
        let mut engine = ComboEngine::new(values);
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::A, true),
            Some((ShortcutAction::Rewind, true))
        );
    }
}
