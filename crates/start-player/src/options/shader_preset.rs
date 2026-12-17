//! Modelo puro de presets de shaders, descubrimiento de `.cfg`/`.glsl` y
//! parser de `#pragma parameter`. Todo se lee y se resuelve en Rust nativo;
//! la compilación GLES2 vive en `gpu.rs` y sólo ocurre con un shader activo.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Máximo de pases de una cadena (el panel H700 no necesita más).
pub const MAX_SHADER_PASSES: usize = 3;
/// Límite de parámetros `#pragma` por pase.
pub const MAX_SHADER_PARAMS: usize = 32;
/// Escalas ofrecidas por pase en la subpantalla `Shaders`.
pub const SHADER_SCALES: [u32; 5] = [1, 2, 3, 4, 8];

/// Shaders de sistema internos de NextUI (pase final y overlays). Llevan
/// flip Y propio y solo son válidos como programas internos del host, nunca
/// como pases de usuario: se excluyen del descubrimiento.
pub const RESERVED_SYSTEM_SHADERS: [&str; 5] = [
    "default.glsl",
    "noshader.glsl",
    "overlay.glsl",
    "colorfix.glsl",
    "pixellate.glsl",
];

/// `true` si la ruta apunta a un shader interno reservado. La reserva es
/// por ruta (bajo `.system/h700/shaders/`), no por nombre: una copia de
/// usuario en `Shaders/glsl/` (p. ej. `pixellate.glsl`) sí se descubre libremente.
pub fn is_reserved_system_shader(path: &Path) -> bool {
    let reserved_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|name| RESERVED_SYSTEM_SHADERS.contains(&name.as_str()));
    if !reserved_name {
        return false;
    }
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts
        .windows(3)
        .any(|w| w[0] == ".system" && w[1] == "h700" && w[2] == "shaders")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ShaderFilter {
    #[default]
    Nearest,
    Linear,
}

impl ShaderFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nearest => "Nearest",
            Self::Linear => "Linear",
        }
    }

    pub fn cycle(self, delta: i32) -> Self {
        let next = (self as i32 + delta).rem_euclid(2);
        if next == 0 {
            Self::Nearest
        } else {
            Self::Linear
        }
    }
}

/// Parámetro declarado con `#pragma parameter name "label" default min max step`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShaderParam {
    pub name: String,
    pub label: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub value: f32,
}

impl Default for ShaderParam {
    fn default() -> Self {
        Self {
            name: String::new(),
            label: String::new(),
            default: 0.0,
            min: 0.0,
            max: 1.0,
            step: 0.01,
            value: 0.0,
        }
    }
}

impl ShaderParam {
    /// Respeta los límites `min`/`max` exactos del `#pragma`.
    pub fn clamp(value: f32, min: f32, max: f32) -> f32 {
        if !value.is_finite() {
            return min;
        }
        value.clamp(min.min(max), min.max(max))
    }

    /// Avanza `delta` pasos y vuelve a anclar el valor a la rejilla del pragma.
    pub fn step(&mut self, delta: i32) {
        if !self.step.is_finite() || self.step <= 0.0 {
            return;
        }
        let low = self.min.min(self.max);
        let current = Self::clamp(self.value, low, self.min.max(self.max));
        let steps = ((current - low) / self.step).round() as i64 + i64::from(delta);
        let raw = low + steps as f32 * self.step;
        self.value = Self::clamp(raw, low, self.min.max(self.max));
    }
}

/// Un pase de shader. `scale == 0` equivale a `1x` en el backend histórico.
/// `scale_type`: 0 = source (relativo a la entrada), 1 = absolute, 2 =
/// viewport (relativo al rect destino), como `scaletype` en NextUI.
/// `filter_explicit`: el `.cfg` declaró `filter_linearN`; ese filtro manda
/// sobre el filtro global de la pantalla de opciones.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderPass {
    pub path: String,
    pub scale: u32,
    pub scale_type: u32,
    pub filter: ShaderFilter,
    pub filter_explicit: bool,
    pub params: Vec<ShaderParam>,
}

impl ShaderPass {
    /// Clave estable de un parámetro dentro de la configuración persistida.
    pub fn param_key(index: usize, name: &str) -> String {
        format!("p{index}_{name}")
    }

    pub fn scale_label(scale: u32) -> String {
        format!("{scale}x")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShaderPreset {
    pub name: String,
    pub passes: Vec<ShaderPass>,
}

impl Default for ShaderPreset {
    fn default() -> Self {
        Self {
            name: "default".into(),
            passes: Vec::new(),
        }
    }
}

impl ShaderPreset {
    /// Extrae hasta 32 parámetros de un shader GLES2. Acepta comillas simples
    /// o dobles en la etiqueta, descarta `step <= 0` y ancla `default` a
    /// `min`/`max`, igual que RetroArch al construir el menú de parámetros.
    pub fn parse_params(source: &str) -> Vec<ShaderParam> {
        let mut params = Vec::new();
        for line in source.lines() {
            let line = line.trim();
            let Some(rest) = pragma_value(line, "parameter") else {
                continue;
            };
            let fields = split_pragma(rest);
            if fields.len() < 6 {
                continue;
            }
            let Some(default) = number(&fields[2]) else {
                continue;
            };
            let Some(min) = number(&fields[3]) else {
                continue;
            };
            let Some(max) = number(&fields[4]) else {
                continue;
            };
            let Some(step) = number(&fields[5]) else {
                continue;
            };
            if fields[0].is_empty() || fields[1].is_empty() || !step.is_finite() || step <= 0.0 {
                continue;
            }
            if !valid_name(&fields[0]) {
                continue;
            }
            if params
                .iter()
                .any(|param: &ShaderParam| param.name.eq_ignore_ascii_case(&fields[0]))
            {
                continue;
            }
            let value = ShaderParam::clamp(default, min, max);
            params.push(ShaderParam {
                name: fields[0].clone(),
                label: fields[1].clone(),
                default: value,
                min,
                max,
                step,
                value,
            });
            if params.len() == MAX_SHADER_PARAMS {
                break;
            }
        }
        params
    }

    pub fn from_glsl(path: &Path, source: &str) -> Self {
        Self {
            name: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "shader".into()),
            passes: vec![ShaderPass {
                path: path.to_string_lossy().into_owned(),
                scale: 1,
                scale_type: 0,
                filter: ShaderFilter::Nearest,
                filter_explicit: false,
                params: Self::parse_params(source),
            }],
        }
    }

    /// Aplica filtro, escalas y valores persistidos a este preset en memoria.
    pub fn apply_state(&mut self, state: &ShaderState) -> bool {
        let mut changed = false;
        for (index, pass) in self.passes.iter_mut().enumerate() {
            // Un `filter_linearN` explícito del `.cfg` se respeta; el filtro
            // global solo aplica a pases sin filtro declarado (`.glsl` sueltos).
            if !pass.filter_explicit && state.filter != pass.filter {
                pass.filter = state.filter;
                changed = true;
            }
            if let Some(scale) = state.scales.get(index).copied() {
                let scale = scale.clamp(1, 8);
                if pass.scale != scale {
                    pass.scale = scale;
                    changed = true;
                }
            }
            for param in &mut pass.params {
                let key = ShaderPass::param_key(index, &param.name);
                if let Some(value) = state.params.get(&key).copied() {
                    let value = ShaderParam::clamp(value, param.min, param.max);
                    if (param.value - value).abs() > f32::EPSILON {
                        param.value = value;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Captura los valores actuales para `Save Changes`.
    pub fn capture_state(&self, file: &str, previous: &ShaderState) -> ShaderState {
        let mut state = ShaderState {
            file: file.to_owned(),
            passes: previous.passes.min(MAX_SHADER_PASSES as u8),
            filter: previous.filter,
            scales: self.passes.iter().map(|pass| pass.scale).collect(),
            params: BTreeMap::new(),
        };
        for (index, pass) in self.passes.iter().enumerate() {
            for param in &pass.params {
                state
                    .params
                    .insert(ShaderPass::param_key(index, &param.name), param.value);
            }
        }
        state
    }

    /// Filas `(etiqueta, valor)` de la subpantalla `Shader Parameters`.
    pub fn parameter_rows(&self) -> Vec<(String, String, ShaderParam)> {
        let mut rows = Vec::new();
        for (index, pass) in self.passes.iter().enumerate() {
            for param in &pass.params {
                let label = if self.passes.len() > 1 {
                    format!("{} · {}", index + 1, param.label)
                } else {
                    param.label.clone()
                };
                rows.push((label, display_value(param.value), param.clone()));
            }
        }
        rows
    }
}

/// Selector persistido de la sección `Shaders`. `file` vacío o `passes == 0`
/// significa «Off» y deja el camino histórico de `gpu.rs` intacto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShaderState {
    pub file: String,
    pub passes: u8,
    pub filter: ShaderFilter,
    /// Escala por pase; una lista corta se completa con `1x`.
    pub scales: Vec<u32>,
    /// Valores por clave `p<pase>_<nombre>`.
    pub params: BTreeMap<String, f32>,
}

impl Default for ShaderState {
    fn default() -> Self {
        Self {
            file: String::new(),
            passes: 0,
            filter: ShaderFilter::Nearest,
            scales: Vec::new(),
            params: BTreeMap::new(),
        }
    }
}

impl ShaderState {
    pub fn active(&self) -> bool {
        !self.file.is_empty() && self.passes > 0
    }

    /// Selecciona un `.cfg`/`.glsl`. Elegir un archivo con `passes == 0`
    /// enciende automáticamente el primer pase.
    pub fn select(&mut self, file: &str) {
        if self.file != file {
            self.file = file.to_owned();
            self.scales.clear();
            self.params.clear();
        }
        if !file.is_empty() && self.passes == 0 {
            self.passes = 1;
        }
        if file.is_empty() {
            self.passes = 0;
        }
    }

    pub fn set_passes(&mut self, passes: u8) {
        self.passes = passes.min(MAX_SHADER_PASSES as u8);
        if self.passes == 0 || self.file.is_empty() {
            self.passes = 0;
        }
    }

    pub fn cycle_filter(&mut self, delta: i32) {
        self.filter = self.filter.cycle(delta);
    }

    pub fn passes_label(&self) -> &'static str {
        match self.passes {
            1 => "1",
            2 => "2",
            3 => "3",
            _ => "Off",
        }
    }

    pub fn scale(&self, index: usize) -> u32 {
        self.scales.get(index).copied().unwrap_or(1).clamp(1, 8)
    }

    pub fn cycle_scale(&mut self, index: usize, delta: i32) {
        let current = self.scale(index);
        let position = SHADER_SCALES
            .iter()
            .position(|scale| *scale == current)
            .unwrap_or(0) as i32;
        let next =
            SHADER_SCALES[(position + delta).rem_euclid(SHADER_SCALES.len() as i32) as usize];
        while self.scales.len() <= index {
            self.scales.push(1);
        }
        self.scales[index] = next;
    }
}

/// Entrada descubierta en `Shaders/` o en el directorio de System.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderEntry {
    pub name: String,
    pub path: PathBuf,
}

impl ShaderEntry {
    pub fn is_cfg(&self) -> bool {
        self.path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cfg"))
    }

    pub fn id(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    fn from_path(path: PathBuf) -> Option<Self> {
        if is_reserved_system_shader(&path) {
            return None;
        }
        let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
        if extension != "glsl" && extension != "cfg" {
            return None;
        }
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "shader".into());
        Some(Self { name, path })
    }
}

/// Raíces de búsqueda de shaders de usuario, en orden de preferencia.
/// El directorio de sistema (`.system/h700/shaders`) queda fuera a propósito:
/// sus shaders son internos del host (ver [`RESERVED_SYSTEM_SHADERS`]).
pub fn shader_roots(sdcard: &Path, _system_path: Option<&Path>) -> Vec<PathBuf> {
    let shaders = sdcard.join("Shaders");
    vec![shaders.clone(), shaders.join("glsl")]
}

/// Descubre presets `.cfg` y shaders `.glsl` en las raíces dadas, sin duplicar
/// rutas y con orden estable. Se recorre un nivel para los `.glsl` agrupados
/// en subcarpetas de `Shaders/glsl/`.
pub fn discover(roots: &[PathBuf]) -> Vec<ShaderEntry> {
    let mut entries = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for root in roots {
        let Ok(read) = fs::read_dir(root) else {
            continue;
        };
        for file in read.flatten() {
            let path = file.path();
            let Some(entry) = ShaderEntry::from_path(path.clone()) else {
                if path.is_dir() {
                    let Ok(nested) = fs::read_dir(&path) else {
                        continue;
                    };
                    for child in nested.flatten() {
                        let child = child.path();
                        if let Some(entry) = ShaderEntry::from_path(child.clone()) {
                            if seen.insert(entry.id()) {
                                entries.push(entry);
                            }
                        }
                    }
                }
                continue;
            };
            if seen.insert(entry.id()) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id().cmp(&b.id()))
    });
    entries.truncate(4096);
    entries
}

/// Carga un `.cfg` (cadena de hasta 3 pases) o un `.glsl` de un solo pase.
pub fn load(entry: &ShaderEntry, roots: &[PathBuf]) -> ShaderPreset {
    let Ok(text) = fs::read_to_string(&entry.path) else {
        return ShaderPreset {
            name: entry.name.clone(),
            passes: Vec::new(),
        };
    };
    let mut preset = ShaderPreset {
        name: entry.name.clone(),
        passes: Vec::new(),
    };
    let metas = if entry.is_cfg() {
        parse_cfg(&text)
    } else {
        vec![PassMeta {
            path: entry.path.to_string_lossy().into_owned(),
            filter: ShaderFilter::Nearest,
            filter_explicit: false,
            scale: 1,
            scale_type: 0,
        }]
    };
    let parent = entry.path.parent().unwrap_or_else(|| Path::new("."));
    for meta in metas.iter().take(MAX_SHADER_PASSES) {
        let path = resolve_path(&meta.path, parent, roots);
        let source = fs::read_to_string(&path).unwrap_or_default();
        preset.passes.push(ShaderPass {
            path: path.to_string_lossy().into_owned(),
            scale: meta.scale,
            scale_type: meta.scale_type,
            filter: meta.filter,
            filter_explicit: meta.filter_explicit,
            params: ShaderPreset::parse_params(&source),
        });
    }
    preset
}

#[derive(Debug, Clone)]
struct PassMeta {
    path: String,
    filter: ShaderFilter,
    filter_explicit: bool,
    scale: u32,
    scale_type: u32,
}

/// Parser de presets RetroArch: `shaders`, `shaderN`, `filter_linearN`,
/// `scaleN` y `scale_typeN`. Los valores pueden ir entre comillas.
fn parse_cfg(text: &str) -> Vec<PassMeta> {
    let mut passes: BTreeMap<usize, PassMeta> = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = unquote(value.trim());
        if key == "shaders" {
            if let Some(count) = number(&value) {
                // No se truncan pases ya vistos: el `.cfg` manda.
                let _ = count;
            }
            continue;
        }
        let split = key.find(|c: char| c.is_ascii_digit());
        let Some(split) = split else {
            continue;
        };
        let (prefix, suffix) = key.split_at(split);
        let Ok(index) = suffix.parse::<usize>() else {
            continue;
        };
        if index >= MAX_SHADER_PASSES {
            continue;
        }
        let pass = passes.entry(index).or_insert(PassMeta {
            path: String::new(),
            filter: ShaderFilter::Nearest,
            filter_explicit: false,
            scale: 1,
            scale_type: 0,
        });
        match prefix {
            "shader" => pass.path = value,
            "filter_linear" => {
                pass.filter_explicit = true;
                pass.filter =
                    if value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("1") {
                        ShaderFilter::Linear
                    } else {
                        ShaderFilter::Nearest
                    };
            }
            "scale" => {
                if let Some(scale) = number(&value) {
                    pass.scale = if scale < 1.0 {
                        1
                    } else {
                        (scale as u32).clamp(1, 8)
                    };
                }
            }
            "scale_type" => {
                pass.scale_type = if value.eq_ignore_ascii_case("viewport") {
                    2
                } else if value.eq_ignore_ascii_case("absolute") {
                    1
                } else {
                    0
                };
            }
            _ => {}
        }
    }
    passes
        .into_values()
        .filter(|pass| !pass.path.is_empty())
        .collect()
}

fn resolve_path(raw: &str, parent: &Path, roots: &[PathBuf]) -> PathBuf {
    let raw = PathBuf::from(unquote(raw));
    let mut candidates = Vec::new();
    if raw.is_absolute() {
        candidates.push(raw.clone());
    } else {
        candidates.push(parent.join(&raw));
        for root in roots {
            candidates.push(root.join(&raw));
            if let Some(name) = raw.file_name() {
                candidates.push(root.join("glsl").join(name));
                candidates.push(root.join(name));
            }
        }
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| parent.join(raw))
}

fn pragma_value<'a>(line: &'a str, directive: &str) -> Option<&'a str> {
    let rest = line.trim_start().strip_prefix('#')?.trim_start();
    let rest = rest.strip_prefix("pragma")?.trim_start();
    let after = rest.strip_prefix(directive)?;
    // `#parameterfoo` no es una directiva válida.
    if after
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    {
        return None;
    }
    let tail = after.trim_start();
    (!tail.is_empty()).then_some(tail)
}

fn split_pragma(input: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                fields.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        fields.push(current);
    }
    fields
}

fn number(value: &str) -> Option<f32> {
    let parsed = value.trim().parse::<f32>().ok()?;
    parsed.is_finite().then_some(parsed)
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 {
        let first = value.as_bytes()[0];
        let last = value.as_bytes()[value.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_owned();
        }
    }
    value.to_owned()
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn display_value(value: f32) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    if rounded == rounded.trunc() {
        format!("{rounded:.1}")
    } else {
        format!("{rounded}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pragmas_ignoring_zero_step_and_clamping_defaults() {
        let source = r#"
#pragma parameter brightness "Brightness" 9.0 0.0 2.0 0.05
#pragma parameter broken "Broken" 1.0 0.0 2.0 0
#pragma parameter negative "Negative" 1.0 0.0 2.0 -0.1
#pragma parameter sharp 'Sharpness' 1 0.5 4.0 0.25
not a pragma
"#;
        let params = ShaderPreset::parse_params(source);
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].name, "brightness");
        assert_eq!(params[0].label, "Brightness");
        assert_eq!(params[0].value, 2.0); // default por encima de max
        assert_eq!(params[0].step, 0.05);
        let mut clamped = params[1].clone();
        clamped.step(1);
        assert_eq!(clamped.value, 1.25);
        clamped.step(-100);
        assert_eq!(clamped.value, 0.5); // min exacto
        clamped.value = 2.0;
        clamped.step(-100);
        assert_eq!(clamped.value, 0.5);
        clamped.value = 5.0;
        clamped.step(100);
        assert_eq!(clamped.value, 4.0); // max exacto
    }

    #[test]
    fn parses_at_most_32_parameters() {
        let source: String = (0..40)
            .map(|index| format!("#pragma parameter p{index} \"P{index}\" 0.0 0.0 1.0 0.1\n"))
            .collect();
        assert_eq!(ShaderPreset::parse_params(&source).len(), MAX_SHADER_PARAMS);
    }

    #[test]
    fn loads_single_glsl_and_multipass_cfg_with_pragma_params() {
        let root = tempfile::tempdir().unwrap();
        let glsl_dir = root.path().join("Shaders/glsl");
        fs::create_dir_all(&glsl_dir).unwrap();
        let glsl = glsl_dir.join("crt.glsl");
        fs::write(
            &glsl,
            "#pragma parameter glow \"Glow\" 0.5 0.0 1.0 0.1\nvoid main(){}\n",
        )
        .unwrap();
        let cfg = root.path().join("Shaders/crt.cfg");
        fs::write(
            &cfg,
            "shaders = 2\nshader0 = \"glsl/crt.glsl\"\nfilter_linear0 = \"true\"\nscale_type0 = viewport\nscale0 = 2.0\nshader1 = glsl/crt.glsl\nfilter_linear1 = false\nscale1 = 3\n",
        )
        .unwrap();
        let roots = shader_roots(root.path(), None);
        let entries = discover(&roots);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|entry| entry.is_cfg()));
        assert!(entries.iter().any(|entry| !entry.is_cfg()));

        let cfg_entry = entries.iter().find(|entry| entry.is_cfg()).unwrap();
        let preset = load(cfg_entry, &roots);
        assert_eq!(preset.passes.len(), 2);
        assert_eq!(preset.passes[0].filter, ShaderFilter::Linear);
        assert!(preset.passes[0].filter_explicit);
        assert!(preset.passes[1].filter_explicit);
        assert_eq!(preset.passes[0].scale, 2);
        assert_eq!(preset.passes[0].scale_type, 2); // viewport
        assert_eq!(preset.passes[1].scale_type, 0); // source por defecto
        assert_eq!(preset.passes[1].scale, 3);
        assert_eq!(preset.passes[0].params.len(), 1);

        // El `filter_linearN` explícito manda sobre el filtro global.
        let mut preset = preset;
        assert!(!preset.apply_state(&ShaderState::default()));
        assert_eq!(preset.passes[0].filter, ShaderFilter::Linear);
        assert_eq!(preset.passes[1].filter, ShaderFilter::Nearest);

        let glsl_entry = entries.iter().find(|entry| !entry.is_cfg()).unwrap();
        let single = load(glsl_entry, &roots);
        assert_eq!(single.passes.len(), 1);
        assert_eq!(single.passes[0].params[0].name, "glow");
    }

    #[test]
    fn system_shader_directory_is_not_a_user_root() {
        let root = tempfile::tempdir().unwrap();
        let system = root.path().join("system");
        fs::create_dir_all(system.join("shaders")).unwrap();
        fs::write(system.join("shaders/system.glsl"), "void main(){}\n").unwrap();
        let roots = shader_roots(root.path(), Some(&system));
        // El directorio de sistema ya no es raíz de usuario.
        assert!(!roots.iter().any(|r| r == &system.join("shaders")));
        assert!(discover(&roots).is_empty());
    }

    #[test]
    fn reserved_system_shaders_are_not_discovered() {
        let root = tempfile::tempdir().unwrap();
        let glsl_dir = root.path().join("Shaders/glsl");
        let system_dir = root.path().join(".system/h700/shaders");
        fs::create_dir_all(&glsl_dir).unwrap();
        fs::create_dir_all(&system_dir).unwrap();
        for name in RESERVED_SYSTEM_SHADERS {
            assert!(is_reserved_system_shader(&system_dir.join(name)));
            assert!(!is_reserved_system_shader(&glsl_dir.join(name)));
            fs::write(system_dir.join(name), "void main(){}\n").unwrap();
        }
        // La copia de usuario de un nombre reservado sí se descubre.
        fs::write(glsl_dir.join("pixellate.glsl"), "void main(){}\n").unwrap();
        fs::write(glsl_dir.join("user.glsl"), "void main(){}\n").unwrap();
        let mut roots = shader_roots(root.path(), None);
        let entries = discover(&roots);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|e| e.name == "pixellate"));
        assert!(entries.iter().any(|e| e.name == "user"));
        // Ni siquiera escaneando el directorio de sistema aparece un reservado.
        roots.push(system_dir);
        let entries = discover(&roots);
        assert_eq!(entries.len(), 2);
        assert!(entries
            .iter()
            .all(|e| e.name == "pixellate" || e.name == "user"));
    }

    #[test]
    fn shader_state_selects_cycles_and_persists_parameters() {
        let mut state = ShaderState::default();
        state.select("Shaders/crt.glsl");
        assert!(state.active());
        assert_eq!(state.passes_label(), "1");
        state.set_passes(2);
        state.cycle_filter(1);
        state.cycle_scale(0, 1);
        assert_eq!(state.filter, ShaderFilter::Linear);
        assert_eq!(state.scale(0), 2);
        assert_eq!(state.scale(2), 1);

        let mut preset = ShaderPreset {
            name: "crt".into(),
            passes: vec![ShaderPass {
                path: "crt.glsl".into(),
                scale: 1,
                scale_type: 0,
                filter: ShaderFilter::Nearest,
                filter_explicit: false,
                params: vec![ShaderParam {
                    name: "glow".into(),
                    label: "Glow".into(),
                    default: 0.25,
                    min: 0.0,
                    max: 1.0,
                    step: 0.05,
                    value: 0.25,
                }],
            }],
        };
        state.params.insert("p0_glow".into(), 0.75);
        assert!(preset.apply_state(&state));
        assert_eq!(preset.passes[0].params[0].value, 0.75);
        let saved = preset.capture_state("Shaders/crt.glsl", &state);
        assert_eq!(saved.params.get("p0_glow"), Some(&0.75));
        assert_eq!(saved.filter, ShaderFilter::Linear);

        state.set_passes(0);
        assert!(!state.active());
        assert_eq!(state.passes_label(), "Off");
    }
}
