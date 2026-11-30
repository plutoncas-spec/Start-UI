//! Navegación pura del menú `Options` in-game.
//!
//! `Ui` mantiene los flags históricos (`settings_mode`, `controls_mode`) para
//! no alterar pantallas aprobadas; este estado añade las subpantallas nuevas
//! sin tocar medallones, fuentes ni el selector compartido.

use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Subpantallas alcanzables desde `Settings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionsScreen {
    Main,
    Settings,
    Frontend,
    Emulator,
    Shaders,
    ShaderParameters,
    Cheats,
    Controls,
    Shortcuts,
    SaveChanges,
}

impl OptionsScreen {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Main => "Main",
            Self::Settings => "Settings",
            Self::Frontend => "Frontend",
            Self::Emulator => "Emulator",
            Self::Shaders => "Shaders",
            Self::ShaderParameters => "Shader Parameters",
            Self::Cheats => "Cheats",
            Self::Controls => "Controls",
            Self::Shortcuts => "Shortcuts",
            Self::SaveChanges => "Save Changes",
        }
    }
}

/// Acciones del submenú `Save Changes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveChangesAction {
    SaveForConsole,
    SaveForGame,
    RestoreDefaults,
}

impl SaveChangesAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::SaveForConsole => "Save for console",
            Self::SaveForGame => "Save for game",
            Self::RestoreDefaults => "Restore defaults",
        }
    }

    pub fn confirmation(self) -> &'static str {
        match self {
            Self::SaveForConsole => "Saved for console.",
            Self::SaveForGame => "Saved for game.",
            Self::RestoreDefaults => "Restored defaults.",
        }
    }
}

pub const SAVE_CHANGES_ITEMS: [&str; 3] = ["Save for console", "Save for game", "Restore defaults"];

/// Las seis opciones seguras de `Frontend`. Rewind y cualquier ajuste que
/// afecte a `audio.rs` o `pacer.rs` quedan fuera de esta fase.
pub const FRONTEND_ITEMS: [&str; 6] = [
    "Screen Scaling",
    "Screen Sharpness",
    "Screen Effect",
    "Max FF Speed",
    "Debug HUD",
    "CPU Speed",
];

/// Etiquetas visibles, una por opción y valor, ya resueltas para el render.
pub type FrontendLabels = [&'static [&'static str]; 6];

pub const FRONTEND_LABELS: FrontendLabels = [
    &["Native", "Aspect", "Aspect Screen", "Fullscreen"],
    &["Sharp", "Smooth"],
    &["None", "Line", "Grid"],
    &["None", "2x", "3x", "4x", "6x", "8x"],
    &["Off", "On"],
    &["Auto", "Performance", "Powersave"],
];

/// Estado de navegación y edición de `Options`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InGameOptionsState {
    pub screen: OptionsScreen,
    pub selected: usize,
    /// `true` cuando alguna opción cambió y aún no se guardó.
    pub dirty: bool,
    pub loaded_from: super::ConfigSource,
    /// Confirmación pendiente de mostrar en el cuerpo de la subpantalla.
    pub confirmation: Option<String>,
    /// Categoría V2 abierta dentro de `Emulator` (`None` = vista raíz).
    pub category: Option<String>,
    /// Origen del marquee de la fila seleccionada.
    pub marquee_started: Option<Instant>,
}

impl Default for InGameOptionsState {
    fn default() -> Self {
        Self {
            screen: OptionsScreen::Main,
            selected: 0,
            dirty: false,
            loaded_from: super::ConfigSource::Defaults,
            confirmation: None,
            category: None,
            marquee_started: None,
        }
    }
}

impl InGameOptionsState {
    pub fn enter(&mut self, screen: OptionsScreen) {
        self.screen = screen;
        self.selected = 0;
        self.confirmation = None;
        self.category = None;
        self.marquee_started = None;
    }

    pub fn leave(&mut self) {
        self.screen = OptionsScreen::Settings;
        self.selected = 0;
        self.confirmation = None;
        self.category = None;
        self.marquee_started = None;
    }

    pub fn enter_category(&mut self, key: &str) {
        self.category = Some(key.to_owned());
        self.selected = 0;
        self.marquee_started = None;
    }

    pub fn leave_category(&mut self) {
        self.category = None;
        self.selected = 0;
        self.marquee_started = None;
    }

    pub fn move_selection(&mut self, up: bool, len: usize) {
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = if up {
            self.selected.saturating_sub(1)
        } else {
            (self.selected + 1).min(len - 1)
        };
        if next != self.selected {
            self.marquee_started = None;
        }
        self.selected = next;
    }

    pub fn step_value(&mut self, delta: i32, len: usize, current: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let next = (current as i32 + delta).rem_euclid(len as i32) as usize;
        if next != current {
            self.dirty = true;
        }
        next
    }
}

/// Configuración de `Frontend` que Viaja entre la sesión y el archivo TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FrontendValues {
    pub screen_scaling: u8,
    pub screen_sharpness: u8,
    pub screen_effect: u8,
    pub max_ff_speed: u8,
    pub debug_hud: u8,
    pub cpu_speed: u8,
}

impl Default for FrontendValues {
    fn default() -> Self {
        Self {
            screen_scaling: 1,   // Aspect
            screen_sharpness: 0, // Sharp (NEAREST)
            screen_effect: 0,    // None
            max_ff_speed: 3,     // 4x
            debug_hud: 0,        // Off
            cpu_speed: 1,        // Performance en juego
        }
    }
}

impl FrontendValues {
    pub fn label(&self, index: usize) -> &'static str {
        let values = [
            self.screen_scaling as usize,
            self.screen_sharpness as usize,
            self.screen_effect as usize,
            self.max_ff_speed as usize,
            self.debug_hud as usize,
            self.cpu_speed as usize,
        ];
        FRONTEND_LABELS
            .get(index)
            .and_then(|labels| labels.get(values.get(index).copied().unwrap_or(0)))
            .copied()
            .unwrap_or("")
    }

    /// Índice crudo de la opción `index`, con límites de la tabla visible.
    pub fn raw(&self, index: usize) -> usize {
        let raw = [
            self.screen_scaling,
            self.screen_sharpness,
            self.screen_effect,
            self.max_ff_speed,
            self.debug_hud,
            self.cpu_speed,
        ];
        raw.get(index).copied().unwrap_or(0) as usize
    }

    pub fn set(&mut self, index: usize, value: usize) {
        let clamped = value.min(FRONTEND_LABELS[index].len() - 1) as u8;
        match index {
            0 => self.screen_scaling = clamped,
            1 => self.screen_sharpness = clamped,
            2 => self.screen_effect = clamped,
            3 => self.max_ff_speed = clamped,
            4 => self.debug_hud = clamped,
            5 => self.cpu_speed = clamped,
            _ => {}
        }
    }

    pub fn indices(&self) -> [usize; 6] {
        [
            self.screen_scaling as usize,
            self.screen_sharpness as usize,
            self.screen_effect as usize,
            self.max_ff_speed as usize,
            self.debug_hud as usize,
            self.cpu_speed as usize,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontend_defaults_match_the_requested_menu() {
        let values = FrontendValues::default();
        assert_eq!(values.label(0), "Aspect");
        assert_eq!(values.label(1), "Sharp");
        assert_eq!(values.label(2), "None");
        assert_eq!(values.label(3), "4x");
        assert_eq!(values.label(4), "Off");
        assert_eq!(values.label(5), "Performance");
    }

    #[test]
    fn options_navigation_clamps_and_wraps_values() {
        let mut state = InGameOptionsState::default();
        state.enter(OptionsScreen::Frontend);
        assert_eq!(state.screen, OptionsScreen::Frontend);
        state.move_selection(false, 6);
        assert_eq!(state.selected, 1);
        state.move_selection(true, 6);
        assert_eq!(state.selected, 0);
        let next = state.step_value(-1, 4, 0);
        assert_eq!(next, 3);
        assert!(state.dirty);
    }

    #[test]
    fn settings_rows_enter_frontend_and_save_changes() {
        let mut state = InGameOptionsState::default();
        assert_eq!(state.screen, OptionsScreen::Main);
        state.enter(OptionsScreen::Frontend);
        assert_eq!(state.screen.as_str(), "Frontend");
        state.leave();
        assert_eq!(state.screen, OptionsScreen::Settings);
        state.enter(OptionsScreen::SaveChanges);
        assert_eq!(state.screen.as_str(), "Save Changes");
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn left_and_right_step_frontend_values_with_wrap() {
        let mut state = InGameOptionsState::default();
        let mut values = FrontendValues::default();
        // Derecha en Screen Scaling: Aspect -> Aspect Screen.
        let next = state.step_value(1, FRONTEND_LABELS[0].len(), values.raw(0));
        values.set(0, next);
        assert_eq!(values.label(0), "Aspect Screen");
        // Izquierda en CPU Speed: Performance -> Auto.
        let next = state.step_value(-1, FRONTEND_LABELS[5].len(), values.raw(5));
        values.set(5, next);
        assert_eq!(values.label(5), "Auto");
        // Izquierda desde el primer valor de Sharpness envuelve a Smooth.
        let next = state.step_value(-1, FRONTEND_LABELS[1].len(), values.raw(1));
        values.set(1, next);
        assert_eq!(values.label(1), "Smooth");
        assert!(state.dirty);
    }
    #[test]
    fn emulator_category_navigation_and_empty_state() {
        let mut state = InGameOptionsState::default();
        state.enter(OptionsScreen::Emulator);
        assert_eq!(state.screen, OptionsScreen::Emulator);
        assert!(state.category.is_none());
        state.enter_category("video");
        assert_eq!(state.category.as_deref(), Some("video"));
        state.move_selection(false, 1);
        assert_eq!(state.selected, 0);
        state.leave_category();
        assert!(state.category.is_none());
        state.move_selection(false, 0);
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn emulator_value_changes_with_left_and_right() {
        let mut state = InGameOptionsState::default();
        let mut values = FrontendValues::default();
        let next = state.step_value(1, FRONTEND_LABELS[2].len(), values.raw(2));
        values.set(2, next);
        assert_eq!(values.label(2), "Line");
        let next = state.step_value(-1, FRONTEND_LABELS[2].len(), values.raw(2));
        values.set(2, next);
        assert_eq!(values.label(2), "None");
        assert!(state.dirty);
    }
}
