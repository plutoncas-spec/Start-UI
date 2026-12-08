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

    fn gpu_floor_is_min(self) -> bool {
        matches!(self, Self::Powersave)
    }
}

/// Piso H700 real (480 kHz); no se usa en Auto/Powersave (nada que no alcance).
const H700_MIN_FREQ: u32 = 480_000;
/// `Auto` (schedutil): `scaling_min_freq` ≥ éste para no caer en picos de frame
/// (NES/SNES a velocidad completa); sube solo cuando haga falta, `max=1512000`.
const AUTO_MIN_FREQ_PREFERRED: u32 = 1_104_000;
/// `Power Save`: techo/`scaling_min_freq` equilibrado que SÍ alcanza NES/SNES
/// sin lag (no `480000` que frena SNES); elevado para que Snes9x no se quede corto.
const POWERSAVE_FREQ_PREFERRED: u32 = 1_200_000;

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

    /// `scaling_min_freq` por modo.
    fn min_freq(&self, mode: CpuMode) -> u32 {
        match mode {
            // `Performance`: piso = techo = máximo H700.
            CpuMode::Performance => self.max,
            // `Powersave`: fijo/equilibrado `POWERSAVE_FREQ_PREFERRED`.
            CpuMode::Powersave => self.floor(POWERSAVE_FREQ_PREFERRED),
            // `Auto` (schedutil): piso suficiente, sin `480000`.
            CpuMode::Auto => self.floor(AUTO_MIN_FREQ_PREFERRED).max(H700_MIN_FREQ),
        }
    }

    /// `scaling_max_freq` por modo.
    fn max_freq(&self, mode: CpuMode) -> u32 {
        match mode {
            CpuMode::Performance => self.max,
            // `Powersave`: mismo techo que piso → frecuencia fija/equilibrada.
            CpuMode::Powersave => self.floor(POWERSAVE_FREQ_PREFERRED),
            CpuMode::Auto => self.max,
        }
    }
}

/// Aplica un modo a todos los nodos H700 disponibles. Nunca falla por nodos
/// ausentes; sí informa de escrituras que no se pueden verificar.
pub fn apply(mode: CpuMode) -> io::Result<()> {
    let policy0 = apply_policy(mode, Path::new(POLICY0))?;
    let cpu0 = apply_policy(mode, Path::new(CPU0))?;
    let gpu = apply_gpu_floors(mode, Path::new(DEVFREQ));
    if !policy0 && !cpu0 && gpu == 0 {
        log::debug!(
            "governor: no H700 cpufreq/devfreq nodes for {}; nothing to apply",
            mode.as_str()
        );
    }
    Ok(())
}

fn apply_policy(mode: CpuMode, dir: &Path) -> io::Result<bool> {
    let frequencies_path = dir.join("scaling_available_frequencies");
    let text = match fs::read_to_string(&frequencies_path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let Some(frequencies) = Frequencies::parse(&text) else {
        return Ok(false);
    };
    let min = frequencies.min_freq(mode);
    let max = frequencies.max_freq(mode);
    let min_s = min.to_string();
    let max_s = max.to_string();
    // Gobernador realmente disponible (el deseado puede no estar
    // compilado en el kernel de BaseOS: escribirlo devuelve EINVAL, el
    // `os error 22` que se veía al aplicar Performance). `Performance`
    // además ya eleva `scaling_min_freq` al máximo en `min_freq`, lo que
    // compensa el fallback a schedutil/ondemand durante la sesión.
    let governor = resolve_governor(mode, &available_governors(dir));
    write_optional(&dir.join("scaling_governor"), &governor)?;
    write_optional(&dir.join("scaling_min_freq"), &min_s)?;
    write_optional(&dir.join("scaling_max_freq"), &max_s)?;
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

fn apply_gpu_floors(mode: CpuMode, root: &Path) -> usize {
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
        if let Some(floor) = apply_gpu_floor(mode, &dir) {
            applied += 1;
            log::debug!("governor: {} min_freq={floor}", dir.display());
        }
    }
    applied
}

fn apply_gpu_floor(mode: CpuMode, dir: &Path) -> Option<u32> {
    let text = fs::read_to_string(dir.join("available_frequencies")).ok()?;
    let frequencies = Frequencies::parse(&text)?;
    let floor = if mode.gpu_floor_is_min() {
        frequencies.min
    } else {
        frequencies.max
    };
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
        // Powersave en rango pequeño sin 936000 disponible → máximo; Auto→máximo.
        assert_eq!(frequencies.max_freq(CpuMode::Powersave), 300_000);
        assert_eq!(frequencies.max_freq(CpuMode::Auto), 300_000);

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

        assert!(apply_policy(CpuMode::Performance, &dir).unwrap());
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

        assert!(apply_policy(CpuMode::Powersave, &dir).unwrap());
        assert_eq!(
            read_optional(&dir.join("scaling_governor"))
                .unwrap()
                .unwrap(),
            "conservative"
        );
        // Power Save con piso=techo=1_200_000 (sube al primer disponible ≥ 1.2M → 1500000).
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
            "1500000"
        );
    }

    #[test]
    fn absent_sysfs_nodes_are_a_safe_noop() {
        let root = tempfile::tempdir().unwrap();
        assert!(!apply_policy(CpuMode::Auto, &root.path().join("missing")).unwrap());
        assert_eq!(
            apply_gpu_floors(CpuMode::Performance, &root.path().join("devfreq")),
            0
        );
    }

    #[test]
    fn gpu_floor_pins_max_or_min_like_nextui() {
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

        assert_eq!(
            apply_gpu_floor(CpuMode::Performance, &device),
            Some(800_000)
        );
        assert_eq!(
            read_optional(&device.join("min_freq")).unwrap().unwrap(),
            "800000"
        );
        assert_eq!(apply_gpu_floor(CpuMode::Powersave, &device), Some(300_000));
        assert_eq!(
            read_optional(&device.join("min_freq")).unwrap().unwrap(),
            "300000"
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

        assert!(apply_policy(CpuMode::Performance, &dir).unwrap());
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
