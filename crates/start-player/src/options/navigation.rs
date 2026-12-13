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
            Self::SaveForConsole => "Saved console config",
            Self::SaveForGame => "Saved game config",
            Self::RestoreDefaults => "Restored defaults.",
        }
    }
}

pub const SAVE_CHANGES_ITEMS: [&str; 3] = ["Save for console", "Save for game", "Restore defaults"];

/// Opciones de `Frontend`. `Debug HUD` conectado (FPS/frametime) y `Rewind`
/// real. Cualquier ajuste que rompa `audio.rs`/`pacer.rs` queda fuera.
/// Frontend curado por defecto (esenciales del jugador). `debug_hud` sigue
/// serializado en `FrontendValues` (`#[serde(default)]`) aunque su fila esté
/// oculta; `FRONTEND_LABELS` se mantiene para `set`/`raw`/`label`.
/// `Screen Sharpness`, `Audio Resampling Quality` y `Core Sync` son
/// visibles desde PR-2/PR-3 (antes Sharpness estaba oculta pese a
/// aplicarse en la sesión).
pub const FRONTEND_ITEMS: [&str; 9] = [
    "Screen Scaling",
    "Screen Sharpness",
    "Screen Effect",
    "Overlay",
    "Max FF Speed",
    "CPU Speed",
    "Rewind",
    "Audio Resampling Quality",
    "Core Sync",
];

/// Etiquetas visibles, una por opción y valor, ya resueltas para el render.
pub type FrontendLabels = [&'static [&'static str]; 10];

pub const FRONTEND_LABELS: FrontendLabels = [
    // Screen Scaling: Original = 1:1, Aspect = mantener proporción, Cropped =
    // recorte sin deformar, Fullscreen = ocupar la pantalla. Índices 0..=3 intactos
    // (valores crudos).
    &["Original", "Aspect", "Cropped", "Fullscreen"],
    &["Sharp", "Smooth"],
    &["None", "Grid", "LCD3x", "Dot"],
    &["Off", "2x", "3x", "4x", "6x", "8x"],
    &["Off", "On"],
    &["Auto", "Performance", "Power Save"],
    &["Off", "On"],
    // Overlay (índice 7): solo None estático; los nombres de fichero
    // reales los resuelve la sesión desde `<rom_dir>/Overlays/`.
    &["None"],
    // Audio Resampling Quality (índice 8): 0=Low lineal, 1=Medium
    // 16 taps, 2=High 32 taps (defecto, paridad NextUI), 3=Max 48 taps.
    &["Low", "Medium", "High", "Max"],
    // Core Sync (índice 9): 0=Auto (defecto), 1=Screen, 2=Native.
    &["Auto", "Screen", "Native"],
];

/// Fotografía de un nivel de la pila de navegación de `Options`: al
/// volver atrás (`B`) se restaura exactamente su selección (el scroll de
/// las listas se deriva de la selección, así que queda restaurado con ella).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionsNavFrame {
    pub screen: OptionsScreen,
    pub category: Option<String>,
    pub selected: usize,
}

/// Estado de navegación y edición de `Options`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InGameOptionsState {
    pub screen: OptionsScreen,
    pub selected: usize,
    /// `true` cuando alguna opción cambió y aún no se guardó.
    pub dirty: bool,
    pub loaded_from: super::ConfigSource,
    /// Confirmación pendiente de mostrar (aviso temporal, ver TTL abajo).
    pub confirmation: Option<String>,
    /// Instante en que se fijó `confirmation`; caduca a los 3 s.
    pub confirmation_at: Option<Instant>,
    /// Categoría V2 abierta dentro de `Emulator` (`None` = vista raíz).
    pub category: Option<String>,
    /// Origen del marquee de la fila seleccionada.
    pub marquee_started: Option<Instant>,
    /// Pila de niveles padre: cada entrada guarda `(screen, category,
    /// selected)` del nivel que se estaba mirando antes de entrar en un
    /// submenú; `B` lo restaura en lugar de resetear a 0.
    pub stack: Vec<OptionsNavFrame>,
}

/// Ventana de visibilidad del aviso de guardado en `Save Changes`.
pub const SAVE_CONFIRMATION_TTL: std::time::Duration = std::time::Duration::from_secs(3);

impl InGameOptionsState {
    /// Fija la confirmación con su instante (para la caducidad de 3 s).
    pub fn confirm(&mut self, message: String, now: Instant) {
        self.confirmation = Some(message);
        self.confirmation_at = Some(now);
    }

    /// Confirmación vigente en `now` (ninguna si caducó o no hay).
    pub fn confirmation_visible(&self, now: Instant) -> Option<&str> {
        let at = self.confirmation_at?;
        if now.saturating_duration_since(at) < SAVE_CONFIRMATION_TTL {
            self.confirmation.as_deref()
        } else {
            None
        }
    }
}

impl Default for InGameOptionsState {
    fn default() -> Self {
        Self {
            screen: OptionsScreen::Main,
            selected: 0,
            dirty: false,
            loaded_from: super::ConfigSource::Defaults,
            confirmation: None,
            confirmation_at: None,
            category: None,
            marquee_started: None,
            stack: Vec::new(),
        }
    }
}

impl InGameOptionsState {
    fn push_current(&mut self) {
        self.stack.push(OptionsNavFrame {
            screen: self.screen,
            category: self.category.clone(),
            selected: self.selected,
        });
    }

    fn restore(&mut self, frame: OptionsNavFrame) {
        self.screen = frame.screen;
        self.category = frame.category;
        self.selected = frame.selected;
        self.confirmation = None;
        self.confirmation_at = None;
        self.marquee_started = None;
    }

    /// Entrada hacia adelante a un submenú: guarda el nivel actual en la
    /// pila y el submenú nuevo arranca en su primera fila.
    pub fn enter(&mut self, screen: OptionsScreen) {
        self.push_current();
        self.screen = screen;
        self.selected = 0;
        self.confirmation = None;
        self.confirmation_at = None;
        self.category = None;
        self.marquee_started = None;
    }

    /// Vuelta atrás (`B`): restaura el nivel padre guardado al entrar
    /// (misma pantalla, categoría y selección); si la pila está vacía,
    /// cae en `parent` con la selección a 0.
    pub fn go_back(&mut self, parent: OptionsScreen) {
        match self.stack.pop() {
            Some(frame) => self.restore(frame),
            None => {
                self.screen = parent;
                self.selected = 0;
                self.confirmation = None;
                self.confirmation_at = None;
                self.category = None;
                self.marquee_started = None;
            }
        }
    }

    /// Salida completa del menú `Options` (cerrar/reabrir el menú de
    /// pausa): limpia la pila para que la próxima apertura nazca limpia.
    pub fn leave(&mut self) {
        self.stack.clear();
        self.screen = OptionsScreen::Settings;
        self.selected = 0;
        self.confirmation = None;
        self.confirmation_at = None;
        self.category = None;
        self.marquee_started = None;
    }

    pub fn enter_category(&mut self, key: &str) {
        self.push_current();
        self.category = Some(key.to_owned());
        self.selected = 0;
        self.marquee_started = None;
    }

    pub fn leave_category(&mut self) {
        match self.stack.pop() {
            Some(frame) => self.restore(frame),
            None => {
                self.category = None;
                self.selected = 0;
                self.marquee_started = None;
            }
        }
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

    /// Re-acota `selected` al rango vigente `0..len` (0 si no hay filas).
    /// Se llama al reconstruir las filas de Emulator tras una
    /// re-declaración del core que las reduzca, ANTES de pintar o de
    /// usar la selección (no solo al moverse).
    pub fn clamp_selection(&mut self, len: usize) {
        let clamped = if len == 0 {
            0
        } else {
            self.selected.min(len - 1)
        };
        if clamped != self.selected {
            self.selected = clamped;
            self.marquee_started = None;
        }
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
    /// Rewind real (anillo `serialize`/`unserialize`); `#[serde(default)]`.
    pub rewind: u8,
    /// Bezel/superposición: 0 = `None` (defecto), `>=2` = índice en la
    /// lista descubierta de `<rom_dir>/Overlays/`. El antiguo `1`
    /// (`Auto`, eliminado) se migra a `None` al cargar (ver
    /// `sanitize_overlay`).
    #[serde(default = "default_overlay")]
    pub overlay: u8,
    /// Calidad del resampler de audio (`0`=Low lineal, `1`=Medium 16 taps,
    /// `2`=High 32 taps, `3`=Max 48 taps). Defecto `2` (High, paridad
    /// NextUI) para TOML antiguos sin el campo y en memoria.
    #[serde(default = "default_audio_resampling")]
    pub audio_resampling: u8,
    /// Sincronización con el panel (`0`=Auto por defecto, `1`=Screen,
    /// `2`=Native). El `0` es el default natural de `u8`.
    #[serde(default)]
    pub core_sync: u8,
}

/// Defecto de `overlay` para TOML antiguos sin el campo: `None`.
fn default_overlay() -> u8 {
    0
}

/// Defecto de `audio_resampling` para TOML antiguos sin el campo: High.
pub fn default_audio_resampling() -> u8 {
    2
}

impl Default for FrontendValues {
    fn default() -> Self {
        Self {
            screen_scaling: 1,   // Aspect
            screen_sharpness: 0, // Sharp (NEAREST)
            screen_effect: 0,    // None
            max_ff_speed: 3,     // 4x
            debug_hud: 0,        // Off
            // Auto global y uniforme: `OptionsConfig::defaults_for`
            // siembra este mismo Auto (0) en los siete sistemas, sin
            // excepción por sistema (ver `options/config.rs`).
            cpu_speed: 0,
            rewind: 0,                                    // Off
            overlay: 0,                                   // None
            audio_resampling: default_audio_resampling(), // High
            core_sync: 0,                                 // Auto
        }
    }
}

/// Sistemas portátiles con efectos LCD de pantalla (`GB`/`GBC`/`GBA`).
/// En el resto (`NES`, `SNES`, `PS`, `MD`, …) el efecto se fuerza a
/// `None` al aplicar, para no proyectar una rejilla de portátil sobre
/// una pantalla de sobremesa.
pub fn is_portable_tag(tag: &str) -> bool {
    [
        "GB", "GBC", "GBA", "GG", "NGP", "NGPC", "WS", "WSC", "LYNX", "POKE", "PCE",
    ]
    .iter()
    .any(|portable| tag.eq_ignore_ascii_case(portable))
}

/// ¿Es un sistema portátil con efectos LCD de pantalla? Alias semántico
/// de `is_portable_tag` para el filtrado de filas del menú Frontend.
pub fn is_handheld_system(tag: &str) -> bool {
    is_portable_tag(tag)
}

/// Nombre de la fila que solo existe en sistemas portátiles.
pub const SCREEN_EFFECT_ITEM: &str = "Screen Effect";

/// Índices de `FRONTEND_ITEMS` visibles para `tag`: `Screen Effect`
/// solo existe en portátiles; en sobremesa la fila se oculta
/// y el efecto queda forzado a `None` vía `effective_effect`.
pub fn frontend_visible_items(tag: &str) -> Vec<usize> {
    // Posición buscada por nombre: no depende del orden de la tabla.
    let effect_item = FRONTEND_ITEMS
        .iter()
        .position(|&name| name == SCREEN_EFFECT_ITEM);
    (0..FRONTEND_ITEMS.len())
        .filter(|&item| Some(item) != effect_item || is_handheld_system(tag))
        .collect()
}

impl FrontendValues {
    /// Modo de efecto realmente aplicado para `tag`: el guardado en
    /// sistemas portátiles y `0` (`None`) en el resto.
    pub fn effective_effect(&self, tag: &str) -> u8 {
        if !is_portable_tag(tag) {
            return 0;
        }
        // Valores `>=4` de configs antiguas (modos eliminados) caen a
        // `Grid` (1) en vez de romperse: el resto pasa tal cual 0..=3.
        match self.screen_effect {
            0..=3 => self.screen_effect,
            _ => 1,
        }
    }

    /// Sanea el índice de efecto cargado de un TOML antiguo: los modos
    /// eliminados (`>=4`) se mapean a `Grid` (1).
    pub fn sanitize_screen_effect(&mut self) {
        if self.screen_effect > 3 {
            self.screen_effect = 1;
        }
    }

    /// Migra el antiguo `overlay = 1` (`Auto`, eliminado) a `None` (0)
    /// sin romper la carga; el siguiente guardado ya persiste el 0.
    pub fn sanitize_overlay(&mut self) {
        if self.overlay == 1 {
            self.overlay = 0;
        }
    }

    pub fn label(&self, index: usize) -> &'static str {
        let values = [
            self.screen_scaling as usize,
            self.screen_sharpness as usize,
            self.screen_effect as usize,
            self.max_ff_speed as usize,
            self.debug_hud as usize,
            self.cpu_speed as usize,
            self.rewind as usize,
            self.overlay as usize,
            self.audio_resampling as usize,
            self.core_sync as usize,
        ];
        FRONTEND_LABELS
            .get(index)
            .and_then(|labels| {
                let raw = values.get(index).copied().unwrap_or(0);
                // Fila de efecto: índices de modos eliminados (>=4) se
                // muestran como `Grid`, igual que `effective_effect`.
                let idx = if index == 2 && raw > 3 {
                    1
                } else {
                    raw.min(labels.len().saturating_sub(1))
                };
                labels.get(idx)
            })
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
            self.rewind,
            self.overlay,
            self.audio_resampling,
            self.core_sync,
        ];
        raw.get(index).copied().unwrap_or(0) as usize
    }

    pub fn set(&mut self, index: usize, value: usize) {
        // Overlay (7) es dinámico: su lista real (None/Auto + ficheros
        // de `<sdcard>/Overlays/`) la conoce la sesión; aquí solo se
        // acota a u8 útil sin el clamp de las etiquetas estáticas.
        if index == 7 {
            self.overlay = value.min(254) as u8;
            return;
        }
        let Some(labels) = FRONTEND_LABELS.get(index) else {
            return;
        };
        let clamped = value.min(labels.len() - 1) as u8;
        match index {
            0 => self.screen_scaling = clamped,
            1 => self.screen_sharpness = clamped,
            2 => self.screen_effect = clamped,
            3 => self.max_ff_speed = clamped,
            4 => self.debug_hud = clamped,
            5 => self.cpu_speed = clamped,
            6 => self.rewind = clamped,
            7 => self.overlay = clamped,
            8 => self.audio_resampling = clamped,
            9 => self.core_sync = clamped,
            _ => {}
        }
    }

    pub fn indices(&self) -> [usize; 10] {
        [
            self.screen_scaling as usize,
            self.screen_sharpness as usize,
            self.screen_effect as usize,
            self.max_ff_speed as usize,
            self.debug_hud as usize,
            self.cpu_speed as usize,
            self.rewind as usize,
            self.overlay as usize,
            self.audio_resampling as usize,
            self.core_sync as usize,
        ]
    }
}

/// `FRONTEND_ITEMS[i]` → índice real en `FrontendValues`/`FRONTEND_LABELS`.
pub fn frontend_field_index(item: usize) -> usize {
    match item {
        0 => 0, // Screen Scaling
        1 => 1, // Screen Sharpness
        2 => 2, // Screen Effect
        3 => 7, // Overlay
        4 => 3, // Max FF Speed
        5 => 5, // CPU Speed
        6 => 6, // Rewind
        7 => 8, // Audio Resampling Quality
        8 => 9, // Core Sync
        _ => 0,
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
        // Default global y uniforme por sistema: Auto (0) en todos.
        assert_eq!(values.cpu_speed, 0);
        assert_eq!(values.label(5), "Auto");
        assert_eq!(values.label(6), "Off");
        // Nuevas etiquetas: `Original` (1:1) y `Power Save`.
        let original = FrontendValues {
            screen_scaling: 0,
            ..FrontendValues::default()
        };
        assert_eq!(original.label(0), "Original");
        let power_save = FrontendValues {
            cpu_speed: 2,
            ..FrontendValues::default()
        };
        assert_eq!(power_save.label(5), "Power Save");
        // `Max FF Speed` ahora arranca en `Off`.
        let off_ff = FrontendValues {
            max_ff_speed: 0,
            ..FrontendValues::default()
        };
        assert_eq!(off_ff.label(3), "Off");
        // PR-2/PR-3: Audio Resampling Quality nace en High (2) y
        // Core Sync en Auto (0), también en `Default` en memoria.
        assert_eq!(values.audio_resampling, 2);
        assert_eq!(values.label(8), "High");
        assert_eq!(values.core_sync, 0);
        assert_eq!(values.label(9), "Auto");
    }

    #[test]
    fn options_navigation_clamps_and_wraps_values() {
        let mut state = InGameOptionsState::default();
        state.enter(OptionsScreen::Frontend);
        assert_eq!(state.screen, OptionsScreen::Frontend);
        state.move_selection(false, FRONTEND_ITEMS.len());
        assert_eq!(state.selected, 1);
        state.move_selection(true, FRONTEND_ITEMS.len());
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
        // Derecha en Screen Scaling: Aspect -> Cropped (recorte sin deformar).
        let next = state.step_value(1, FRONTEND_LABELS[0].len(), values.raw(0));
        values.set(0, next);
        assert_eq!(values.label(0), "Cropped");
        // Izquierda en CPU Speed: Performance -> Auto (con el default
        // global ya en Auto, se parte de un Performance explícito).
        values.set(5, 1);
        assert_eq!(values.label(5), "Performance");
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
    fn frontend_is_curated_and_debug_hud_hidden_but_serialized() {
        // Frontend curado: solo esenciales; `debug_hud` oculto pero
        // serializado. `Screen Sharpness` (antes oculta) ya es visible.
        assert_eq!(
            FRONTEND_ITEMS,
            [
                "Screen Scaling",
                "Screen Sharpness",
                "Screen Effect",
                "Overlay",
                "Max FF Speed",
                "CPU Speed",
                "Rewind",
                "Audio Resampling Quality",
                "Core Sync",
            ]
        );
        assert!(!FRONTEND_ITEMS.contains(&"Debug HUD"));
        assert!(FRONTEND_ITEMS.contains(&"Screen Sharpness"));
        assert!(FRONTEND_ITEMS.contains(&"Screen Effect"));
        // mapa a índices reales de `FrontendValues` (remapeado PR-2/PR-3).
        assert_eq!(frontend_field_index(0), 0);
        assert_eq!(frontend_field_index(1), 1);
        assert_eq!(frontend_field_index(2), 2);
        assert_eq!(frontend_field_index(3), 7);
        assert_eq!(frontend_field_index(4), 3);
        assert_eq!(frontend_field_index(5), 5);
        assert_eq!(frontend_field_index(6), 6);
        assert_eq!(frontend_field_index(7), 8);
        assert_eq!(frontend_field_index(8), 9);
        // `debug_hud` sigue en TOML; TOML viejo sin él carga.
        let old = "screen_scaling=1\nscreen_sharpness=0\nscreen_effect=0\nmax_ff_speed=3\ndebug_hud=1\ncpu_speed=1\n";
        let values: FrontendValues = toml::from_str(old).unwrap();
        assert_eq!(values.debug_hud, 1);
        assert!(toml::to_string(&values).unwrap().contains("debug_hud"));
        assert_eq!(values.rewind, 0);
        // TOML viejo sin los campos nuevos: High (2) y Auto (0).
        assert_eq!(default_audio_resampling(), 2);
        assert_eq!(values.audio_resampling, 2);
        assert_eq!(values.label(8), "High");
        assert_eq!(values.core_sync, 0);
        assert_eq!(values.label(9), "Auto");
        let round = toml::to_string(&values).unwrap();
        assert!(round.contains("audio_resampling"));
        assert!(round.contains("core_sync"));
    }

    #[test]
    fn audio_resampling_and_core_sync_step_with_wrap() {
        let mut state = InGameOptionsState::default();
        let mut values = FrontendValues::default();
        // Audio (8): Low/Medium/High/Max en orden de índice, con wrap.
        assert_eq!(FRONTEND_LABELS[8], ["Low", "Medium", "High", "Max"]);
        values.set(8, 0);
        for expected in ["Medium", "High", "Max", "Low"] {
            let next = state.step_value(1, FRONTEND_LABELS[8].len(), values.raw(8));
            values.set(8, next);
            assert_eq!(values.label(8), expected);
        }
        let next = state.step_value(-1, FRONTEND_LABELS[8].len(), values.raw(8));
        values.set(8, next);
        assert_eq!(values.label(8), "Max");
        // Core Sync (9): Auto/Screen/Native en orden, con wrap.
        assert_eq!(FRONTEND_LABELS[9], ["Auto", "Screen", "Native"]);
        assert_eq!(values.raw(9), 0);
        for expected in ["Screen", "Native", "Auto"] {
            let next = state.step_value(1, FRONTEND_LABELS[9].len(), values.raw(9));
            values.set(9, next);
            assert_eq!(values.label(9), expected);
        }
        assert_eq!(values.indices()[8], values.audio_resampling as usize);
        assert_eq!(values.indices()[9], values.core_sync as usize);
        // Fuera de rango no rompe ni pisa otros campos.
        values.set(99, 1);
        assert_eq!(values.audio_resampling, 3);
    }

    #[test]
    fn clamp_selection_reacota_tras_reduccion_de_filas() {
        let mut state = InGameOptionsState {
            selected: 7,
            ..InGameOptionsState::default()
        };
        state.clamp_selection(3);
        assert_eq!(state.selected, 2);
        state.clamp_selection(10);
        assert_eq!(state.selected, 2, "dentro de rango no se toca");
        state.selected = 5;
        state.clamp_selection(0);
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn rewind_field_is_serde_default_and_toml_compatible() {
        // TOML guardado viejo sin `rewind` no rompe.
        let old = "screen_scaling=1
screen_sharpness=0
screen_effect=0
max_ff_speed=3
debug_hud=0
cpu_speed=1
";
        let mut values: FrontendValues = toml::from_str(old).unwrap();
        assert_eq!(values.rewind, 0);
        assert_eq!(values.debug_hud, 0); // Debug HUD sigue serializado
        assert_eq!(values.label(6), "Off");
        // TOML viejo sin `overlay`: defecto `None` (0), serializado.
        assert_eq!(values.overlay, 0);
        assert_eq!(values.label(7), "None");
        assert!(!FRONTEND_LABELS[7].contains(&"Auto"), "Auto ya no existe");
        // TOML con el antiguo `overlay = 1` (Auto): migra a None.
        let legacy: FrontendValues = toml::from_str("overlay=1\n").unwrap();
        let mut legacy = legacy;
        legacy.sanitize_overlay();
        assert_eq!(legacy.overlay, 0);
        // Selección dinámica (>=2): `set` no la clampea a las etiquetas
        // estáticas; la sesión resuelve el nombre real del fichero.
        values.set(7, 3);
        assert_eq!(values.raw(7), 3);
        assert_eq!(values.indices()[7], 3);
        // `debug_hud` se conserva en el esquema (no se borra).
        let round = toml::to_string(&values).unwrap();
        assert!(round.contains("debug_hud"));
        assert!(round.contains("overlay"));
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
    fn back_restores_parent_selection_after_entering_a_submenu() {
        // Settings -> Emulator (raíz) -> categoría Audio -> B: la raíz
        // debe recuperar la fila de la categoría (Audio), no volver a 0.
        let mut state = InGameOptionsState::default();
        state.enter(OptionsScreen::Settings);
        state.enter(OptionsScreen::Emulator);
        state.selected = 2; // fila Audio en la raíz
        state.enter_category("audio");
        assert_eq!(state.category.as_deref(), Some("audio"));
        assert_eq!(state.selected, 0, "un submenú nuevo arranca en 0");
        state.move_selection(false, 5);
        state.move_selection(false, 5);
        assert_eq!(state.selected, 2);
        state.leave_category();
        assert_eq!(state.category, None);
        assert_eq!(
            state.selected, 2,
            "B desde Audio restaura la fila padre de la raíz de Emulator"
        );

        // Shaders -> ShaderParameters -> B: restaura el cursor de Shaders.
        let mut state = InGameOptionsState::default();
        state.enter(OptionsScreen::Settings);
        state.enter(OptionsScreen::Shaders);
        state.selected = 4;
        state.enter(OptionsScreen::ShaderParameters);
        assert_eq!(state.selected, 0);
        state.selected = 1;
        state.go_back(OptionsScreen::Shaders);
        assert_eq!(state.screen, OptionsScreen::Shaders);
        assert_eq!(state.selected, 4);

        // Frontend -> B: vuelve a Settings (padre) sin tocar su cursor.
        state.go_back(OptionsScreen::Settings);
        assert_eq!(state.screen, OptionsScreen::Settings);

        // Salir por completo del menú limpia la pila: la próxima entrada
        // a un submenú vuelve a arrancar en 0.
        state.leave();
        assert!(state.stack.is_empty());
        state.enter(OptionsScreen::Emulator);
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn emulator_value_changes_with_left_and_right() {
        let mut state = InGameOptionsState::default();
        let mut values = FrontendValues::default();
        let next = state.step_value(1, FRONTEND_LABELS[2].len(), values.raw(2));
        values.set(2, next);
        assert_eq!(values.label(2), "Grid");
        let next = state.step_value(-1, FRONTEND_LABELS[2].len(), values.raw(2));
        values.set(2, next);
        assert_eq!(values.label(2), "None");
        assert!(state.dirty);
    }

    #[test]
    fn screen_effect_labels_cover_the_four_lcd_modes() {
        assert_eq!(FRONTEND_LABELS[2], ["None", "Grid", "LCD3x", "Dot"]);
        let mut values = FrontendValues::default();
        for (index, label) in FRONTEND_LABELS[2].iter().enumerate() {
            values.set(2, index);
            assert_eq!(values.label(2), *label);
            assert_eq!(values.raw(2), index);
        }
        // Un índice de un modo eliminado (>=4, p. ej. de un TOML antiguo)
        // se muestra y aplica como `Grid` (1), sin romperse.
        values.screen_effect = 99;
        assert_eq!(values.raw(2), 99);
        assert_eq!(values.label(2), "Grid");
        assert_eq!(values.effective_effect("GBA"), 1);
        values.screen_effect = 4;
        assert_eq!(values.label(2), "Grid");
        assert_eq!(values.effective_effect("GB"), 1);
        values.sanitize_screen_effect();
        assert_eq!(values.raw(2), 1);
    }

    #[test]
    fn screen_effect_is_forced_off_outside_portable_systems() {
        assert!(is_portable_tag("GB"));
        assert!(is_portable_tag("gbc"));
        assert!(is_portable_tag("GBA"));
        assert!(!is_portable_tag("NES"));
        assert!(!is_portable_tag("SNES"));
        assert!(!is_portable_tag("PS"));
        assert!(!is_portable_tag("MD"));

        let mut values = FrontendValues::default();
        values.set(2, 3); // Dot
        assert_eq!(values.effective_effect("GB"), 3);
        assert_eq!(values.effective_effect("GBC"), 3);
        assert_eq!(values.effective_effect("GBA"), 3);
        assert_eq!(values.effective_effect("NES"), 0);
        assert_eq!(values.effective_effect("SNES"), 0);
        assert_eq!(values.effective_effect("PS"), 0);
        assert_eq!(values.effective_effect("MD"), 0);
        // El valor guardado no se mutationa al forzar en sistemas ajenos.
        assert_eq!(values.raw(2), 3);
    }

    #[test]
    fn screen_effect_row_only_visible_on_handheld_systems() {
        // Screen Effect se busca por nombre (ítem 2 tras PR-2), no por
        // posición fija. Screen Sharpness sí es visible en todo sistema.
        let effect_item = FRONTEND_ITEMS
            .iter()
            .position(|&name| name == SCREEN_EFFECT_ITEM)
            .unwrap();
        assert_eq!(FRONTEND_ITEMS[effect_item], "Screen Effect");
        assert_eq!(frontend_field_index(effect_item), 2);
        let sharpness_item = FRONTEND_ITEMS
            .iter()
            .position(|&name| name == "Screen Sharpness")
            .unwrap();
        assert_eq!(frontend_field_index(sharpness_item), 1);
        for tag in [
            "GB", "GBC", "GBA", "GG", "NGP", "NGPC", "WS", "WSC", "LYNX", "PCE",
        ] {
            assert!(is_handheld_system(tag), "{tag} must be handheld");
            assert!(
                frontend_visible_items(tag).contains(&effect_item),
                "{tag} must show the Screen Effect row"
            );
            assert!(
                frontend_visible_items(tag).contains(&sharpness_item),
                "{tag} must show the Screen Sharpness row"
            );
            assert_eq!(frontend_visible_items(tag).len(), FRONTEND_ITEMS.len());
        }
        for tag in ["NES", "SNES", "PS", "MD"] {
            assert!(!is_handheld_system(tag), "{tag} must not be handheld");
            let visible = frontend_visible_items(tag);
            assert!(
                !visible.contains(&effect_item),
                "{tag} must hide the Screen Effect row"
            );
            assert!(
                visible.contains(&sharpness_item),
                "{tag} must show the Screen Sharpness row"
            );
            assert_eq!(visible.len(), FRONTEND_ITEMS.len() - 1);
        }
    }

    #[test]
    fn saved_confirmation_is_exact_and_expires_after_three_seconds() {
        assert_eq!(
            SaveChangesAction::SaveForConsole.confirmation(),
            "Saved console config"
        );
        assert_eq!(
            SaveChangesAction::SaveForGame.confirmation(),
            "Saved game config"
        );

        let mut state = InGameOptionsState::default();
        let now = Instant::now();
        state.confirm("Saved console config".to_owned(), now);
        assert_eq!(
            state.confirmation_visible(now),
            Some("Saved console config")
        );
        assert_eq!(
            state.confirmation_visible(now + std::time::Duration::from_millis(2999)),
            Some("Saved console config")
        );
        assert_eq!(
            state.confirmation_visible(now + SAVE_CONFIRMATION_TTL),
            None
        );
    }
}
