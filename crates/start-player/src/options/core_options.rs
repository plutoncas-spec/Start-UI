//! Modelo puro de las opciones que declara un core libretro.
//!
//! V1, V2 y `SET_VARIABLES` legacy se normalizan aquí en la misma estructura.
//! Ninguna función de este módulo toca memoria del core ni llama a la ABI.

use std::collections::BTreeMap;

/// Una opción normalizada, sea cual sea la versión de la ABI que la declaró.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreOption {
    pub key: String,
    pub label: String,
    pub desc: String,
    pub category_key: String,
    pub category_desc: String,
    /// Pares `(valor crudo, etiqueta visible)`, en el orden declarado.
    pub values: Vec<(String, String)>,
    pub default_value: String,
    pub current_value: String,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreCategory {
    pub key: String,
    pub desc: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionRowKind {
    Value,
    Category,
}

/// Fila ya resuelta para la UI. `key` es la opción para `Value` y la categoría
/// para `Category`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionRow {
    pub kind: OptionRowKind,
    pub key: String,
    pub label: String,
    pub value: String,
}

impl CoreOption {
    /// Convierte la forma legacy `"Título; valor1|valor2"` (donde el primero
    /// es el default) en una opción normalizada.
    pub fn from_legacy(key: &str, raw: &str) -> Self {
        let (label, rest) = raw.split_once(';').unwrap_or((raw, ""));
        let values: Vec<(String, String)> = rest
            .split('|')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| (v.to_owned(), v.to_owned()))
            .collect();
        let default_value = values
            .first()
            .map(|(value, _)| value.clone())
            .unwrap_or_default();
        Self {
            key: key.to_owned(),
            label: label.trim().to_owned(),
            desc: String::new(),
            category_key: String::new(),
            category_desc: String::new(),
            values,
            default_value: default_value.clone(),
            current_value: default_value,
            hidden: false,
        }
    }

    pub fn new(
        key: String,
        label: String,
        desc: String,
        category_key: String,
        category_desc: String,
        values: Vec<(String, String)>,
        default_value: String,
    ) -> Self {
        let current_value = if values.iter().any(|(value, _)| value == &default_value) {
            default_value.clone()
        } else {
            values.first().map(|(v, _)| v.clone()).unwrap_or_default()
        };
        Self {
            key,
            label,
            desc,
            category_key,
            category_desc,
            values,
            default_value,
            current_value,
            hidden: false,
        }
    }

    pub fn is_valid(&self, value: &str) -> bool {
        self.values.iter().any(|(v, _)| v == value)
    }

    pub fn label_for<'a>(&'a self, value: &'a str) -> &'a str {
        self.values
            .iter()
            .find(|(v, _)| v == value)
            .map(|(_, label)| label.as_str())
            .unwrap_or(value)
    }

    /// Fila visible de esta opción con su valor actual resuelto a etiqueta.
    /// La etiqueta NUNCA lleva el prefijo de su categoría (`Video · `,
    /// `Video - `…): el directorio actual ya lo dice en la cabecera y el
    /// prefijo solo ocupa ancho útil hasta montar sobre el valor.
    pub fn row(&self) -> OptionRow {
        OptionRow {
            kind: OptionRowKind::Value,
            key: self.key.clone(),
            label: clean_option_label(if self.label.is_empty() {
                &self.desc
            } else {
                &self.label
            }),
            value: self.label_for(&self.current_value).to_owned(),
        }
    }
}

/// Categorías cuyo nombre como prefijo de etiqueta es redundante.
const CATEGORY_PREFIXES: [&str; 10] = [
    "Video",
    "Audio",
    "System",
    "Input",
    "Emulation Hacks",
    "Core",
    "Frontend",
    "Performance",
    "Advanced",
    "Hacks",
];

/// Quita el prefijo de categoría inicial de una etiqueta (`"Video ·
/// Aspect Ratio"` -> `"Aspect Ratio"`, `"Video - Crop …"` -> `"Crop …"`).
/// Solo actúa si el segmento antes del separador es una categoría
/// conocida (sin distinguir mayúsculas); el resto queda intacto.
pub fn clean_option_label(label: &str) -> String {
    for sep in [" \u{00b7} ", " - "] {
        if let Some((prefix, rest)) = label.split_once(sep) {
            let prefix = prefix.trim();
            if CATEGORY_PREFIXES
                .iter()
                .any(|known| known.eq_ignore_ascii_case(prefix))
            {
                return rest.trim().to_owned();
            }
        }
    }
    label.to_owned()
}

/// Siembra el valor por defecto de cada opción y aplica encima los valores
/// guardados que sean válidos. Devuelve `true` si algún valor cambió respecto
/// al default (para activar `GET_VARIABLE_UPDATE`).
pub fn seed_defaults(options: &mut [CoreOption], overrides: &BTreeMap<String, String>) -> bool {
    let mut changed = false;
    for option in options.iter_mut() {
        option.current_value = if option.is_valid(&option.default_value) {
            option.default_value.clone()
        } else {
            option
                .values
                .first()
                .map(|(v, _)| v.clone())
                .unwrap_or_default()
        };
        if let Some(saved) = overrides.get(&option.key) {
            if option.is_valid(saved) && saved != &option.current_value {
                option.current_value = saved.clone();
                changed = true;
            }
        }
    }
    changed
}

/// Valor que corresponde a `Izquierda`/`Derecha` sobre una opción. El ciclo
/// es circular y devuelve `None` para opciones sin valores (nunca se muestran).
pub fn next_value(option: &CoreOption, delta: i32) -> Option<&str> {
    if option.values.is_empty() {
        return None;
    }
    let current = option
        .values
        .iter()
        .position(|(value, _)| value == &option.current_value)
        .unwrap_or(0);
    let index = (current as i32 + delta).rem_euclid(option.values.len() as i32) as usize;
    Some(option.values[index].0.as_str())
}

/// Estado puro de las variables del core. El host de libretro sólo traduce
/// estas tablas a punteros C estables; toda la lógica (defaults, overrides,
/// visibilidad y señal de actualización) vive aquí y se prueba sin ABI.
/// Claves `gambatte_*` visibles en `Settings -> Emulator`, con la
/// etiqueta limpia que ve el usuario. Cualquier otra clave `gambatte_*`
/// queda oculta (ruido técnico o ya fijada abajo).
const GAMBATTE_VISIBLE: [(&str, &str); 4] = [
    ("gambatte_gb_colorization", "GB Colorization"),
    ("gambatte_gb_internal_palette", "Internal Palette"),
    ("gambatte_gbc_color_correction", "Color Correction"),
    ("gambatte_mix_frames", "Interframe Blending"),
];

/// Valores seguros forzados para gambatte: ganan siempre al TOML
/// guardado y no se pueden cambiar desde el menú (también ocultas).
const GAMBATTE_FORCED: [(&str, &str); 8] = [
    ("gambatte_gb_hwmode", "Auto"),
    ("gambatte_gb_bootloader", "enabled"),
    ("gambatte_gbc_color_correction_mode", "accurate"),
    ("gambatte_dark_filter_level", "0"),
    ("gambatte_gbc_frontlight_position", "central"),
    ("gambatte_log", "disabled"),
    ("gambatte_up_down_allowed", "enabled"),
    ("gambatte_show_gb_link_settings", "disabled"),
];

fn gambatte_visible_label(key: &str) -> Option<&'static str> {
    GAMBATTE_VISIBLE
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
}

/// Claves `mgba_*` visibles en `Settings -> Emulator`, con la etiqueta
/// limpia que ve el usuario: las 3 primeras sin categoría (raíz) y el
/// resto en sus categorías V2 `Audio`/`Performance` del core. Cualquier
/// otra clave `mgba_*` queda oculta.
const MGBA_VISIBLE: [(&str, &str); 10] = [
    ("mgba_color_correction", "Color Correction"),
    ("mgba_interframe_blending", "Interframe Blending"),
    ("mgba_solar_sensor_level", "Solar Sensor"),
    ("mgba_skip_bios", "Skip BIOS"),
    ("mgba_audio_low_pass_filter", "Audio Low-Pass Filter"),
    ("mgba_audio_low_pass_range", "Low-Pass Filter Range"),
    ("mgba_frameskip", "Frameskip"),
    ("mgba_frameskip_threshold", "Frameskip Threshold"),
    ("mgba_frameskip_interval", "Frameskip Interval"),
    ("mgba_idle_optimization", "Idle Loop Removal"),
];

/// Valores seguros forzados para mgba: ganan siempre al TOML guardado
/// y no se pueden cambiar desde el menú (también ocultas).
const MGBA_FORCED: [(&str, &str); 3] = [
    ("mgba_sgb_borders", "OFF"),
    ("mgba_force_gbp", "OFF"),
    ("mgba_gb_model", "Autodetect"),
];

/// Valores sembrados por defecto para mgba cuando el usuario no ha
/// guardado override: Mix en interframe blending suaviza las
/// transparencias de GBA sin estela. Se prueba cada candidato contra
/// la lista real del core (`mix`/`Mix` según declare el .so).
const MGBA_SEEDED_DEFAULTS: [(&str, &[&str]); 1] = [("mgba_interframe_blending", &["mix", "Mix"])];

/// Claves `snes9x_*` visibles en `Settings -> Emulator`, con la etiqueta
/// limpia que ve el usuario. Las tres se promueven a la raíz (sin
/// categoría). Cualquier otra clave `snes9x_*` queda oculta.
const SNES9X_VISIBLE: [(&str, &str); 2] = [
    ("snes9x_overscan", "Overscan Trim"),
    ("snes9x_reduce_sprite_flicker", "Reduce Sprite Flicker"),
];

/// Valores seguros forzados para snes9x: estado de la región siempre
/// autodetectado por el core (forzar NTSC/PAL a mano desincroniza la
/// velocidad). Se prueba cada candidato contra la lista del core.
const SNES9X_FORCED: [(&str, &[&str]); 1] = [("snes9x_region", &["Auto", "auto"])];

/// Claves `picodrive_*` visibles en `Settings -> Emulator`, con la
/// etiqueta limpia que ve el usuario. Las cuatro se promueven a la
/// raíz (sin categoría). Cualquier otra clave `picodrive_*` queda
/// oculta (salvo las forzadas de abajo, también ocultas).
const PICODRIVE_VISIBLE: [(&str, &str); 5] = [
    // En este build la clave real del filtro LCD es `picodrive_ggghost`
    // (verificado en el .so); se acepta también el alias `lcdfilter`
    // por robustez entre builds.
    ("picodrive_ggghost", "LCD Ghosting Filter"),
    ("picodrive_lcdfilter", "LCD Ghosting Filter"),
    ("picodrive_lowpass_range", "Low-Pass Filter %"),
    ("picodrive_sprlim", "No Sprite Limit"),
    ("picodrive_overclk68k", "68K Overclock"),
];

/// Valores seguros forzados para picodrive: ganan siempre al TOML
/// guardado y no se pueden cambiar desde el menú (también ocultas).
/// Región autodetectada, renderer accurate, dynarec de 68k encendido,
/// RAM cart del Sega CD y sonido FM de Master System activos.
const PICODRIVE_FORCED: [(&str, &str); 5] = [
    ("picodrive_region", "Auto"),
    ("picodrive_renderer", "Accurate"),
    ("picodrive_drc", "enabled"),
    ("picodrive_ramcart", "enabled"),
    ("picodrive_smsfm", "enabled"),
];

fn picodrive_visible_label(key: &str) -> Option<&'static str> {
    PICODRIVE_VISIBLE
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
}

fn snes9x_visible_label(key: &str) -> Option<&'static str> {
    SNES9X_VISIBLE
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
}

/// Opciones de audio problemáticas/redundantes de otros cores: se
/// ocultan siempre (sin forzar valor; manda el default seguro del
/// core) para que ni el menú ni un TOML antiguo puedan activar
/// resamplers pesados, reverb, SPU asíncrona o canales mudos.
/// Las de mgba no están aquí a propósito (curaduría propia, visibles).
const AUDIO_HIDDEN_KEYS: [&str; 17] = [
    "snes9x_audio_interpolation",
    "snes9x_msu1_enhanced_audio",
    "fceumm_sndlowpass",
    "fceumm_sndstereodelay",
    "fceumm_removetrianglenoise",
    "fceumm_reducedmcpopping",
    "fceumm_swapduty",
    "fceumm_advance_sound_options",
    "fceumm_show_adv_sound_options",
    "picodrive_audio_filter",
    "picodrive_fm_filter",
    "picodrive_sound_rate",
    "pcsx_rearmed_spu_interpolation",
    "pcsx_rearmed_spu_reverb",
    "pcsx_rearmed_spu_thread",
    "pcsx_rearmed_nocdaudio",
    "pcsx_rearmed_noxadecoding",
];

/// Prefijos de claves de audio a ocultar siempre (canales/volúmenes
/// por canal de SNES y canales APU de NES).
const AUDIO_HIDDEN_PREFIXES: [&str; 2] = ["snes9x_sndchan_", "fceumm_apu_"];

/// Únicas opciones de audio de fceumm visibles en `Settings ->
/// Emulator` (categoría Audio del core), con su etiqueta limpia. El
/// resto del bloque de audio de NES queda oculto sin forzar valores.
const FCEUMM_AUDIO_VISIBLE: [(&str, &str); 3] = [
    ("fceumm_sndrate_hint", "Sound Sample Rate"),
    ("fceumm_sndquality", "Sound Quality"),
    ("fceumm_sndvolume", "Master Volume"),
];

/// Únicas opciones de entrada de fceumm visibles en la categoría
/// `Input` del core, con su etiqueta limpia. El resto del bloque de
/// entrada (Zapper, Arkanoid, ratón, crosshair, `up_down_allowed`)
/// queda oculto sin forzar valores: mandan los defaults del core.
const FCEUMM_INPUT_VISIBLE: [(&str, &str); 2] = [
    ("fceumm_turbo_enable", "Turbo Enable"),
    ("fceumm_turbo_delay", "Turbo Delay"),
];

const FCEUMM_INPUT_HIDDEN: [&str; 8] = [
    "fceumm_zapper_mode",
    "fceumm_zapper_tolerance",
    "fceumm_zapper_sensor",
    "fceumm_zapper_trigger",
    "fceumm_arkanoid_mode",
    "fceumm_mouse_sensitivity",
    "fceumm_show_crosshair",
    "fceumm_up_down_allowed",
];

fn fceumm_input_visible_label(key: &str) -> Option<&'static str> {
    FCEUMM_INPUT_VISIBLE
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
}

fn fceumm_input_hidden_key(key: &str) -> bool {
    FCEUMM_INPUT_HIDDEN.contains(&key)
}

/// Claves sueltas de fceumm ocultas sin forzar (default del core
/// intacto): el estado de RAM al encender puede dejar glitches en
/// juegos que asumen RAM limpia, sin beneficio para el usuario.
const FCEUMM_HIDDEN_EXTRA: [&str; 1] = ["fceumm_ramstate"];

fn fceumm_hidden_extra_key(key: &str) -> bool {
    FCEUMM_HIDDEN_EXTRA.contains(&key)
}

/// ¿Es una opción de fceumm declarada bajo la categoría `System` del
/// core? Toda esa categoría se oculta (región, Game Genie, HD packs,
/// flash, puertas avanzadas, dipswitches…); sin forzar valores.
fn fceumm_system_category_option(option: &CoreOption) -> bool {
    option.key.starts_with("fceumm_")
        && (option.category_key.eq_ignore_ascii_case("system")
            || option.category_desc.eq_ignore_ascii_case("system"))
}

/// Claves `pcsx_rearmed_*` de vídeo/GPU visibles en `Settings ->
/// Emulator`, con la etiqueta limpia que ve el usuario. Las cuatro se
/// promueven a la raíz (sin categoría) para no dejar la carpeta
/// técnica `GPU Plugin` a la vista. El resto de vídeo/GPU (abajo)
/// queda oculto sin forzar valores.
const PCSX_VIDEO_VISIBLE: [(&str, &str); 3] = [
    (
        "pcsx_rearmed_neon_enhancement_enable",
        "Enhanced Resolution",
    ),
    (
        "pcsx_rearmed_neon_enhancement_no_main",
        "Enhanced Res. Speed Hack",
    ),
    (
        "pcsx_rearmed_neon_interlace_enable_v2",
        "Show Interlaced Video",
    ),
];

/// Opciones de vídeo/GPU de pcsx_rearmed siempre ocultas (sin forzar:
/// mandan los defaults seguros del core).
const PCSX_VIDEO_HIDDEN: [&str; 22] = [
    "pcsx_rearmed_dithering",
    "pcsx_rearmed_rgb32_output",
    "pcsx_rearmed_scale_hires",
    "pcsx_rearmed_neon_enhancement_tex_adj_v2",
    "pcsx_rearmed_gpu_slow_llists",
    "pcsx_rearmed_gpu_thread_rendering",
    "pcsx_rearmed_alt_flip",
    "pcsx_rearmed_screen_centering",
    "pcsx_rearmed_screen_centering_x",
    "pcsx_rearmed_screen_centering_y",
    "pcsx_rearmed_screen_centering_h_adj",
    "pcsx_rearmed_show_overscan",
    "pcsx_rearmed_display_fps_v2",
    "pcsx_rearmed_display_internal_fps",
    "pcsx_rearmed_display_info",
    "pcsx_rearmed_frameskip",
    "pcsx_rearmed_frameskip_type",
    "pcsx_rearmed_frameskip_threshold",
    "pcsx_rearmed_frameskip_interval",
    "pcsx_rearmed_fractional_framerate",
    "pcsx_rearmed_show_gpu_peops_settings",
    "pcsx_rearmed_show_gpu_unai_settings",
];

fn pcsx_video_visible_label(key: &str) -> Option<&'static str> {
    PCSX_VIDEO_VISIBLE
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
}

fn pcsx_video_hidden_key(key: &str) -> bool {
    PCSX_VIDEO_HIDDEN.contains(&key)
}

/// Claves de System de pcsx_rearmed siempre ocultas sin forzar: mandan
/// los defaults seguros del core (readahead/threading del dynarec).
const PCSX_SYSTEM_HIDDEN: [&str; 2] = ["pcsx_rearmed_cd_readahead", "pcsx_rearmed_drc_thread"];

/// Valores seguros forzados para pcsx_rearmed (System): el dynarec
/// siempre encendido —desactivarlo deja PS1 a ~5 FPS en H700—. Se
/// prueba cada candidato contra la lista declarada por el core.
const PCSX_FORCED: [(&str, &[&str]); 1] = [("pcsx_rearmed_drc", &["enabled", "on", "ON"])];

fn pcsx_system_hidden_key(key: &str) -> bool {
    PCSX_SYSTEM_HIDDEN.contains(&key) || key == "pcsx_rearmed_drc"
}

/// ¿Es una opción de pcsx_rearmed declarada bajo la categoría `Input`
/// del core? Toda esa categoría se oculta (tipos de pad, negcon,
/// ajustes de guncon, sensibilidad, vibración…); sin forzar valores.
/// ¿Es una opción de pcsx_rearmed declarada bajo la categoría
/// `Compatibility Fixes` del core (`compat_hack`)? Toda esa categoría
/// se oculta (hacks por juego: stalls, load delays, flags GTE…); sin
/// forzar valores: mandan los defaults seguros del core.
fn pcsx_compat_category_option(option: &CoreOption) -> bool {
    option.key.starts_with("pcsx_rearmed_")
        && (option.category_key.eq_ignore_ascii_case("compat_hack")
            || option
                .category_key
                .eq_ignore_ascii_case("compatibility fixes")
            || option
                .category_desc
                .eq_ignore_ascii_case("compatibility fixes"))
}

/// ¿Es una opción de pcsx_rearmed declarada bajo la categoría
/// `Audio` del core? Toda esa categoría se oculta (XA decoding,
/// interpolación/reverb/thread de SPU, CD audio…); sin forzar valores:
/// mandan los defaults seguros del core (XA Decoding activo).
fn pcsx_audio_category_option(option: &CoreOption) -> bool {
    option.key.starts_with("pcsx_rearmed_")
        && (option.category_key.eq_ignore_ascii_case("audio")
            || option.category_desc.eq_ignore_ascii_case("audio"))
}

fn pcsx_input_category_option(option: &CoreOption) -> bool {
    option.key.starts_with("pcsx_rearmed_")
        && (option.category_key.eq_ignore_ascii_case("input")
            || option.category_desc.eq_ignore_ascii_case("input"))
}

fn audio_hidden_key(key: &str) -> bool {
    AUDIO_HIDDEN_KEYS.contains(&key)
        || AUDIO_HIDDEN_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

fn mgba_visible_label(key: &str) -> Option<&'static str> {
    MGBA_VISIBLE
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
}

#[derive(Debug, Default)]
pub struct CoreOptionTable {
    options: Vec<CoreOption>,
    categories: Vec<CoreCategory>,
    values: BTreeMap<String, String>,
    saved: BTreeMap<String, String>,
    /// Valores forzados por curaduría (clave → valor seguro): se
    /// reaplican tras cada siembra, por encima de lo guardado.
    forced: BTreeMap<String, String>,
    dirty: bool,
}

impl CoreOptionTable {
    /// Declaración V1/V2/legacy: siembra defaults y aplica encima los valores
    /// guardados **antes** de `retro_load_game`, y avisa al core del cambio.
    pub fn declare(&mut self, options: Vec<CoreOption>, categories: Option<Vec<CoreCategory>>) {
        if options.is_empty() {
            return;
        }
        if let Some(categories) = categories {
            self.categories = categories;
        }
        self.options = options;
        self.forced.clear();
        self.curate_gambatte();
        self.curate_mgba();
        self.curate_fceumm_audio_labels();
        self.curate_fceumm_input();
        self.curate_snes9x();
        self.curate_picodrive();
        self.curate_pcsx_video();
        self.curate_pcsx_system();
        for option in &mut self.options {
            if audio_hidden_key(&option.key)
                || fceumm_hidden_extra_key(&option.key)
                || fceumm_system_category_option(option)
                || pcsx_input_category_option(option)
                || pcsx_compat_category_option(option)
                || pcsx_audio_category_option(option)
            {
                option.hidden = true;
            }
        }
        self.reseed();
        self.dirty = true;
    }

    /// Curaduría de gambatte (GB/GBC): renombra las 4 opciones visibles,
    /// oculta el resto de claves `gambatte_*` y registra los valores
    /// forzados seguros. No toca ninguna otra clave de otros cores.
    fn curate_gambatte(&mut self) {
        for option in &mut self.options {
            if !option.key.starts_with("gambatte_") {
                continue;
            }
            match gambatte_visible_label(&option.key) {
                Some(label) => option.label = label.to_owned(),
                None => option.hidden = true,
            }
            if let Some((_, safe)) = GAMBATTE_FORCED
                .iter()
                .find(|(candidate, _)| *candidate == option.key)
            {
                if option.is_valid(safe) {
                    self.forced.insert(option.key.clone(), safe.to_string());
                }
            }
            // Resampler siempre Cosine (el Sinc del core cuesta CPU en
            // H700 y puede entrecortar): se fuerza al candidato válido.
            if option.key == "gambatte_audio_resampler" {
                for candidate in ["Cosine", "cosine"] {
                    if option.is_valid(candidate) {
                        self.forced
                            .insert(option.key.clone(), candidate.to_string());
                        break;
                    }
                }
            }
        }
    }

    /// Curaduría de mgba (GBA): renombra las opciones visibles (raíz y
    /// categorías Audio/Performance tal como las declara el core),
    /// oculta el resto de claves `mgba_*` y registra los valores
    /// forzados seguros. No toca ninguna otra clave de otros cores.
    fn curate_mgba(&mut self) {
        for option in &mut self.options {
            if !option.key.starts_with("mgba_") {
                continue;
            }
            match mgba_visible_label(&option.key) {
                Some(label) => {
                    option.label = label.to_owned();
                    // Solar Sensor y Skip BIOS salen de su subcategoría
                    // del core (System/Input) a la raíz de Emulator.
                    if matches!(
                        option.key.as_str(),
                        "mgba_solar_sensor_level" | "mgba_skip_bios"
                    ) {
                        option.category_key.clear();
                        option.category_desc.clear();
                    }
                }
                None => option.hidden = true,
            }
            if let Some((_, safe)) = MGBA_FORCED
                .iter()
                .find(|(candidate, _)| *candidate == option.key)
            {
                if option.is_valid(safe) {
                    self.forced.insert(option.key.clone(), safe.to_string());
                }
            }
        }
    }

    /// Renombra las 3 opciones de audio visibles de fceumm; el resto
    /// del bloque lo oculta el bucle `audio_hidden_key` de `declare`.
    /// No toca categorías ni valores de ninguna otra opción de NES.
    fn curate_fceumm_audio_labels(&mut self) {
        for option in &mut self.options {
            if let Some((_, label)) = FCEUMM_AUDIO_VISIBLE
                .iter()
                .find(|(candidate, _)| *candidate == option.key)
            {
                option.label = label.to_string();
            }
        }
    }

    /// Input de NES solo deja Turbo visible (etiquetas limpias); el
    /// resto de dispositivos de entrada queda oculto sin forzar.
    fn curate_fceumm_input(&mut self) {
        for option in &mut self.options {
            if let Some(label) = fceumm_input_visible_label(&option.key) {
                option.label = label.to_string();
            }
            if fceumm_input_hidden_key(&option.key) {
                option.hidden = true;
            }
        }
    }

    /// Curaduría de snes9x (SNES): las 3 visibles se promueven a la
    /// raíz sin categoría, se registra la región forzada a Auto y el
    /// resto de claves `snes9x_*` queda oculto sin forzar valores.
    fn curate_snes9x(&mut self) {
        for option in &mut self.options {
            if !option.key.starts_with("snes9x_") {
                continue;
            }
            match snes9x_visible_label(&option.key) {
                Some(label) => {
                    option.label = label.to_owned();
                    option.category_key.clear();
                    option.category_desc.clear();
                }
                None => option.hidden = true,
            }
            if let Some((_, candidates)) = SNES9X_FORCED
                .iter()
                .find(|(candidate, _)| *candidate == option.key)
            {
                if let Some(value) = candidates
                    .iter()
                    .find(|candidate| option.is_valid(candidate))
                {
                    self.forced.insert(option.key.clone(), value.to_string());
                }
            }
        }
    }

    /// Video/GPU de pcsx_rearmed: las 4 visibles se renombran y se
    /// promueven a la raíz sin categoría; el resto de claves de
    /// vídeo/GPU de la lista queda oculto sin forzar valores. System,
    /// Input, Compatibility Fixes y Audio no se tocan aquí.
    fn curate_pcsx_video(&mut self) {
        for option in &mut self.options {
            if !option.key.starts_with("pcsx_rearmed_") {
                continue;
            }
            if let Some(label) = pcsx_video_visible_label(&option.key) {
                option.label = label.to_owned();
                option.category_key.clear();
                option.category_desc.clear();
            } else if pcsx_video_hidden_key(&option.key) {
                option.hidden = true;
            }
        }
    }

    /// System de pcsx_rearmed: dynarec forzado encendido y oculto;
    /// cd_readahead/drc_thread ocultos sin forzar. El resto de System
    /// (CPU clock, memory cards, BIOS…) no se toca en esta curaduría.
    fn curate_pcsx_system(&mut self) {
        for option in &mut self.options {
            if !option.key.starts_with("pcsx_rearmed_") {
                continue;
            }
            if pcsx_system_hidden_key(&option.key) {
                option.hidden = true;
            }
            if let Some((_, candidates)) = PCSX_FORCED
                .iter()
                .find(|(candidate, _)| *candidate == option.key)
            {
                if let Some(value) = candidates
                    .iter()
                    .find(|candidate| option.is_valid(candidate))
                {
                    self.forced.insert(option.key.clone(), value.to_string());
                }
            }
        }
    }

    /// Curaduría de picodrive (Genesis/MS/GG/Sega CD): las 4 visibles
    /// se promueven a la raíz sin categoría, se registran los valores
    /// forzados seguros y el resto de claves `picodrive_*` queda
    /// oculto sin forzar. No toca ninguna otra clave de otros cores.
    fn curate_picodrive(&mut self) {
        for option in &mut self.options {
            if !option.key.starts_with("picodrive_") {
                continue;
            }
            match picodrive_visible_label(&option.key) {
                Some(label) => {
                    option.label = label.to_owned();
                    option.category_key.clear();
                    option.category_desc.clear();
                }
                None => option.hidden = true,
            }
            if let Some((_, safe)) = PICODRIVE_FORCED
                .iter()
                .find(|(candidate, _)| *candidate == option.key)
            {
                if option.is_valid(safe) {
                    self.forced.insert(option.key.clone(), safe.to_string());
                }
            }
        }
    }

    fn reseed(&mut self) {
        seed_defaults(&mut self.options, &self.saved);
        // Siembra por defecto sin override guardado (p. ej. Mix en mgba).
        for (key, candidates) in MGBA_SEEDED_DEFAULTS {
            if self.saved.contains_key(key) {
                continue;
            }
            if let Some(option) = self.options.iter_mut().find(|option| option.key == key) {
                if let Some(value) = candidates
                    .iter()
                    .find(|candidate| option.is_valid(candidate))
                {
                    option.current_value = value.to_string();
                }
            }
        }
        // Lo forzado por curaduría gana siempre a lo guardado en TOML.
        for option in &mut self.options {
            if let Some(safe) = self.forced.get(&option.key) {
                if option.is_valid(safe) {
                    option.current_value = safe.clone();
                }
            }
        }
        self.values = self
            .options
            .iter()
            .map(|option| (option.key.clone(), option.current_value.clone()))
            .collect();
    }

    /// Respuesta de `RETRO_ENVIRONMENT_GET_VARIABLE`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Respuesta de `RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE` (consumible).
    pub fn take_update(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn set(&mut self, key: &str, value: &str) -> bool {
        if self.forced.contains_key(key) {
            return false;
        }
        let Some(option) = self.options.iter_mut().find(|o| o.key == key) else {
            return false;
        };
        if !option.is_valid(value) || option.current_value == value {
            return false;
        }
        option.current_value = value.to_owned();
        self.values.insert(key.to_owned(), value.to_owned());
        self.dirty = true;
        true
    }

    pub fn set_display(&mut self, key: &str, visible: bool) -> bool {
        // La curaduría (gambatte/mgba/snes9x/audio) manda sobre el callback de
        // visibilidad del core: lo no visible nunca reaparece por esa vía.
        if (key.starts_with("gambatte_") && gambatte_visible_label(key).is_none())
            || (key.starts_with("mgba_") && mgba_visible_label(key).is_none())
            || (key.starts_with("snes9x_") && snes9x_visible_label(key).is_none())
            || (key.starts_with("picodrive_") && picodrive_visible_label(key).is_none())
            || pcsx_video_hidden_key(key)
            || pcsx_system_hidden_key(key)
            || audio_hidden_key(key)
            || fceumm_input_hidden_key(key)
            || fceumm_hidden_extra_key(key)
            || self
                .options
                .iter()
                .any(|option| option.key == key && fceumm_system_category_option(option))
            || self
                .options
                .iter()
                .any(|option| option.key == key && pcsx_input_category_option(option))
            || self
                .options
                .iter()
                .any(|option| option.key == key && pcsx_compat_category_option(option))
            || self
                .options
                .iter()
                .any(|option| option.key == key && pcsx_audio_category_option(option))
        {
            return self.options.iter().any(|option| option.key == key);
        }
        match self.options.iter_mut().find(|o| o.key == key) {
            Some(option) => {
                option.hidden = !visible;
                true
            }
            None => false,
        }
    }

    pub fn apply_saved(&mut self, saved: &BTreeMap<String, String>) {
        self.saved = saved.clone();
        self.reseed();
        self.dirty = true;
    }

    pub fn restore_defaults(&mut self) {
        self.saved.clear();
        self.reseed();
        self.dirty = true;
    }

    pub fn options(&self) -> &[CoreOption] {
        &self.options
    }

    pub fn categories(&self) -> &[CoreCategory] {
        &self.categories
    }

    pub fn values(&self) -> &BTreeMap<String, String> {
        &self.values
    }

    pub fn map(&self) -> BTreeMap<String, String> {
        self.options
            .iter()
            .filter(|option| !option.hidden)
            .map(|option| (option.key.clone(), option.current_value.clone()))
            .collect()
    }
}

/// Filas visibles de la raíz o de una categoría. La raíz muestra primero las
/// opciones sin categoría y después las categorías disponibles. Las opciones
/// `hidden` nunca aparecen en la UI, pero siguen respondiendo a `GET_VARIABLE`.
pub fn visible_rows(
    options: &[CoreOption],
    categories: &[CoreCategory],
    category: Option<&str>,
) -> Vec<OptionRow> {
    let visible = |option: &CoreOption| !option.hidden && !option.values.is_empty();
    // En una categoría, se muestra todo (navegación V2); la curación aplica a la raíz.
    if let Some(key) = category {
        return options
            .iter()
            .filter(|o| visible(o) && o.category_key == key)
            .map(CoreOption::row)
            .collect();
    }
    // Sin ocultamiento: se muestran todas las opciones/categorías normales
    // (Video, Audio, Emulation Hacks, ...). Solo `hidden` y vacías se excluyen.
    let mut rows: Vec<OptionRow> = options
        .iter()
        .filter(|o| visible(o) && o.category_key.is_empty())
        .map(CoreOption::row)
        .collect();
    // Categorías V2 se muestran siempre (navegación).
    for cat in categories {
        let count = options
            .iter()
            .filter(|o| visible(o) && o.category_key == cat.key)
            .count();
        if count > 0 {
            rows.push(OptionRow {
                kind: OptionRowKind::Category,
                key: cat.key.clone(),
                label: cat.desc.clone(),
                value: String::new(),
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_option_label_strips_known_category_prefixes() {
        assert_eq!(
            clean_option_label("Video \u{00b7} Aspect Ratio"),
            "Aspect Ratio"
        );
        assert_eq!(
            clean_option_label("Video - Crop Horizontal Left Overscan"),
            "Crop Horizontal Left Overscan"
        );
        assert_eq!(
            clean_option_label("Emulation Hacks \u{00b7} Quick Mode"),
            "Quick Mode"
        );
        assert_eq!(clean_option_label("Audio \u{00b7} Volume"), "Volume");
        assert_eq!(clean_option_label("Screen Scaling"), "Screen Scaling");
        assert_eq!(clean_option_label("Core \u{00b7} CPU Cores"), "CPU Cores");
    }

    #[test]
    fn legacy_options_are_normalized_with_first_value_as_default() {
        let option = CoreOption::from_legacy("foo_mode", "Mode; fast|balanced|slow");
        assert_eq!(option.label, "Mode");
        assert_eq!(option.values.len(), 3);
        assert_eq!(option.default_value, "fast");
        assert_eq!(option.current_value, "fast");
        assert_eq!(option.label_for("slow"), "slow");
    }

    #[test]
    fn defaults_are_seeded_and_saved_overrides_win() {
        let mut options = vec![CoreOption::new(
            "foo_mode".into(),
            "Mode".into(),
            String::new(),
            String::new(),
            String::new(),
            vec![
                ("fast".into(), "Fast".into()),
                ("slow".into(), "Slow".into()),
            ],
            "fast".into(),
        )];
        let mut overrides = BTreeMap::new();
        overrides.insert("foo_mode".to_owned(), "slow".to_owned());
        overrides.insert("unknown".to_owned(), "x".to_owned());
        assert!(seed_defaults(&mut options, &overrides));
        assert_eq!(options[0].current_value, "slow");
        overrides.clear();
        seed_defaults(&mut options, &overrides);
        assert_eq!(options[0].current_value, "fast");
    }

    #[test]
    fn root_shows_uncategorized_then_categories_and_hides_hidden_options() {
        let mut options = vec![CoreOption::new(
            "gamma".into(),
            "Gamma".into(),
            String::new(),
            String::new(),
            String::new(),
            vec![("1".into(), "1".into()), ("2".into(), "2".into())],
            "1".into(),
        )];
        let mut hidden = CoreOption::new(
            "secret".into(),
            "Secret".into(),
            String::new(),
            String::new(),
            String::new(),
            vec![("on".into(), "On".into())],
            "on".into(),
        );
        hidden.hidden = true;
        let categorized = CoreOption::new(
            "cpu".into(),
            "CPU".into(),
            String::new(),
            "core".into(),
            "Core tweaks".into(),
            vec![("on".into(), "On".into())],
            "on".into(),
        );
        options.push(hidden);
        options.push(categorized);
        let categories = vec![CoreCategory {
            key: "core".into(),
            desc: "Core tweaks".into(),
        }];

        let rows = visible_rows(&options, &categories, None);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, OptionRowKind::Value);
        assert_eq!(rows[0].label, "Gamma");
        assert_eq!(rows[1].kind, OptionRowKind::Category);
        assert_eq!(rows[1].label, "Core tweaks");

        let rows = visible_rows(&options, &categories, Some("core"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "CPU", "sin prefijo redundante de categoría");
    }

    #[test]
    fn table_seeds_defaults_before_load_and_get_variable_never_returns_null() {
        let mut table = CoreOptionTable::default();
        let mut saved = BTreeMap::new();
        saved.insert("mode".to_owned(), "slow".to_owned());
        table.apply_saved(&saved);

        let options = vec![CoreOption::new(
            "mode".into(),
            "Mode".into(),
            String::new(),
            String::new(),
            String::new(),
            vec![
                ("fast".into(), "Fast".into()),
                ("slow".into(), "Slow".into()),
            ],
            "fast".into(),
        )];
        table.declare(options, None);

        assert_eq!(table.get("mode"), Some("slow"));
        assert_eq!(table.get("unknown"), None);
        assert!(table.take_update());
        assert!(!table.take_update());
    }

    #[test]
    fn table_changes_notify_update_and_restore_defaults_notifies_again() {
        let mut table = CoreOptionTable::default();
        let options = vec![CoreOption::new(
            "scale".into(),
            "Scale".into(),
            String::new(),
            String::new(),
            String::new(),
            vec![("1x".into(), "1x".into()), ("2x".into(), "2x".into())],
            "1x".into(),
        )];
        table.declare(options, None);
        assert_eq!(table.get("scale"), Some("1x"));
        assert!(table.take_update());

        assert!(table.set("scale", "2x"));
        assert!(!table.set("scale", "2x"));
        assert!(!table.set("scale", "definitely-not-a-value"));
        assert_eq!(table.get("scale"), Some("2x"));
        assert!(table.take_update());

        table.restore_defaults();
        assert_eq!(table.get("scale"), Some("1x"));
        assert!(table.take_update());
        assert!(!table.take_update());
    }

    #[test]
    fn table_display_hides_rows_but_keeps_the_variable() {
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![CoreOption::new(
                "secret".into(),
                "Secret".into(),
                String::new(),
                String::new(),
                String::new(),
                vec![("on".into(), "On".into())],
                "on".into(),
            )],
            None,
        );
        assert!(table.set_display("secret", false));
        assert!(table.get("secret").is_some());
        assert!(table.map().is_empty());
        let rows = visible_rows(table.options(), table.categories(), None);
        assert!(rows.is_empty());
    }
    #[test]
    fn fceumm_sndvolume_defaults_to_10_when_no_saved_override() {
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![CoreOption::new(
                "fceumm_sndvolume".into(),
                "Sound Volume".into(),
                String::new(),
                String::new(),
                String::new(),
                (0..=10).map(|n| (n.to_string(), n.to_string())).collect(),
                "7".into(),
            )],
            None,
        );
        // `apply_saved` no inyecta; `saved` con 10 (insertado por Host) → 100 %.
        let mut saved = BTreeMap::new();
        saved.insert("fceumm_sndvolume".to_owned(), "10".to_owned());
        table.apply_saved(&saved);
        assert_eq!(table.get("fceumm_sndvolume"), Some("10"));
        // sin override → default "7"
        table.apply_saved(&BTreeMap::new());
        assert_eq!(table.get("fceumm_sndvolume"), Some("7"));
        // override guardado válido gana
        let mut saved = BTreeMap::new();
        saved.insert("fceumm_sndvolume".to_owned(), "3".to_owned());
        table.apply_saved(&saved);
        assert_eq!(table.get("fceumm_sndvolume"), Some("3"));
    }

    #[test]
    fn left_and_right_cycle_core_values() {
        let option = CoreOption::new(
            "mode".into(),
            "Mode".into(),
            String::new(),
            String::new(),
            String::new(),
            vec![
                ("fast".into(), "Fast".into()),
                ("balanced".into(), "Balanced".into()),
                ("slow".into(), "Slow".into()),
            ],
            "fast".into(),
        );
        assert_eq!(next_value(&option, 1), Some("balanced"));
        assert_eq!(next_value(&option, -1), Some("slow"));
        let mut changed = option.clone();
        changed.current_value = "slow".into();
        assert_eq!(next_value(&changed, 1), Some("fast"));
        let empty = CoreOption::new(
            "empty".into(),
            "Empty".into(),
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
            String::new(),
        );
        assert_eq!(next_value(&empty, 1), None);
    }

    fn gambatte_fixture() -> Vec<CoreOption> {
        let opt = |key: &str, label: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                label.into(),
                String::new(),
                String::new(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        vec![
            // Las 4 visibles (etiquetas crudas del core, a renombrar).
            opt(
                "gambatte_gb_colorization",
                "GB Colorization (core)",
                &["disabled", "GBC", "SGB", "internal"],
                "GBC",
            ),
            opt(
                "gambatte_gb_internal_palette",
                "Internal Palette (core)",
                &["DMG Green", "GBC Blue"],
                "DMG Green",
            ),
            opt(
                "gambatte_gbc_color_correction",
                "GBC Color Correction (core)",
                &["disabled", "GBC only", "always"],
                "disabled",
            ),
            opt(
                "gambatte_mix_frames",
                "Mix Frames (core)",
                &["disabled", "mixing"],
                "disabled",
            ),
            // Forzadas (defaults declarados inseguros a propósito).
            opt(
                "gambatte_gb_hwmode",
                "HW Mode",
                &["Auto", "GB", "GBC"],
                "GB",
            ),
            opt(
                "gambatte_gb_bootloader",
                "Bootloader",
                &["disabled", "enabled"],
                "disabled",
            ),
            opt(
                "gambatte_gbc_color_correction_mode",
                "Correction Mode",
                &["accurate", "fast"],
                "fast",
            ),
            opt(
                "gambatte_dark_filter_level",
                "Dark Filter",
                &["0", "1", "5"],
                "5",
            ),
            opt(
                "gambatte_gbc_frontlight_position",
                "Frontlight",
                &["central", "top"],
                "top",
            ),
            opt("gambatte_log", "Log", &["disabled", "info"], "info"),
            opt(
                "gambatte_up_down_allowed",
                "Up+Down",
                &["disabled", "enabled"],
                "disabled",
            ),
            opt(
                "gambatte_show_gb_link_settings",
                "Link",
                &["disabled", "enabled"],
                "enabled",
            ),
            // Ruido oculto sin forzar (conservan su default del core).
            opt(
                "gambatte_audio_resampler",
                "Resampler",
                &["cosine", "sinc"],
                "sinc",
            ),
            opt(
                "gambatte_gb_palette_twb64_1",
                "TWB64 1",
                &["off", "on"],
                "off",
            ),
            opt("gambatte_rumble_level", "Rumble", &["0", "10"], "0"),
            opt("gambatte_turbo_period", "Turbo", &["1", "2"], "1"),
            opt("gambatte_future_key", "Future", &["a", "b"], "a"),
            // Otro core: la curaduría no debe tocarlo.
            opt(
                "mgba_color_correction",
                "Color Correction",
                &["OFF", "Auto"],
                "OFF",
            ),
        ]
    }

    #[test]
    fn gambatte_curation_shows_only_the_four_clean_options() {
        let mut table = CoreOptionTable::default();
        table.declare(gambatte_fixture(), None);

        let rows = visible_rows(table.options(), table.categories(), None);
        let visible: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            visible,
            [
                ("gambatte_gb_colorization", "GB Colorization"),
                ("gambatte_gb_internal_palette", "Internal Palette"),
                ("gambatte_gbc_color_correction", "Color Correction"),
                ("gambatte_mix_frames", "Interframe Blending"),
                ("mgba_color_correction", "Color Correction"),
            ]
        );
    }

    #[test]
    fn gambatte_forced_values_win_over_saved_toml() {
        let mut table = CoreOptionTable::default();
        table.declare(gambatte_fixture(), None);
        // Un TOML antiguo con valores inseguros guardados.
        let saved: BTreeMap<String, String> = [
            ("gambatte_gb_hwmode", "GB"),
            ("gambatte_gb_bootloader", "disabled"),
            ("gambatte_gbc_color_correction_mode", "fast"),
            ("gambatte_dark_filter_level", "5"),
            ("gambatte_gbc_frontlight_position", "top"),
            ("gambatte_log", "info"),
            ("gambatte_up_down_allowed", "disabled"),
            ("gambatte_show_gb_link_settings", "enabled"),
            ("gambatte_gb_colorization", "internal"),
            ("gambatte_audio_resampler", "sinc"),
        ]
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        table.apply_saved(&saved);

        assert_eq!(table.get("gambatte_gb_hwmode"), Some("Auto"));
        assert_eq!(table.get("gambatte_gb_bootloader"), Some("enabled"));
        assert_eq!(
            table.get("gambatte_gbc_color_correction_mode"),
            Some("accurate")
        );
        assert_eq!(table.get("gambatte_dark_filter_level"), Some("0"));
        assert_eq!(
            table.get("gambatte_gbc_frontlight_position"),
            Some("central")
        );
        assert_eq!(table.get("gambatte_log"), Some("disabled"));
        assert_eq!(table.get("gambatte_up_down_allowed"), Some("enabled"));
        assert_eq!(
            table.get("gambatte_show_gb_link_settings"),
            Some("disabled")
        );
        // Las visibles sí respetan lo guardado; el ruido conserva su
        // default/saved pero sigue oculto y no cambiable si es forzado.
        assert_eq!(table.get("gambatte_gb_colorization"), Some("internal"));
        assert_eq!(table.get("gambatte_audio_resampler"), Some("cosine"));
        assert!(!table.set("gambatte_gb_hwmode", "GB"));
        assert_eq!(table.get("gambatte_gb_hwmode"), Some("Auto"));
        // Restore defaults tampoco rompe lo forzado.
        table.restore_defaults();
        assert_eq!(table.get("gambatte_dark_filter_level"), Some("0"));
        assert_eq!(table.get("gambatte_gb_hwmode"), Some("Auto"));
    }

    #[test]
    fn gambatte_hidden_keys_stay_hidden_against_core_display_callback() {
        let mut table = CoreOptionTable::default();
        table.declare(gambatte_fixture(), None);
        // El core intenta mostrar una opción curada oculta: se ignora.
        assert!(table.set_display("gambatte_audio_resampler", true));
        assert!(table.set_display("gambatte_future_key", true));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert!(!rows
            .iter()
            .any(|row| row.key == "gambatte_audio_resampler" || row.key == "gambatte_future_key"));
        // Las visibles sí obedecen al callback (p. ej. la paleta interna
        // solo con colorization=internal, como declara el core).
        assert!(table.set_display("gambatte_gb_internal_palette", false));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert!(!rows
            .iter()
            .any(|row| row.key == "gambatte_gb_internal_palette"));
        assert!(table.set_display("gambatte_gb_internal_palette", true));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert!(rows
            .iter()
            .any(|row| row.key == "gambatte_gb_internal_palette"));
    }
    fn mgba_fixture() -> (Vec<CoreOption>, Vec<CoreCategory>) {
        let opt = |key: &str, label: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                label.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "audio".into(),
                desc: "Audio".into(),
            },
            CoreCategory {
                key: "performance".into(),
                desc: "Performance".into(),
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
            },
        ];
        let options = vec![
            opt(
                "mgba_color_correction",
                "Color Correction (core)",
                "",
                &["OFF", "Auto"],
                "OFF",
            ),
            opt(
                "mgba_interframe_blending",
                "Interframe Blending (core)",
                "",
                &["OFF", "Mix"],
                "OFF",
            ),
            opt(
                "mgba_solar_sensor_level",
                "Solar Sensor (core)",
                "system",
                &["0", "5", "10"],
                "5",
            ),
            opt(
                "mgba_audio_low_pass_filter",
                "Audio Low Pass Filter (core)",
                "audio",
                &["disabled", "enabled"],
                "disabled",
            ),
            opt(
                "mgba_audio_low_pass_range",
                "Low Pass Range (core)",
                "audio",
                &["0", "50"],
                "0",
            ),
            opt(
                "mgba_frameskip",
                "Frameskip (core)",
                "performance",
                &["auto", "0", "1"],
                "0",
            ),
            opt(
                "mgba_frameskip_threshold",
                "Frameskip Threshold (core)",
                "performance",
                &["0", "10"],
                "0",
            ),
            opt(
                "mgba_frameskip_interval",
                "Frameskip Interval (core)",
                "performance",
                &["0", "5"],
                "0",
            ),
            opt(
                "mgba_idle_optimization",
                "Idle Optimization (core)",
                "performance",
                &["disabled", "enabled"],
                "enabled",
            ),
            opt(
                "mgba_sgb_borders",
                "SGB Borders",
                "system",
                &["OFF", "ON"],
                "ON",
            ),
            opt(
                "mgba_force_gbp",
                "Force GBP",
                "system",
                &["OFF", "ON"],
                "ON",
            ),
            opt(
                "mgba_gb_model",
                "GB Model",
                "system",
                &["Autodetect", "Game Boy"],
                "Game Boy",
            ),
            opt(
                "mgba_use_bios",
                "Use BIOS",
                "system",
                &["disabled", "enabled"],
                "disabled",
            ),
            opt(
                "mgba_skip_bios",
                "Skip BIOS",
                "system",
                &["disabled", "enabled"],
                "enabled",
            ),
            opt(
                "mgba_gb_colors",
                "GB Colors",
                "system",
                &["Auto", "SGB 1-A"],
                "Auto",
            ),
            opt(
                "mgba_allow_opposing_directions",
                "Opposing Directions",
                "",
                &["disabled", "enabled"],
                "disabled",
            ),
            opt("mgba_future_key", "Future", "", &["a", "b"], "a"),
        ];
        (options, categories)
    }

    #[test]
    fn mgba_curation_root_shows_three_options_and_two_categories() {
        let (options, categories) = mgba_fixture();
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));

        let rows = visible_rows(table.options(), table.categories(), None);
        let visible: Vec<(OptionRowKind, &str, &str)> = rows
            .iter()
            .map(|row| (row.kind, row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            visible,
            [
                (
                    OptionRowKind::Value,
                    "mgba_color_correction",
                    "Color Correction"
                ),
                (
                    OptionRowKind::Value,
                    "mgba_interframe_blending",
                    "Interframe Blending"
                ),
                (
                    OptionRowKind::Value,
                    "mgba_solar_sensor_level",
                    "Solar Sensor"
                ),
                (OptionRowKind::Value, "mgba_skip_bios", "Skip BIOS"),
                (OptionRowKind::Category, "audio", "Audio"),
                (OptionRowKind::Category, "performance", "Performance"),
            ]
        );
        // Sin carpeta System residual: Skip BIOS ascendió a la raíz.
        assert!(!visible.iter().any(|&(_, key, _)| key == "system"));
    }

    #[test]
    fn mgba_curation_category_rows_have_clean_labels() {
        let (options, categories) = mgba_fixture();
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));

        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        let audio: Vec<(&str, &str)> = audio
            .iter()
            .map(|row| (row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            audio,
            [
                ("mgba_audio_low_pass_filter", "Audio Low-Pass Filter"),
                ("mgba_audio_low_pass_range", "Low-Pass Filter Range"),
            ]
        );

        let performance = visible_rows(table.options(), table.categories(), Some("performance"));
        let performance: Vec<(&str, &str)> = performance
            .iter()
            .map(|row| (row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            performance,
            [
                ("mgba_frameskip", "Frameskip"),
                ("mgba_frameskip_threshold", "Frameskip Threshold"),
                ("mgba_frameskip_interval", "Frameskip Interval"),
                ("mgba_idle_optimization", "Idle Loop Removal"),
            ]
        );

        // Skip BIOS ascendió a la raíz: la categoría System queda
        // vacía tras la curaduría y no aparece en la raíz.
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(system.is_empty());
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(!root.iter().any(|row| row.key == "system"));
        assert!(root
            .iter()
            .any(|row| row.key == "mgba_skip_bios" && row.kind == OptionRowKind::Value));
    }

    #[test]
    fn mgba_interframe_blending_seeds_mix_without_saved_override() {
        let (options, categories) = mgba_fixture();
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));
        // Sin override guardado: Mix por defecto (el fixture declara OFF).
        assert_eq!(table.get("mgba_interframe_blending"), Some("Mix"));

        // Con override guardado: manda el usuario (OFF).
        let saved: BTreeMap<String, String> =
            [("mgba_interframe_blending".to_string(), "OFF".to_string())]
                .into_iter()
                .collect();
        table.apply_saved(&saved);
        assert_eq!(table.get("mgba_interframe_blending"), Some("OFF"));
    }

    #[test]
    fn mgba_forced_values_win_over_saved_toml_and_hidden_stays_hidden() {
        let (options, categories) = mgba_fixture();
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));
        let saved: BTreeMap<String, String> = [
            ("mgba_sgb_borders", "ON"),
            ("mgba_force_gbp", "ON"),
            ("mgba_gb_model", "Game Boy"),
            ("mgba_use_bios", "enabled"),
            ("mgba_gb_colors", "SGB 1-A"),
            ("mgba_color_correction", "Auto"),
        ]
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        table.apply_saved(&saved);

        assert_eq!(table.get("mgba_sgb_borders"), Some("OFF"));
        assert_eq!(table.get("mgba_force_gbp"), Some("OFF"));
        assert_eq!(table.get("mgba_gb_model"), Some("Autodetect"));
        // No forzadas: el guardado se respeta, pero siguen ocultas.
        assert_eq!(table.get("mgba_use_bios"), Some("enabled"));
        assert_eq!(table.get("mgba_gb_colors"), Some("SGB 1-A"));
        // Solar Sensor: visible en raíz y sin forzar (default del core intacto).
        assert_eq!(table.get("mgba_solar_sensor_level"), Some("5"));
        // Skip BIOS: visible y libre (sin forzar): el usuario lo alterna.
        assert_eq!(table.get("mgba_skip_bios"), Some("enabled"));
        assert!(table.set("mgba_skip_bios", "disabled"));
        assert_eq!(table.get("mgba_skip_bios"), Some("disabled"));
        assert_eq!(table.get("mgba_color_correction"), Some("Auto"));
        assert!(!table.set("mgba_sgb_borders", "ON"));
        assert_eq!(table.get("mgba_sgb_borders"), Some("OFF"));
        // El callback de visibilidad del core no resucita ocultas.
        assert!(table.set_display("mgba_use_bios", true));
        assert!(table.set_display("mgba_future_key", true));
        for category in [None, Some("audio"), Some("performance"), Some("system")] {
            let rows = visible_rows(table.options(), table.categories(), category);
            for hidden in [
                "mgba_use_bios",
                "mgba_gb_colors",
                "mgba_allow_opposing_directions",
                "mgba_future_key",
                "mgba_sgb_borders",
            ] {
                assert!(
                    !rows.iter().any(|row| row.key == hidden),
                    "{hidden} must stay hidden (category {category:?})"
                );
            }
        }
    }
    #[test]
    fn audio_curation_hides_problematic_options_from_other_cores() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![CoreCategory {
            key: "audio".into(),
            desc: "Audio".into(),
        }];
        let options = vec![
            opt(
                "snes9x_audio_interpolation",
                "audio",
                &["none", "sinc"],
                "sinc",
            ),
            opt(
                "snes9x_msu1_enhanced_audio",
                "audio",
                &["disabled", "enabled"],
                "enabled",
            ),
            opt("snes9x_sndchan_volume_1", "", &["0", "100"], "100"),
            opt("snes9x_sndchan_1", "", &["on", "off"], "on"),
            opt("picodrive_audio_filter", "audio", &["off", "on"], "on"),
            opt("picodrive_fm_filter", "audio", &["off", "on"], "on"),
            opt(
                "picodrive_sound_rate",
                "audio",
                &["22050", "44100"],
                "44100",
            ),
            opt(
                "pcsx_rearmed_spu_interpolation",
                "audio",
                &["linear", "cubic"],
                "linear",
            ),
            opt("pcsx_rearmed_spu_reverb", "audio", &["off", "on"], "off"),
            opt("pcsx_rearmed_spu_thread", "audio", &["off", "on"], "on"),
            opt("pcsx_rearmed_nocdaudio", "audio", &["off", "on"], "off"),
            // Las seguras de mgba deben seguir visibles en su categoría.
            opt(
                "mgba_audio_low_pass_filter",
                "audio",
                &["disabled", "enabled"],
                "disabled",
            ),
            opt("mgba_audio_low_pass_range", "audio", &["0", "50"], "0"),
        ];
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));

        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        let audio_keys: Vec<&str> = audio.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            audio_keys,
            ["mgba_audio_low_pass_filter", "mgba_audio_low_pass_range"]
        );
        // Sin defaults forzados en estos cores: el valor declarado manda.
        assert_eq!(table.get("picodrive_sound_rate"), Some("44100"));
        assert_eq!(table.get("snes9x_audio_interpolation"), Some("sinc"));
        // Ni la raíz ni la categoría resucitan ocultas, ni por callback.
        assert!(table.set_display("pcsx_rearmed_spu_thread", true));
        assert!(table.set_display("snes9x_sndchan_volume_1", true));
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(root
            .iter()
            .any(|row| row.key == "audio" && row.kind == OptionRowKind::Category));
        for row in &root {
            assert!(
                !audio_hidden_key(&row.key),
                "hidden audio key leaked into root: {}",
                row.key
            );
        }
    }

    #[test]
    fn audio_curation_without_mgba_leaves_no_empty_audio_category() {
        let opt = |key: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                "audio".into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![CoreCategory {
            key: "audio".into(),
            desc: "Audio".into(),
        }];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt("snes9x_audio_interpolation", &["none", "sinc"], "none"),
                opt("picodrive_sound_rate", &["22050", "44100"], "44100"),
            ],
            Some(categories),
        );
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(
            root.is_empty(),
            "empty Audio category must not appear: {root:?}"
        );
    }
    #[test]
    fn fceumm_audio_category_shows_only_three_curated_options() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "audio".into(),
                desc: "Audio".into(),
            },
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt(
                    "fceumm_sndrate_hint",
                    "audio",
                    &["32KHz", "48KHz", "96KHz"],
                    "48KHz",
                ),
                opt(
                    "fceumm_sndquality",
                    "audio",
                    &["Low", "High", "Very High"],
                    "High",
                ),
                opt("fceumm_sndvolume", "audio", &["0", "10", "100"], "100"),
                opt("fceumm_sndlowpass", "audio", &["off", "on"], "on"),
                opt("fceumm_sndstereodelay", "audio", &["off", "on"], "off"),
                opt("fceumm_removetrianglenoise", "audio", &["off", "on"], "off"),
                opt("fceumm_reducedmcpopping", "audio", &["off", "on"], "off"),
                opt("fceumm_swapduty", "audio", &["off", "on"], "off"),
                opt(
                    "fceumm_advance_sound_options",
                    "audio",
                    &["false", "true"],
                    "false",
                ),
                opt(
                    "fceumm_show_adv_sound_options",
                    "audio",
                    &["false", "true"],
                    "false",
                ),
                opt("fceumm_apu_1", "audio", &["on", "off"], "on"),
                opt("fceumm_apu_fds", "audio", &["on", "off"], "on"),
                opt("fceumm_apu_x", "audio", &["on", "off"], "on"),
                // Una opción no-audio de NES: debe seguir visible.
                opt(
                    "fceumm_palette",
                    "video",
                    &["default", "nes-classic-fbx"],
                    "default",
                ),
            ],
            Some(categories),
        );

        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        let audio: Vec<(&str, &str)> = audio
            .iter()
            .map(|row| (row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            audio,
            [
                ("fceumm_sndrate_hint", "Sound Sample Rate"),
                ("fceumm_sndquality", "Sound Quality"),
                ("fceumm_sndvolume", "Master Volume"),
            ]
        );
        // Sin forzar: el default declarado del core se conserva.
        assert_eq!(table.get("fceumm_sndvolume"), Some("100"));
        assert_eq!(table.get("fceumm_sndrate_hint"), Some("48KHz"));
        // El resto de categorías/opciones de NES no se toca.
        let video = visible_rows(table.options(), table.categories(), Some("video"));
        assert_eq!(video.len(), 1);
        assert_eq!(video[0].key, "fceumm_palette");
        // Y el callback del core no resucita las ocultas de audio.
        assert!(table.set_display("fceumm_apu_1", true));
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert!(!audio.iter().any(|row| row.key == "fceumm_apu_1"));
    }
    #[test]
    fn fceumm_input_category_shows_only_turbo_options() {
        let opt = |key: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                "input".into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![CoreCategory {
            key: "input".into(),
            desc: "Input".into(),
        }];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt("fceumm_turbo_enable", &["off", "Player 1", "Both"], "off"),
                opt("fceumm_turbo_delay", &["1", "2"], "1"),
                opt(
                    "fceumm_zapper_mode",
                    &["none", "mouse", "touchscreen"],
                    "mouse",
                ),
                opt("fceumm_zapper_tolerance", &["0", "2"], "0"),
                opt("fceumm_zapper_sensor", &["off", "on"], "off"),
                opt("fceumm_zapper_trigger", &["off", "on"], "off"),
                opt("fceumm_arkanoid_mode", &["off", "abs_mouse"], "off"),
                opt("fceumm_mouse_sensitivity", &["1", "2"], "1"),
                opt("fceumm_show_crosshair", &["off", "on"], "off"),
                opt(
                    "fceumm_up_down_allowed",
                    &["disabled", "enabled"],
                    "disabled",
                ),
            ],
            Some(categories),
        );

        let input = visible_rows(table.options(), table.categories(), Some("input"));
        let input: Vec<(&str, &str)> = input
            .iter()
            .map(|row| (row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            input,
            [
                ("fceumm_turbo_enable", "Turbo Enable"),
                ("fceumm_turbo_delay", "Turbo Delay"),
            ]
        );
        // Sin forzar: los defaults declarados por el core se conservan.
        assert_eq!(table.get("fceumm_zapper_mode"), Some("mouse"));
        assert_eq!(table.get("fceumm_turbo_enable"), Some("off"));
        // El callback del core no resucita las ocultas de entrada.
        assert!(table.set_display("fceumm_zapper_mode", true));
        assert!(table.set_display("fceumm_show_crosshair", true));
        let input = visible_rows(table.options(), table.categories(), Some("input"));
        assert_eq!(input.len(), 2);
    }
    #[test]
    fn fceumm_ramstate_hidden_while_other_hacks_stay_visible() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![CoreCategory {
            key: "hacks".into(),
            desc: "Emulation Hacks".into(),
        }];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt("fceumm_overclocking", "hacks", &["1x", "2x-VBlank"], "1x"),
                opt(
                    "fceumm_ramstate",
                    "hacks",
                    &["default", "raw", "random"],
                    "default",
                ),
                opt(
                    "fceumm_nospritelimit",
                    "",
                    &["disabled", "enabled"],
                    "disabled",
                ),
            ],
            Some(categories),
        );

        // Ramstate oculta y sin forzar (default del core intacto).
        assert_eq!(table.get("fceumm_ramstate"), Some("default"));
        let hacks = visible_rows(table.options(), table.categories(), Some("hacks"));
        let hacks: Vec<&str> = hacks.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(hacks, ["fceumm_overclocking"]);
        // El callback del core no la resucita.
        assert!(table.set_display("fceumm_ramstate", true));
        let hacks = visible_rows(table.options(), table.categories(), Some("hacks"));
        assert!(!hacks.iter().any(|row| row.key == "fceumm_ramstate"));
        // Y sigue visible en raíz el límite de sprites (sin cambios).
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(root.iter().any(|row| row.key == "fceumm_nospritelimit"));
    }
    #[test]
    fn fceumm_system_category_is_fully_hidden_without_forcing() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
            },
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt(
                    "fceumm_palette",
                    "video",
                    &["default", "nes-classic-fbx"],
                    "default",
                ),
                opt("fceumm_region", "system", &["Auto", "System: PAL"], "Auto"),
                opt("fceumm_game_genie", "system", &["off", "on"], "off"),
                opt("fceumm_hdpacks", "system", &["off", "on"], "off"),
                opt("fceumm_flash_buf", "system", &["off", "on"], "off"),
                opt(
                    "fceumm_show_adv_system_options",
                    "system",
                    &["false", "true"],
                    "false",
                ),
                opt("fceumm_dipswitch_nwc", "system", &["off", "on"], "off"),
                opt("fceumm_future_system_key", "System", &["a", "b"], "a"),
            ],
            Some(categories),
        );

        // Sin forzar: los defaults declarados se conservan.
        assert_eq!(table.get("fceumm_region"), Some("Auto"));
        // Ni la raíz ni la categoría System muestran esas opciones.
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(!root.iter().any(|row| row.key == "system"));
        assert!(
            root.iter()
                .any(|row| row.key == "video" && row.kind == OptionRowKind::Category),
            "Video category must remain: {root:?}"
        );
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(system.is_empty());
        for category in [None, Some("system"), Some("video")] {
            let rows = visible_rows(table.options(), table.categories(), category);
            for hidden in [
                "fceumm_region",
                "fceumm_game_genie",
                "fceumm_hdpacks",
                "fceumm_flash_buf",
                "fceumm_show_adv_system_options",
                "fceumm_dipswitch_nwc",
                "fceumm_future_system_key",
            ] {
                assert!(
                    !rows.iter().any(|row| row.key == hidden),
                    "{hidden} must stay hidden (category {category:?})"
                );
            }
        }
        assert!(rows_contain_video(&table));
        // El callback del core tampoco las resucita.
        assert!(table.set_display("fceumm_region", true));
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(system.is_empty());
    }

    fn rows_contain_video(table: &CoreOptionTable) -> bool {
        visible_rows(table.options(), table.categories(), Some("video"))
            .iter()
            .any(|row| row.key == "fceumm_palette")
    }
    #[test]
    fn snes9x_curation_root_and_forced_region() {
        let opt = |key: &str, label: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                label.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
            },
            CoreCategory {
                key: "hacks".into(),
                desc: "Emulation Hacks".into(),
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt(
                    "snes9x_overscan",
                    "Overscan (core)",
                    "video",
                    &["0", "8"],
                    "0",
                ),
                opt(
                    "snes9x_reduce_sprite_flicker",
                    "Reduce Sprite Flicker (core)",
                    "hacks",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "snes9x_blargg",
                    "Blargg NTSC Filter (core)",
                    "video",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "snes9x_region",
                    "Region",
                    "system",
                    &["Auto", "System: NTSC", "System: PAL"],
                    "System: PAL",
                ),
                opt(
                    "snes9x_superfx_overclock",
                    "SuperFX Overclock",
                    "hacks",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "snes9x_overclock_cycles",
                    "Overclock Cycles",
                    "hacks",
                    &["100", "200"],
                    "100",
                ),
                opt(
                    "snes9x_lightgun_mode",
                    "Lightgun",
                    "input",
                    &["none", "justifier"],
                    "none",
                ),
                opt(
                    "snes9x_superscope_crosshair",
                    "Superscope Crosshair",
                    "input",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "snes9x_aspect",
                    "Aspect",
                    "video",
                    &["8:7 PAR", "4:3"],
                    "8:7 PAR",
                ),
                opt(
                    "snes9x_hires_blend",
                    "Hires Blend",
                    "video",
                    &["off", "on"],
                    "on",
                ),
                opt(
                    "snes9x_mode7_hires",
                    "Mode7 Hires",
                    "video",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "snes9x_show_advanced_av_settings",
                    "Show Advanced",
                    "",
                    &["false", "true"],
                    "false",
                ),
                opt("snes9x_layer_1", "Layer 1", "video", &["on", "off"], "on"),
            ],
            Some(categories),
        );

        // Raíz: solo las 3 visibles promovidas, sin categorías residuales.
        let rows = visible_rows(table.options(), table.categories(), None);
        let visible: Vec<(OptionRowKind, &str, &str)> = rows
            .iter()
            .map(|row| (row.kind, row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            visible,
            [
                (OptionRowKind::Value, "snes9x_overscan", "Overscan Trim"),
                (
                    OptionRowKind::Value,
                    "snes9x_reduce_sprite_flicker",
                    "Reduce Sprite Flicker"
                ),
            ]
        );
        // Blargg oculto y sin forzar: conserva el default del core.
        assert_eq!(table.get("snes9x_blargg"), Some("off"));
        // Región forzada a Auto pese al default declarado PAL.
        assert_eq!(table.get("snes9x_region"), Some("Auto"));
        // Sin forzar el resto: defaults del core intactos.
        assert_eq!(table.get("snes9x_superfx_overclock"), Some("off"));
        assert_eq!(table.get("snes9x_layer_1"), Some("on"));

        // Un TOML previo no puede romper lo forzado ni resucitar ocultas.
        let saved: BTreeMap<String, String> = [
            ("snes9x_region", "System: PAL"),
            ("snes9x_superfx_overclock", "on"),
        ]
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        table.apply_saved(&saved);
        assert_eq!(table.get("snes9x_region"), Some("Auto"));
        assert!(!table.set("snes9x_region", "System: PAL"));
        assert!(table.set_display("snes9x_lightgun_mode", true));
        for category in [None, Some("video"), Some("hacks")] {
            let rows = visible_rows(table.options(), table.categories(), category);
            for hidden in [
                "snes9x_blargg",
                "snes9x_region",
                "snes9x_superfx_overclock",
                "snes9x_overclock_cycles",
                "snes9x_lightgun_mode",
                "snes9x_superscope_crosshair",
                "snes9x_aspect",
                "snes9x_hires_blend",
                "snes9x_mode7_hires",
                "snes9x_show_advanced_av_settings",
                "snes9x_layer_1",
            ] {
                assert!(
                    !rows.iter().any(|row| row.key == hidden),
                    "{hidden} must stay hidden (category {category:?})"
                );
            }
        }
    }
    #[test]
    fn pcsx_video_curation_shows_only_three_options_at_root() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "gpu_neon".into(),
                desc: "GPU Plugin".into(),
            },
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
            },
            CoreCategory {
                key: "compat_hack".into(),
                desc: "Compatibility Fixes".into(),
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt(
                    "pcsx_rearmed_neon_enhancement_enable",
                    "gpu_neon",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "pcsx_rearmed_neon_enhancement_no_main",
                    "gpu_neon",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "pcsx_rearmed_dithering",
                    "video",
                    &["off", "on", "force"],
                    "on",
                ),
                opt(
                    "pcsx_rearmed_neon_interlace_enable_v2",
                    "gpu_neon",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "pcsx_rearmed_dithering",
                    "video",
                    &["off", "on", "force"],
                    "on",
                ),
                opt("pcsx_rearmed_rgb32_output", "video", &["off", "on"], "off"),
                opt("pcsx_rearmed_alt_flip", "video", &["off", "on"], "off"),
                opt("pcsx_rearmed_frameskip", "video", &["off", "auto"], "off"),
                opt(
                    "pcsx_rearmed_frameskip_type",
                    "video",
                    &["auto", "fixed_interval"],
                    "auto",
                ),
                opt(
                    "pcsx_rearmed_screen_centering",
                    "video",
                    &["auto", "manual"],
                    "auto",
                ),
                opt(
                    "pcsx_rearmed_show_gpu_peops_settings",
                    "gpu_neon",
                    &["false", "true"],
                    "false",
                ),
                opt(
                    "pcsx_rearmed_gpu_thread_rendering",
                    "gpu_neon",
                    &["off", "on"],
                    "off",
                ),
                opt(
                    "pcsx_rearmed_fractional_framerate",
                    "video",
                    &["off", "on"],
                    "off",
                ),
                // System intacta; Compat oculta por su propia regla.
                opt("pcsx_rearmed_psxclock", "system", &["100%"], "100%"),
                opt(
                    "pcsx_rearmed_nostalls",
                    "compat_hack",
                    &["off", "on"],
                    "off",
                ),
            ],
            Some(categories),
        );

        let rows = visible_rows(table.options(), table.categories(), None);
        let visible: Vec<(OptionRowKind, &str, &str)> = rows
            .iter()
            .map(|row| (row.kind, row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            visible,
            [
                (
                    OptionRowKind::Value,
                    "pcsx_rearmed_neon_enhancement_enable",
                    "Enhanced Resolution"
                ),
                (
                    OptionRowKind::Value,
                    "pcsx_rearmed_neon_enhancement_no_main",
                    "Enhanced Res. Speed Hack"
                ),
                (
                    OptionRowKind::Value,
                    "pcsx_rearmed_neon_interlace_enable_v2",
                    "Show Interlaced Video"
                ),
                (OptionRowKind::Category, "system", "System"),
            ]
        );
        // Sin carpeta GPU Plugin, Video ni Compatibility Fixes residuales.
        assert!(!rows
            .iter()
            .any(|row| row.key == "gpu_neon" || row.key == "video" || row.key == "compat_hack"));
        // Ocultas sin forzar: defaults del core intactos.
        assert_eq!(table.get("pcsx_rearmed_rgb32_output"), Some("off"));
        // Dithering oculto sin forzar: conserva el default declarado.
        assert_eq!(table.get("pcsx_rearmed_dithering"), Some("on"));
        assert_eq!(table.get("pcsx_rearmed_frameskip"), Some("off"));
        assert_eq!(table.get("pcsx_rearmed_psxclock"), Some("100%"));
        // El callback del core no resucita las ocultas de vídeo/GPU.
        assert!(table.set_display("pcsx_rearmed_gpu_thread_rendering", true));
        assert!(table.set_display("pcsx_rearmed_show_gpu_peops_settings", true));
        for category in [None, Some("gpu_neon"), Some("video")] {
            let rows = visible_rows(table.options(), table.categories(), category);
            for hidden in [
                "pcsx_rearmed_dithering",
                "pcsx_rearmed_rgb32_output",
                "pcsx_rearmed_alt_flip",
                "pcsx_rearmed_frameskip",
                "pcsx_rearmed_screen_centering",
                "pcsx_rearmed_gpu_thread_rendering",
                "pcsx_rearmed_show_gpu_peops_settings",
            ] {
                assert!(
                    !rows.iter().any(|row| row.key == hidden),
                    "{hidden} must stay hidden (category {category:?})"
                );
            }
        }
        // System sigue visible; Compatibility Fixes queda vacía y
        // oculta, sin forzar el default declarado del core.
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(system.iter().any(|row| row.key == "pcsx_rearmed_psxclock"));
        let compat = visible_rows(table.options(), table.categories(), Some("compat_hack"));
        assert!(compat.is_empty());
        assert_eq!(table.get("pcsx_rearmed_nostalls"), Some("off"));
    }
    #[test]
    fn pcsx_input_category_is_fully_hidden_without_forcing() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "input".into(),
                desc: "Input".into(),
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt(
                    "pcsx_rearmed_pad1type",
                    "input",
                    &["standard", "analog"],
                    "analog",
                ),
                opt(
                    "pcsx_rearmed_pad2type",
                    "Input",
                    &["none", "standard"],
                    "none",
                ),
                opt("pcsx_rearmed_negcon_deadzone", "input", &["0", "31"], "0"),
                opt(
                    "pcsx_rearmed_negcon_response",
                    "input",
                    &["quadratic", "cubic"],
                    "quadratic",
                ),
                opt(
                    "pcsx_rearmed_analog_axis_modifier",
                    "input",
                    &["square", "circle"],
                    "square",
                ),
                opt("pcsx_rearmed_gunconadjustx", "input", &["0", "10"], "0"),
                opt(
                    "pcsx_rearmed_gunconadjustratioy",
                    "input",
                    &["1.0", "1.5"],
                    "1.0",
                ),
                opt("pcsx_rearmed_vibration", "input", &["off", "on"], "on"),
                opt("pcsx_rearmed_input_sensitivity", "input", &["1", "5"], "1"),
                opt(
                    "pcsx_rearmed_up_down_allowed",
                    "input",
                    &["off", "on"],
                    "off",
                ),
                // Control: System sigue visible, sin tocar.
                opt("pcsx_rearmed_psxclock", "system", &["100%"], "100%"),
            ],
            Some(categories),
        );

        // Sin forzar: los defaults declarados se conservan.
        assert_eq!(table.get("pcsx_rearmed_pad1type"), Some("analog"));
        assert_eq!(table.get("pcsx_rearmed_vibration"), Some("on"));
        // Input no aparece en la raíz ni tiene filas visibles.
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(!root.iter().any(|row| row.key == "input"));
        assert!(root.iter().any(|row| row.key == "system"));
        let input = visible_rows(table.options(), table.categories(), Some("input"));
        assert!(input.is_empty());
        // El callback del core no resucita ninguna opción de Input.
        assert!(table.set_display("pcsx_rearmed_pad1type", true));
        assert!(table.set_display("pcsx_rearmed_vibration", true));
        let input = visible_rows(table.options(), table.categories(), Some("input"));
        assert!(input.is_empty());
    }
    #[test]
    fn pcsx_audio_category_is_fully_hidden_without_forcing() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "audio".into(),
                desc: "Audio".into(),
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt(
                    "pcsx_rearmed_noxadecoding",
                    "audio",
                    &["enabled", "disabled"],
                    "enabled",
                ),
                opt(
                    "pcsx_rearmed_spu_interpolation",
                    "audio",
                    &["linear", "cubic"],
                    "linear",
                ),
                opt("pcsx_rearmed_spu_reverb", "Audio", &["off", "on"], "off"),
                opt("pcsx_rearmed_spu_thread", "audio", &["off", "on"], "on"),
                opt("pcsx_rearmed_nocdaudio", "audio", &["off", "on"], "off"),
                opt("pcsx_rearmed_future_audio_key", "audio", &["a", "b"], "a"),
                // Control: System sigue visible, sin tocar.
                opt("pcsx_rearmed_psxclock", "system", &["100%"], "100%"),
            ],
            Some(categories),
        );

        // Sin forzar: el default declarado se conserva (XA Decoding activo).
        assert_eq!(table.get("pcsx_rearmed_noxadecoding"), Some("enabled"));
        // Audio no aparece en la raíz ni tiene filas visibles.
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(!root.iter().any(|row| row.key == "audio"));
        assert!(root.iter().any(|row| row.key == "system"));
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert!(audio.is_empty());
        // El callback del core no resucita ninguna oculta de Audio.
        assert!(table.set_display("pcsx_rearmed_noxadecoding", true));
        assert!(table.set_display("pcsx_rearmed_spu_reverb", true));
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert!(audio.is_empty());
    }
    #[test]
    fn pcsx_drc_forced_on_and_readahead_thread_hidden() {
        let opt = |key: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                "system".into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![CoreCategory {
            key: "system".into(),
            desc: "System".into(),
        }];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt("pcsx_rearmed_drc", &["disabled", "enabled"], "disabled"),
                opt("pcsx_rearmed_cd_readahead", &["off", "on"], "on"),
                opt("pcsx_rearmed_drc_thread", &["off", "on"], "off"),
                opt("pcsx_rearmed_psxclock", &["100%"], "100%"),
                opt("pcsx_rearmed_memcard2", &["off", "libretro"], "off"),
            ],
            Some(categories),
        );
        // Forzado desde la declaración (default declarado inseguros).
        assert_eq!(table.get("pcsx_rearmed_drc"), Some("enabled"));
        assert!(!table.set("pcsx_rearmed_drc", "disabled"));

        // Un TOML previo no puede apagar el dynarec.
        let saved: BTreeMap<String, String> =
            [("pcsx_rearmed_drc".to_string(), "disabled".to_string())]
                .into_iter()
                .collect();
        table.apply_saved(&saved);
        assert_eq!(table.get("pcsx_rearmed_drc"), Some("enabled"));
        // Sin forzar readahead/thread: defaults del core intactos.
        assert_eq!(table.get("pcsx_rearmed_cd_readahead"), Some("on"));
        assert_eq!(table.get("pcsx_rearmed_drc_thread"), Some("off"));

        for category in [None, Some("system")] {
            let rows = visible_rows(table.options(), table.categories(), category);
            for hidden in [
                "pcsx_rearmed_drc",
                "pcsx_rearmed_cd_readahead",
                "pcsx_rearmed_drc_thread",
            ] {
                assert!(
                    !rows.iter().any(|row| row.key == hidden),
                    "{hidden} must stay hidden (category {category:?})"
                );
            }
        }
        // El resto de System sigue visible e intacto.
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(system.iter().any(|row| row.key == "pcsx_rearmed_psxclock"));
        assert!(system.iter().any(|row| row.key == "pcsx_rearmed_memcard2"));
        // El callback del core no resucita el dynarec oculto.
        assert!(table.set_display("pcsx_rearmed_drc", true));
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(!system.iter().any(|row| row.key == "pcsx_rearmed_drc"));
    }
    #[test]
    fn picodrive_curation_root_forced_and_hidden() {
        let opt = |key: &str, category: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                category.into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let categories = vec![
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
            },
            CoreCategory {
                key: "audio".into(),
                desc: "Audio".into(),
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt("picodrive_ggghost", "video", &["off", "on"], "off"),
                opt("picodrive_lowpass_range", "audio", &["0", "50"], "0"),
                opt("picodrive_sprlim", "video", &["off", "on"], "off"),
                opt("picodrive_overclk68k", "system", &["100%", "200%"], "100%"),
                // Forzadas (defaults declarados inseguros a propósito).
                opt(
                    "picodrive_region",
                    "system",
                    &["Auto", "NTSC", "PAL"],
                    "PAL",
                ),
                opt(
                    "picodrive_renderer",
                    "video",
                    &["Accurate", "OpenGL"],
                    "OpenGL",
                ),
                opt(
                    "picodrive_drc",
                    "system",
                    &["disabled", "enabled"],
                    "disabled",
                ),
                opt(
                    "picodrive_ramcart",
                    "system",
                    &["disabled", "enabled"],
                    "disabled",
                ),
                opt(
                    "picodrive_smsfm",
                    "audio",
                    &["disabled", "enabled"],
                    "disabled",
                ),
                // Ocultas sin forzar.
                opt("picodrive_aspect", "video", &["4:3", "8:7"], "4:3"),
                opt("picodrive_frameskip", "video", &["off", "auto"], "off"),
                opt("picodrive_smsmapper", "system", &["auto", "mapper"], "auto"),
                opt("picodrive_input1", "input", &["gamepad", "none"], "gamepad"),
                opt("picodrive_future_key", "video", &["a", "b"], "a"),
            ],
            Some(categories),
        );

        // Raíz: únicamente las 4 visibles promovidas, sin subcarpetas.
        let rows = visible_rows(table.options(), table.categories(), None);
        let visible: Vec<(OptionRowKind, &str, &str)> = rows
            .iter()
            .map(|row| (row.kind, row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            visible,
            [
                (
                    OptionRowKind::Value,
                    "picodrive_ggghost",
                    "LCD Ghosting Filter"
                ),
                (
                    OptionRowKind::Value,
                    "picodrive_lowpass_range",
                    "Low-Pass Filter %"
                ),
                (OptionRowKind::Value, "picodrive_sprlim", "No Sprite Limit"),
                (
                    OptionRowKind::Value,
                    "picodrive_overclk68k",
                    "68K Overclock"
                ),
            ]
        );
        // Forzadas ya aplicadas desde la declaración.
        assert_eq!(table.get("picodrive_region"), Some("Auto"));
        assert_eq!(table.get("picodrive_renderer"), Some("Accurate"));
        assert_eq!(table.get("picodrive_drc"), Some("enabled"));
        assert_eq!(table.get("picodrive_ramcart"), Some("enabled"));
        assert_eq!(table.get("picodrive_smsfm"), Some("enabled"));
        // Sin forzar el resto: defaults del core intactos.
        assert_eq!(table.get("picodrive_aspect"), Some("4:3"));
        assert_eq!(table.get("picodrive_input1"), Some("gamepad"));

        // Un TOML previo no puede romper lo forzado ni resucitar ocultas.
        let saved: BTreeMap<String, String> = [
            ("picodrive_region", "PAL"),
            ("picodrive_renderer", "OpenGL"),
            ("picodrive_drc", "disabled"),
            ("picodrive_ramcart", "disabled"),
            ("picodrive_smsfm", "disabled"),
        ]
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        table.apply_saved(&saved);
        assert_eq!(table.get("picodrive_region"), Some("Auto"));
        assert_eq!(table.get("picodrive_renderer"), Some("Accurate"));
        assert_eq!(table.get("picodrive_drc"), Some("enabled"));
        assert_eq!(table.get("picodrive_ramcart"), Some("enabled"));
        assert_eq!(table.get("picodrive_smsfm"), Some("enabled"));
        assert!(!table.set("picodrive_drc", "disabled"));
        assert!(table.set_display("picodrive_aspect", true));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert_eq!(rows.len(), 4);
    }
}
