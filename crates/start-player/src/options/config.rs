//! Configuración propia del menú `Options`, en TOML puro y 100 % Rust.
//!
//! Precedencia: juego > consola > defaults. Las rutas viven bajo
//! `<USERDATA_PATH>/options/<tag>-<core>/` y nunca tocan `Saves/`, `States/`,
//! `settings.toml` ni `minarch.cfg`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::combo::ShortcutValues;
use crate::input::ControlValues;
use crate::pacer::is_ps_tag;

use super::cht::CheatState;
use super::navigation::{is_portable_tag, FrontendValues};
use super::shader_preset::ShaderState;

pub const OPTIONS_DIR: &str = "options";
pub const CONSOLE_FILE: &str = "console.toml";

fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Origien de los valores actualmente activos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConfigSource {
    #[default]
    Defaults,
    Console,
    Game,
}

impl ConfigSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Defaults => "Using defaults.",
            Self::Console => "Using console config.",
            Self::Game => "Using game config.",
        }
    }

    pub fn description(self) -> &'static str {
        self.as_str()
    }

    pub fn restored_message(self) -> &'static str {
        match self {
            Self::Defaults => "Restored defaults.",
            Self::Console | Self::Game => "Restored console defaults.",
        }
    }
}

/// Estado de la propia sección `Save Changes`: última acción realizada. Se
/// persiste con el resto de secciones para que las siete viajen juntas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SaveChangesState {
    /// Etiqueta de la última acción (`Save for console`, `Save for game`, ...).
    pub last_action: String,
}

/// Archivo TOML serializado por `Save Changes`. Cubre las siete secciones del
/// menú (`Frontend`, `Emulator`, `Shaders`, `Cheats`, `Controls`, `Shortcuts` y
/// `Save Changes`). Los campos nuevos tienen `default` para no invalidar
/// configuraciones escritas por versiones anteriores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OptionsConfig {
    /// 1/7: `Settings -> Frontend`.
    pub frontend: FrontendValues,
    /// 2/7: `Settings -> Emulator`, por clave libretro.
    pub core: BTreeMap<String, String>,
    /// 3/7: `Settings -> Shaders`.
    pub shaders: ShaderState,
    /// 4/7: `Settings -> Cheats`.
    pub cheats: CheatState,
    /// 5/7: `Settings -> Controls` (16 botones, turbo, modified, deadzone).
    pub controls: ControlValues,
    /// 6/7: `Settings -> Shortcuts` (`M + botón`).
    pub shortcuts: ShortcutValues,
    /// 7/7: `Settings -> Save Changes`.
    pub save_changes: SaveChangesState,
}

impl OptionsConfig {
    /// Defaults sembrados cuando no existe archivo para el `tag`: `Grid`
    /// en las tres portátiles (GB/GBC/GBA) y `None` en sistemas de
    /// sobremesa. Un archivo guardado por el usuario siempre manda sobre
    /// esta siembra (ver `load`); el usuario puede cambiar entre los
    /// cuatro modos al gusto.
    ///
    /// `cpu_speed`/`core_sync`/`audio_resampling`: `cpu_speed` siembra
    /// `Performance` (1) EXCLUSIVAMENTE en PS (pcsx_rearmed necesita el
    /// techo completo para sostener el JIT a 60 Hz); el resto de sistemas
    /// (GB/GBC/GBA/NES/SNES/SG) y cualquier otro `tag` siembran `Auto`
    /// (0). `core_sync` es `Auto` (0) y `audio_resampling` `High` (2) en
    /// todos. Un TOML guardado (juego > consola) nunca se pisa con esta
    /// siembra porque `load` solo la usa sin archivos.
    pub fn defaults_for(tag: &str) -> Self {
        let mut config = Self::defaults();
        config.frontend.screen_effect = if is_portable_tag(tag) {
            1 // Grid
        } else {
            0 // None
        };
        // Filtro mínimo por sistema: solo PS siembra Performance. El
        // resto coincide con `FrontendValues::default()`.
        config.frontend.cpu_speed = if is_ps_tag(tag) { 1 } else { 0 };
        config.frontend.core_sync = 0; // Auto
        config.frontend.audio_resampling = 2; // High
        config
    }

    pub fn defaults() -> Self {
        Self {
            frontend: FrontendValues::default(),
            core: BTreeMap::new(),
            shaders: ShaderState::default(),
            cheats: CheatState::default(),
            controls: ControlValues::default(),
            shortcuts: ShortcutValues::default(),
            save_changes: SaveChangesState::default(),
        }
    }

    /// Directorio de configuración de una consola/core. `tag` y `core` se
    /// normalizan para que ningún nombre pueda escapar del directorio.
    pub fn dir(userdata: &Path, tag: &str, core: &str) -> PathBuf {
        userdata
            .join(OPTIONS_DIR)
            .join(format!("{}-{}", clean(tag), clean(core)))
    }

    pub fn console_path(userdata: &Path, tag: &str, core: &str) -> PathBuf {
        Self::dir(userdata, tag, core).join(CONSOLE_FILE)
    }

    pub fn game_path(userdata: &Path, tag: &str, core: &str, game_stem: &str) -> PathBuf {
        Self::dir(userdata, tag, core).join(format!("{}.toml", clean(game_stem)))
    }

    /// Carga con precedencia juego > consola > defaults. Un archivo inválido
    /// se ignora sin borrarlo, para no destruir la configuración del usuario.
    pub fn load(userdata: &Path, tag: &str, core: &str, game_stem: &str) -> (Self, ConfigSource) {
        let game = Self::game_path(userdata, tag, core, game_stem);
        if let Some(mut config) = read_config(&game) {
            // TOMLs antiguos con modos eliminados (>=4) ⇒ Grid seguro.
            config.frontend.sanitize_screen_effect();
            config.frontend.sanitize_overlay();
            // Triggers Turbo saneados y destinos TurboX legados migrados
            // a botón normal + trigger (idempotente; `sanitize_for_tag`
            // en sesión repite la misma normalización sin daño).
            config.controls.normalize_turbo_triggers();
            return (config, ConfigSource::Game);
        }
        let console = Self::console_path(userdata, tag, core);
        if let Some(mut config) = read_config(&console) {
            config.frontend.sanitize_screen_effect();
            config.frontend.sanitize_overlay();
            config.controls.normalize_turbo_triggers();
            return (config, ConfigSource::Console);
        }
        (Self::defaults_for(tag), ConfigSource::Defaults)
    }

    /// Guarda una copia con `.tmp` + `sync_all` + `rename`, dejando un `.bak`
    /// del archivo anterior. Nunca escribe fuera del directorio de opciones.
    pub fn save_atomic(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
        write_synced(&tmp, text.as_bytes())?;
        if path.is_file() {
            // El `.bak` también se escribe de forma sincronizada antes del
            // rename: nunca queda una copia a medias tras un corte de energía.
            let backup = path.with_extension("toml.bak");
            let backup_tmp = path.with_extension(format!("toml.{}.bak.tmp", std::process::id()));
            if fs::copy(path, &backup_tmp).is_ok() {
                if let Ok(handle) = File::open(&backup_tmp) {
                    let _ = handle.sync_all();
                }
                if fs::rename(&backup_tmp, &backup).is_err() {
                    let _ = fs::remove_file(&backup_tmp);
                }
            }
        }
        if let Err(error) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(error);
        }
        if let Some(parent) = path.parent() {
            sync_dir(parent);
        }
        Ok(())
    }

    /// Guarda la configuración de consola y retira la de juego: la consola
    /// pasa a ser la única fuente activa.
    pub fn save_for_console(
        &self,
        userdata: &Path,
        tag: &str,
        core: &str,
        game_stem: &str,
    ) -> io::Result<()> {
        self.save_atomic(&Self::console_path(userdata, tag, core))?;
        match fs::remove_file(Self::game_path(userdata, tag, core, game_stem)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// Borra únicamente el archivo de configuración activo, sin tocar guardados.
    pub fn restore_active(
        userdata: &Path,
        tag: &str,
        core: &str,
        game_stem: &str,
        source: ConfigSource,
    ) -> io::Result<()> {
        let path = match source {
            ConfigSource::Game => Self::game_path(userdata, tag, core, game_stem),
            ConfigSource::Console | ConfigSource::Defaults => {
                Self::console_path(userdata, tag, core)
            }
        };
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn clean(name: &str) -> String {
    let out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "default".to_owned()
    } else {
        out
    }
}

fn read_config(path: &Path) -> Option<OptionsConfig> {
    let text = fs::read_to_string(path).ok()?;
    match toml::from_str(&text) {
        Ok(config) => Some(config),
        Err(error) => {
            eprintln!(
                "start-player: invalid options TOML {}: {error}",
                path.display()
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_for_seeds_the_lcd_effect_per_system() {
        assert_eq!(OptionsConfig::defaults_for("GBA").frontend.screen_effect, 1);
        assert_eq!(OptionsConfig::defaults_for("GB").frontend.screen_effect, 1);
        assert_eq!(OptionsConfig::defaults_for("GBC").frontend.screen_effect, 1);
        assert_eq!(OptionsConfig::defaults_for("gba").frontend.screen_effect, 1);
        assert_eq!(OptionsConfig::defaults_for("NES").frontend.screen_effect, 0);
        assert_eq!(
            OptionsConfig::defaults_for("SNES").frontend.screen_effect,
            0
        );
        assert_eq!(OptionsConfig::defaults_for("PS").frontend.screen_effect, 0);
        assert_eq!(OptionsConfig::defaults_for("MD").frontend.screen_effect, 0);
        // `defaults()` genérico (fallback de deserialización) sigue en None.
        assert_eq!(OptionsConfig::defaults().frontend.screen_effect, 0);
    }

    #[test]
    fn defaults_for_seeds_cpu_speed_auto_except_performance_for_ps() {
        // Uniforme Auto (0) en los seis sistemas no-PS, en cualquier
        // capitalización; PS siembra Performance (1) para el JIT de
        // pcsx_rearmed.
        for tag in ["GB", "GBC", "GBA", "NES", "SNES", "SG"] {
            assert_eq!(
                OptionsConfig::defaults_for(tag).frontend.cpu_speed,
                0,
                "{tag} debe sembrar CPU Speed en Auto"
            );
            assert_eq!(
                OptionsConfig::defaults_for(tag).frontend.label(5),
                "Auto",
                "{tag} debe mostrar Auto"
            );
        }
        for tag in ["PS", "ps", "Ps"] {
            assert_eq!(
                OptionsConfig::defaults_for(tag).frontend.cpu_speed,
                1,
                "{tag} debe sembrar CPU Speed en Performance"
            );
            assert_eq!(
                OptionsConfig::defaults_for(tag).frontend.label(5),
                "Performance",
                "{tag} debe mostrar Performance"
            );
        }
        // Tag desconocido y default global: Auto.
        assert_eq!(OptionsConfig::defaults_for("MD").frontend.cpu_speed, 0);
        assert_eq!(OptionsConfig::defaults_for("XYZ").frontend.cpu_speed, 0);
        assert_eq!(OptionsConfig::defaults().frontend.cpu_speed, 0);
    }

    #[test]
    fn defaults_for_seeds_frontend_triple_with_ps_performance_exception() {
        // Core Sync (0) y Audio Resampling (2) son uniformes; CPU Speed
        // solo cambia en PS.
        for tag in [
            "GB", "GBC", "GBA", "NES", "SNES", "SG", "XYZ", "gb", "gba", "snes",
        ] {
            let frontend = OptionsConfig::defaults_for(tag).frontend;
            assert_eq!(frontend.cpu_speed, 0, "{tag}: cpu_speed debe ser Auto");
            assert_eq!(frontend.core_sync, 0, "{tag}: core_sync debe ser Auto");
            assert_eq!(
                frontend.audio_resampling, 2,
                "{tag}: audio_resampling debe ser High"
            );
            assert_eq!(frontend.label(5), "Auto", "{tag}: etiqueta CPU Speed");
            assert_eq!(frontend.label(9), "Auto", "{tag}: etiqueta Core Sync");
            assert_eq!(
                frontend.label(8),
                "High",
                "{tag}: etiqueta Audio Resampling"
            );
        }
        for tag in ["PS", "ps"] {
            let frontend = OptionsConfig::defaults_for(tag).frontend;
            assert_eq!(
                frontend.cpu_speed, 1,
                "{tag}: cpu_speed debe ser Performance"
            );
            assert_eq!(frontend.core_sync, 0, "{tag}: core_sync debe ser Auto");
            assert_eq!(
                frontend.audio_resampling, 2,
                "{tag}: audio_resampling debe ser High"
            );
            assert_eq!(
                frontend.label(5),
                "Performance",
                "{tag}: etiqueta CPU Speed"
            );
            assert_eq!(frontend.label(9), "Auto", "{tag}: etiqueta Core Sync");
        }
        // El default global y el serde por defecto sin los campos
        // comparten el mismo triple (sin excepción por tag).
        let global = FrontendValues::default();
        assert_eq!(
            (global.cpu_speed, global.core_sync, global.audio_resampling),
            (0, 0, 2)
        );
        let sin_campos: FrontendValues = toml::from_str("screen_scaling=1\n").unwrap();
        assert_eq!(
            (
                sin_campos.cpu_speed,
                sin_campos.core_sync,
                sin_campos.audio_resampling
            ),
            (0, 0, 2)
        );
    }

    #[test]
    fn saved_cpu_speed_wins_over_per_system_seed() {
        // Precedencia intacta: un TOML guardado (consola o juego) manda
        // sobre la siembra por sistema y nunca se pisa al cargar.
        let root = tempfile::tempdir().unwrap();
        let userdata = root.path();

        let mut console = OptionsConfig::defaults();
        console.frontend.cpu_speed = 2; // Power Save guardado en un GBA
        console
            .save_atomic(&OptionsConfig::console_path(userdata, "GBA", "mgba"))
            .unwrap();
        let (loaded, source) = OptionsConfig::load(userdata, "GBA", "mgba", "Mario");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.frontend.cpu_speed, 2);

        let mut game = OptionsConfig::defaults();
        game.frontend.cpu_speed = 1; // Performance guardado por juego
        game.save_atomic(&OptionsConfig::game_path(userdata, "GBA", "mgba", "Mario"))
            .unwrap();
        let (loaded, source) = OptionsConfig::load(userdata, "GBA", "mgba", "Mario");
        assert_eq!(source, ConfigSource::Game);
        assert_eq!(loaded.frontend.cpu_speed, 1);

        // Sin archivos: PS siembra Performance (1); el TOML guardado de
        // GBA sigue ganando (Power Save = 2).
        let (loaded, source) = OptionsConfig::load(userdata, "PS", "pcsx", "Game");
        assert_eq!(source, ConfigSource::Defaults);
        assert_eq!(loaded.frontend.cpu_speed, 1);
        let (loaded, source) = OptionsConfig::load(userdata, "GBA", "mgba", "Zelda");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.frontend.cpu_speed, 2);
    }

    #[test]
    fn load_without_files_uses_per_system_defaults_but_saved_file_wins() {
        let root = tempfile::tempdir().unwrap();
        let userdata = root.path();

        let (loaded, source) = OptionsConfig::load(userdata, "GBC", "gambatte", "Tetris");
        assert_eq!(source, ConfigSource::Defaults);
        assert_eq!(loaded.frontend.screen_effect, 1);

        // Una configuración guardada (aunque sea None) manda sobre la siembra.
        let mut saved = OptionsConfig::defaults();
        saved.frontend.screen_effect = 0;
        saved
            .save_atomic(&OptionsConfig::console_path(userdata, "GBC", "gambatte"))
            .unwrap();
        let (loaded, source) = OptionsConfig::load(userdata, "GBC", "gambatte", "Tetris");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.frontend.screen_effect, 0);
    }

    #[test]
    fn load_clamps_removed_effect_modes_to_grid() {
        let root = tempfile::tempdir().unwrap();
        let userdata = root.path();
        // TOML antiguo con un modo ya eliminado (p. ej. 5 = Shimmerless).
        let mut saved = OptionsConfig::defaults();
        saved.frontend.screen_effect = 5;
        saved
            .save_atomic(&OptionsConfig::console_path(userdata, "GB", "gambatte"))
            .unwrap();
        let (loaded, source) = OptionsConfig::load(userdata, "GB", "gambatte", "Tetris");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.frontend.screen_effect, 1);
        assert_eq!(loaded.frontend.label(2), "Grid");
    }

    #[test]
    fn game_config_wins_over_console_and_defaults() {
        let root = tempfile::tempdir().unwrap();
        let userdata = root.path();
        let mut console = OptionsConfig::defaults();
        console.frontend.screen_scaling = 3;
        console
            .save_atomic(&OptionsConfig::console_path(userdata, "GBA", "mgba"))
            .unwrap();
        let mut game = OptionsConfig::defaults();
        game.frontend.screen_scaling = 0;
        game.frontend.cpu_speed = 2;
        game.save_atomic(&OptionsConfig::game_path(userdata, "GBA", "mgba", "Mario"))
            .unwrap();

        let (loaded, source) = OptionsConfig::load(userdata, "GBA", "mgba", "Mario");
        assert_eq!(source, ConfigSource::Game);
        assert_eq!(loaded.frontend.screen_scaling, 0);
        assert_eq!(loaded.frontend.cpu_speed, 2);

        let (loaded, source) = OptionsConfig::load(userdata, "GBA", "mgba", "Zelda");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.frontend.screen_scaling, 3);

        let (loaded, source) = OptionsConfig::load(userdata, "GB", "gambatte", "Tetris");
        assert_eq!(source, ConfigSource::Defaults);
        assert_eq!(loaded, OptionsConfig::defaults_for("GB"));
    }

    #[test]
    fn save_is_atomic_and_keeps_a_backup() {
        let root = tempfile::tempdir().unwrap();
        let path = OptionsConfig::console_path(root.path(), "GB", "gambatte");
        let mut first = OptionsConfig::defaults();
        first.frontend.screen_effect = 1;
        first.save_atomic(&path).unwrap();
        let mut second = OptionsConfig::defaults();
        second.frontend.screen_effect = 2;
        second.save_atomic(&path).unwrap();

        assert_eq!(read_config(&path).unwrap().frontend.screen_effect, 2);
        assert_eq!(
            read_config(&path.with_extension("toml.bak"))
                .unwrap()
                .frontend
                .screen_effect,
            1
        );
        assert!(!fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp")));
    }

    #[test]
    fn save_for_console_removes_game_config_and_restore_erases_active_file() {
        let root = tempfile::tempdir().unwrap();
        let userdata = root.path();
        let mut game = OptionsConfig::defaults();
        game.frontend.debug_hud = 1;
        game.save_for_console(userdata, "GBA", "mgba", "Mario")
            .unwrap();
        assert!(!OptionsConfig::game_path(userdata, "GBA", "mgba", "Mario").is_file());
        assert!(OptionsConfig::console_path(userdata, "GBA", "mgba").is_file());

        OptionsConfig::restore_active(userdata, "GBA", "mgba", "Mario", ConfigSource::Console)
            .unwrap();
        assert!(!OptionsConfig::console_path(userdata, "GBA", "mgba").is_file());
    }
    #[test]
    fn core_options_follow_game_console_defaults_precedence() {
        let root = tempfile::tempdir().unwrap();
        let mut console = OptionsConfig::defaults();
        console.core.insert("foo_cpu".into(), "fast".into());
        console
            .save_atomic(&OptionsConfig::console_path(root.path(), "GBA", "mgba"))
            .unwrap();
        let mut game = OptionsConfig::defaults();
        game.core.insert("foo_cpu".into(), "accurate".into());
        game.save_atomic(&OptionsConfig::game_path(
            root.path(),
            "GBA",
            "mgba",
            "Mario",
        ))
        .unwrap();

        let (loaded, source) = OptionsConfig::load(root.path(), "GBA", "mgba", "Mario");
        assert_eq!(source, ConfigSource::Game);
        assert_eq!(
            loaded.core.get("foo_cpu").map(String::as_str),
            Some("accurate")
        );
        let (loaded, source) = OptionsConfig::load(root.path(), "GBA", "mgba", "Zelda");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.core.get("foo_cpu").map(String::as_str), Some("fast"));
        let (loaded, source) = OptionsConfig::load(root.path(), "GB", "gambatte", "Tetris");
        assert_eq!(source, ConfigSource::Defaults);
        assert!(loaded.core.is_empty());
    }

    #[test]
    fn restore_active_clears_core_options_file() {
        let root = tempfile::tempdir().unwrap();
        let mut config = OptionsConfig::defaults();
        config.core.insert("foo_cpu".into(), "fast".into());
        config
            .save_atomic(&OptionsConfig::game_path(
                root.path(),
                "GBA",
                "mgba",
                "Mario",
            ))
            .unwrap();
        OptionsConfig::restore_active(root.path(), "GBA", "mgba", "Mario", ConfigSource::Game)
            .unwrap();
        assert!(!OptionsConfig::game_path(root.path(), "GBA", "mgba", "Mario").is_file());
    }

    #[test]
    fn controls_and_shortcuts_roundtrip_through_options_toml() {
        use crate::combo::ShortcutAction;
        use crate::input::BindTarget;
        use start_core::input::Button;

        let root = tempfile::tempdir().unwrap();
        let mut config = OptionsConfig::defaults();
        config.controls.mappings[0].logical = BindTarget::X;
        config.controls.mappings[0].modifier = true;
        // Modelo independiente: R2 conserva su mapeo normal y dispara
        // además el Turbo A.
        config.controls.turbo_a = Some(Button::R2);
        config.controls.dpad_as_left_stick = true;
        config.controls.deadzone = 2;
        config.shortcuts.actions[0] = ShortcutAction::SaveState;
        config.shortcuts.buttons[0] = Button::B;
        config.shortcuts.ff_audio = true;
        config
            .save_atomic(&OptionsConfig::game_path(
                root.path(),
                "PS1",
                "pcsx",
                "Game",
            ))
            .unwrap();

        let (loaded, source) = OptionsConfig::load(root.path(), "PS1", "pcsx", "Game");
        assert_eq!(source, ConfigSource::Game);
        assert_eq!(loaded, config);
        assert_eq!(loaded.shortcuts.label(0), "M + B");
        assert_eq!(loaded.shortcuts.label(3), "M + Y");
        assert!(loaded.shortcuts.ff_audio);
        assert_eq!(loaded.controls.turbo_a, Some(Button::R2));
        assert_eq!(loaded.controls.mappings[7].logical, BindTarget::R2);
    }

    #[test]
    fn legacy_turbo_target_in_saved_toml_normalizes_on_load() {
        use crate::input::BindTarget;
        use start_core::input::Button;

        // Un TOML guardado por la build anterior trae
        // `logical = "TurboA"` en el slot de R2 y ningún campo turbo_*:
        // debe cargar sin error y normalizarse a R2 normal + disparador.
        let root = tempfile::tempdir().unwrap();
        let mut legacy = OptionsConfig::defaults();
        legacy.controls.mappings[7].logical = BindTarget::TurboA; // R2 físico
        legacy
            .save_atomic(&OptionsConfig::console_path(root.path(), "GBA", "mgba"))
            .unwrap();

        let (loaded, source) = OptionsConfig::load(root.path(), "GBA", "mgba", "Mario");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.controls.mappings[7].logical, BindTarget::R2);
        assert_eq!(loaded.controls.turbo_a, Some(Button::R2));
        assert_eq!(loaded.controls.turbo_b, None);
    }

    #[test]
    fn cheat_states_roundtrip_and_default_to_empty() {
        let root = tempfile::tempdir().unwrap();
        let (defaults, source) = OptionsConfig::load(root.path(), "GB", "gambatte", "Game");
        assert_eq!(source, ConfigSource::Defaults);
        assert!(defaults.cheats.enabled.is_empty());

        let mut config = OptionsConfig::defaults();
        config.cheats.file = "Game.cht".to_owned();
        config.cheats.enabled = vec![true, false, true];
        config
            .save_atomic(&OptionsConfig::game_path(
                root.path(),
                "GB",
                "gambatte",
                "Game",
            ))
            .unwrap();

        let (loaded, source) = OptionsConfig::load(root.path(), "GB", "gambatte", "Game");
        assert_eq!(source, ConfigSource::Game);
        assert_eq!(loaded.cheats, config.cheats);
        assert_eq!(loaded.cheats.enabled, vec![true, false, true]);
    }

    #[test]
    fn all_seven_sections_roundtrip_with_game_console_defaults_precedence() {
        use crate::combo::ShortcutAction;
        use crate::input::BindTarget;

        let root = tempfile::tempdir().unwrap();
        let userdata = root.path();
        let mut console = OptionsConfig::defaults();
        console.frontend.screen_scaling = 3;
        console.core.insert("cpu".into(), "fast".into());
        console.shaders.file = "Shaders/console.glsl".into();
        console.shaders.passes = 2;
        console.shaders.params.insert("p0_glow".into(), 0.5);
        console.cheats.file = "console.cht".into();
        console.controls.deadzone = 3;
        console.shortcuts.actions[0] = ShortcutAction::SaveState;
        console
            .save_for_console(userdata, "GBA", "mgba", "Game")
            .unwrap();

        let mut game = OptionsConfig::defaults();
        game.frontend.screen_scaling = 0;
        game.core.insert("cpu".into(), "accurate".into());
        game.shaders.file = "Shaders/game.glsl".into();
        game.shaders.passes = 3;
        game.shaders.filter = super::super::shader_preset::ShaderFilter::Linear;
        game.shaders.scales = vec![2, 4, 1];
        game.shaders.params.insert("p0_glow".into(), 0.75);
        game.cheats.file = "game.cht".into();
        game.cheats.enabled = vec![true, false];
        game.controls.mappings[0].logical = BindTarget::X;
        game.shortcuts.actions[0] = ShortcutAction::LoadState;
        game.save_changes.last_action = "Save for game".into();
        game.save_atomic(&OptionsConfig::game_path(userdata, "GBA", "mgba", "Game"))
            .unwrap();

        let (loaded, source) = OptionsConfig::load(userdata, "GBA", "mgba", "Game");
        assert_eq!(source, ConfigSource::Game);
        assert_eq!(loaded, game);
        assert_eq!(loaded.shaders.file, "Shaders/game.glsl");
        assert_eq!(loaded.shaders.params.get("p0_glow"), Some(&0.75));
        assert_eq!(loaded.save_changes.last_action, "Save for game");

        let (loaded, source) = OptionsConfig::load(userdata, "GBA", "mgba", "Other");
        assert_eq!(source, ConfigSource::Console);
        assert_eq!(loaded.frontend.screen_scaling, 3);
        assert_eq!(loaded.core.get("cpu").map(String::as_str), Some("fast"));
        assert_eq!(loaded.shaders.file, "Shaders/console.glsl");
        assert_eq!(loaded.cheats.file, "console.cht");
        assert_eq!(loaded.controls.deadzone, 3);
        assert_eq!(loaded.shortcuts.label(0), "M + R1");

        let (loaded, source) = OptionsConfig::load(userdata, "GB", "gambatte", "Other");
        assert_eq!(source, ConfigSource::Defaults);
        assert_eq!(loaded, OptionsConfig::defaults_for("GB"));
    }

    #[test]
    fn restore_defaults_deletes_only_the_active_options_toml() {
        let root = tempfile::tempdir().unwrap();
        let userdata = root.path();
        let saves = userdata.join("Saves");
        let states = userdata.join("States");
        fs::create_dir_all(&saves).unwrap();
        fs::create_dir_all(&states).unwrap();
        fs::write(saves.join("Game.sav"), b"sram").unwrap();
        fs::write(states.join("Game.state"), b"state").unwrap();
        fs::write(userdata.join("settings.toml"), b"[ui]\n").unwrap();

        let mut config = OptionsConfig::defaults();
        config.shaders.file = "Shaders/crt.glsl".into();
        config
            .save_atomic(&OptionsConfig::game_path(
                userdata, "GB", "gambatte", "Game",
            ))
            .unwrap();
        let active = OptionsConfig::game_path(userdata, "GB", "gambatte", "Game");
        OptionsConfig::restore_active(userdata, "GB", "gambatte", "Game", ConfigSource::Game)
            .unwrap();

        assert!(!active.is_file());
        assert!(saves.join("Game.sav").is_file());
        assert!(states.join("Game.state").is_file());
        assert!(userdata.join("settings.toml").is_file());
        let (loaded, source) = OptionsConfig::load(userdata, "GB", "gambatte", "Game");
        assert_eq!(source, ConfigSource::Defaults);
        assert_eq!(loaded, OptionsConfig::defaults_for("GB"));
    }
}
