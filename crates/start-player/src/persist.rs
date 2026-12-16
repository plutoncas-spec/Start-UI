//! SRAM y save states con escrituras atómicas y miniaturas PNG.
//!
//! Las rutas siguen la convención de Start-UI:
//! `Saves/<Sistema>/<NombreSinExtension>.sav` y
//! `States/<Sistema>/<juego>.state[1..9]`.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use start_core::{state_thumb_size, SRAM_EXT};

use crate::video::thumbnail_rgb;

/// Extensión canónica de la SRAM: única definición en `start-core`.
pub const SAVE_EXT: &str = SRAM_EXT;
/// Extensión del RTC del core (`<juego>.rtc`), hermano del `.sav`.
pub const RTC_EXT: &str = "rtc";
/// Extensión histórica `.srm`, migrada automáticamente a `.sav`.
pub const LEGACY_SRAM_EXT: &str = "srm";
/// Doble extensión histórica (`Pokemon.gba.sav`), migrada a `Pokemon.sav`.
pub const LEGACY_SAVE_EXT: &str = "sav";
pub const STATE_EXT: &str = "state";
pub const MAX_SLOTS: u8 = 9;
/// Miniaturas antiguas fijas a 3:2; ya no se escriben, pero se siguen
/// reconociendo para mostrarlas ajustadas hasta que el slot se vuelva a guardar.
pub const LEGACY_THUMB_W: u32 = 96;
pub const LEGACY_THUMB_H: u32 = 64;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn remount_rw(path: &Path) {
    // En RG34XX la SD puede caer a RO por errores FAT; intento best-effort.
    let target = if path.starts_with("/mnt/sdcard") {
        "/mnt/sdcard"
    } else {
        return;
    };
    let _ = std::process::Command::new("mount")
        .args(["-o", "remount,rw", "/dev/mmcblk0p7", target])
        .status();
}

fn remount_sdcard_rw() {
    let _ = std::process::Command::new("mount")
        .args(["-o", "remount,rw", "/dev/mmcblk0p7", "/mnt/sdcard"])
        .status();
}

fn is_ro_fs(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(30))
}

pub(crate) fn sync_dir(dir: &Path) {
    // `sync_resume_dirs` lista siempre `Saves/<TAG>` (el padre real de
    // la `.sav`), pero una pasada sin SRAM escrita (core sin
    // `MEMORY_SAVE_RAM` válida) nunca creó ese directorio y el
    // `File::open` de abajo caía en ENOENT con aviso. Crearlo aquí
    // deja el sync real sobre un directorio ya existente y listo para
    // la futura `.sav`; el único error ignorado es el ya-existe de
    // una creación concurrente, porque el directorio queda usable.
    if !dir.exists() {
        match fs::create_dir_all(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                eprintln!(
                    "start-player: persist create_dir_all failed dir={}: {error}",
                    dir.display()
                );
                return;
            }
        }
    }
    match File::open(dir).and_then(|d| d.sync_all()) {
        Ok(()) => {}
        Err(error) => eprintln!(
            "start-player: persist sync_all failed dir={}: {error}",
            dir.display()
        ),
    }
}

/// Directorios distintos, en orden de primera aparición, a sincronizar una
/// sola vez al final de un guardado (`.sav`, estado/miniatura y marcadores
/// viven en directorios distintos; cada uno necesita exactamente un
/// `sync_dir`, nunca uno por archivo).
pub(crate) fn distinct_dirs(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if !out.iter().any(|seen| seen == dir) {
            out.push(dir.clone());
        }
    }
    out
}

fn should_retry_write(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5) | Some(30) | Some(22)) // EIO, EROFS, EINVAL
}

/// Reintento de una escritura atómica. El destino anterior **nunca** se borra:
/// si el segundo intento falla, el guardado válido sigue en su sitio.
fn retry_atomic_write<F>(
    path: &Path,
    data: &[u8],
    error: &io::Error,
    write_once: F,
) -> io::Result<()>
where
    F: Fn(&Path, &[u8]) -> io::Result<()>,
{
    eprintln!(
        "start-player: persist write failed path={} err={} os={:?}; retrying after remount",
        path.display(),
        error,
        error.raw_os_error()
    );
    if error.raw_os_error() == Some(30) {
        remount_rw(path);
    }
    let _ = fs::remove_file(tmp_path_for(path));
    if let Some(parent) = path.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            eprintln!(
                "start-player: persist create_dir_all failed dir={}: {error}",
                parent.display()
            );
        }
    }
    match write_once(path, data) {
        Ok(()) => {
            eprintln!(
                "start-player: persist retry succeeded path={}; previous save preserved",
                path.display()
            );
            Ok(())
        }
        Err(second) => {
            eprintln!(
                "start-player: persist retry failed path={}: {second}; previous save left untouched",
                path.display()
            );
            Err(second)
        }
    }
}

/// Escribe `data` en `path` con `.tmp` + `fsync` + `rename`, sin dejar archivos rotos.
/// Crea directorio padre si falta. Reintenta una vez ante EROFS/EIO/EINVAL (FAT corrupto/RO)
/// sin eliminar nunca el archivo destino previo.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    match atomic_write_once(path, data) {
        Err(e) if should_retry_write(&e) => retry_atomic_write(path, data, &e, atomic_write_once),
        other => other,
    }
}

/// Como [`atomic_write`] pero el flush del archivo es `sync_data`
/// (solo los datos de **este** archivo, nunca un `sync` global de toda
/// la tarjeta). Es el que usan el auto-resume `.state` y la SRAM `.sav`:
/// vaciar toda la SD tras cada guardado congelaba la salida ~1 s.
pub fn atomic_write_data(path: &Path, data: &[u8]) -> io::Result<()> {
    match atomic_write_data_once(path, data) {
        Err(e) if should_retry_write(&e) => {
            retry_atomic_write(path, data, &e, atomic_write_data_once)
        }
        other => other,
    }
}

/// Como [`atomic_write_data`] (temporal + `sync_data` + `rename`) pero SIN
/// sincronizar el directorio padre: lo difiere al sync_dir único final del
/// guardado completo (ver `Store::sync_resume_dirs`). La atomicidad por
/// archivo no cambia; solo se pospone el flush del directorio.
pub(crate) fn atomic_write_data_deferred(path: &Path, data: &[u8]) -> io::Result<()> {
    match atomic_write_data_deferred_once(path, data) {
        Err(e) if should_retry_write(&e) => {
            retry_atomic_write(path, data, &e, atomic_write_data_deferred_once)
        }
        other => other,
    }
}

fn tmp_path_for(path: &Path) -> PathBuf {
    // Sufijo de secuencia monotónico: dos guardados solapados (p. ej. el
    // worker de salida y otro inmediato) nunca comparten el mismo `.tmp`.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "save".to_owned());
    path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()))
}

fn atomic_write_once(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, false, true)
}

fn atomic_write_data_once(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, true, true)
}

fn atomic_write_data_deferred_once(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, true, false)
}

fn atomic_write_inner(
    path: &Path,
    data: &[u8],
    data_only: bool,
    sync_parent: bool,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path_for(path);
    {
        let mut file = File::create(&tmp)?;
        file.write_all(data)?;
        if data_only {
            file.sync_data()?;
        } else {
            file.sync_all()?;
        }
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if sync_parent {
        if let Some(parent) = path.parent() {
            sync_dir(parent);
        }
    }
    Ok(())
}

/// Convierte un nombre de sistema/juego en un componente de ruta seguro.
pub fn safe_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "game".to_owned()
    } else {
        clean
    }
}

/// Componente de ruta para `Saves/`: conserva espacios y puntos del nombre sin
/// extensión, pero elimina separadores y caracteres inválidos en FAT.
/// `safe_name()` sigue usándose para `States/` y no cambia `resume.state`.
pub fn save_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            ch if ch.is_control() => out.push('_'),
            ch => out.push(ch),
        }
    }
    let trimmed = out.trim().trim_end_matches('.');
    let leading_dots = trimmed.chars().take_while(|&c| c == '.').count();
    let core = &trimmed[leading_dots..];
    if core.is_empty() {
        "game".to_owned()
    } else {
        format!("{}{}", "_".repeat(leading_dots), core)
    }
}

/// Almacén de partidas de un juego dentro de la tarjeta SD.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    /// Nombre seguro histórico para `States/` (no tocar: `resume.state`).
    system: String,
    stem: String,
    /// Nombre canónico para `Saves/`: conserva espacios del nombre del juego.
    sram_system: String,
    sram_stem: String,
}

impl Store {
    /// Nombre seguro del juego (componente para rutas de captura).
    pub fn stem(&self) -> &str {
        &self.stem
    }

    pub fn new(root: impl AsRef<Path>, system: &str, stem: &str) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            system: safe_name(system),
            stem: safe_name(stem),
            sram_system: save_name(system),
            sram_stem: save_name(stem),
        }
    }

    pub fn controls_path(root: impl AsRef<Path>, system: &str) -> PathBuf {
        root.as_ref()
            .join(".system")
            .join("h700")
            .join("controls")
            .join(format!("{}.toml", safe_name(system)))
    }

    pub fn load_controls(root: impl AsRef<Path>, system: &str) -> [start_core::input::Button; 14] {
        use start_core::input::Button;
        let defaults = [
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
        ];
        let path = Self::controls_path(root, system);
        let Ok(text) = fs::read_to_string(path) else {
            return defaults;
        };
        let mut out = defaults;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim().trim_matches('"');
            let logical = match v {
                "A" => Button::A,
                "B" => Button::B,
                "X" => Button::X,
                "Y" => Button::Y,
                "L1" => Button::L1,
                "R1" => Button::R1,
                "L2" => Button::L2,
                "R2" => Button::R2,
                "Start" => Button::Start,
                "Select" => Button::Select,
                "Up" => Button::Up,
                "Down" => Button::Down,
                "Left" => Button::Left,
                "Right" => Button::Right,
                _ => continue,
            };
            let idx = match k {
                "A" => 0,
                "B" => 1,
                "X" => 2,
                "Y" => 3,
                "L1" => 4,
                "R1" => 5,
                "L2" => 6,
                "R2" => 7,
                "Start" => 8,
                "Select" => 9,
                "Up" => 10,
                "Down" => 11,
                "Left" => 12,
                "Right" => 13,
                _ => continue,
            };
            out[idx] = logical;
        }
        out
    }

    pub fn save_controls(
        root: impl AsRef<Path>,
        system: &str,
        mappings: &[start_core::input::Button; 14],
    ) -> io::Result<()> {
        use start_core::input::Button;
        let names = [
            "A", "B", "X", "Y", "L1", "R1", "L2", "R2", "Start", "Select", "Up", "Down", "Left",
            "Right",
        ];
        let to_name = |b: Button| match b {
            Button::A => "A",
            Button::B => "B",
            Button::X => "X",
            Button::Y => "Y",
            Button::L1 => "L1",
            Button::R1 => "R1",
            Button::L2 => "L2",
            Button::R2 => "R2",
            Button::Start => "Start",
            Button::Select => "Select",
            Button::Up => "Up",
            Button::Down => "Down",
            Button::Left => "Left",
            Button::Right => "Right",
            _ => "A",
        };
        let mut out = String::new();
        for (i, name) in names.iter().enumerate() {
            out.push_str(&format!("{name} = \"{}\"\n", to_name(mappings[i])));
        }
        atomic_write(&Self::controls_path(root, system), out.as_bytes())
    }

    /// Ruta canónica de `resume.state` (slot 0) para un sistema/ROM.
    pub fn resume_state_path(root: impl AsRef<Path>, system: &str, rom: &Path) -> PathBuf {
        start_core::resume_state_path(root, system, rom)
    }

    /// Indica si existe `resume.state` válido (>0 bytes) para ese sistema/ROM.
    pub fn has_resume(root: impl AsRef<Path>, system: &str, rom: &Path) -> bool {
        let path = Self::resume_state_path(root, system, rom);
        fs::metadata(path)
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
    }

    /// Borra solo el `resume.state` (slot 0) y su thumbnail. Conserva `.sav` y slots 1..=9.
    pub fn clear_resume(&self) -> io::Result<()> {
        for path in [self.state_path(0), self.thumb_path(0)] {
            match fs::remove_file(&path) {
                Ok(()) => {
                    if let Some(dir) = path.parent() {
                        sync_dir(dir);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    if is_ro_fs(&e) {
                        remount_sdcard_rw();
                        match fs::remove_file(&path) {
                            Ok(()) => {
                                if let Some(dir) = path.parent() {
                                    sync_dir(dir);
                                }
                            }
                            Err(e2) if e2.kind() == io::ErrorKind::NotFound => {}
                            Err(e2) => return Err(e2),
                        }
                    } else {
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    }

    /// Versión estática: borra solo slot 0 state+thumb usando la ruta canónica.
    pub fn clear_resume_for(root: impl AsRef<Path>, system: &str, rom: &Path) -> io::Result<()> {
        let stem = rom
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "game".to_owned());
        Self::new(root, system, &stem).clear_resume()
    }

    /// Ruta canónica: `Saves/<SISTEMA>/<NombreSinExtension>.sav`.
    pub fn sram_path(&self) -> PathBuf {
        self.save_dir()
            .join(format!("{}.{}", self.sram_stem, SAVE_EXT))
    }

    fn saves_root(&self) -> PathBuf {
        self.root.join("Saves")
    }

    fn save_dir(&self) -> PathBuf {
        self.saves_root().join(&self.sram_system)
    }

    /// `.srm` con el sanitizado antiguo (guiones bajos), para no perder partidas
    /// creadas antes de conservar los espacios en el nombre.
    fn legacy_sram_path(&self) -> PathBuf {
        self.saves_root()
            .join(&self.system)
            .join(format!("{}.{}", self.stem, LEGACY_SRAM_EXT))
    }

    /// Si no existe `<NombreSinExtension>.sav`, copia el guardado histórico más
    /// reciente (`.srm` o `.<ext>.sav`) a la ruta canónica antes de iniciar el
    /// núcleo. El archivo canónico válido nunca se sobrescribe.
    pub fn migrate_legacy_sram(&self, rom: &Path) -> io::Result<Option<PathBuf>> {
        let target = self.sram_path();
        if fs::metadata(&target)
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
        {
            return Ok(None);
        }

        let file_name = rom
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{}.rom", self.sram_stem));
        let file_stem = rom
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.sram_stem.clone());
        let extension = rom.extension().map(|s| s.to_string_lossy().into_owned());

        let system_dir = self.save_dir();
        let root_dir = self.saves_root();
        let mut candidates: Vec<PathBuf> = vec![self.legacy_sram_path()];
        let mut add = |dir: &Path, name: String| {
            let path = dir.join(name);
            if !candidates.iter().any(|p| p == &path) {
                candidates.push(path);
            }
        };

        for ext in [LEGACY_SRAM_EXT, LEGACY_SAVE_EXT] {
            add(&system_dir, format!("{}.{}", self.sram_stem, ext));
            add(&system_dir, format!("{}.{}", save_name(&file_stem), ext));
            add(&system_dir, format!("{}.{}", save_name(&file_name), ext));
            add(&system_dir, format!("{}.{}", self.stem, ext));
            add(&system_dir, format!("{}.{}", safe_name(&file_name), ext));
            add(&root_dir, format!("{}.{}", self.sram_stem, ext));
            add(&root_dir, format!("{}.{}", save_name(&file_stem), ext));
            add(&root_dir, format!("{}.{}", save_name(&file_name), ext));
            add(&root_dir, format!("{}.{}", self.stem, ext));
            add(&root_dir, format!("{}.{}", safe_name(&file_name), ext));
        }
        if let Some(ext) = extension {
            let rom_ext = save_name(&ext);
            for stem in [
                self.stem.clone(),
                save_name(&file_stem),
                save_name(&file_name),
            ] {
                add(
                    &system_dir,
                    format!("{}.{}.{}", stem, rom_ext, LEGACY_SAVE_EXT),
                );
                add(
                    &root_dir,
                    format!("{}.{}.{}", stem, rom_ext, LEGACY_SAVE_EXT),
                );
            }
        }

        // Si conviven varias copias antiguas, se conserva la más reciente.
        let mut best: Option<(std::time::SystemTime, PathBuf, Vec<u8>)> = None;
        for source in candidates {
            let Some(data) = read_file(&source) else {
                continue;
            };
            let modified = fs::metadata(&source)
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let newer = best.as_ref().is_none_or(|(when, _, _)| modified > *when);
            if newer {
                best = Some((modified, source, data));
            }
        }

        let Some((_, source, data)) = best else {
            return Ok(None);
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write(&target, &data)?;
        Ok(Some(source))
    }

    /// Slot 0 es `resume.state`; los numerados van de 1 a 9.
    pub fn state_path(&self, slot: u8) -> PathBuf {
        let suffix = if slot == 0 {
            String::new()
        } else {
            slot.to_string()
        };
        self.root
            .join("States")
            .join(&self.system)
            .join(format!("{}.{}{}", self.stem, STATE_EXT, suffix))
    }

    /// Miniatura asociada a un `.state`; se usa para el visor del Menú In-Game.
    pub fn thumb_path(&self, slot: u8) -> PathBuf {
        self.state_path(slot).with_extension("thumb.png")
    }

    /// Ruta del RTC (`<juego>.rtc`), junto a la SRAM.
    pub fn rtc_path(&self) -> PathBuf {
        self.save_dir()
            .join(format!("{}.{}", self.sram_stem, RTC_EXT))
    }

    pub fn load_sram(&self) -> Option<Vec<u8>> {
        read_file(&self.sram_path())
    }

    pub fn load_rtc(&self) -> Option<Vec<u8>> {
        read_file(&self.rtc_path())
    }

    pub fn save_rtc(&self, data: &[u8]) -> io::Result<()> {
        atomic_write_data(&self.rtc_path(), data)
    }

    /// Como [`Store::save_rtc`] pero difiriendo el `sync_dir` (ver
    /// [`Store::save_sram_deferred_dir_sync`]).
    pub(crate) fn save_rtc_deferred_dir_sync(&self, data: &[u8]) -> io::Result<()> {
        atomic_write_data_deferred(&self.rtc_path(), data)
    }

    pub fn save_sram(&self, data: &[u8]) -> io::Result<()> {
        // Solo `sync_data` de este archivo (ver `atomic_write_data`).
        atomic_write_data(&self.sram_path(), data)
    }

    /// Como [`Store::save_sram`] pero sin `sync_dir` inmediato: el caller
    /// sincroniza todos los directorios una sola vez al final del guardado
    /// completo con [`Store::sync_resume_dirs`].
    pub(crate) fn save_sram_deferred_dir_sync(&self, data: &[u8]) -> io::Result<()> {
        atomic_write_data_deferred(&self.sram_path(), data)
    }

    pub fn load_state(&self, slot: u8) -> Option<Vec<u8>> {
        read_file(&self.state_path(slot))
    }

    pub fn save_state(&self, slot: u8, state: &[u8]) -> io::Result<()> {
        // Solo `sync_data` de este archivo (ver `atomic_write_data`).
        atomic_write_data(&self.state_path(slot), state)
    }

    /// Como [`Store::save_state`] pero difiriendo el `sync_dir` al final
    /// único del guardado completo (ver [`Store::sync_resume_dirs`]).
    pub(crate) fn save_state_deferred_dir_sync(&self, slot: u8, state: &[u8]) -> io::Result<()> {
        atomic_write_data_deferred(&self.state_path(slot), state)
    }

    /// Sincroniza UNA vez cada directorio afectado por un guardado de
    /// resume: el de la SRAM (`.sav`), el del estado/miniatura
    /// (`resume.state` + `.thumb.png`, el mismo) y, si se indica, el de
    /// los marcadores de auto-resume (`.system/h700/`). Es el sync_dir
    /// final único que sustituye a un flush de directorio por archivo.
    pub(crate) fn sync_resume_dirs(&self, marker_dir: Option<&Path>) {
        let mut dirs = vec![self.save_dir()];
        if let Some(state_dir) = self.state_path(0).parent() {
            dirs.push(state_dir.to_path_buf());
        }
        if let Some(marker_dir) = marker_dir {
            dirs.push(marker_dir.to_path_buf());
        }
        for dir in distinct_dirs(&dirs) {
            sync_dir(&dir);
        }
    }

    /// Guarda el estado y una miniatura PNG del último frame limpio del core.
    ///
    /// El PNG se escribe directamente al tamaño interior del visor del sistema,
    /// usando el aspecto nativo de la consola: así el visor hace blit 1:1, sin
    /// estirar ni aplicar un segundo escalado `nearest`.
    pub fn save_state_with_thumb(
        &self,
        slot: u8,
        state: &[u8],
        frame: &[u32],
        width: u32,
        height: u32,
        aspect: f32,
    ) -> io::Result<()> {
        self.save_state(slot, state)?;
        // La miniatura es información auxiliar: un fallo al escribirla no debe
        // convertir un guardado de estado correcto en un error.
        if let Err(error) = self.save_thumb(slot, frame, width, height, aspect) {
            eprintln!(
                "start-player: thumbnail failed (non-fatal) slot={slot} path={}: {error}",
                self.thumb_path(slot).display()
            );
        }
        Ok(())
    }

    /// Escribe sólo la miniatura PNG. Separada de `save_state` para que el
    /// guardado final pueda tratar su fallo como no fatal. Usa la misma
    /// ruta `sync_data` que la SRAM y el estado (`atomic_write_data`),
    /// nunca el `sync_all` completo de [`atomic_write`].
    pub fn save_thumb(
        &self,
        slot: u8,
        frame: &[u32],
        width: u32,
        height: u32,
        aspect: f32,
    ) -> io::Result<()> {
        self.save_thumb_inner(slot, frame, width, height, aspect, false)
    }

    /// Como [`Store::save_thumb`] pero difiriendo el `sync_dir` al final
    /// único del guardado completo (ver [`Store::sync_resume_dirs`]).
    pub(crate) fn save_thumb_deferred_dir_sync(
        &self,
        slot: u8,
        frame: &[u32],
        width: u32,
        height: u32,
        aspect: f32,
    ) -> io::Result<()> {
        self.save_thumb_inner(slot, frame, width, height, aspect, true)
    }

    fn save_thumb_inner(
        &self,
        slot: u8,
        frame: &[u32],
        width: u32,
        height: u32,
        aspect: f32,
        deferred_dir_sync: bool,
    ) -> io::Result<()> {
        let (thumb_w, thumb_h) = state_thumb_size(&self.system);
        let rgb = thumbnail_rgb(frame, width, height, aspect, thumb_w, thumb_h);
        if rgb.is_empty() {
            return Ok(());
        }
        let png = png_rgb(thumb_w, thumb_h, &rgb);
        if deferred_dir_sync {
            atomic_write_data_deferred(&self.thumb_path(slot), &png)
        } else {
            atomic_write_data(&self.thumb_path(slot), &png)
        }
    }

    pub fn load_thumb(&self, slot: u8) -> Option<Vec<u8>> {
        read_file(&self.thumb_path(slot))
    }

    pub fn available_slots(&self) -> Vec<u8> {
        (0..=MAX_SLOTS)
            .filter(|slot| self.state_path(*slot).is_file())
            .collect()
    }

    pub fn delete_slot(&self, slot: u8) -> io::Result<()> {
        let _ = fs::remove_file(self.thumb_path(slot));
        match fs::remove_file(self.state_path(slot)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

fn read_file(path: &Path) -> Option<Vec<u8>> {
    match fs::read(path) {
        Ok(data) if !data.is_empty() => Some(data),
        _ => None,
    }
}

/// PNG RGB8 sin dependencias: bloques deflate "stored" y CRC32 propio.
pub fn png_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    if width == 0 || height == 0 || rgb.len() < width as usize * height as usize * 3 {
        return Vec::new();
    }
    let stride = width as usize * 3 + 1;
    let mut raw = Vec::with_capacity(stride * height as usize);
    for y in 0..height as usize {
        raw.push(0);
        raw.extend_from_slice(&rgb[y * (stride - 1)..(y + 1) * (stride - 1)]);
    }

    let mut z = vec![0x78, 0x01];
    let chunks = raw.chunks(65_535).count();
    for (index, chunk) in raw.chunks(65_535).enumerate() {
        let len = chunk.len() as u16;
        z.push(u8::from(index + 1 == chunks));
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);

    let mut png = PNG_SIGNATURE.to_vec();
    append_chunk(&mut png, b"IHDR", &ihdr);
    append_chunk(&mut png, b"IDAT", &z);
    append_chunk(&mut png, b"IEND", &[]);
    png
}

fn append_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for byte in kind.iter().copied().chain(data.iter().copied()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(crc ^ 0xffff_ffff).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp_root() -> PathBuf {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("start-player-persist-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    fn filetime_for_test(path: &Path, time: std::time::SystemTime) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn tmp_path_for_is_unique_per_call() {
        let a = tmp_path_for(Path::new("/tmp/x/resume.state"));
        let b = tmp_path_for(Path::new("/tmp/x/resume.state"));
        assert_ne!(a, b, "cada guardado usa su propio temporal");
        assert!(a.to_string_lossy().ends_with(".tmp"), "{a:?}");
        assert!(b.to_string_lossy().ends_with(".tmp"), "{b:?}");
    }

    #[test]
    fn atomic_write_replaces_content_without_temporary_files() {
        let root = temp_root();
        let file = root.join("game.state");
        atomic_write(&file, b"old").unwrap();
        atomic_write(&file, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert!(fs::read_dir(&root).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn atomic_write_data_roundtrips_and_replaces() {
        let root = temp_root();
        let file = root.join("game.state");
        atomic_write_data(&file, b"old").unwrap();
        atomic_write_data(&file, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert!(fs::read_dir(&root).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retry_never_removes_a_valid_previous_save() {
        let root = temp_root();
        let file = root.join("Pokemon.sav");
        atomic_write(&file, b"save anterior").unwrap();
        let error = io::Error::from_raw_os_error(30); // EROFS

        // El segundo intento también falla: el guardado anterior debe seguir ahí.
        let failed = retry_atomic_write(&file, b"nuevo", &error, |_, _| {
            Err(io::Error::from_raw_os_error(30))
        });
        assert!(failed.is_err());
        assert_eq!(fs::read(&file).unwrap(), b"save anterior");

        // Con un segundo intento correcto se reemplaza atómicamente.
        retry_atomic_write(&file, b"nuevo", &error, atomic_write_once).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"nuevo");
        assert!(fs::read_dir(&root).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn store_sanitizes_names_and_keeps_slots_separate() {
        let root = temp_root();
        let store = Store::new(&root, "../Bios", "Super Mario Bros.rom");
        let sram = store.sram_path();
        assert!(!sram.to_string_lossy().contains(".."));
        // `Saves/` conserva el nombre del juego; `States/` mantiene el
        // sanitizado histórico para no romper `resume.state`.
        assert!(sram.ends_with("Saves/___Bios/Super Mario Bros.rom.sav"));
        assert_eq!(
            store.state_path(0).file_name().unwrap(),
            "Super_Mario_Bros_rom.state"
        );
        assert_eq!(
            store.state_path(2).file_name().unwrap(),
            "Super_Mario_Bros_rom.state2"
        );
        assert_eq!(safe_name(""), "game");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn sram_path_is_exactly_the_rom_stem_dot_sav() {
        let root = temp_root();
        let store = Store::new(&root, "GBA", "Pokemon Super Rojo Fuego");
        let sram = store.sram_path();
        assert_eq!(SAVE_EXT, "sav");
        assert_eq!(sram.extension().unwrap(), "sav");
        assert_eq!(
            sram,
            root.join("Saves")
                .join("GBA")
                .join("Pokemon Super Rojo Fuego.sav")
        );
        assert_eq!(sram.file_name().unwrap(), "Pokemon Super Rojo Fuego.sav");
        assert!(!sram.to_string_lossy().ends_with(".gba.sav"));
        assert!(!sram.to_string_lossy().ends_with(".srm"));
        store.save_sram(&[9, 8, 7]).unwrap();
        assert_eq!(store.load_sram(), Some(vec![9, 8, 7]));
        assert!(sram.is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrates_legacy_stem_srm_to_canonical_sav() {
        let root = temp_root();
        let dir = root.join("Saves").join("GBA");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Pokemon Super Rojo Fuego.srm"), b"saved data").unwrap();
        let store = Store::new(&root, "GBA", "Pokemon Super Rojo Fuego");
        let rom = Path::new("/mnt/sdcard/ROMs/GBA/Pokemon Super Rojo Fuego.gba");

        assert_eq!(
            store.migrate_legacy_sram(rom).unwrap(),
            Some(dir.join("Pokemon Super Rojo Fuego.srm"))
        );
        assert_eq!(store.sram_path(), dir.join("Pokemon Super Rojo Fuego.sav"));
        assert_eq!(store.load_sram(), Some(b"saved data".to_vec()));

        // El `.sav` canónico ya válido nunca se sobrescribe con fuentes viejas.
        fs::write(dir.join("Pokemon Super Rojo Fuego.srm"), b"other").unwrap();
        assert_eq!(store.migrate_legacy_sram(rom).unwrap(), None);
        assert_eq!(store.load_sram(), Some(b"saved data".to_vec()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrates_double_extension_and_old_underscore_srm_to_canonical_sav() {
        let root = temp_root();
        let dir = root.join("Saves").join("GBA");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Pokemon Super Rojo Fuego.gba.sav"), b"full name").unwrap();
        let store = Store::new(&root, "GBA", "Pokemon Super Rojo Fuego");
        assert_eq!(
            store
                .migrate_legacy_sram(Path::new("Pokemon Super Rojo Fuego.gba"))
                .unwrap(),
            Some(dir.join("Pokemon Super Rojo Fuego.gba.sav"))
        );
        assert_eq!(store.load_sram(), Some(b"full name".to_vec()));
        assert_eq!(
            store.sram_path().file_name().unwrap(),
            "Pokemon Super Rojo Fuego.sav"
        );

        let old_root = temp_root();
        let old_dir = old_root.join("Saves").join("GBA");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("Pokemon_Super_Rojo_Fuego.srm"), b"old srm").unwrap();
        let old_store = Store::new(&old_root, "GBA", "Pokemon Super Rojo Fuego");
        assert_eq!(
            old_store
                .migrate_legacy_sram(Path::new("Pokemon Super Rojo Fuego.gba"))
                .unwrap(),
            Some(old_dir.join("Pokemon_Super_Rojo_Fuego.srm"))
        );
        assert_eq!(old_store.load_sram(), Some(b"old srm".to_vec()));
        assert_eq!(old_store.sram_path().extension().unwrap(), "sav");

        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(old_root).unwrap();
    }

    #[test]
    fn migration_keeps_the_newest_legacy_copy() {
        let root = temp_root();
        let dir = root.join("Saves").join("GBA");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Pokemon Super Rojo Fuego.srm"), b"older").unwrap();
        let older = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        filetime_for_test(&dir.join("Pokemon Super Rojo Fuego.srm"), older);
        fs::write(dir.join("Pokemon Super Rojo Fuego.gba.sav"), b"newer").unwrap();
        filetime_for_test(
            &dir.join("Pokemon Super Rojo Fuego.gba.sav"),
            std::time::SystemTime::now(),
        );

        let store = Store::new(&root, "GBA", "Pokemon Super Rojo Fuego");
        assert_eq!(
            store
                .migrate_legacy_sram(Path::new("Pokemon Super Rojo Fuego.gba"))
                .unwrap(),
            Some(dir.join("Pokemon Super Rojo Fuego.gba.sav"))
        );
        assert_eq!(store.load_sram(), Some(b"newer".to_vec()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sram_and_state_roundtrip() {
        let root = temp_root();
        let store = Store::new(&root, "Game Boy", "Tetris");
        assert_eq!(store.load_sram(), None);
        store.save_sram(&[1, 2, 3]).unwrap();
        assert_eq!(store.load_sram(), Some(vec![1, 2, 3]));
        store.save_state(0, b"resume").unwrap();
        store.save_state(3, b"slot3").unwrap();
        assert_eq!(store.load_state(0), Some(b"resume".to_vec()));
        assert_eq!(store.load_state(3), Some(b"slot3".to_vec()));
        assert_eq!(store.available_slots(), vec![0, 3]);
        store.delete_slot(3).unwrap();
        assert_eq!(store.available_slots(), vec![0]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn state_thumbnail_is_a_valid_sized_png() {
        let root = temp_root();
        let store = Store::new(&root, "SNES", "Game");
        let frame = vec![0xff00ff00u32; 32 * 32];
        store
            .save_state_with_thumb(1, b"state", &frame, 32, 32, 1.0)
            .unwrap();
        let png = store.load_thumb(1).unwrap();
        assert_eq!(&png[..8], &PNG_SIGNATURE);
        assert_eq!(&png[12..16], b"IHDR");
        let (thumb_w, thumb_h) = state_thumb_size("SNES");
        assert_ne!((thumb_w, thumb_h), (LEGACY_THUMB_W, LEGACY_THUMB_H));
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), thumb_w);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), thumb_h);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nes_thumbnail_png_keeps_viewer_size_with_contained_frame() {
        // NES: frame crudo 256x240 con aspecto de visualización 8:7; el
        // PNG sigue saliendo al tamaño exacto del visor único (330x220)
        // con el frame contenido y márgenes negros, nunca estirado.
        let root = temp_root();
        let store = Store::new(&root, "NES", "Game");
        let frame = vec![0x0010_2030u32; 256 * 240];
        store.save_thumb(0, &frame, 256, 240, 8.0 / 7.0).unwrap();
        let png = store.load_thumb(0).unwrap();
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 330);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 220);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn png_encodes_scanlines_and_checksums() {
        let png = png_rgb(2, 1, &[1, 2, 3, 4, 5, 6]);
        assert!(!png.is_empty());
        assert_eq!(&png[..8], &PNG_SIGNATURE);
        // z: cabecera zlib + bloque stored (BFINAL=1) + líneas con filtro 0.
        let z = &png[41..png.len() - 16];
        assert_eq!(&z[..2], &[0x78, 0x01]);
        assert_eq!(z[2], 1);
        assert_eq!(u16::from_le_bytes([z[3], z[4]]), 7);
        assert_eq!(u16::from_le_bytes([z[5], z[6]]), !7u16);
        assert_eq!(&z[7..14], &[0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(&z[14..], &adler32(&[0, 1, 2, 3, 4, 5, 6]).to_be_bytes());
        assert_eq!(png_rgb(0, 1, &[]), Vec::<u8>::new());
    }

    #[test]
    fn adler32_matches_wikipedia_example() {
        assert_eq!(adler32(b"Wikipedia"), 0x11e60398);
    }

    #[test]
    fn atomic_write_data_deferred_roundtrips_without_temporary_files() {
        // La variante diferida mantiene temporal + rename + sync_data por
        // archivo (contenido íntegro) y solo pospone el sync_dir al final.
        let root = temp_root();
        let file = root.join("Saves").join("GB").join("game.sav");
        atomic_write_data_deferred(&file, b"old").unwrap();
        atomic_write_data_deferred(&file, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert!(fs::read_dir(file.parent().unwrap())
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_thumb_and_deferred_variant_write_a_valid_png() {
        // `save_thumb` usa la ruta `sync_data` (`atomic_write_data`, como
        // SRAM/estado) y su variante diferida escribe el mismo PNG sin
        // perder la atomicidad por archivo. El syscall exacto
        // (sync_data vs sync_all) no es observable sin mock de fs: se
        // verifica el contrato (PNG válido vía ambas rutas).
        let root = temp_root();
        let store = Store::new(&root, "GBA", "ThumbGame");
        let frame: Vec<u32> = (0..8 * 8).map(|i| 0x0011_2233u32.wrapping_add(i)).collect();
        store.save_thumb(0, &frame, 8, 8, 1.0).unwrap();
        let png = store.load_thumb(0).unwrap();
        assert_eq!(&png[..8], &PNG_SIGNATURE);
        fs::remove_file(store.thumb_path(0)).unwrap();
        store
            .save_thumb_deferred_dir_sync(0, &frame, 8, 8, 1.0)
            .unwrap();
        // El caller sincroniza los directorios una sola vez al final.
        store.sync_resume_dirs(None);
        assert_eq!(store.load_thumb(0).unwrap(), png);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sync_dir_creates_missing_subdir_and_syncs_existing() {
        // `Saves/<TAG>` puede no existir si la pasada no escribió
        // `.sav`: sync_dir lo crea y sincroniza sin fallar; sobre un
        // directorio existente el comportamiento es el de siempre.
        let root = temp_root();
        let dir = root.join("Saves").join("GBA");
        assert!(!dir.exists());
        sync_dir(&dir);
        assert!(dir.is_dir());
        sync_dir(&dir);
        assert!(dir.is_dir());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn distinct_dirs_deduplicates_preserving_first_seen_order() {
        // El sync_dir final único recorre cada directorio afectado una
        // sola vez: `.sav`, estado/miniatura (mismo dir) y marcadores.
        let saves = PathBuf::from("/x/Saves/GB");
        let states = PathBuf::from("/x/States/GB");
        let markers = PathBuf::from("/x/.system/h700");
        let dirs = vec![
            saves.clone(),
            states.clone(),
            states.clone(),
            markers.clone(),
            saves.clone(),
        ];
        assert_eq!(distinct_dirs(&dirs), vec![saves, states, markers]);
        assert!(distinct_dirs(&[]).is_empty());
    }
}
