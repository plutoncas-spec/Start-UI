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
pub const SHORTCUT_ITEMS: [&str; 11] = [
    "Save State",
    "Load State",
    "Reset",
    "Save & Quit",
    "Cycle Scaling",
    "Cycle Effect",
    "Toggle FF",
    "Hold FF",
    "Screenshot",
    "Hold Rewind",
    "Toggle Rewind",
];

/// Orden de visualización en `Settings -> Shortcuts`: Screenshot al
/// final. Solo presentación: los índices internos (persistencia en
/// TOML) no cambian.
pub const SHORTCUT_DISPLAY_ORDER: [usize; SHORTCUT_ITEMS.len()] =
    [0, 1, 2, 3, 4, 5, 6, 7, 9, 10, 8];

/// Traduce una fila visible al índice interno persistido.
pub fn shortcut_internal_index(display: usize) -> usize {
    SHORTCUT_DISPLAY_ORDER[display.min(SHORTCUT_ITEMS.len() - 1)]
}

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
    /// Alterna el modo rewind continuo (sigue retrocediendo hasta
    /// volver a pulsar).
    ToggleRewind,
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
            Self::ToggleRewind => "Toggle Rewind",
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
    /// `true` = atajo con `M` sostenido; `false` = botón directo.
    /// TOML antiguos sin este campo: se normaliza a `true` (M+) para
    /// las filas ya guardadas, que nacieron como `M + botón`.
    #[serde(default)]
    pub mods: Vec<bool>,
    /// Audio durante la aceleración; desactivado por defecto para no saturar ALSA.
    pub ff_audio: bool,
}

impl Default for ShortcutValues {
    fn default() -> Self {
        let mut actions = vec![ShortcutAction::None; SHORTCUT_ITEMS.len()];
        let mut buttons = vec![Button::A; SHORTCUT_ITEMS.len()];
        let mods = vec![true; SHORTCUT_ITEMS.len()];
        // Defaults de fábrica (solo si no hay config previa guardada):
        // M + R1/L1 guardan/cargan, M + R2 alterna FF, M + Y sale.
        actions[0] = ShortcutAction::SaveState;
        buttons[0] = Button::R1;
        actions[1] = ShortcutAction::LoadState;
        buttons[1] = Button::L1;
        actions[3] = ShortcutAction::SaveAndQuit;
        buttons[3] = Button::Y;
        actions[6] = ShortcutAction::ToggleFf;
        buttons[6] = Button::R2;
        Self {
            actions,
            buttons,
            mods,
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
            // Filas heredadas sin `mods` en el TOML: eran `M + botón`.
            self.mods.push(true);
        }
        while self.mods.len() < self.actions.len() {
            self.mods.push(true);
        }
        self.actions.truncate(SHORTCUT_ITEMS.len());
        self.buttons.truncate(SHORTCUT_ITEMS.len());
        self.mods.truncate(SHORTCUT_ITEMS.len());
    }

    /// Etiqueta de la fila configurada: `Off`, `<botón>` o `M + <botón>`.
    pub fn label(&self, index: usize) -> String {
        match self.actions.get(index) {
            Some(ShortcutAction::None) | None => "Off".to_owned(),
            Some(_) => {
                let name = button_name(self.buttons[index]);
                if self.mods.get(index).copied().unwrap_or(true) {
                    format!("M + {name}")
                } else {
                    name.to_owned()
                }
            }
        }
    }

    /// Asigna (o reasigna) una fila a `button` con/sin modificador `M`,
    /// liberando cualquier otra fila que usara ese mismo par botón+mod.
    pub fn assign(&mut self, index: usize, button: Button, modifier: bool) {
        self.normalize();
        if index >= self.actions.len() {
            return;
        }
        for other in 0..self.actions.len() {
            if other != index && self.buttons[other] == button && self.mods[other] == modifier {
                self.actions[other] = ShortcutAction::None;
            }
        }
        self.actions[index] = action_for_index(index);
        self.buttons[index] = button;
        self.mods[index] = modifier;
    }

    /// Desasigna la fila (`Off`), como pulsar X en NextUI.
    pub fn unbind(&mut self, index: usize) {
        self.normalize();
        if index < self.actions.len() {
            self.actions[index] = ShortcutAction::None;
        }
    }

    /// Recorre `Off -> A -> ... -> R3 -> M + A -> ... -> M + R3 -> Off`
    /// con envolvente (primero directos, luego con `M`).
    pub fn cycle(&mut self, index: usize, delta: i32) {
        self.normalize();
        if index >= self.actions.len() {
            return;
        }
        let count = BINDABLE_BUTTONS.len() as i32;
        let current = if self.actions[index] == ShortcutAction::None {
            0
        } else {
            let pos = BINDABLE_BUTTONS
                .iter()
                .position(|button| *button == self.buttons[index])
                .map(|position| position as i32 + 1)
                .unwrap_or(0);
            if pos == 0 {
                0
            } else if self.mods[index] {
                pos + count
            } else {
                pos
            }
        };
        let len = 1 + 2 * count;
        let next = (current + delta).rem_euclid(len);
        if next == 0 {
            self.actions[index] = ShortcutAction::None;
        } else {
            let (button, modifier) = if next <= count {
                (BINDABLE_BUTTONS[(next - 1) as usize], false)
            } else {
                (BINDABLE_BUTTONS[(next - 1 - count) as usize], true)
            };
            self.assign(index, button, modifier);
        }
    }

    /// Acción configurada para un botón físico pulsado. Un binding
    /// directo (`mod == false`) casa siempre; uno `M + botón` solo
    /// cuando `modifier_held` está activo.
    pub fn action_for(&self, button: Button, modifier_held: bool) -> Option<ShortcutAction> {
        // Primero el binding cuyo flag coincide con el estado de M
        // (M+botón explícito gana al directo con M pulsado); sin M
        // solo casan los directos.
        let find = |want_mod: bool| {
            self.buttons.iter().enumerate().find(|(index, bound)| {
                **bound == button
                    && self.actions[*index] != ShortcutAction::None
                    && self.mods.get(*index).copied().unwrap_or(true) == want_mod
            })
        };
        find(modifier_held)
            .or_else(|| if modifier_held { find(false) } else { None })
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
        10 => ShortcutAction::ToggleRewind,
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
        let Some(action) = self
            .values
            .action_for(button, self.modifier_held)
            .filter(|action| *action != ShortcutAction::None)
            .or_else(|| {
                if !self.modifier_held {
                    return None;
                }
                let legacy = legacy_direction(button);
                (legacy != ShortcutAction::None).then_some(legacy)
            })
        else {
            if bit != ButtonMask::default() {
                self.consumed = ButtonMask(self.consumed.0 & !bit.0);
            }
            return None;
        };
        if bit != ButtonMask::default() {
            if down {
                self.consumed = self.consumed.with(bit);
                if self.modifier_held {
                    self.menu_combo_used = true;
                }
            } else {
                self.consumed = ButtonMask(self.consumed.0 & !bit.0);
            }
        } else {
            self.menu_combo_used |= down && self.modifier_held;
        }
        Some((action, down))
    }

    /// Acción que se debe repetir mientras el atajo sigue pulsado.
    pub fn repeat_action(&self, button: Button) -> ShortcutAction {
        self.values
            .action_for(button, self.modifier_held)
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
        // Defaults de fábrica: M + R1 guarda, M + L1 carga, M + R2 FF.
        assert_eq!(values.label(0), "M + R1");
        assert_eq!(values.label(1), "M + L1");
        assert_eq!(values.label(6), "M + R2");
        assert_eq!(values.buttons[6], Button::R2);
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
        values.unbind(0);
        values.cycle(0, 1);
        assert_eq!(values.actions[0], ShortcutAction::SaveState);
        assert_eq!(values.buttons[0], Button::A);
        assert!(!values.mods[0], "primer ciclo: botón directo sin M");
        assert_eq!(values.label(0), "A");
        values.cycle(0, -1);
        assert_eq!(values.actions[0], ShortcutAction::None);
        values.cycle(0, -1);
        assert_eq!(values.buttons[0], Button::R3);
        assert!(values.mods[0], "el wrap llega al último: M + R3");
    }

    #[test]
    fn plain_button_shortcut_fires_without_menu_and_is_consumed() {
        // R2 directo (sin M) para Toggle FF: dispara sin modificador
        // y queda consumido (no llega al core como R2 de juego).
        let mut values = ShortcutValues::default();
        values.assign(6, Button::R2, false);
        assert_eq!(values.label(6), "R2");
        let mut engine = ComboEngine::new(values);
        assert_eq!(
            engine.process(Button::R2, true),
            Some((ShortcutAction::ToggleFf, true))
        );
        assert!(engine.is_consumed(Button::R2));
        assert!(
            !engine.menu_combo_used(),
            "sin M no bloquea el menú al soltar"
        );
        assert_eq!(
            engine.process(Button::R2, false),
            Some((ShortcutAction::ToggleFf, false))
        );
        assert!(!engine.is_consumed(Button::R2));
    }

    #[test]
    fn mod_binding_requires_menu_held() {
        // Default de fábrica: Toggle FF = M + R2. Sin M no dispara.
        let mut engine = ComboEngine::new(ShortcutValues::default());
        assert_eq!(engine.process(Button::R2, true), None);
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::R2, true),
            Some((ShortcutAction::ToggleFf, true))
        );
        assert!(engine.menu_combo_used());
    }

    #[test]
    fn hold_and_toggle_rewind_coexist_with_independent_bindings() {
        let mut values = ShortcutValues::default();
        values.assign(9, Button::A, false);
        values.assign(10, Button::A, true);
        assert_eq!(values.actions[9], ShortcutAction::Rewind);
        assert_eq!(values.actions[10], ShortcutAction::ToggleRewind);
        assert_eq!(values.label(9), "A");
        assert_eq!(values.label(10), "M + A");

        let mut engine = ComboEngine::new(values);
        // Sin M: Hold Rewind; con M: Toggle Rewind.
        assert_eq!(
            engine.process(Button::A, true),
            Some((ShortcutAction::Rewind, true))
        );
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::A, true),
            Some((ShortcutAction::ToggleRewind, true))
        );
    }

    #[test]
    fn legacy_toml_without_mods_normalizes_to_menu_bindings() {
        // TOML antiguo: sin campo `mods`, las filas guardadas eran M+.
        let old = "actions=[\"save_and_quit\"]\nbuttons=[\"Y\"]\n";
        let mut values: ShortcutValues = toml::from_str(old).unwrap();
        values.normalize();
        assert_eq!(values.actions.len(), SHORTCUT_ITEMS.len());
        assert!(values.mods[0], "fila heredada normaliza a con M");
        assert_eq!(values.label(0), "M + Y");
    }

    #[test]
    fn display_order_puts_screenshot_last_without_changing_indices() {
        // Screenshot es el índice interno 8 y se muestra el último;
        // el resto conserva su fila (permutación completa).
        assert_eq!(shortcut_internal_index(10), 8);
        assert_eq!(SHORTCUT_ITEMS[shortcut_internal_index(10)], "Screenshot");
        assert_eq!(shortcut_internal_index(8), 9);
        assert_eq!(shortcut_internal_index(9), 10);
        let mut sorted = SHORTCUT_DISPLAY_ORDER.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..SHORTCUT_ITEMS.len()).collect::<Vec<_>>());
    }

    #[test]
    fn assign_plain_or_menu_and_unbind_labels() {
        let mut values = ShortcutValues::default();
        // Botón directo (sin M): etiqueta limpia sin flechas ni prefijo.
        values.assign(6, Button::R2, false);
        assert_eq!(values.label(6), "R2");
        assert_eq!(values.actions[6], ShortcutAction::ToggleFf);
        // Con M: prefijo `M +`.
        values.assign(6, Button::R2, true);
        assert_eq!(values.label(6), "M + R2");
        // Mismo botón+mod en otra fila libera la anterior; el par
        // directo (R2 sin M) convive con el M+R2.
        values.assign(7, Button::R2, false);
        assert_eq!(values.actions[7], ShortcutAction::HoldFf);
        assert_eq!(values.actions[6], ShortcutAction::ToggleFf);
        // X (unbind) deja la fila en Off.
        values.unbind(6);
        assert_eq!(values.label(6), "Off");
        assert_eq!(values.actions[6], ShortcutAction::None);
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
        // Screenshot (fila 8) se asigna a `M + Y` (tras los directos):
        // Save & Quit, que llevaba ese par, deja de usarla.
        for _ in 0..20 {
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
            mods: vec![true; SHORTCUT_ITEMS.len()],
            ff_audio: false,
        };
        let toml = toml::to_string(&sv).unwrap();
        let back: ShortcutValues = toml::from_str(&toml).unwrap();
        assert_eq!(back.actions[0], ShortcutAction::Rewind);
    }

    #[test]
    fn rewind_row_cycles_through_off_and_bindable_buttons() {
        let mut values = ShortcutValues::default();
        // Hold Rewind es la fila 9; arranca en Off (sin binding de fábrica).
        assert_eq!(values.actions[9], ShortcutAction::None);
        assert_eq!(values.label(9), "Off");
        values.cycle(9, 1);
        assert_eq!(values.actions[9], ShortcutAction::Rewind);
        assert_eq!(values.label(9), "A", "primer ciclo: botón directo");
        for _ in 0..16 {
            values.cycle(9, 1);
        }
        assert_eq!(values.label(9), "M + A", "segundo bloque: con M");
        // `M` + A con la fila Rewind dispararía el atajo: la acción correcta.
        let mut engine = ComboEngine::new(values);
        engine.process(Button::Menu, true);
        assert_eq!(
            engine.process(Button::A, true),
            Some((ShortcutAction::Rewind, true))
        );
    }
}
