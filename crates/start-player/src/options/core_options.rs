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
    /// Texto descriptivo largo (`info`/`info_categorized` de la ABI, si el
    /// core lo declara): se muestra al pie del menú Emulator. `None` si el
    /// core no lo declara (p. ej. `SET_VARIABLES` legacy).
    pub info: Option<String>,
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
    /// Texto descriptivo de la categoría (`category.info` de la ABI V2),
    /// si el core lo declara.
    pub info: Option<String>,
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
    /// Texto al pie para la fila seleccionada: la `info` de la opción
    /// (`Value`) o de su categoría (`Category`); `None` si no hay.
    pub desc: Option<String>,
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
            // Legacy `SET_VARIABLES`: la ABI no trae `info`.
            info: None,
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
            info: None,
            category_key,
            category_desc,
            values,
            default_value,
            current_value,
            hidden: false,
        }
    }

    /// Fija el texto descriptivo (`info` de la ABI) tras construir; el
    /// constructor clásico no cambia para no romper a los llamantes.
    pub fn with_info(mut self, info: Option<String>) -> Self {
        self.info = info;
        self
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
            desc: self.info.clone(),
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
/// Semillas de seguridad por clave: se siembran por encima del default
/// declarado del core y por debajo del override guardado en el TOML del
/// usuario (precedencia: declarado < semilla < guardado). NO bloquean:
/// el usuario puede editarlas en el menú y su valor guardado manda en
/// arranques siguientes. Son los antiguos valores forzados de curaduría,
/// degradados a semillas (instalación limpia = comportamiento seguro).
/// Cada lista se prueba contra los valores que el core declara de verdad
/// y se toma el primer candidato válido.
const SECURITY_SEEDS: [(&str, &[&str]); 25] = [
    // gambatte
    ("gambatte_gb_hwmode", &["Auto"]),
    ("gambatte_gb_bootloader", &["enabled"]),
    ("gambatte_gbc_color_correction_mode", &["accurate"]),
    ("gambatte_dark_filter_level", &["0"]),
    ("gambatte_gbc_frontlight_position", &["central"]),
    ("gambatte_log", &["disabled"]),
    ("gambatte_up_down_allowed", &["enabled"]),
    ("gambatte_show_gb_link_settings", &["disabled"]),
    ("gambatte_audio_resampler", &["Cosine", "cosine"]),
    // mgba
    ("mgba_sgb_borders", &["OFF"]),
    ("mgba_force_gbp", &["OFF"]),
    ("mgba_gb_model", &["Autodetect"]),
    ("mgba_interframe_blending", &["mix", "Mix"]),
    // snes9x (primero la forma minúscula que declara el core actual)
    ("snes9x_region", &["auto", "Auto"]),
    ("snes9x_hires_blend", &["disabled", "Disabled"]),
    ("snes9x_mode7_hires", &["disabled", "Disabled"]),
    ("snes9x_mode7_hires_bilinear", &["disabled", "Disabled"]),
    ("snes9x_reduce_sprite_flicker", &["disabled", "Disabled"]),
    // picodrive
    ("picodrive_region", &["Auto"]),
    ("picodrive_renderer", &["Accurate"]),
    ("picodrive_drc", &["enabled"]),
    ("picodrive_ramcart", &["enabled"]),
    ("picodrive_smsfm", &["enabled"]),
    // pcsx_rearmed
    ("pcsx_rearmed_drc", &["enabled", "on", "ON"]),
    // PS: el core declara `disabled` por defecto; con el JIT trabajando
    // cerca del periodo de 60 Hz, dejar el frameskip apagado convierte
    // cualquier pico en cámara lenta. `auto` sigue emulando y salta solo
    // la presentación cuando el frame se pasa de tiempo.
    ("pcsx_rearmed_frameskip_type", &["auto"]),
];

#[derive(Debug, Default)]
pub struct CoreOptionTable {
    options: Vec<CoreOption>,
    categories: Vec<CoreCategory>,
    values: BTreeMap<String, String>,
    saved: BTreeMap<String, String>,
    /// Semillas de seguridad resueltas contra la lista declarada
    /// (clave a valor semilla): tras el default declarado y antes del
    /// override guardado; nunca bloquean `set`.
    seeds: BTreeMap<String, String>,
    /// Claves cuyo valor guardado ya no es válido y ya se registraron en
    /// el log (una línea por clave, no una por arranque/reseed).
    invalid_logged: std::collections::HashSet<String>,
    dirty: bool,
}

impl CoreOptionTable {
    /// Declaración V1/V2/legacy: TODAS las opciones y categorías que
    /// declara el `.so` quedan visibles y editables, respetando solo la
    /// visibilidad dinámica que el propio core pida vía
    /// `SET_CORE_OPTIONS_DISPLAY` (`hidden`, ver `set_display`).
    ///
    /// Precedencia de valores: default declarado del core < semillas de
    /// seguridad (`SECURITY_SEEDS`) < override guardado en TOML. En una
    /// re-declaración en ejecución (`SET_VARIABLES`) se preservan además
    /// los valores corrientes de las claves que sobrevivan (incluidos
    /// cambios aún no guardados): se fusionan en el mapa de overrides
    /// antes de reemplazar la lista. Una clave que desaparece del core
    /// se descarta sin error.
    pub fn declare(&mut self, options: Vec<CoreOption>, categories: Option<Vec<CoreCategory>>) {
        if options.is_empty() {
            return;
        }
        // Preservar valores corrientes de claves supervivientes.
        for old in &self.options {
            if options.iter().any(|new| new.key == old.key) {
                self.saved
                    .insert(old.key.clone(), old.current_value.clone());
            }
        }
        if let Some(categories) = categories {
            self.categories = categories;
        }
        self.options = options;
        // Renombre de paridad NextUI: etiqueta visible, misma clave.
        for option in &mut self.options {
            if option.key == "pcsx_rearmed_analog_combo" {
                option.label = "DualShock Toggle Combo".to_owned();
            }
        }
        // Resolver semillas contra los valores declarados por el core.
        self.seeds.clear();
        for (key, candidates) in SECURITY_SEEDS {
            if let Some(option) = self.options.iter().find(|o| o.key == key) {
                if let Some(value) = candidates.iter().find(|c| option.is_valid(c)) {
                    self.seeds.insert(key.to_owned(), value.to_string());
                }
            }
        }
        self.reseed();
        self.dirty = true;
    }

    fn reseed(&mut self) {
        for option in &mut self.options {
            // 1) Default declarado del core (o primer valor válido).
            option.current_value = if option.is_valid(&option.default_value) {
                option.default_value.clone()
            } else {
                option
                    .values
                    .first()
                    .map(|(v, _)| v.clone())
                    .unwrap_or_default()
            };
            // 2) Semilla de seguridad (por debajo del override guardado).
            if let Some(seed) = self.seeds.get(&option.key) {
                if option.is_valid(seed) {
                    option.current_value = seed.clone();
                }
            }
            // 3) Override guardado en TOML (máxima precedencia). Si el
            // valor guardado ya no existe en la declaración actual (el
            // core renombró valores entre versiones), se cae al default
            // pero se deja constancia una sola vez por clave.
            if let Some(saved) = self.saved.get(&option.key) {
                if option.is_valid(saved) {
                    option.current_value = saved.clone();
                } else if self.invalid_logged.insert(option.key.clone()) {
                    eprintln!(
                        "start-player: valor guardado {saved:?} de la opción {:?} ya no es válido; se usa el valor por defecto",
                        option.key
                    );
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

    /// Visibilidad dinámica pedida por el core (`SET_CORE_OPTIONS_DISPLAY`
    /// y el callback de actualización): se respeta tal cual —ocultar un
    /// hijo por un toggle padre lo esconde y volver a mostrarlo lo
    /// restaura—, sin vetos de curaduría.
    pub fn set_display(&mut self, key: &str, visible: bool) -> bool {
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
            .map(|option| (option.key.clone(), option.current_value.clone()))
            .collect()
    }
}

/// Texto al pie para una fila seleccionada: la `info` de la opción o de
/// la categoría, vacía si la fila no declara ninguna (la presentación
/// trunca/multilínea en `start-ui`; aquí solo se resuelve el texto).
pub fn row_detail(row: &OptionRow) -> &str {
    row.desc.as_deref().unwrap_or("")
}

/// Filas visibles de la raíz o de una categoría. En la raíz van PRIMERO
/// las categorías con contenido y DESPUÉS las opciones sin categoría
/// (espejo de NextUI `ma_frontend_opts.c`). Las opciones `hidden` (solo
/// por visibilidad dinámica pedida por el core) nunca aparecen en la UI,
/// pero siguen respondiendo a `GET_VARIABLE` y se persisten en `map()`.
pub fn visible_rows(
    options: &[CoreOption],
    categories: &[CoreCategory],
    category: Option<&str>,
) -> Vec<OptionRow> {
    let visible = |option: &CoreOption| !option.hidden && !option.values.is_empty();
    if let Some(key) = category {
        return options
            .iter()
            .filter(|o| visible(o) && o.category_key == key)
            .map(CoreOption::row)
            .collect();
    }
    // Primero las categorías con opciones visibles (el ">" lo pinta la UI).
    let mut rows: Vec<OptionRow> = Vec::new();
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
                desc: cat.info.clone(),
            });
        }
    }
    // Después, las opciones sin categoría.
    rows.extend(
        options
            .iter()
            .filter(|o| visible(o) && o.category_key.is_empty())
            .map(CoreOption::row),
    );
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
    fn invalid_saved_value_falls_back_to_default_and_logs_once() {
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![CoreOption::new(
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
            )],
            None,
        );
        let invalid = BTreeMap::from([("foo_mode".to_owned(), "turbo".to_owned())]);
        table.apply_saved(&invalid);
        assert_eq!(table.get("foo_mode"), Some("fast"));
        assert!(table.invalid_logged.contains("foo_mode"));
        // Una segunda aplicación idéntica no duplica el registro.
        table.apply_saved(&invalid);
        assert_eq!(table.invalid_logged.len(), 1);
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
    fn root_shows_categories_first_then_uncategorized_and_hides_hidden_options() {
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
            info: Some("Ajustes del nucleo".into()),
        }];

        // Orden raiz PR-1: PRIMERO categorias, DESPUES sin categoria.
        let rows = visible_rows(&options, &categories, None);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, OptionRowKind::Category);
        assert_eq!(rows[0].label, "Core tweaks");
        assert_eq!(rows[0].desc.as_deref(), Some("Ajustes del nucleo"));
        assert_eq!(rows[1].kind, OptionRowKind::Value);
        assert_eq!(rows[1].label, "Gamma");

        let rows = visible_rows(&options, &categories, Some("core"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "CPU", "sin prefijo redundante de categoria");
    }

    #[test]
    fn option_info_flows_to_row_desc_and_footer_detail() {
        // La `info` de la opcion llega a OptionRow.desc y al pie (row_detail);
        // sin info el pie es vacio, nunca un error.
        let mut option = CoreOption::new(
            "fceumm_palette".into(),
            "Palette".into(),
            "Palette".into(),
            String::new(),
            String::new(),
            vec![("default".into(), "Default".into())],
            "default".into(),
        )
        .with_info(Some("Paleta de color de la NES".into()));
        let row = option.row();
        assert_eq!(row.desc.as_deref(), Some("Paleta de color de la NES"));
        assert_eq!(row_detail(&row), "Paleta de color de la NES");
        option.info = None;
        assert_eq!(row_detail(&option.row()), "");
        // Categoria sin info: pie vacio.
        let cat_row = OptionRow {
            kind: OptionRowKind::Category,
            key: "video".into(),
            label: "Video".into(),
            value: String::new(),
            desc: None,
        };
        assert_eq!(row_detail(&cat_row), "");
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
    fn table_display_hides_rows_but_keeps_variable_and_persists_it() {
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
        // PR-1: map() ya no filtra por hidden: lo oculto dinamicamente
        // se sigue guardando (no se pierden claves al persistir).
        assert_eq!(table.map().get("secret").map(String::as_str), Some("on"));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert!(rows.is_empty());
        // Y al volver a mostrarla, reaparece (toggle padre del core).
        assert!(table.set_display("secret", true));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert_eq!(rows.len(), 1);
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
    fn gambatte_all_declared_options_are_visible() {
        // PR-1 (paridad NextUI): sin curaduria. TODA clave gambatte_*
        // declarada por el .so aparece, con su etiqueta declarada.
        let mut table = CoreOptionTable::default();
        table.declare(gambatte_fixture(), None);
        let rows = visible_rows(table.options(), table.categories(), None);
        let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
        for expected in [
            "gambatte_gb_colorization",
            "gambatte_gb_internal_palette",
            "gambatte_gbc_color_correction",
            "gambatte_mix_frames",
            "gambatte_gb_hwmode",
            "gambatte_gb_bootloader",
            "gambatte_gbc_color_correction_mode",
            "gambatte_dark_filter_level",
            "gambatte_gbc_frontlight_position",
            "gambatte_log",
            "gambatte_up_down_allowed",
            "gambatte_show_gb_link_settings",
            "gambatte_audio_resampler",
            "gambatte_gb_palette_twb64_1",
            "gambatte_rumble_level",
            "gambatte_turbo_period",
            "gambatte_future_key",
            "mgba_color_correction",
        ] {
            assert!(
                keys.contains(&expected),
                "{expected} debe ser visible: {keys:?}"
            );
        }
        // Etiquetas tal como las declara el core (sin renombre de curaduria).
        let colorization = rows
            .iter()
            .find(|row| row.key == "gambatte_gb_colorization")
            .unwrap();
        assert_eq!(colorization.label, "GB Colorization (core)");
    }
    #[test]
    fn gambatte_seeds_apply_without_saved_and_saved_wins_and_set_is_allowed() {
        // Semillas (no forzados): sin TOML mandan las semillas de seguridad;
        // con TOML del usuario manda lo guardado; set() ya no rechaza.
        let mut table = CoreOptionTable::default();
        table.declare(gambatte_fixture(), None);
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
        // Resampler Cosine sembrado (el fixture declara sinc por defecto,
        // en minuscula: el candidato "cosine" es el valido).
        assert_eq!(table.get("gambatte_audio_resampler"), Some("cosine"));
        assert_eq!(table.get("gambatte_gb_colorization"), Some("GBC"));

        // Un TOML del usuario con otros valores se respeta en las semillas
        // y en el resto; y set() puede cambiar cualquier clave.
        let saved: BTreeMap<String, String> = [
            ("gambatte_gb_hwmode", "GB"),
            ("gambatte_gb_bootloader", "disabled"),
            ("gambatte_dark_filter_level", "5"),
            ("gambatte_audio_resampler", "sinc"),
            ("gambatte_gb_colorization", "internal"),
        ]
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        table.apply_saved(&saved);
        assert_eq!(table.get("gambatte_gb_hwmode"), Some("GB"));
        assert_eq!(table.get("gambatte_gb_bootloader"), Some("disabled"));
        assert_eq!(table.get("gambatte_dark_filter_level"), Some("5"));
        assert_eq!(table.get("gambatte_audio_resampler"), Some("sinc"));
        assert_eq!(table.get("gambatte_gb_colorization"), Some("internal"));
        assert!(table.set("gambatte_gb_hwmode", "GBC"));
        assert_eq!(table.get("gambatte_gb_hwmode"), Some("GBC"));

        // Restore defaults: sin override guardado vuelven las semillas.
        table.restore_defaults();
        assert_eq!(table.get("gambatte_dark_filter_level"), Some("0"));
        assert_eq!(table.get("gambatte_gb_hwmode"), Some("Auto"));
        assert_eq!(table.get("gambatte_audio_resampler"), Some("cosine"));
    }
    #[test]
    fn gambatte_display_callback_hides_and_shows_dynamically() {
        // Sin veto de curaduria: el callback del core oculta y muestra
        // cualquier clave (p. ej. paleta solo con colorization=internal).
        let mut table = CoreOptionTable::default();
        table.declare(gambatte_fixture(), None);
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
        // Claves antes ocultas por curaduria obedecen igual al callback.
        assert!(table.set_display("gambatte_audio_resampler", false));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert!(!rows.iter().any(|row| row.key == "gambatte_audio_resampler"));
        assert!(table.set_display("gambatte_audio_resampler", true));
        let rows = visible_rows(table.options(), table.categories(), None);
        assert!(rows.iter().any(|row| row.key == "gambatte_audio_resampler"));
        assert_eq!(table.get("gambatte_audio_resampler"), Some("cosine"));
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
                info: None,
            },
            CoreCategory {
                key: "performance".into(),
                desc: "Performance".into(),
                info: None,
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
                info: None,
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
    fn mgba_root_shows_categories_first_then_uncategorized_options() {
        // PR-1: categorias primero (orden declarado), despues las sin
        // categoria; System ya no se vacia promoviendo a la raiz.
        let (options, categories) = mgba_fixture();
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));
        let rows = visible_rows(table.options(), table.categories(), None);
        let visible: Vec<(OptionRowKind, &str)> = rows
            .iter()
            .map(|row| (row.kind, row.key.as_str()))
            .collect();
        assert_eq!(
            visible,
            [
                (OptionRowKind::Category, "audio"),
                (OptionRowKind::Category, "performance"),
                (OptionRowKind::Category, "system"),
                (OptionRowKind::Value, "mgba_color_correction"),
                (OptionRowKind::Value, "mgba_interframe_blending"),
                (OptionRowKind::Value, "mgba_allow_opposing_directions"),
                (OptionRowKind::Value, "mgba_future_key"),
            ]
        );
    }
    #[test]
    fn mgba_categories_show_all_their_declared_options() {
        // Etiquetas declaradas por el core (sin renombre) y System con
        // todo su contenido (solar/skip ya no ascienden a la raiz).
        let (options, categories) = mgba_fixture();
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));

        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        let audio: Vec<&str> = audio.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            audio,
            ["mgba_audio_low_pass_filter", "mgba_audio_low_pass_range"]
        );

        let performance = visible_rows(table.options(), table.categories(), Some("performance"));
        let performance: Vec<&str> = performance.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            performance,
            [
                "mgba_frameskip",
                "mgba_frameskip_threshold",
                "mgba_frameskip_interval",
                "mgba_idle_optimization",
            ]
        );

        let system = visible_rows(table.options(), table.categories(), Some("system"));
        let system: Vec<&str> = system.iter().map(|row| row.key.as_str()).collect();
        for expected in [
            "mgba_solar_sensor_level",
            "mgba_sgb_borders",
            "mgba_force_gbp",
            "mgba_gb_model",
            "mgba_use_bios",
            "mgba_skip_bios",
            "mgba_gb_colors",
        ] {
            assert!(
                system.contains(&expected),
                "{expected} en System: {system:?}"
            );
        }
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
    fn mgba_seeds_apply_without_saved_saved_wins_and_all_keys_editable() {
        let (options, categories) = mgba_fixture();
        let mut table = CoreOptionTable::default();
        table.declare(options, Some(categories));
        // Semillas sin TOML (los fixtures declaran valores inseguros).
        assert_eq!(table.get("mgba_sgb_borders"), Some("OFF"));
        assert_eq!(table.get("mgba_force_gbp"), Some("OFF"));
        assert_eq!(table.get("mgba_gb_model"), Some("Autodetect"));
        // Resto: defaults declarados intactos.
        assert_eq!(table.get("mgba_use_bios"), Some("disabled"));
        assert_eq!(table.get("mgba_solar_sensor_level"), Some("5"));
        assert_eq!(table.get("mgba_skip_bios"), Some("enabled"));
        // set() ya no rechaza las antiguas forzadas.
        assert!(table.set("mgba_sgb_borders", "ON"));
        assert_eq!(table.get("mgba_sgb_borders"), Some("ON"));

        // Con TOML del usuario manda lo guardado (semilla < guardado).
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
        assert_eq!(table.get("mgba_sgb_borders"), Some("ON"));
        assert_eq!(table.get("mgba_force_gbp"), Some("ON"));
        assert_eq!(table.get("mgba_gb_model"), Some("Game Boy"));
        assert_eq!(table.get("mgba_use_bios"), Some("enabled"));
        assert_eq!(table.get("mgba_gb_colors"), Some("SGB 1-A"));
        assert_eq!(table.get("mgba_color_correction"), Some("Auto"));
        assert!(table.set("mgba_skip_bios", "disabled"));

        // Visibilidad dinamica del core: oculta y vuelve a mostrar.
        assert!(table.set_display("mgba_use_bios", false));
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(!system.iter().any(|row| row.key == "mgba_use_bios"));
        assert_eq!(
            table.map().get("mgba_use_bios").map(String::as_str),
            Some("enabled")
        );
        assert!(table.set_display("mgba_use_bios", true));
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert!(system.iter().any(|row| row.key == "mgba_use_bios"));
    }
    #[test]
    fn audio_options_from_all_cores_are_visible() {
        // PR-1: ya no hay claves de audio ocultas por curaduria; todas
        // las declaradas aparecen en su categoria Audio.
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
            info: None,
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
        for expected in [
            "snes9x_audio_interpolation",
            "snes9x_msu1_enhanced_audio",
            "picodrive_audio_filter",
            "picodrive_fm_filter",
            "picodrive_sound_rate",
            "pcsx_rearmed_spu_interpolation",
            "pcsx_rearmed_spu_reverb",
            "pcsx_rearmed_spu_thread",
            "pcsx_rearmed_nocdaudio",
            "mgba_audio_low_pass_filter",
            "mgba_audio_low_pass_range",
        ] {
            assert!(
                audio_keys.contains(&expected),
                "{expected} visible: {audio_keys:?}"
            );
        }
        // Sin semillas para estas claves: el default declarado manda.
        assert_eq!(table.get("picodrive_sound_rate"), Some("44100"));
        assert_eq!(table.get("snes9x_audio_interpolation"), Some("sinc"));
        // Raiz: categoria Audio primero; las de canal (sin categoria) despues.
        let root = visible_rows(table.options(), table.categories(), None);
        assert_eq!(root[0].kind, OptionRowKind::Category);
        assert_eq!(root[0].key, "audio");
        assert!(root.iter().any(|row| row.key == "snes9x_sndchan_volume_1"));
    }
    #[test]
    fn audio_category_appears_with_options_even_without_mgba() {
        // Antes quedaba vacia sin mgba (todo oculto); ahora sus opciones
        // de snes9x/picodrive la hacen aparecer en la raiz.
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
            info: None,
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
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].kind, OptionRowKind::Category);
        assert_eq!(root[0].key, "audio");
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert_eq!(audio.len(), 2);
    }
    #[test]
    fn fceumm_audio_category_shows_all_declared_options() {
        // PR-1: todo el bloque de audio de NES es visible (incl. los
        // antiguos ocultos sndlowpass/apu_*), con etiquetas del core.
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
                info: None,
            },
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
                info: None,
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
        let audio_keys: Vec<&str> = audio.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            audio_keys.len(),
            13,
            "todo el bloque audio visible: {audio_keys:?}"
        );
        for expected in ["fceumm_sndlowpass", "fceumm_apu_1", "fceumm_sndvolume"] {
            assert!(audio_keys.contains(&expected), "{expected}: {audio_keys:?}");
        }
        // Sin semilla en la tabla: el default declarado se conserva aqui
        // (el "10" de fceumm_sndvolume lo inyecta Host en saved, no esto).
        assert_eq!(table.get("fceumm_sndvolume"), Some("100"));
        assert_eq!(table.get("fceumm_sndrate_hint"), Some("48KHz"));
        let video = visible_rows(table.options(), table.categories(), Some("video"));
        assert_eq!(video.len(), 1);
        assert_eq!(video[0].key, "fceumm_palette");
        // Toggle del core: oculta un canal APU y lo vuelve a mostrar.
        assert!(table.set_display("fceumm_apu_1", false));
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert!(!audio.iter().any(|row| row.key == "fceumm_apu_1"));
        assert!(table.set_display("fceumm_apu_1", true));
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert!(audio.iter().any(|row| row.key == "fceumm_apu_1"));
    }
    #[test]
    fn fceumm_input_category_shows_all_declared_options() {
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
            info: None,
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
        assert_eq!(
            input.len(),
            10,
            "todo Input visible: {:?}",
            input.iter().map(|r| &r.key).collect::<Vec<_>>()
        );
        for expected in [
            "fceumm_turbo_enable",
            "fceumm_zapper_mode",
            "fceumm_show_crosshair",
        ] {
            assert!(input.iter().any(|row| row.key == expected), "{expected}");
        }
        assert_eq!(table.get("fceumm_zapper_mode"), Some("mouse"));
        assert_eq!(table.get("fceumm_turbo_enable"), Some("off"));
        // El toggle del core manda: zapper oculto por el core, y vuelve.
        assert!(table.set_display("fceumm_zapper_mode", false));
        let input = visible_rows(table.options(), table.categories(), Some("input"));
        assert_eq!(input.len(), 9);
        assert!(table.set_display("fceumm_zapper_mode", true));
        let input = visible_rows(table.options(), table.categories(), Some("input"));
        assert_eq!(input.len(), 10);
    }
    #[test]
    fn fceumm_ramstate_is_visible_like_other_hacks() {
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
            info: None,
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
        assert_eq!(table.get("fceumm_ramstate"), Some("default"));
        let hacks = visible_rows(table.options(), table.categories(), Some("hacks"));
        let hacks: Vec<&str> = hacks.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(hacks, ["fceumm_overclocking", "fceumm_ramstate"]);
        // Solo el core puede ocultarla (toggle dinamico), y se persiste.
        assert!(table.set_display("fceumm_ramstate", false));
        let hacks = visible_rows(table.options(), table.categories(), Some("hacks"));
        let hacks: Vec<&str> = hacks.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(hacks, ["fceumm_overclocking"]);
        assert_eq!(
            table.map().get("fceumm_ramstate").map(String::as_str),
            Some("default")
        );
        let root = visible_rows(table.options(), table.categories(), None);
        assert_eq!(root[0].kind, OptionRowKind::Category);
        assert!(root.iter().any(|row| row.key == "fceumm_nospritelimit"));
    }
    #[test]
    fn fceumm_system_category_is_visible_without_forcing() {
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
                info: None,
            },
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
                info: None,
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
                opt("fceumm_future_system_key", "system", &["a", "b"], "a"),
            ],
            Some(categories),
        );
        assert_eq!(table.get("fceumm_region"), Some("Auto"));
        // Raiz: System y Video (orden declarado), ambas con contenido.
        let root = visible_rows(table.options(), table.categories(), None);
        let root_keys: Vec<&str> = root.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(root_keys, ["system", "video"]);
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert_eq!(system.len(), 7);
        assert!(rows_contain_video(&table));
        // El core puede ocultar una clave de System y volver a mostrarla.
        assert!(table.set_display("fceumm_region", false));
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert_eq!(system.len(), 6);
        assert!(table.set_display("fceumm_region", true));
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert_eq!(system.len(), 7);
    }
    fn rows_contain_video(table: &CoreOptionTable) -> bool {
        visible_rows(table.options(), table.categories(), Some("video"))
            .iter()
            .any(|row| row.key == "fceumm_palette")
    }
    #[test]
    fn snes9x_all_visible_and_region_hires_are_seeds_not_forced() {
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
        // Todas las categorias que usa el fixture, como declara un V2 real.
        let categories = vec![
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
                info: None,
            },
            CoreCategory {
                key: "hacks".into(),
                desc: "Emulation Hacks".into(),
                info: None,
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
                info: None,
            },
            CoreCategory {
                key: "input".into(),
                desc: "Input".into(),
                info: None,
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
                    &["disabled", "enabled"],
                    "enabled",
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
                    &["disabled", "merge", "blur"],
                    "merge",
                ),
                opt(
                    "snes9x_mode7_hires",
                    "Mode7 Hires",
                    "video",
                    &["disabled", "2x", "4x"],
                    "2x",
                ),
                opt(
                    "snes9x_mode7_hires_bilinear",
                    "Mode7 Hires Bilinear",
                    "video",
                    &["disabled", "stable", "smooth"],
                    "smooth",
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
        // Raiz PR-1: categorias primero, luego la opcion sin categoria.
        // Nada queda oculto por curaduria: cada clave es alcanzable.
        let root = visible_rows(table.options(), table.categories(), None);
        let root_keys: Vec<&str> = root.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            root_keys,
            [
                "video",
                "hacks",
                "system",
                "input",
                "snes9x_show_advanced_av_settings"
            ]
        );
        for category in ["video", "hacks", "system", "input"] {
            assert!(
                !visible_rows(table.options(), table.categories(), Some(category)).is_empty(),
                "categoria {category} con filas"
            );
        }
        assert_eq!(table.get("snes9x_blargg"), Some("off"));
        // Semillas sin TOML: region Auto y rutas hi-res en disabled.
        assert_eq!(table.get("snes9x_region"), Some("Auto"));
        for key in [
            "snes9x_hires_blend",
            "snes9x_mode7_hires",
            "snes9x_mode7_hires_bilinear",
            "snes9x_reduce_sprite_flicker",
        ] {
            assert_eq!(table.get(key), Some("disabled"), "{key} sembrada");
        }
        assert_eq!(table.get("snes9x_superfx_overclock"), Some("off"));
        assert_eq!(table.get("snes9x_layer_1"), Some("on"));

        // Con TOML del usuario a valores pesados: MANDA lo guardado
        // (semilla < guardado) y set() ya no rechaza estas claves.
        let saved: BTreeMap<String, String> = [
            ("snes9x_region", "System: PAL"),
            ("snes9x_superfx_overclock", "on"),
            ("snes9x_hires_blend", "merge"),
            ("snes9x_mode7_hires", "4x"),
            ("snes9x_mode7_hires_bilinear", "smooth"),
            ("snes9x_reduce_sprite_flicker", "enabled"),
        ]
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        table.apply_saved(&saved);
        assert_eq!(table.get("snes9x_region"), Some("System: PAL"));
        assert!(table.set("snes9x_region", "Auto"));
        for (key, heavy) in [
            ("snes9x_hires_blend", "merge"),
            ("snes9x_mode7_hires", "4x"),
            ("snes9x_mode7_hires_bilinear", "smooth"),
            ("snes9x_reduce_sprite_flicker", "enabled"),
        ] {
            assert_eq!(table.get(key), Some(heavy), "{key} guardado manda");
            assert!(table.set(key, "disabled"), "{key} editable");
        }
        // Sin TOML (mapa vacio) vuelven las semillas.
        table.apply_saved(&BTreeMap::new());
        for key in [
            "snes9x_hires_blend",
            "snes9x_mode7_hires",
            "snes9x_mode7_hires_bilinear",
            "snes9x_reduce_sprite_flicker",
        ] {
            assert_eq!(table.get(key), Some("disabled"), "{key} semilla sin TOML");
        }
        // Toggle dinamico del core sobre una antigua forzada.
        assert!(table.set_display("snes9x_reduce_sprite_flicker", false));
        let hacks = visible_rows(table.options(), table.categories(), Some("hacks"));
        assert!(!hacks
            .iter()
            .any(|row| row.key == "snes9x_reduce_sprite_flicker"));
        assert!(table.set_display("snes9x_reduce_sprite_flicker", true));
        let hacks = visible_rows(table.options(), table.categories(), Some("hacks"));
        assert!(hacks
            .iter()
            .any(|row| row.key == "snes9x_reduce_sprite_flicker"));
    }
    #[test]
    fn pcsx_all_categories_visible_without_forcing() {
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
                info: None,
            },
            CoreCategory {
                key: "video".into(),
                desc: "Video".into(),
                info: None,
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
                info: None,
            },
            CoreCategory {
                key: "compat_hack".into(),
                desc: "Compatibility Fixes".into(),
                info: None,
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
                opt("pcsx_rearmed_psxclock", "system", &["100%"], "100%"),
                opt(
                    "pcsx_rearmed_nostalls",
                    "compat_hack",
                    &["off", "on"],
                    "off",
                ),
                opt("pcsx_rearmed_analog_combo", "input", &["off", "on"], "off"),
            ],
            Some(categories),
        );
        // Raiz: las 4 categorias declaradas, en orden; Input no esta en la
        // lista de categorias del fixture (igual que un V2 incompleto), asi
        // que su opcion queda fuera de la raiz pero en la tabla.
        let root = visible_rows(table.options(), table.categories(), None);
        let root_keys: Vec<&str> = root.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(root_keys, ["gpu_neon", "video", "system", "compat_hack"]);
        // Cada categoria muestra todas sus opciones declaradas.
        for (category, expected_count) in [
            ("gpu_neon", 5usize),
            ("video", 7),
            ("system", 1),
            ("compat_hack", 1),
        ] {
            let rows = visible_rows(table.options(), table.categories(), Some(category));
            assert_eq!(
                rows.len(),
                expected_count,
                "{category}: {:?}",
                rows.iter().map(|r| &r.key).collect::<Vec<_>>()
            );
        }
        // Renombre NextUI de analog_combo (etiqueta, misma clave).
        let input_row = visible_rows(table.options(), table.categories(), Some("input"));
        assert_eq!(input_row.len(), 1);
        assert_eq!(input_row[0].label, "DualShock Toggle Combo");
        assert_eq!(input_row[0].key, "pcsx_rearmed_analog_combo");
        // Sin forzar fuera de semillas: defaults declarados intactos.
        assert_eq!(table.get("pcsx_rearmed_rgb32_output"), Some("off"));
        assert_eq!(table.get("pcsx_rearmed_dithering"), Some("on"));
        assert_eq!(table.get("pcsx_rearmed_frameskip"), Some("off"));
        assert_eq!(table.get("pcsx_rearmed_psxclock"), Some("100%"));
        assert_eq!(table.get("pcsx_rearmed_nostalls"), Some("off"));
        // Toggle dinamico del core sobre una antigua oculta de GPU.
        assert!(table.set_display("pcsx_rearmed_gpu_thread_rendering", false));
        let gpu = visible_rows(table.options(), table.categories(), Some("gpu_neon"));
        assert_eq!(gpu.len(), 4);
        assert!(table.set_display("pcsx_rearmed_gpu_thread_rendering", true));
        let gpu = visible_rows(table.options(), table.categories(), Some("gpu_neon"));
        assert_eq!(gpu.len(), 5);
    }
    #[test]
    fn pcsx_input_category_is_visible_without_forcing() {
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
                info: None,
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
                info: None,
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
                opt("pcsx_rearmed_psxclock", "system", &["100%"], "100%"),
            ],
            Some(categories),
        );
        assert_eq!(table.get("pcsx_rearmed_pad1type"), Some("analog"));
        assert_eq!(table.get("pcsx_rearmed_vibration"), Some("on"));
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(root
            .iter()
            .any(|row| row.key == "input" && row.kind == OptionRowKind::Category));
        assert!(root.iter().any(|row| row.key == "system"));
        // pad2type declara categoria "Input" (distinta clave): visible por
        // su propia categoria, como haria el core real si la declara asi.
        let input = visible_rows(table.options(), table.categories(), Some("input"));
        assert_eq!(input.len(), 9);
        assert!(input.iter().any(|row| row.key == "pcsx_rearmed_pad1type"));
        assert!(input.iter().any(|row| row.key == "pcsx_rearmed_vibration"));
        // Toggle dinamico del core.
        assert!(table.set_display("pcsx_rearmed_vibration", false));
        let input = visible_rows(table.options(), table.categories(), Some("input"));
        assert_eq!(input.len(), 8);
    }
    #[test]
    fn pcsx_audio_category_is_visible_without_forcing() {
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
                info: None,
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
                info: None,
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
                opt("pcsx_rearmed_psxclock", "system", &["100%"], "100%"),
            ],
            Some(categories),
        );
        assert_eq!(table.get("pcsx_rearmed_noxadecoding"), Some("enabled"));
        let root = visible_rows(table.options(), table.categories(), None);
        assert!(root
            .iter()
            .any(|row| row.key == "audio" && row.kind == OptionRowKind::Category));
        assert!(root.iter().any(|row| row.key == "system"));
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert_eq!(audio.len(), 5);
        for expected in ["pcsx_rearmed_spu_reverb", "pcsx_rearmed_noxadecoding"] {
            // spu_reverb declara categoria "Audio" (clave distinta): se
            // expone en la tabla y en map() aunque esa fila no cuelgue
            // de la categoria "audio" del fixture.
            assert!(table.get(expected).is_some(), "{expected} en tabla");
        }
        assert!(table.set_display("pcsx_rearmed_spu_thread", false));
        let audio = visible_rows(table.options(), table.categories(), Some("audio"));
        assert_eq!(audio.len(), 4);
    }
    #[test]
    fn pcsx_drc_seeded_enabled_and_saved_can_disable_it() {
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
            info: None,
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
        // Semilla sin TOML: dynarec encendido; readahead/thread visibles
        // con sus defaults declarados (ya no ocultos).
        assert_eq!(table.get("pcsx_rearmed_drc"), Some("enabled"));
        assert_eq!(table.get("pcsx_rearmed_cd_readahead"), Some("on"));
        assert_eq!(table.get("pcsx_rearmed_drc_thread"), Some("off"));
        let system = visible_rows(table.options(), table.categories(), Some("system"));
        assert_eq!(system.len(), 5);
        // set() ya no rechaza la antigua forzada.
        assert!(table.set("pcsx_rearmed_drc", "disabled"));
        assert_eq!(table.get("pcsx_rearmed_drc"), Some("disabled"));
        // Un TOML del usuario a disabled se respeta (semilla < guardado).
        let saved: BTreeMap<String, String> =
            [("pcsx_rearmed_drc".to_string(), "disabled".to_string())]
                .into_iter()
                .collect();
        table.apply_saved(&saved);
        assert_eq!(table.get("pcsx_rearmed_drc"), Some("disabled"));
        // Sin TOML vuelve la semilla enabled.
        table.apply_saved(&BTreeMap::new());
        assert_eq!(table.get("pcsx_rearmed_drc"), Some("enabled"));
    }
    #[test]
    fn pcsx_frameskip_type_seeded_auto_and_saved_can_disable_it() {
        let opt = |key: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                "video".into(),
                String::new(),
                values
                    .iter()
                    .map(|value| (value.to_string(), value.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt(
                    "pcsx_rearmed_frameskip_type",
                    &["disabled", "auto", "fixed_interval"],
                    "disabled",
                ),
                opt("pcsx_rearmed_frameskip", &["off", "auto"], "auto"),
            ],
            None,
        );
        // La semilla gana al default `disabled` declarado por el core.
        assert_eq!(table.get("pcsx_rearmed_frameskip_type"), Some("auto"));
        assert_eq!(table.get("pcsx_rearmed_frameskip"), Some("auto"));
        // Sigue siendo editable y un TOML guardado manda (semilla < guardado).
        assert!(table.set("pcsx_rearmed_frameskip_type", "disabled"));
        assert_eq!(table.get("pcsx_rearmed_frameskip_type"), Some("disabled"));
        let saved: BTreeMap<String, String> = [(
            "pcsx_rearmed_frameskip_type".to_string(),
            "fixed_interval".to_string(),
        )]
        .into_iter()
        .collect();
        table.apply_saved(&saved);
        assert_eq!(
            table.get("pcsx_rearmed_frameskip_type"),
            Some("fixed_interval")
        );
        // Sin TOML vuelve la semilla `auto`.
        table.apply_saved(&BTreeMap::new());
        assert_eq!(table.get("pcsx_rearmed_frameskip_type"), Some("auto"));
        // La semilla es por clave exacta: un core ajeno no la recibe.
        let mut other = CoreOptionTable::default();
        other.declare(
            vec![opt("mgba_frameskip", &["disabled", "auto"], "disabled")],
            None,
        );
        assert_eq!(other.get("mgba_frameskip"), Some("disabled"));
        assert_eq!(other.get("pcsx_rearmed_frameskip_type"), None);
    }
    #[test]
    fn picodrive_all_visible_and_forced_values_are_seeds() {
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
                info: None,
            },
            CoreCategory {
                key: "audio".into(),
                desc: "Audio".into(),
                info: None,
            },
            CoreCategory {
                key: "system".into(),
                desc: "System".into(),
                info: None,
            },
            CoreCategory {
                key: "input".into(),
                desc: "Input".into(),
                info: None,
            },
        ];
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                opt("picodrive_ggghost", "video", &["off", "on"], "off"),
                opt("picodrive_lowpass_range", "audio", &["0", "50"], "0"),
                opt("picodrive_sprlim", "video", &["off", "on"], "off"),
                opt("picodrive_overclk68k", "system", &["100%", "200%"], "100%"),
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
                opt("picodrive_aspect", "video", &["4:3", "8:7"], "4:3"),
                opt("picodrive_frameskip", "video", &["off", "auto"], "off"),
                opt("picodrive_smsmapper", "system", &["auto", "mapper"], "auto"),
                opt("picodrive_input1", "input", &["gamepad", "none"], "gamepad"),
                opt("picodrive_future_key", "video", &["a", "b"], "a"),
            ],
            Some(categories),
        );
        // Raiz: las 4 categorias primero (nada promovido ni oculto).
        let root = visible_rows(table.options(), table.categories(), None);
        let root_keys: Vec<&str> = root.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(root_keys, ["video", "audio", "system", "input"]);
        for category in ["video", "audio", "system", "input"] {
            assert!(
                !visible_rows(table.options(), table.categories(), Some(category)).is_empty(),
                "{category} con filas"
            );
        }
        // Semillas sin TOML.
        assert_eq!(table.get("picodrive_region"), Some("Auto"));
        assert_eq!(table.get("picodrive_renderer"), Some("Accurate"));
        assert_eq!(table.get("picodrive_drc"), Some("enabled"));
        assert_eq!(table.get("picodrive_ramcart"), Some("enabled"));
        assert_eq!(table.get("picodrive_smsfm"), Some("enabled"));
        // Resto: defaults declarados intactos.
        assert_eq!(table.get("picodrive_aspect"), Some("4:3"));
        assert_eq!(table.get("picodrive_input1"), Some("gamepad"));

        // Con TOML del usuario mandan los valores guardados; set() libre.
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
        assert_eq!(table.get("picodrive_region"), Some("PAL"));
        assert_eq!(table.get("picodrive_renderer"), Some("OpenGL"));
        assert_eq!(table.get("picodrive_drc"), Some("disabled"));
        assert_eq!(table.get("picodrive_ramcart"), Some("disabled"));
        assert_eq!(table.get("picodrive_smsfm"), Some("disabled"));
        assert!(table.set("picodrive_drc", "enabled"));
        // Toggle dinamico del core sobre una antigua oculta.
        assert!(table.set_display("picodrive_aspect", false));
        let video = visible_rows(table.options(), table.categories(), Some("video"));
        assert!(!video.iter().any(|row| row.key == "picodrive_aspect"));
        assert!(table.set_display("picodrive_aspect", true));
        let video = visible_rows(table.options(), table.categories(), Some("video"));
        assert!(video.iter().any(|row| row.key == "picodrive_aspect"));
    }
    #[test]
    fn redeclare_preserves_current_values_of_surviving_keys() {
        // SET_VARIABLES en runtime: un cambio aun no guardado (set) y un
        // valor guardado en TOML sobreviven a la re-declaracion; una
        // clave que desaparece se descarta sin error.
        let opt = |key: &str, values: &[&str], default: &str| {
            CoreOption::new(
                key.into(),
                key.into(),
                String::new(),
                String::new(),
                String::new(),
                values
                    .iter()
                    .map(|v| (v.to_string(), v.to_string()))
                    .collect(),
                default.into(),
            )
        };
        let mut table = CoreOptionTable::default();
        let saved: BTreeMap<String, String> = [("keep_saved".to_string(), "b".to_string())]
            .into_iter()
            .collect();
        table.apply_saved(&saved);
        table.declare(
            vec![
                opt("keep_saved", &["a", "b"], "a"),
                opt("keep_current", &["x", "y"], "x"),
                opt("disappears", &["1", "2"], "1"),
            ],
            None,
        );
        assert_eq!(table.get("keep_saved"), Some("b"));
        // Cambio del usuario aun no persistido en TOML.
        assert!(table.set("keep_current", "y"));
        assert!(table.set("disappears", "2"));

        // Re-declaracion: keep_current/keep_saved sobreviven, disappears no.
        table.declare(
            vec![
                opt("keep_saved", &["a", "b"], "a"),
                opt("keep_current", &["x", "y"], "x"),
                opt("brand_new", &["n1", "n2"], "n2"),
            ],
            None,
        );
        assert_eq!(
            table.get("keep_current"),
            Some("y"),
            "valor corriente preservado"
        );
        assert_eq!(table.get("keep_saved"), Some("b"));
        assert_eq!(table.get("disappears"), None);
        assert_eq!(table.get("brand_new"), Some("n2"));
        // map() no incluye la desaparecida y si las supervivientes.
        let map = table.map();
        assert!(!map.contains_key("disappears"));
        assert_eq!(map.get("keep_current").map(String::as_str), Some("y"));
    }

    #[test]
    fn map_roundtrip_keeps_dynamically_hidden_keys() {
        // Ocultar dinamicamente no pierde la clave al persistir ni al
        // re-sembrar desde ese mapa.
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![
                CoreOption::new(
                    "child".into(),
                    "Child".into(),
                    String::new(),
                    String::new(),
                    String::new(),
                    vec![("off".into(), "Off".into()), ("on".into(), "On".into())],
                    "off".into(),
                ),
                CoreOption::new(
                    "parent".into(),
                    "Parent".into(),
                    String::new(),
                    String::new(),
                    String::new(),
                    vec![("off".into(), "Off".into()), ("on".into(), "On".into())],
                    "on".into(),
                ),
            ],
            None,
        );
        assert!(table.set("child", "on"));
        // El core oculta el hijo al apagar el padre: sigue en map().
        assert!(table.set_display("child", false));
        let saved = table.map();
        assert_eq!(saved.get("child").map(String::as_str), Some("on"));
        table.apply_saved(&saved);
        assert_eq!(table.get("child"), Some("on"));
        assert!(
            table
                .options()
                .iter()
                .find(|o| o.key == "child")
                .unwrap()
                .hidden
        );
    }

    #[test]
    fn saved_map_with_unknown_keys_does_not_break_reseed() {
        let mut table = CoreOptionTable::default();
        table.declare(
            vec![CoreOption::new(
                "known".into(),
                "Known".into(),
                String::new(),
                String::new(),
                String::new(),
                vec![("a".into(), "A".into()), ("b".into(), "B".into())],
                "a".into(),
            )],
            None,
        );
        let mut saved = BTreeMap::new();
        saved.insert("no_such_key".to_owned(), "whatever".to_owned());
        saved.insert("known".to_owned(), "b".to_owned());
        table.apply_saved(&saved);
        assert_eq!(table.get("known"), Some("b"));
        assert_eq!(table.get("no_such_key"), None);
        assert!(!table.map().contains_key("no_such_key"));
    }
}
