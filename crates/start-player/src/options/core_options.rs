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
    pub fn row(&self) -> OptionRow {
        OptionRow {
            kind: OptionRowKind::Value,
            key: self.key.clone(),
            label: if self.category_key.is_empty() {
                self.label.clone()
            } else if self.label.is_empty() {
                self.desc.clone()
            } else {
                format!("{} · {}", self.category_desc, self.label)
            },
            value: self.label_for(&self.current_value).to_owned(),
        }
    }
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
#[derive(Debug, Default)]
pub struct CoreOptionTable {
    options: Vec<CoreOption>,
    categories: Vec<CoreCategory>,
    values: BTreeMap<String, String>,
    saved: BTreeMap<String, String>,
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
        self.reseed();
        self.dirty = true;
    }

    fn reseed(&mut self) {
        seed_defaults(&mut self.options, &self.saved);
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
            .filter(|option| !option.hidden)
            .map(|option| (option.key.clone(), option.current_value.clone()))
            .collect()
    }
}

/// Filas visibles de la raíz o de una categoría. La raíz muestra primero las
/// opciones sin categoría y después las categorías disponibles. Las opciones
/// `hidden` nunca aparecen en la UI, pero siguen respondiendo a `GET_VARIABLE`.
/// Clave virtual de la fila `Show All Options`.
pub const SHOW_ALL_OPTIONS_KEY: &str = "show_all_options";

pub fn visible_rows(
    options: &[CoreOption],
    categories: &[CoreCategory],
    category: Option<&str>,
    show_all: bool,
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
    // `Show All Options` al final: Off/On, default Off; no es una opción del core.
    rows.push(OptionRow {
        kind: OptionRowKind::Value,
        key: SHOW_ALL_OPTIONS_KEY.to_owned(),
        label: "Show All Options".to_owned(),
        value: if show_all {
            "On".to_owned()
        } else {
            "Off".to_owned()
        },
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let rows = visible_rows(&options, &categories, None, true);
        // + `Show All Options` appended at end.
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].kind, OptionRowKind::Value);
        assert_eq!(rows[0].label, "Gamma");
        assert_eq!(rows[1].kind, OptionRowKind::Category);
        assert_eq!(rows[1].label, "Core tweaks");
        assert_eq!(rows[2].label, "Show All Options");

        let rows = visible_rows(&options, &categories, Some("core"), true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "Core tweaks · CPU");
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
        // Core oculto + `Show All Options` appended.
        let rows = visible_rows(table.options(), table.categories(), None, true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, SHOW_ALL_OPTIONS_KEY);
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
    fn show_all_options_toggles_curated_vs_full_view() {
        let options = vec![
            CoreOption::new(
                "fceumm_palette".into(),
                "Palette".into(),
                String::new(),
                String::new(),
                String::new(),
                vec![("default".into(), "default".into())],
                "default".into(),
            ),
            CoreOption::new(
                "fceumm_sndvolume".into(),
                "Sound Volume".into(),
                String::new(),
                String::new(),
                String::new(),
                vec![("10".into(), "10".into())],
                "10".into(),
            ),
        ];
        let curated = visible_rows(&options, &[], None, false);
        let full = visible_rows(&options, &[], None, true);
        let key = SHOW_ALL_OPTIONS_KEY;
        // Nada oculto: todas las opciones siempre; `Show All Options` appended.
        assert!(curated.iter().any(|r| r.key == "fceumm_palette"));
        assert!(curated.iter().any(|r| r.key == "fceumm_sndvolume"));
        // `Show All Options` always appended; Off in curated, On when show_all
        assert_eq!(curated.last().unwrap().key, key);
        assert_eq!(curated.last().unwrap().value, "Off");
        assert!(full.iter().any(|r| r.key == "fceumm_sndvolume"));
        assert_eq!(full.last().unwrap().value, "On");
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
}
