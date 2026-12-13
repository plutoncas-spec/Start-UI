//! Control nativo del gobernador CPU/GPU de H700.
//!
//! Reemplaza `governor.sh` de NextUI sin lanzar `sh` ni `coreutils`: lee las
//! frecuencias disponibles desde sysfs, calculate `min`/`mid`/`max` en Rust y
//! escribe el gobernador y la ventana de frecuencias. La ausencia de nodos en
//! escritorio (o en un kernel que no expone devfreq) es un no-op seguro.

use std::fs;
use std::io;
use std::path::Path;

const POLICY0: &str = "/sys/devices/system/cpu/cpufreq/policy0";
const CPU0: &str = "/sys/devices/system/cpu/cpu0/cpufreq";
const DEVFREQ: &str = "/sys/class/devfreq";
const THERMAL_ZONES: [&str; 2] = [
    "/sys/class/thermal/thermal_zone0/temp",
    "/sys/class/thermal/thermal_zone1/temp",
];

/// Modos expuestos por el antiguo `governor.sh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuMode {
    Auto,
    Performance,
    Powersave,
}

impl CpuMode {
    /// Nombre usado por la UI y los logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Performance => "performance",
            Self::Powersave => "powersave",
        }
    }

    /// Gobernador exacto que escribía el script de NextUI.
    pub fn governor(self) -> &'static str {
        match self {
            Self::Auto => "schedutil",
            Self::Performance => "performance",
            Self::Powersave => "conservative",
        }
    }

    /// Piso de GPU en juego por modo: `Powersave` al mínimo, `Auto`
    /// al nivel intermedio (`mid` de la lista devfreq) y
    /// `Performance` al máximo. El techo devfreq no se toca, solo
    /// se escribe `min_freq`. Para el launcher/idle véase
    /// `gpu_floor_for` con `idle = true` (Auto baja al mínimo).
    fn gpu_floor(self, frequencies: &Frequencies) -> u32 {
        match self {
            Self::Powersave => frequencies.min,
            Self::Auto => frequencies.mid,
            Self::Performance => frequencies.max,
        }
    }
}

/// Suelo de GPU según el contexto: en idle/launcher el `Auto` se
/// relaja al mínimo (sin juego que sostenga); en juego manda
/// `CpuMode::gpu_floor`. El resto de modos no cambia en idle.
fn gpu_floor_for(mode: CpuMode, idle: bool, frequencies: &Frequencies) -> u32 {
    if idle && mode == CpuMode::Auto {
        frequencies.min
    } else {
        mode.gpu_floor(frequencies)
    }
}

/// `Power Save`: techo objetivo (`scaling_max_freq` = primer disponible
/// ≥ éste, p. ej. 1200000). El suelo es la mínima real del hardware, así
/// que la ventana es dinámica (`conservative` sube/baja entre frames)
/// en lugar de clavar una frecuencia fija.
const POWERSAVE_FREQ_PREFERRED: u32 = 1_200_000;

/// Techo fresco de menú/launcher en idle: la mayor frecuencia
/// disponible ≤ este valor (en la RG34XX, 1008000 kHz). Sin este
/// techo el launcher quedaba con cpu1-cpu3 clavadas a 1512000 pese
/// a idle ~0 % tras cerrar un juego.
pub const IDLE_MAX_FREQ_KHZ: u32 = 1_008_000;

/// Guardia térmica en partida (solo modo `Auto`): umbrales en
/// miligrados Celsius con desigualdades estrictas (>56 °C y
/// >60 °C capan; solo <52 °C restaura, histéresis limpia).
pub const THERMAL_CAP_1320_THRESHOLD_MILLICELSIUS: i32 = 56_000;
pub const THERMAL_CAP_1200_THRESHOLD_MILLICELSIUS: i32 = 60_000;
pub const THERMAL_RESTORE_THRESHOLD_MILLICELSIUS: i32 = 52_000;
/// Topes nominales de la guardia; a sysfs siempre va la mayor
/// frecuencia disponible ≤ tope (nunca una inventada).
pub const THERMAL_CAP_1320_KHZ: u32 = 1_320_000;
pub const THERMAL_CAP_1200_KHZ: u32 = 1_200_000;

/// Frecuencias H700 ordenadas, con el mismo criterio que `governor.sh`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frequencies {
    pub min: u32,
    pub mid: u32,
    pub max: u32,
    /// Todas las frecuencias disponibles ordenadas (para `floor`).
    pub all: Vec<u32>,
}

impl Frequencies {
    /// Parsea `scaling_available_frequencies` / `available_frequencies`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut values: Vec<u32> = text
            .split_whitespace()
            .filter_map(|value| value.parse().ok())
            .collect();
        values.sort_unstable();
        values.dedup();
        let min = *values.first()?;
        let max = *values.last()?;
        // El script calcula MID=((COUNT+1)/2) en base 1.
        let mid = values[values.len().div_ceil(2) - 1];
        Some(Self {
            min,
            mid,
            max,
            all: values,
        })
    }

    /// Primera frecuencia disponible ≥ `preferred`; si ninguna, la máxima.
    fn floor(&self, preferred: u32) -> u32 {
        self.all
            .iter()
            .copied()
            .find(|&f| f >= preferred)
            .unwrap_or(self.max)
    }

    /// Mayor frecuencia disponible ≤ `ceiling`; nunca una inventada
    /// fuera de la lista. Si ninguna cumple (no debería pasar en
    /// H700), cae a la mínima real del hardware.
    fn largest_at_most(&self, ceiling: u32) -> u32 {
        self.all
            .iter()
            .copied()
            .filter(|&f| f <= ceiling)
            .max()
            .unwrap_or(self.min)
    }

    /// Techo fresco de menú/launcher: mayor disponible ≤ 1008000
    /// (`IDLE_MAX_FREQ_KHZ`); en la RG34XX es exactamente 1008000.
    fn idle_max_freq(&self) -> u32 {
        self.largest_at_most(IDLE_MAX_FREQ_KHZ)
    }

    /// `scaling_min_freq` por modo.
    fn min_freq(&self, mode: CpuMode) -> u32 {
        match mode {
            // `Performance`: piso = techo = máximo H700.
            CpuMode::Performance => self.max,
            // `Auto` (schedutil) y `Powersave` (conservative): ventana
            // completa desde la mínima real del hardware (p. ej.
            // 480000, `scaling_available_frequencies[0]`); race-to-idle
            // entre frames y subida a la máxima bajo carga.
            CpuMode::Auto | CpuMode::Powersave => self.min,
        }
    }

    /// `scaling_max_freq` por modo y contexto. `Auto` en juego
    /// (idle = false) conserva la ventana completa [min..max];
    /// `Auto` en idle/launcher baja el techo al fresco de menú
    /// (`idle_max_freq`, ≤ 1008000). Performance y Powersave no
    /// cambian en idle.
    fn max_freq(&self, mode: CpuMode, idle: bool) -> u32 {
        match mode {
            CpuMode::Performance => self.max,
            // `Powersave`: techo dinámico en el objetivo de 1200000
            // (primer disponible ≥ ese valor), no una frecuencia fija.
            CpuMode::Powersave => self.floor(POWERSAVE_FREQ_PREFERRED),
            CpuMode::Auto if idle => self.idle_max_freq(),
            CpuMode::Auto => self.max,
        }
    }
}

/// Tope térmico vigente en partida. `set_scaling_max_freq` solo
/// se escribe en transiciones de este estado (ver `ThermalGuard`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalCap {
    /// Sin tope: techo completo (`frequencies.max`, 1512000 en H700).
    Full,
    /// >56 °C: tope nominal 1320000 kHz.
    Reduced1320,
    /// >60 °C: tope nominal 1200000 kHz.
    Reduced1200,
}

impl ThermalCap {
    /// Tope nominal en kHz (`None` = sin tope, techo completo).
    pub fn limit_khz(self) -> Option<u32> {
        match self {
            Self::Full => None,
            Self::Reduced1320 => Some(THERMAL_CAP_1320_KHZ),
            Self::Reduced1200 => Some(THERMAL_CAP_1200_KHZ),
        }
    }

    /// Frecuencia real a escribir: la mayor disponible ≤ tope
    /// (nunca una inventada fuera de la lista); en `Full`, la máxima.
    pub fn resolve_khz(self, frequencies: &Frequencies) -> u32 {
        match self.limit_khz() {
            Some(ceiling) => frequencies.largest_at_most(ceiling),
            None => frequencies.max,
        }
    }
}

/// Guardia térmica dinámica en partida (máquina de estados pura).
/// Reglas exactas con desigualdades estrictas:
/// temp > 60000 -> 1200 (desde cualquier estado);
/// temp > 56000 (y ≤ 60000) -> 1320;
/// temp < 52000 -> restaura el máximo (desde cualquier estado capado).
/// En el resto de casos el estado NO cambia: bajar a 55 °C o a
/// 53 °C estando capada no restaura (histéresis), y 56000/60000/
/// 52000 exactos no disparan. `None` (lectura inválida) tampoco
/// cambia nada: nunca se capa a ciegas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThermalGuard {
    cap: ThermalCap,
}

impl ThermalGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Estado vigente (sin capar = `ThermalCap::Full`).
    pub fn cap(&self) -> ThermalCap {
        self.cap
    }

    /// Vuelve a `Full` sin tocar sysfs: lo llama la sesión al
    /// salir del modo `Auto`, cuando la aplicación del nuevo modo
    /// ya reescribió `scaling_max_freq`.
    pub fn reset(&mut self) {
        self.cap = ThermalCap::Full;
    }

    /// Evalúa una temperatura y devuelve el cap nuevo SOLO si el
    /// estado cambió (=> hay que escribir sysfs); `None` si no
    /// hay transición (sin escrituras repetidas con el mismo cap).
    pub fn update(&mut self, temp_millicelsius: Option<i32>) -> Option<ThermalCap> {
        let temp = temp_millicelsius?;
        let desired = if temp > THERMAL_CAP_1200_THRESHOLD_MILLICELSIUS {
            ThermalCap::Reduced1200
        } else if temp > THERMAL_CAP_1320_THRESHOLD_MILLICELSIUS {
            ThermalCap::Reduced1320
        } else if temp < THERMAL_RESTORE_THRESHOLD_MILLICELSIUS {
            ThermalCap::Full
        } else {
            return None;
        };
        if desired == self.cap {
            return None;
        }
        self.cap = desired;
        Some(desired)
    }
}

impl Default for ThermalGuard {
    fn default() -> Self {
        Self {
            cap: ThermalCap::Full,
        }
    }
}

/// Aplica un modo a todos los nodos H700 disponibles. Nunca falla por nodos
/// ausentes; sí informa de escrituras que no se pueden verificar.
/// `Auto` aquí es el Auto-en-juego (ventana CPU completa y suelo
/// GPU `mid`), el que usan `apply_frontend_live` y la siembra al
/// cargar la sesión.
pub fn apply(mode: CpuMode) -> io::Result<()> {
    apply_inner(mode, false)
}

/// Modo reposo para el launcher/menú (fuera de partida): `Auto`
/// (`schedutil`) con `scaling_min_freq` = mínima real del hardware
/// y `scaling_max_freq` = techo fresco de menú (mayor disponible
/// ≤ 1008000, `IDLE_MAX_FREQ_KHZ`), más suelo GPU relajado al
/// mínimo. Pensado para el arranque de la app y para restaurar al
/// salir de la sesión (guardia `CpuGovernor` de `start-player`).
pub fn apply_auto_idle() -> io::Result<()> {
    apply_inner(CpuMode::Auto, true)
}

/// Escribe SOLO `scaling_max_freq` = `khz` en policy0 y cpu0/cpufreq
/// (las dos rutas de `apply_policy`), sin tocar gobernador,
/// `scaling_min_freq` ni GPU. Devuelve cuántas rutas se escribieron
/// (0 en escritorio sin nodos H700: no-op seguro). La guardia
/// térmica lo llama únicamente en transiciones de estado.
pub fn set_scaling_max_freq(khz: u32) -> io::Result<usize> {
    let mut applied = 0;
    for dir in [POLICY0, CPU0] {
        if set_scaling_max_freq_in(khz, Path::new(dir))? {
            applied += 1;
        }
    }
    Ok(applied)
}

fn set_scaling_max_freq_in(khz: u32, dir: &Path) -> io::Result<bool> {
    write_optional(&dir.join("scaling_max_freq"), &khz.to_string())
}

/// Escribe SOLO `scaling_min_freq` = `khz` en policy0 y cpu0/cpufreq
/// (las dos rutas de `apply_policy`), sin tocar gobernador,
/// `scaling_max_freq` ni GPU. Simétrica de `set_scaling_max_freq`;
/// devuelve cuántas rutas se escribieron (0 en escritorio sin nodos
/// H700: no-op seguro). La usa el startup boost de sesión.
pub fn set_scaling_min_freq(khz: u32) -> io::Result<usize> {
    let mut applied = 0;
    for dir in [POLICY0, CPU0] {
        if set_scaling_min_freq_in(khz, Path::new(dir))? {
            applied += 1;
        }
    }
    Ok(applied)
}

fn set_scaling_min_freq_in(khz: u32, dir: &Path) -> io::Result<bool> {
    write_optional(&dir.join("scaling_min_freq"), &khz.to_string())
}

/// Suelo mínimo temporal del startup boost de sesión: lee las
/// frecuencias REALES de cada ruta cpufreq y fija
/// `scaling_min_freq` = máxima real (1512000 en RG34XX), sin tocar
/// gobernador ni GPU. Si el techo vigente estuviera por debajo de la
/// máxima, se eleva primero `scaling_max_freq` a la máxima real para
/// no provocar el EINVAL de ventana min > max (en el flujo normal de
/// partida Auto el techo ya es la máxima y no se escribe).
/// `Ok(false)` si no hay nodo cpufreq legible (no-op seguro); los
/// errores de escritura se devuelven al llamante.
pub fn apply_startup_boost_floor() -> io::Result<bool> {
    let mut applied = false;
    for dir in [POLICY0, CPU0] {
        if apply_startup_boost_floor_in(Path::new(dir))? {
            applied = true;
        }
    }
    Ok(applied)
}

fn apply_startup_boost_floor_in(dir: &Path) -> io::Result<bool> {
    let Some(frequencies) = load_frequencies(dir)? else {
        return Ok(false);
    };
    // El suelo del boost es la máxima real: si el techo vigente es menor
    // (p. ej. el reposo a 1008000), escribir el suelo primero devolvería
    // EINVAL por ventana min > max. Se eleva primero `scaling_max_freq`
    // a la máxima real (en el flujo normal de partida Auto el techo ya
    // está ahí y no se toca nada más). El restore solo devuelve el suelo.
    let (_, cur_max) = read_current_window(dir)?;
    if matches!(cur_max, Some(cur_max) if cur_max < frequencies.max) {
        set_scaling_max_freq_in(frequencies.max, dir)?;
    }
    set_scaling_min_freq_in(frequencies.max, dir)
}

/// Restaura el suelo mínimo tras el startup boost: fija
/// `scaling_min_freq` = mínima real (480000 en RG34XX) en ambas
/// rutas cpufreq, sin tocar gobernador, `scaling_max_freq` ni GPU.
/// `Ok(false)` si no hay nodo cpufreq legible (no-op seguro); los
/// errores de escritura se devuelven al llamante.
pub fn restore_scaling_min_freq() -> io::Result<bool> {
    let mut applied = false;
    for dir in [POLICY0, CPU0] {
        if restore_scaling_min_freq_in(Path::new(dir))? {
            applied = true;
        }
    }
    Ok(applied)
}

fn restore_scaling_min_freq_in(dir: &Path) -> io::Result<bool> {
    let Some(frequencies) = load_frequencies(dir)? else {
        return Ok(false);
    };
    set_scaling_min_freq_in(frequencies.min, dir)
}

/// Aplica un cap térmico: resuelve el tope contra las frecuencias
/// REALES de sysfs (`ThermalCap::resolve_khz`) y escribe solo
/// `scaling_max_freq`. `Ok(false)` si no hay nodo cpufreq legible.
pub fn apply_thermal_cap(cap: ThermalCap) -> io::Result<bool> {
    let frequencies = match load_frequencies(Path::new(POLICY0))? {
        Some(frequencies) => Some(frequencies),
        None => load_frequencies(Path::new(CPU0))?,
    };
    let Some(frequencies) = frequencies else {
        return Ok(false);
    };
    let khz = cap.resolve_khz(&frequencies);
    Ok(set_scaling_max_freq(khz)? > 0)
}

fn apply_inner(mode: CpuMode, idle: bool) -> io::Result<()> {
    let policy0 = apply_policy(mode, idle, Path::new(POLICY0))?;
    let cpu0 = apply_policy(mode, idle, Path::new(CPU0))?;
    let gpu = apply_gpu_floors(mode, idle, Path::new(DEVFREQ));
    if !policy0 && !cpu0 && gpu == 0 {
        log::debug!(
            "governor: no H700 cpufreq/devfreq nodes for {}; nothing to apply",
            mode.as_str()
        );
    }
    Ok(())
}

/// Lee y parsea `scaling_available_frequencies` de un dir cpufreq.
/// `Ok(None)` si el nodo no existe o no parsea (no-op seguro).
fn load_frequencies(dir: &Path) -> io::Result<Option<Frequencies>> {
    match fs::read_to_string(dir.join("scaling_available_frequencies")) {
        Ok(text) => Ok(Frequencies::parse(&text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Orden seguro para escribir la ventana (`scaling_min_freq`,
/// `scaling_max_freq`): el kernel rechaza con EINVAL cualquier estado
/// intermedio con min > max, así que hay que mover primero el extremo
/// que desbloquea al otro.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowWriteOrder {
    /// Orden habitual: suelo primero, techo después.
    MinFirst,
    /// Techo primero, suelo después (subir el suelo por encima del
    /// techo vigente, p. ej. reposo 1008000 -> Performance 1512000).
    MaxFirst,
}

/// Orden de escritura de la ventana según la vigente en sysfs
/// (`cur_min`/`cur_max`, `None` si el nodo falta o no parsea) y la
/// deseada (`new_min`/`new_max`):
/// - `new_min > cur_max`: primero el techo (`MaxFirst`), o el kernel
///   rechazará el suelo con EINVAL (`os error 22`).
/// - `new_max < cur_min`: primero el suelo (`MinFirst`), para bajarlo
///   antes de bajar el techo (Performance -> reposo).
/// - En cualquier otro caso (incluida ventana desconocida): el orden
///   habitual `MinFirst`.
fn window_write_order(
    cur_min: Option<u32>,
    cur_max: Option<u32>,
    new_min: u32,
    new_max: u32,
) -> WindowWriteOrder {
    match (cur_min, cur_max) {
        (Some(_), Some(cur_max)) if new_min > cur_max => WindowWriteOrder::MaxFirst,
        (Some(cur_min), Some(_)) if new_max < cur_min => WindowWriteOrder::MinFirst,
        _ => WindowWriteOrder::MinFirst,
    }
}

/// Ventana vigente (`scaling_min_freq`, `scaling_max_freq`) legible en
/// `dir`; cada extremo es `None` si el nodo falta o no parsea.
fn read_current_window(dir: &Path) -> io::Result<(Option<u32>, Option<u32>)> {
    let read = |name: &str| -> io::Result<Option<u32>> {
        Ok(read_optional(&dir.join(name))?.and_then(|text| text.parse().ok()))
    };
    Ok((read("scaling_min_freq")?, read("scaling_max_freq")?))
}

fn apply_policy(mode: CpuMode, idle: bool, dir: &Path) -> io::Result<bool> {
    let Some(frequencies) = load_frequencies(dir)? else {
        return Ok(false);
    };
    let min = frequencies.min_freq(mode);
    let max = frequencies.max_freq(mode, idle);
    let min_s = min.to_string();
    let max_s = max.to_string();
    // Gobernador realmente disponible (el deseado puede no estar
    // compilado en el kernel: escribirlo devuelve EINVAL; en BaseOS
    // de la RG34XX `performance` SÍ está disponible). `Performance`
    // además eleva `scaling_min_freq` al máximo en `min_freq`, lo que
    // compensa el fallback a schedutil/ondemand durante la sesión.
    // OJO al orden min/max de abajo: el kernel rechaza con EINVAL una
    // ventana con min > max vigente (el `os error 22` real al entrar
    // en Performance desde el reposo fresco a 1008000, que dejaba la
    // sesión PS clavada a ese techo); `window_write_order` elige el
    // orden seguro según la ventana actual de sysfs.
    let governor = resolve_governor(mode, &available_governors(dir));
    write_optional(&dir.join("scaling_governor"), &governor)?;
    let (cur_min, cur_max) = read_current_window(dir)?;
    match window_write_order(cur_min, cur_max, min, max) {
        WindowWriteOrder::MaxFirst => {
            write_optional(&dir.join("scaling_max_freq"), &max_s)?;
            write_optional(&dir.join("scaling_min_freq"), &min_s)?;
        }
        WindowWriteOrder::MinFirst => {
            write_optional(&dir.join("scaling_min_freq"), &min_s)?;
            write_optional(&dir.join("scaling_max_freq"), &max_s)?;
        }
    }
    verify_policy(mode, &governor, dir, min, &max_s)?;
    Ok(true)
}

/// Gobernadores que el kernel acepta en `dir` (`scaling_available_governors`);
/// vacío si el nodo no existe (se asume el deseado, como hasta ahora).
fn available_governors(dir: &Path) -> Vec<String> {
    read_optional(&dir.join("scaling_available_governors"))
        .ok()
        .flatten()
        .map(|text| text.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Gobernador a escribir: el del modo si está disponible; si no, el mejor
/// disponible según `performance → schedutil → ondemand → interactive`
/// (y, en última instancia, el primero listado por el kernel).
fn resolve_governor(mode: CpuMode, available: &[String]) -> String {
    let desired = mode.governor();
    if available.is_empty() || available.iter().any(|g| g == desired) {
        return desired.to_string();
    }
    for candidate in ["performance", "schedutil", "ondemand", "interactive"] {
        if available.iter().any(|g| g == candidate) {
            return candidate.to_string();
        }
    }
    available
        .first()
        .cloned()
        .unwrap_or_else(|| desired.to_string())
}

fn verify_policy(mode: CpuMode, governor: &str, dir: &Path, min: u32, max: &str) -> io::Result<()> {
    if let Some(actual) = read_optional(&dir.join("scaling_governor"))? {
        if actual != governor {
            return Err(io::Error::other(format!(
                "{}: governor is '{actual}', expected '{governor}'",
                dir.display()
            )));
        }
    }
    if let Some(actual) = read_optional(&dir.join("scaling_min_freq"))? {
        if actual != min.to_string() {
            return Err(io::Error::other(format!(
                "{}: min_freq is '{actual}', expected '{min}'",
                dir.display()
            )));
        }
    }
    if let Some(actual) = read_optional(&dir.join("scaling_max_freq"))? {
        if actual != max {
            return Err(io::Error::other(format!(
                "{}: max_freq is '{actual}', expected '{max}'",
                dir.display()
            )));
        }
    }
    // Loguea valores reales leídos tras aplicar el modo.
    let gov = read_optional(&dir.join("scaling_governor"))?.unwrap_or_default();
    let mn = read_optional(&dir.join("scaling_min_freq"))?.unwrap_or_default();
    let mx = read_optional(&dir.join("scaling_max_freq"))?.unwrap_or_default();
    eprintln!(
        "start-platform: governor verified mode={} scaling_governor={} scaling_min_freq={} scaling_max_freq={} dir={}",
        mode.as_str(),
        gov,
        mn,
        mx,
        dir.display()
    );
    Ok(())
}

fn apply_gpu_floors(mode: CpuMode, idle: bool, root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut applied = 0;
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("gpu")
        {
            continue;
        }
        let dir = entry.path();
        if let Some(floor) = apply_gpu_floor(mode, idle, &dir) {
            applied += 1;
            log::debug!("governor: {} min_freq={floor}", dir.display());
        }
    }
    applied
}

fn apply_gpu_floor(mode: CpuMode, idle: bool, dir: &Path) -> Option<u32> {
    let text = fs::read_to_string(dir.join("available_frequencies")).ok()?;
    let frequencies = Frequencies::parse(&text)?;
    let floor = gpu_floor_for(mode, idle, &frequencies);
    let path = dir.join("min_freq");
    if !write_optional(&path, &floor.to_string()).ok()? {
        return None;
    }
    let actual = read_optional(&path).ok()??.parse::<u32>().ok()?;
    if actual != floor {
        log::warn!(
            "governor: {} reports {actual}, expected {floor}",
            path.display()
        );
        return None;
    }
    Some(floor)
}

fn write_optional(path: &Path, value: &str) -> io::Result<bool> {
    match fs::write(path, value.as_bytes()) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim().to_string())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Parsea un nodo térmico sysfs (miligrados Celsius, p. ej.
/// `"52340\n"` -> `Some(52340)`); basura o vacío -> `None`.
pub fn parse_thermal_millicelsius(text: &str) -> Option<i32> {
    text.trim().parse::<i32>().ok()
}

/// Temperatura SoC en miligrados: máximo de las zonas térmicas
/// legibles y parseables, o `None` si ninguna lo es (la guardia
/// no cambia de estado en ese caso; nunca capa a ciegas).
pub fn read_soc_temp_millicelsius() -> Option<i32> {
    let paths: [&Path; 2] = [Path::new(THERMAL_ZONES[0]), Path::new(THERMAL_ZONES[1])];
    read_soc_temp_from_paths(&paths)
}

fn read_soc_temp_from_paths(paths: &[&Path]) -> Option<i32> {
    paths
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .filter_map(|text| parse_thermal_millicelsius(&text))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_match_the_nextui_script() {
        assert_eq!(CpuMode::Auto.governor(), "schedutil");
        assert_eq!(CpuMode::Performance.governor(), "performance");
        assert_eq!(CpuMode::Powersave.governor(), "conservative");
        assert_eq!(CpuMode::Auto.as_str(), "auto");
        assert_eq!(CpuMode::Performance.as_str(), "performance");
        assert_eq!(CpuMode::Powersave.as_str(), "powersave");
    }

    #[test]
    fn frequencies_sort_select_mid_and_cap_powersave() {
        let frequencies = Frequencies::parse("300000 100000 200000\n").unwrap();
        assert_eq!(frequencies.min, 100_000);
        assert_eq!(frequencies.mid, 200_000);
        assert_eq!(frequencies.max, 300_000);
        // Powersave en rango pequeño sin 1200000 disponible → máximo; Auto→máximo.
        assert_eq!(frequencies.max_freq(CpuMode::Powersave, false), 300_000);
        assert_eq!(frequencies.max_freq(CpuMode::Auto, false), 300_000);
        // Idle en rango pequeño: todas ≤ 1008000, techo = máxima.
        assert_eq!(frequencies.max_freq(CpuMode::Auto, true), 300_000);
        // Ventana completa en Auto y Powersave: suelo = mínima real.
        assert_eq!(frequencies.min_freq(CpuMode::Auto), 100_000);
        assert_eq!(frequencies.min_freq(CpuMode::Powersave), 100_000);
        assert_eq!(frequencies.min_freq(CpuMode::Performance), 300_000);

        let even = Frequencies::parse("400000 100000 300000 200000").unwrap();
        assert_eq!(even.mid, 200_000);
        assert!(Frequencies::parse("bogus\n").is_none());
        assert_eq!(Frequencies::parse("100000 100000").unwrap().min, 100_000);
    }

    #[test]
    fn policy_writes_and_verifies_governor_and_frequency_window() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("scaling_available_frequencies"),
            "600000 1000000 1500000\n",
        )
        .unwrap();
        for name in ["scaling_governor", "scaling_min_freq", "scaling_max_freq"] {
            fs::write(dir.join(name), "0\n").unwrap();
        }

        assert!(apply_policy(CpuMode::Performance, false, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "performance"
        );
        // Performance: piso = techo = máximo (1500000).
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "1500000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1500000"
        );

        assert!(apply_policy(CpuMode::Powersave, false, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "conservative"
        );
        // Power Save: ventana dinámica: suelo = mínima real (600000) y
        // techo = primer disponible ≥ 1_200_000 (→ 1500000), no fijo.
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1500000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "600000"
        );

        // Auto (schedutil): ventana completa real 600000..=1500000.
        assert!(apply_policy(CpuMode::Auto, false, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "schedutil"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "600000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1500000"
        );
    }

    #[test]
    fn absent_sysfs_nodes_are_a_safe_noop() {
        let root = tempfile::tempdir().unwrap();
        assert!(!apply_policy(CpuMode::Auto, true, &root.path().join("missing")).unwrap());
        assert_eq!(
            apply_gpu_floors(CpuMode::Performance, false, &root.path().join("devfreq")),
            0
        );
    }

    #[test]
    fn gpu_floor_auto_in_game_uses_mid_performance_max_powersave_min() {
        let root = tempfile::tempdir().unwrap();
        let gpu = root.path().join("devfreq");
        let device = gpu.join("ffb0000.gpu");
        fs::create_dir_all(&device).unwrap();
        fs::write(
            device.join("available_frequencies"),
            "300000 500000 800000\n",
        )
        .unwrap();
        fs::write(device.join("min_freq"), "0\n").unwrap();

        // Auto-en-juego: suelo al nivel intermedio (500000, `mid`
        // de la lista devfreq), no al máximo; solo se escribe
        // `min_freq` (techo devfreq intacto).
        assert_eq!(
            apply_gpu_floor(CpuMode::Auto, false, &device),
            Some(500_000)
        );
        assert_eq!(
            read_optional(&device.join("min_freq")).unwrap().unwrap(),
            "500000"
        );
        assert_eq!(
            apply_gpu_floor(CpuMode::Performance, false, &device),
            Some(800_000)
        );
        assert_eq!(
            read_optional(&device.join("min_freq")).unwrap().unwrap(),
            "800000"
        );
        // Auto en idle/launcher: suelo relajado al mínimo (300000).
        assert_eq!(apply_gpu_floor(CpuMode::Auto, true, &device), Some(300_000));
        assert_eq!(
            read_optional(&device.join("min_freq")).unwrap().unwrap(),
            "300000"
        );
        assert_eq!(
            apply_gpu_floor(CpuMode::Powersave, false, &device),
            Some(300_000)
        );
        assert_eq!(
            read_optional(&device.join("min_freq")).unwrap().unwrap(),
            "300000"
        );
    }

    #[test]
    fn gpu_floor_mapping_auto_game_mid_and_idle_auto_min() {
        let frequencies = Frequencies::parse("200000 400000 600000 800000").unwrap();
        // En juego: Auto a `mid` (400000), Performance al máximo, Powersave al mínimo.
        assert_eq!(CpuMode::Auto.gpu_floor(&frequencies), frequencies.mid);
        assert_eq!(
            CpuMode::Performance.gpu_floor(&frequencies),
            frequencies.max
        );
        assert_eq!(CpuMode::Powersave.gpu_floor(&frequencies), frequencies.min);
        // Idle/launcher: solo el Auto se relaja al mínimo; el resto igual.
        assert_eq!(
            gpu_floor_for(CpuMode::Auto, true, &frequencies),
            frequencies.min
        );
        assert_eq!(
            gpu_floor_for(CpuMode::Auto, false, &frequencies),
            frequencies.mid
        );
        assert_eq!(
            gpu_floor_for(CpuMode::Performance, true, &frequencies),
            frequencies.max
        );
        assert_eq!(
            gpu_floor_for(CpuMode::Powersave, true, &frequencies),
            frequencies.min
        );
    }

    #[test]
    fn frequency_windows_match_nextui_game_and_powersave() {
        // Lista realista H700: 480000 (mínima) … 1512000 (máxima).
        let frequencies =
            Frequencies::parse("480000 816000 1104000 1200000 1416000 1512000").unwrap();
        // Auto-en-juego: ventana CPU completa [min..max] (sin cambio).
        assert_eq!(frequencies.min_freq(CpuMode::Auto), 480_000);
        assert_eq!(frequencies.max_freq(CpuMode::Auto, false), 1_512_000);
        // Auto idle/launcher: mismo suelo, techo fresco ≤ 1008000
        // (aquí la mayor disponible ≤ techo es 816000).
        assert_eq!(frequencies.max_freq(CpuMode::Auto, true), 816_000);
        assert_eq!(CpuMode::Auto.governor(), "schedutil");
        // Powersave: dinámica desde la mínima real hasta el primer
        // disponible ≥ 1200000 (aquí exactamente 1200000).
        assert_eq!(frequencies.min_freq(CpuMode::Powersave), 480_000);
        assert_eq!(frequencies.max_freq(CpuMode::Powersave, false), 1_200_000);
        assert_eq!(CpuMode::Powersave.governor(), "conservative");
        assert_eq!(CpuMode::Powersave.gpu_floor(&frequencies), frequencies.min);
        // Performance intacto: piso = techo = máxima, GPU al máximo.
        assert_eq!(frequencies.min_freq(CpuMode::Performance), 1_512_000);
        assert_eq!(frequencies.max_freq(CpuMode::Performance, false), 1_512_000);
        assert_eq!(
            CpuMode::Performance.gpu_floor(&frequencies),
            frequencies.max
        );
        // Auto-en-juego: suelo GPU `mid`; idle: mínimo.
        assert_eq!(CpuMode::Auto.gpu_floor(&frequencies), frequencies.mid);
        assert_eq!(
            gpu_floor_for(CpuMode::Auto, true, &frequencies),
            frequencies.min
        );
    }

    #[test]
    fn resolve_governor_falls_back_when_desired_unavailable() {
        let avail = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        // El deseado manda si está disponible (o no hay lista que consultar).
        assert_eq!(
            resolve_governor(CpuMode::Performance, &avail("performance schedutil")),
            "performance"
        );
        assert_eq!(resolve_governor(CpuMode::Performance, &[]), "performance");
        // Sin `performance` compilado (BaseOS: devuelve EINVAL al escribir):
        // cadena performance → schedutil → ondemand → interactive.
        assert_eq!(
            resolve_governor(CpuMode::Performance, &avail("schedutil ondemand powersave")),
            "schedutil"
        );
        assert_eq!(
            resolve_governor(CpuMode::Performance, &avail("ondemand conservative")),
            "ondemand"
        );
        assert_eq!(
            resolve_governor(CpuMode::Performance, &avail("interactive powersave")),
            "interactive"
        );
        assert_eq!(
            resolve_governor(CpuMode::Auto, &avail("ondemand conservative")),
            "ondemand"
        );
        assert_eq!(
            resolve_governor(CpuMode::Powersave, &avail("schedutil ondemand")),
            "schedutil"
        );
    }

    #[test]
    fn policy_without_performance_governor_writes_schedutil_and_raises_min_freq() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("scaling_available_frequencies"),
            "600000 1000000 1500000\n",
        )
        .unwrap();
        // Kernel sin `performance`: el modo Performance cae a schedutil…
        fs::write(
            dir.join("scaling_available_governors"),
            "schedutil ondemand powersave\n",
        )
        .unwrap();
        for name in ["scaling_governor", "scaling_min_freq", "scaling_max_freq"] {
            fs::write(dir.join(name), "0\n").unwrap();
        }

        assert!(apply_policy(CpuMode::Performance, false, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "schedutil"
        );
        // …pero eleva `scaling_min_freq` al máximo, como haría `performance`.
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "1500000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1500000"
        );
    }

    #[test]
    fn idle_window_uses_fresh_menu_ceiling_never_above_it() {
        // Fixture H700 con el escalón exacto de 1008000 disponible.
        let frequencies = Frequencies::parse("480000 816000 1008000 1200000 1512000").unwrap();
        assert_eq!(frequencies.min_freq(CpuMode::Auto), 480_000);
        assert_eq!(frequencies.idle_max_freq(), 1_008_000);
        assert_eq!(frequencies.max_freq(CpuMode::Auto, true), 1_008_000);
        assert!(frequencies.max_freq(CpuMode::Auto, true) <= IDLE_MAX_FREQ_KHZ);
        // Auto-en-juego NO cambia: ventana completa hasta la máxima.
        assert_eq!(frequencies.max_freq(CpuMode::Auto, false), 1_512_000);
        // Fallback documentado: ninguna ≤ techo -> la mínima real.
        let high_only = Frequencies::parse("1500000 1800000").unwrap();
        assert_eq!(high_only.idle_max_freq(), 1_500_000);
        assert_eq!(high_only.largest_at_most(1_008_000), 1_500_000);
    }

    #[test]
    fn policy_auto_idle_writes_fresh_ceiling_and_min_floor() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        // Sin 1008000 exacto: el techo idle baja a 1000000 (≤ 1008000).
        fs::write(
            dir.join("scaling_available_frequencies"),
            "480000 1000000 1512000\n",
        )
        .unwrap();
        for name in ["scaling_governor", "scaling_min_freq", "scaling_max_freq"] {
            fs::write(dir.join(name), "0\n").unwrap();
        }

        assert!(apply_policy(CpuMode::Auto, true, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "schedutil"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "480000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1000000"
        );
    }

    #[test]
    fn thermal_cap_resolves_to_largest_available_at_or_below_ceiling() {
        // Topes exactos presentes (RG34XX real).
        let exact = Frequencies::parse("480000 1200000 1320000 1512000").unwrap();
        assert_eq!(ThermalCap::Reduced1320.resolve_khz(&exact), 1_320_000);
        assert_eq!(ThermalCap::Reduced1200.resolve_khz(&exact), 1_200_000);
        assert_eq!(ThermalCap::Full.resolve_khz(&exact), 1_512_000);
        // Sin el tope exacto: baja a la disponible inmediata
        // inferior, nunca sube a la siguiente.
        let missing = Frequencies::parse("480000 1008000 1250000 1512000").unwrap();
        assert_eq!(ThermalCap::Reduced1320.resolve_khz(&missing), 1_250_000);
        assert_eq!(ThermalCap::Reduced1200.resolve_khz(&missing), 1_008_000);
        assert_eq!(ThermalCap::Reduced1320.limit_khz(), Some(1_320_000));
        assert_eq!(ThermalCap::Reduced1200.limit_khz(), Some(1_200_000));
        assert_eq!(ThermalCap::Full.limit_khz(), None);
    }

    #[test]
    fn thermal_guard_strict_edges_and_hysteresis() {
        let mut guard = ThermalGuard::new();
        assert_eq!(guard.cap(), ThermalCap::Full);
        // Bordes exactos no disparan (desigualdades estrictas).
        assert_eq!(guard.update(Some(56_000)), None);
        assert_eq!(guard.cap(), ThermalCap::Full);
        assert_eq!(guard.update(Some(60_000)), Some(ThermalCap::Reduced1320));
        // 60000 exacto desde Full cae en >56000 (<=60000 -> 1320);
        // repetir la misma zona no reescribe (sin transición).
        assert_eq!(guard.update(Some(60_000)), None);
        assert_eq!(guard.update(Some(59_999)), None);
        // 60001 baja a 1200.
        assert_eq!(guard.update(Some(60_001)), Some(ThermalCap::Reduced1200));
        assert_eq!(guard.update(Some(61_000)), None);
        // Histéresis: 55000 y 52000 estando capada NO restauran.
        assert_eq!(guard.update(Some(55_000)), None);
        assert_eq!(guard.cap(), ThermalCap::Reduced1200);
        assert_eq!(guard.update(Some(52_000)), None);
        assert_eq!(guard.cap(), ThermalCap::Reduced1200);
        // Solo <52000 restaura el máximo.
        assert_eq!(guard.update(Some(51_999)), Some(ThermalCap::Full));
        assert_eq!(guard.update(Some(40_000)), None);
        // 56001 capa a 1320; entre 52000 y 56000 no hay cambio.
        assert_eq!(guard.update(Some(56_001)), Some(ThermalCap::Reduced1320));
        assert_eq!(guard.update(Some(53_000)), None);
        assert_eq!(guard.cap(), ThermalCap::Reduced1320);
        // Lectura inválida: sin transición ni cambio de estado.
        assert_eq!(guard.update(None), None);
        assert_eq!(guard.cap(), ThermalCap::Reduced1320);
        // Reset (salir de Auto): vuelve a Full sin escritura.
        guard.reset();
        assert_eq!(guard.cap(), ThermalCap::Full);
    }

    #[test]
    fn thermal_guard_jumps_straight_from_full_to_1200_and_none_is_noop() {
        let mut guard = ThermalGuard::new();
        assert_eq!(guard.update(None), None);
        assert_eq!(guard.cap(), ThermalCap::Full);
        assert_eq!(guard.update(Some(75_000)), Some(ThermalCap::Reduced1200));
        // Desde 1200, volver a la banda 56-60 sube a 1320.
        assert_eq!(guard.update(Some(57_000)), Some(ThermalCap::Reduced1320));
        assert_eq!(guard.update(Some(51_999)), Some(ThermalCap::Full));
    }

    #[test]
    fn thermal_parse_accepts_millicelsius_and_rejects_garbage() {
        assert_eq!(parse_thermal_millicelsius("52340\n"), Some(52_340));
        assert_eq!(parse_thermal_millicelsius("  61234  "), Some(61_234));
        assert_eq!(parse_thermal_millicelsius(""), None);
        assert_eq!(parse_thermal_millicelsius("basura\n"), None);
        assert_eq!(parse_thermal_millicelsius("52340.5\n"), None);
    }

    #[test]
    fn soc_temp_is_max_of_readable_zones_or_none() {
        let root = tempfile::tempdir().unwrap();
        let zone0 = root.path().join("zone0");
        let zone1 = root.path().join("zone1");
        let missing = root.path().join("missing");
        fs::write(&zone0, "52340\n").unwrap();
        fs::write(&zone1, "61234\n").unwrap();
        assert_eq!(read_soc_temp_from_paths(&[&zone0, &zone1]), Some(61_234));
        // Una zona basura no invalida la otra legible.
        fs::write(&zone1, "bogus\n").unwrap();
        assert_eq!(read_soc_temp_from_paths(&[&zone0, &zone1]), Some(52_340));
        assert_eq!(read_soc_temp_from_paths(&[&missing, &zone1]), None);
        assert_eq!(read_soc_temp_from_paths(&[]), None);
    }

    #[test]
    fn set_scaling_max_freq_in_writes_only_max_freq() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("scaling_governor"), "schedutil\n").unwrap();
        fs::write(dir.join("scaling_min_freq"), "480000\n").unwrap();
        fs::write(dir.join("scaling_max_freq"), "1512000\n").unwrap();

        assert!(set_scaling_max_freq_in(1_320_000, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1320000"
        );
        // Gobernador y suelo intactos: solo se toca el techo.
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "schedutil"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "480000"
        );
        // Dir ausente: no-op seguro.
        assert!(!set_scaling_max_freq_in(1_200_000, &root.path().join("missing")).unwrap());
    }

    #[test]
    fn set_scaling_min_freq_in_writes_only_min_freq_in_both_routes() {
        // Dos dirs tempdir simulan las dos rutas reales (policy0 y
        // cpu0/cpufreq) que recorre `set_scaling_min_freq`.
        let root = tempfile::tempdir().unwrap();
        for route in ["policy0", "cpu0"] {
            let dir = root.path().join(route);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("scaling_governor"), "schedutil\n").unwrap();
            fs::write(dir.join("scaling_min_freq"), "480000\n").unwrap();
            fs::write(dir.join("scaling_max_freq"), "1512000\n").unwrap();

            assert!(set_scaling_min_freq_in(1_104_000, &dir).unwrap());
            assert_eq!(
                read_optional(&dir.join("scaling_min_freq"))
                    .unwrap()
                    .unwrap(),
                "1104000"
            );
            // Gobernador y techo intactos: solo se toca el suelo.
            assert_eq!(
                read_optional(&dir.join("scaling_governor"))
                    .unwrap()
                    .unwrap(),
                "schedutil"
            );
            assert_eq!(
                read_optional(&dir.join("scaling_max_freq"))
                    .unwrap()
                    .unwrap(),
                "1512000"
            );
        }
        // Dir ausente: no-op seguro.
        assert!(!set_scaling_min_freq_in(480_000, &root.path().join("missing")).unwrap());
    }

    #[test]
    fn startup_boost_floor_and_restore_use_real_frequencies_and_touch_only_min() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("scaling_available_frequencies"),
            "480000 816000 1008000 1200000 1416000 1512000\n",
        )
        .unwrap();
        fs::write(dir.join("scaling_governor"), "schedutil\n").unwrap();
        fs::write(dir.join("scaling_min_freq"), "480000\n").unwrap();
        fs::write(dir.join("scaling_max_freq"), "1512000\n").unwrap();

        // Boost: suelo = máxima REAL (1512000), nada más cambia.
        assert!(apply_startup_boost_floor_in(&dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "1512000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "schedutil"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1512000"
        );
        // Restore: suelo = mínima REAL (480000).
        assert!(restore_scaling_min_freq_in(&dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "480000"
        );
        // Dir ausente: ambas son no-op seguro.
        let missing = root.path().join("missing");
        assert!(!apply_startup_boost_floor_in(&missing).unwrap());
        assert!(!restore_scaling_min_freq_in(&missing).unwrap());
    }

    #[test]
    fn window_write_order_picks_safe_order_for_real_transitions() {
        // Reposo (480000..1008000) -> Performance (1512000..1512000):
        // el suelo nuevo supera al techo vigente: primero el techo o
        // el kernel devuelve EINVAL (el bug real en device).
        assert_eq!(
            window_write_order(Some(480_000), Some(1_008_000), 1_512_000, 1_512_000),
            WindowWriteOrder::MaxFirst
        );
        // Performance (1512000..1512000) -> Reposo (480000..1008000):
        // el techo nuevo queda bajo el suelo vigente: primero el suelo.
        assert_eq!(
            window_write_order(Some(1_512_000), Some(1_512_000), 480_000, 1_008_000),
            WindowWriteOrder::MinFirst
        );
        // Reposo (480000..1008000) -> Auto en juego (480000..1512000):
        // la ventana deseada contiene a la vigente: orden habitual.
        assert_eq!(
            window_write_order(Some(480_000), Some(1_008_000), 480_000, 1_512_000),
            WindowWriteOrder::MinFirst
        );
        // Borde exacto: new_min == cur_max sigue siendo ventana válida
        // (min <= max), no hace falta invertir el orden.
        assert_eq!(
            window_write_order(Some(480_000), Some(1_512_000), 1_512_000, 1_512_000),
            WindowWriteOrder::MinFirst
        );
        // Ventana desconocida (nodo ausente/basura): orden habitual.
        assert_eq!(
            window_write_order(None, None, 1_512_000, 1_512_000),
            WindowWriteOrder::MinFirst
        );
        assert_eq!(
            window_write_order(Some(480_000), None, 1_512_000, 1_512_000),
            WindowWriteOrder::MinFirst
        );
    }

    #[test]
    fn policy_applies_real_window_transitions_from_idle_and_back() {
        // Réplica sysfs de la RG34XX: reposo fresco del launcher
        // (480000..1008000) con `schedutil`, como queda tras salir de
        // una sesión por la guardia `CpuGovernor`.
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("scaling_available_frequencies"),
            "480000 816000 1008000 1200000 1416000 1512000\n",
        )
        .unwrap();
        fs::write(dir.join("scaling_governor"), "schedutil\n").unwrap();
        fs::write(dir.join("scaling_min_freq"), "480000\n").unwrap();
        fs::write(dir.join("scaling_max_freq"), "1008000\n").unwrap();

        // Reposo -> Performance: ventana clavada a la máxima real. Con
        // el orden antiguo (min primero) el kernel rechazaba el suelo
        // 1512000 contra el techo vigente 1008000 con EINVAL y la
        // sesión PS se quedaba a 1008 MHz.
        assert!(apply_policy(CpuMode::Performance, false, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "performance"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "1512000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1512000"
        );

        // Performance -> Reposo (al salir de la partida): suelo a la
        // mínima real y techo fresco de menú ≤ 1008000.
        assert!(apply_policy(CpuMode::Auto, true, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "schedutil"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "480000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1008000"
        );

        // Reposo -> Auto en juego: ventana completa hasta la máxima.
        assert!(apply_policy(CpuMode::Auto, false, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "480000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1512000"
        );
    }

    #[test]
    fn startup_boost_floor_raises_ceiling_first_when_below_boost_floor() {
        // Techo vigente por debajo del suelo del boost (reposo a
        // 1008000): sin elevar antes el techo, fijar el suelo a
        // 1512000 devolvería EINVAL en el kernel real.
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("scaling_available_frequencies"),
            "480000 816000 1008000 1200000 1416000 1512000\n",
        )
        .unwrap();
        fs::write(dir.join("scaling_governor"), "schedutil\n").unwrap();
        fs::write(dir.join("scaling_min_freq"), "480000\n").unwrap();
        fs::write(dir.join("scaling_max_freq"), "1008000\n").unwrap();

        assert!(apply_startup_boost_floor_in(&dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "1512000"
        );
        // El techo se elevó primero a la máxima real; el gobernador
        // queda intacto.
        assert_eq!(
            read_optional(&dir.join("scaling_max_freq"))
                .unwrap()
                .unwrap(),
            "1512000"
        );
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "schedutil"
        );
        // El restore devuelve solo el suelo a la mínima real.
        assert!(restore_scaling_min_freq_in(&dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_min_freq"))
                .unwrap()
                .unwrap(),
            "480000"
        );
    }

    #[test]
    fn failed_verification_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("policy0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("scaling_governor"), "powersave\n").unwrap();
        let error = verify_policy(CpuMode::Performance, "performance", &dir, 100_000, "200000")
            .unwrap_err();
        assert!(error.to_string().contains("expected 'performance'"));
    }
}
