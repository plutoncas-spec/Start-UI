//! Instalación/actualización en dispositivo (`start-ui --install <zip>`).
//!
//! Flujo (calcado de NextUI/slot en H700): lockfile anti-doble-ejecución,
//! extracción del paquete a staging `.system.new/` con manifiesto y
//! porcentaje real por bytes, aplicación atómica sobre `.system/`
//! preservando los datos del usuario, instalación del `bootlogo.bmp`
//! en la partición `boot-resource` (con respaldo del stock), actualiza
//! cesión del control al `launch.sh` recién instalado.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

const LOCK_DIR: &str = "/tmp/startui-install.lock";
const STAGING_DIR: &str = ".system.new";
const MANIFEST_FILE: &str = ".manifest";
const BOOT_MOUNT: &str = "/tmp/startui-boot-resource";
/// Directorios de `.system/` que se reemplazan por completo según el
/// manifiesto (el resto, p. ej. `userdata/`, jamás se toca).
const MANAGED_DIRS: [&str; 5] = [
    "h700/bin",
    "h700/cores",
    "h700/lib",
    "h700/shaders",
    "h700/res",
];

type InstallResult<T> = Result<T, String>;

fn err<T>(context: &str, error: impl std::fmt::Display) -> InstallResult<T> {
    Err(format!("{context}: {error}"))
}

// ---------------------------------------------------------------- lockfile

struct InstallLock {
    path: PathBuf,
}

impl Drop for InstallLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn acquire_lock_at(lock_dir: &Path) -> InstallResult<InstallLock> {
    let path = lock_dir.to_path_buf();
    for _ in 0..3 {
        match fs::create_dir(&path) {
            Ok(()) => {
                let _ = fs::write(path.join("pid"), format!("{}\n", std::process::id()));
                return Ok(InstallLock { path });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let pid_text = fs::read_to_string(path.join("pid")).unwrap_or_default();
                let alive = pid_text
                    .trim()
                    .parse::<u32>()
                    .map(|pid| Path::new(&format!("/proc/{pid}")).exists())
                    .unwrap_or(false);
                if alive {
                    return Err(format!(
                        "instalación ya en curso (lock {LOCK_DIR} pid {})",
                        pid_text.trim()
                    ));
                }
                // Lock huérfano: su proceso murió sin limpiar.
                let _ = fs::remove_dir_all(&path);
            }
            Err(error) => return err("lock de instalación", error),
        }
    }
    Err("no se pudo adquirir el lock de instalación".to_string())
}

// ------------------------------------------------------------------- logs

pub fn install_log(sdcard: &Path, message: &str) {
    let logs = sdcard.join("logs");
    let _ = fs::create_dir_all(&logs);
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("install.txt"))
    {
        let _ = writeln!(file, "{message}");
    }
}

// --------------------------------------------------------------- ZIP reader

struct ZipEntry {
    name: String,
    method: u16,
    comp_size: u64,
    uncomp_size: u64,
    local_offset: u64,
}

fn u16le(bytes: &[u8], at: usize) -> InstallResult<u16> {
    bytes
        .get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| "zip truncado".to_string())
}

fn u32le(bytes: &[u8], at: usize) -> InstallResult<u32> {
    bytes
        .get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "zip truncado".to_string())
}

fn read_central_directory(file: &mut File) -> InstallResult<Vec<ZipEntry>> {
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    let tail_len = file_len.min(65_557);
    file.seek(SeekFrom::Start(file_len - tail_len))
        .map_err(|e| e.to_string())?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail).map_err(|e| e.to_string())?;
    // Localizar el End Of Central Directory escaneando desde el final.
    let eocd_sig = [0x50u8, 0x4b, 0x05, 0x06];
    let mut eocd_at = None;
    for at in (0..=tail.len().saturating_sub(22)).rev() {
        if tail[at..at + 4] == eocd_sig {
            eocd_at = Some(at);
            break;
        }
    }
    let eocd_at = eocd_at.ok_or("zip sin End Of Central Directory")?;
    let count = u16le(&tail, eocd_at + 10)? as usize;
    let cd_offset = u32le(&tail, eocd_at + 16)? as u64;
    if count == 0xFFFF || cd_offset == 0xFFFF_FFFF {
        return Err("zip64 no soportado".into());
    }
    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| e.to_string())?;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let mut header = [0u8; 46];
        file.read_exact(&mut header).map_err(|e| e.to_string())?;
        if &header[0..4] != b"PK\x01\x02" {
            return Err("zip: cabecera central inválida".into());
        }
        let method = u16le(&header, 10)?;
        let comp_size = u32le(&header, 20)? as u64;
        let uncomp_size = u32le(&header, 24)? as u64;
        let name_len = u16le(&header, 28)? as usize;
        let extra_len = u16le(&header, 30)? as usize;
        let comment_len = u16le(&header, 32)? as usize;
        let local_offset = u32le(&header, 42)? as u64;
        if comp_size == 0xFFFF_FFFF || uncomp_size == 0xFFFF_FFFF || local_offset == 0xFFFF_FFFF {
            return Err("zip64 no soportado".into());
        }
        let mut name_bytes = vec![0u8; name_len];
        file.read_exact(&mut name_bytes)
            .map_err(|e| e.to_string())?;
        let skip = extra_len + comment_len;
        if skip > 0 {
            file.seek(SeekFrom::Current(skip as i64))
                .map_err(|e| e.to_string())?;
        }
        entries.push(ZipEntry {
            name: String::from_utf8_lossy(&name_bytes).into_owned(),
            method,
            comp_size,
            uncomp_size,
            local_offset,
        });
    }
    Ok(entries)
}

fn sanitize_entry_name(name: &str) -> InstallResult<String> {
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("entrada zip absoluta rechazada: {name}"));
    }
    for component in normalized.split('/') {
        if component == ".." {
            return Err(format!("entrada zip con `..` rechazada: {name}"));
        }
    }
    Ok(normalized)
}

/// Extrae el ZIP a `staging`, devolviendo el manifiesto de rutas dentro
/// de `.system/` (sin el prefijo). Las entradas fuera de `.system/`
/// (bootlogo.bmp, version.txt) van a la raíz del staging.
/// `on_progress(done_bytes, total_bytes)` se invoca por trozos.
fn extract_zip(
    zip_path: &Path,
    staging: &Path,
    on_progress: &mut dyn FnMut(u64, u64),
) -> InstallResult<Vec<String>> {
    let mut file = File::open(zip_path).map_err(|e| e.to_string())?;
    let entries = read_central_directory(&mut file)?;
    let total: u64 = entries.iter().map(|e| e.uncomp_size).sum();
    let mut done: u64 = 0;
    let mut manifest = Vec::new();
    fs::create_dir_all(staging).map_err(|e| e.to_string())?;
    for entry in &entries {
        let name = sanitize_entry_name(&entry.name)?;
        if name.is_empty() {
            continue;
        }
        let (dest_rel, in_system) = match name.strip_prefix(".system/") {
            Some(rest) if !rest.is_empty() => (rest.to_string(), true),
            _ => (name.clone(), false),
        };
        let dest = staging.join(&dest_rel);
        if name.ends_with('/') {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // Leer la cabecera local para saltar al comienzo de los datos.
        file.seek(SeekFrom::Start(entry.local_offset))
            .map_err(|e| e.to_string())?;
        let mut local = [0u8; 30];
        file.read_exact(&mut local).map_err(|e| e.to_string())?;
        if &local[0..4] != b"PK\x03\x04" {
            return Err(format!("zip: cabecera local inválida en {name}"));
        }
        let local_name_len = u16le(&local, 26)? as u64;
        let local_extra_len = u16le(&local, 28)? as u64;
        file.seek(SeekFrom::Current((local_name_len + local_extra_len) as i64))
            .map_err(|e| e.to_string())?;

        let mut out = File::create(&dest).map_err(|e| e.to_string())?;
        let mut write_chunk = |chunk: &[u8], done: &mut u64| -> InstallResult<()> {
            out.write_all(chunk).map_err(|e| e.to_string())?;
            *done += chunk.len() as u64;
            on_progress(*done, total);
            Ok(())
        };
        match entry.method {
            0 => {
                let mut limited = (&file).take(entry.comp_size);
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let n = limited.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    write_chunk(&buf[..n], &mut done)?;
                }
            }
            8 => {
                let mut comp = vec![0u8; entry.comp_size as usize];
                file.read_exact(&mut comp).map_err(|e| e.to_string())?;
                let mut decoder = flate2::read::DeflateDecoder::new(io::Cursor::new(comp));
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let n = decoder.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    write_chunk(&buf[..n], &mut done)?;
                }
            }
            other => return Err(format!("zip: método {other} no soportado ({name})")),
        }
        out.sync_all().map_err(|e| e.to_string())?;
        if in_system {
            manifest.push(dest_rel);
        }
    }
    on_progress(done, total);
    Ok(manifest)
}

// ------------------------------------------------------------- atomic apply

fn sync_dir(dir: &Path) {
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> InstallResult<()> {
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    {
        let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        sync_dir(parent);
    }
    Ok(())
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn apply_package(
    sdcard: &Path,
    staging: &Path,
    manifest: &[String],
    on_progress: &mut dyn FnMut(usize, usize),
) -> InstallResult<()> {
    let system_root = sdcard.join(".system");
    for (index, rel) in manifest.iter().enumerate() {
        let src = staging.join(rel);
        let dst = system_root.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if dst.exists() {
            let _ = fs::remove_file(&dst);
        }
        if fs::rename(&src, &dst).is_err() {
            // Fallback entre dispositivos: copiar y borrar el origen.
            fs::copy(&src, &dst).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(&src);
        }
        if let Some(parent) = dst.parent() {
            sync_dir(parent);
        }
        if rel == "h700/bin/start-ui" {
            #[cfg(unix)]
            {
                let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o755));
            }
        }
        on_progress(index + 1, manifest.len());
    }
    // Bezels del paquete: `Roms/<Sistema>/Overlays/**` en el staging se
    // aplica sobre la raíz de la SD con la misma ruta relativa. Solo se
    // añaden/sobrescriben esos ficheros: jamás se poda `Roms/` ni se toca
    // ningún otro contenido del usuario (ROMs, partidas, estados, BIOS).
    let roms_stage = staging.join("Roms");
    if roms_stage.is_dir() {
        let mut bezels = Vec::new();
        collect_files(&roms_stage, &mut bezels);
        for src in bezels {
            let Ok(rel) = src.strip_prefix(staging) else {
                continue;
            };
            let rel_text = rel.to_string_lossy().replace('\\', "/");
            let mut parts = rel_text.split('/');
            let is_bezel = matches!(parts.next(), Some("Roms"))
                && parts.next().is_some()
                && matches!(parts.next(), Some("Overlays"));
            if !is_bezel {
                continue;
            }
            let dst = sdcard.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            if dst.exists() {
                let _ = fs::remove_file(&dst);
            }
            if fs::rename(&src, &dst).is_err() {
                fs::copy(&src, &dst).map_err(|e| e.to_string())?;
                let _ = fs::remove_file(&src);
            }
            if let Some(parent) = dst.parent() {
                sync_dir(parent);
            }
        }
    }
    // Podar lo obsoleto solo en directorios gestionados (nunca userdata).
    let manifest_set: std::collections::HashSet<&String> = manifest.iter().collect();
    for managed in MANAGED_DIRS {
        let dir = system_root.join(managed);
        let mut files = Vec::new();
        collect_files(&dir, &mut files);
        for file in files {
            if let Ok(rel) = file.strip_prefix(&system_root) {
                let rel_text = rel.to_string_lossy().replace('\\', "/");
                if !manifest_set.contains(&rel_text) {
                    let _ = fs::remove_file(&file);
                }
            }
        }
    }
    // version.txt junto a .system si venía en el paquete.
    let version_src = staging.join("version.txt");
    if version_src.is_file() {
        if let Ok(bytes) = fs::read(&version_src) {
            let _ = atomic_write(&system_root.join("version.txt"), &bytes);
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ bootlogo

struct BmpImage {
    width: u32,
    height: u32,
    /// RGB por píxel, filas de arriba abajo.
    pixels: Vec<[u8; 3]>,
}

/// Dimensiones del panel de un BMP existente: acepta cualquier cabecera
/// DIB estándar (`dib_size >= 40`: INFO 40, V2 52, V3 56, V4 108, V5 124)
/// — `width` en 18..22 y `height` absoluto en 22..26 siempre que haya
/// magic `BM` y dimensiones positivas, sin exigir 40 bytes ni 24 bpp.
fn bmp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 26 || &bytes[0..2] != b"BM" {
        return None;
    }
    let dib_size = u32le(bytes, 14).ok()?;
    if dib_size < 40 {
        return None;
    }
    let width = i32::from_le_bytes(bytes[18..22].try_into().ok()?);
    let height = i32::from_le_bytes(bytes[22..26].try_into().ok()?);
    if width <= 0 || height == 0 {
        return None;
    }
    Some((width as u32, height.unsigned_abs()))
}

/// Decodifica BMP sin compresión (`BI_RGB`) de 16 (RGB555), 24 o 32 bpp
/// (BGRA) con cualquier cabecera DIB estándar >= 40 bytes.
fn decode_bmp(bytes: &[u8]) -> Option<BmpImage> {
    let (width, height) = bmp_dimensions(bytes)?;
    let data_offset = u32le(bytes, 10).ok()? as usize;
    let height_signed = i32::from_le_bytes(bytes[22..26].try_into().ok()?);
    let planes = u16le(bytes, 26).ok()?;
    let bpp = u16le(bytes, 28).ok()?;
    let compression = u32le(bytes, 30).ok()?;
    if planes != 1 || compression != 0 || !matches!(bpp, 16 | 24 | 32) {
        return None;
    }
    let bytes_per_pixel = (bpp / 8) as usize;
    let stride = (width as usize * bpp as usize).div_ceil(32) * 4;
    let mut pixels = vec![[0u8; 3]; width as usize * height as usize];
    for file_row in 0..height as usize {
        let y = if height_signed > 0 {
            height as usize - 1 - file_row
        } else {
            file_row
        };
        let row_start = data_offset + file_row * stride;
        for x in 0..width as usize {
            let i = row_start + x * bytes_per_pixel;
            let pixel = match bpp {
                16 => {
                    let v = u16le(bytes, i).ok()?;
                    let expand = |c: u16| ((c * 255) / 31) as u8;
                    [
                        expand((v >> 10) & 0x1f),
                        expand((v >> 5) & 0x1f),
                        expand(v & 0x1f),
                    ]
                }
                24 => {
                    let (b, g, r) = (*bytes.get(i)?, *bytes.get(i + 1)?, *bytes.get(i + 2)?);
                    [r, g, b]
                }
                _ => {
                    // 32 bpp: BGRA (B, G, R, A).
                    let (b, g, r) = (*bytes.get(i)?, *bytes.get(i + 1)?, *bytes.get(i + 2)?);
                    [r, g, b]
                }
            };
            pixels[y * width as usize + x] = pixel;
        }
    }
    Some(BmpImage {
        width,
        height,
        pixels,
    })
}

fn encode_bmp24(image: &BmpImage) -> Vec<u8> {
    let stride = (image.width as usize * 3).div_ceil(4) * 4;
    let image_size = (stride * image.height as usize) as u32;
    let mut out = Vec::with_capacity(54 + image_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + image_size).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(image.width as i32).to_le_bytes());
    out.extend_from_slice(&(image.height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&image_size.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for file_row in 0..image.height as usize {
        let y = image.height as usize - 1 - file_row;
        for x in 0..image.width as usize {
            let [r, g, b] = image.pixels[y * image.width as usize + x];
            out.extend_from_slice(&[b, g, r]);
        }
        out.extend(std::iter::repeat_n(0, stride - image.width as usize * 3));
    }
    out
}

fn resize_bmp_nearest(image: &BmpImage, width: u32, height: u32) -> BmpImage {
    let mut pixels = vec![[0u8; 3]; (width * height) as usize];
    for y in 0..height {
        let sy = (y * image.height / height.max(1)).min(image.height - 1);
        for x in 0..width {
            let sx = (x * image.width / width.max(1)).min(image.width - 1);
            pixels[(y * width + x) as usize] = image.pixels[(sy * image.width + sx) as usize];
        }
    }
    BmpImage {
        width,
        height,
        pixels,
    }
}

/// ¿El volcado `uevent` de un bloque declara la partición de bootlogo?
fn uevent_is_boot_partition(text: &str) -> bool {
    text.lines().any(|line| {
        line.strip_prefix("PARTNAME=")
            .is_some_and(|name| matches!(name.trim(), "boot-resource" | "volumn" | "volume"))
    })
}

fn find_boot_partition_in(block_root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(block_root).ok()?;
    for entry in entries.flatten() {
        let uevent = fs::read_to_string(entry.path().join("uevent")).unwrap_or_default();
        if uevent_is_boot_partition(&uevent) {
            return Some(PathBuf::from("/dev").join(entry.file_name()));
        }
    }
    None
}

fn find_boot_partition() -> Option<PathBuf> {
    find_boot_partition_in(Path::new("/sys/class/block"))
}

fn run_ok(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Instala el bootlogo en la partición `boot-resource` (o `volumn`),
/// igual que slot: respalda el stock la primera vez, escribe atómico
/// adaptado al tamaño del panel original y deja huella en userdata.
/// Los fallos se registran pero no abortan la instalación.
fn install_bootlogo(sdcard: &Path, packaged: Option<&Path>) {
    let user_logo = sdcard.join("Config").join("bootlogo.bmp");
    let chosen_path = if user_logo.is_file() {
        Some(user_logo.clone())
    } else {
        packaged.filter(|p| p.is_file()).map(|p| p.to_path_buf())
    };
    let Some(chosen) = chosen_path else {
        install_log(
            sdcard,
            "bootlogo: sin logo del usuario ni del paquete; se omite",
        );
        return;
    };
    let Some(device) = find_boot_partition() else {
        install_log(
            sdcard,
            "bootlogo: partición boot-resource/volumn no encontrada; se omite",
        );
        return;
    };
    let mount = Path::new(BOOT_MOUNT);
    let _ = fs::create_dir_all(mount);
    if !run_ok(
        "mount",
        &[
            "-t",
            "vfat",
            "-o",
            "ro,noatime",
            &device.display().to_string(),
            &mount.display().to_string(),
        ],
    ) {
        install_log(sdcard, "bootlogo: no se pudo montar la partición en ro");
        return;
    }
    let cleanup = |mount: &Path| {
        let _ = run_ok("umount", &[&mount.display().to_string()]);
    };
    let existing_bytes = fs::read(mount.join("bootlogo.bmp")).ok();
    let Some((panel_w, panel_h)) = existing_bytes.as_deref().and_then(bmp_dimensions) else {
        install_log(sdcard, "bootlogo: BMP actual no válido; no se toca");
        cleanup(mount);
        return;
    };
    let Some(source) = fs::read(&chosen).ok().and_then(|b| decode_bmp(&b)) else {
        install_log(sdcard, "bootlogo: BMP elegido no válido; no se toca");
        cleanup(mount);
        return;
    };
    let resized = resize_bmp_nearest(&source, panel_w, panel_h);
    let new_bytes = encode_bmp24(&resized);
    let backup_path = mount.join("bootlogo.baseos.bmp");
    if !backup_path.exists() {
        if let Some(existing) = &existing_bytes {
            if let Err(error) = atomic_write(&backup_path, existing) {
                install_log(sdcard, &format!("bootlogo: respaldo stock falló: {error}"));
            }
        }
    }
    if !run_ok(
        "mount",
        &["-o", "remount,rw,noatime", &mount.display().to_string()],
    ) {
        install_log(sdcard, "bootlogo: no se pudo remontar en rw");
        cleanup(mount);
        return;
    }
    match atomic_write(&mount.join("bootlogo.bmp"), &new_bytes) {
        Ok(()) => install_log(sdcard, "bootlogo: instalado"),
        Err(error) => install_log(sdcard, &format!("bootlogo: escritura falló: {error}")),
    }
    cleanup(mount);
    let fingerprint = fnv1a_hex(&new_bytes);
    let userdata = sdcard.join(".system").join("h700").join("userdata");
    let _ = fs::create_dir_all(&userdata);
    let _ = atomic_write(
        &userdata.join("bootlogo.installed"),
        format!("{fingerprint}\n").as_bytes(),
    );
}

// -------------------------------------------------------------- orchestrator

/// Ejecuta la instalación completa. `progress(fase, porcentaje)` se
/// invoca en tiempo real (0..=100) para pintar la pantalla de install.
pub fn run_install(
    zip_path: &Path,
    sdcard: &Path,
    progress: &mut dyn FnMut(&str, u8),
) -> InstallResult<()> {
    run_install_inner(zip_path, sdcard, Path::new(LOCK_DIR), progress)
}

fn run_install_inner(
    zip_path: &Path,
    sdcard: &Path,
    lock_dir: &Path,
    progress: &mut dyn FnMut(&str, u8),
) -> InstallResult<()> {
    let _lock = acquire_lock_at(lock_dir)?;
    let result = run_install_locked(zip_path, sdcard, progress);
    if let Err(error) = &result {
        install_log(sdcard, &format!("install: ERROR {error}"));
    }
    result
}

fn run_install_locked(
    zip_path: &Path,
    sdcard: &Path,
    progress: &mut dyn FnMut(&str, u8),
) -> InstallResult<()> {
    install_log(sdcard, &format!("install: start {}", zip_path.display()));
    // Estructura base visible en una SD vacía (Roms/<tag>, Bios, Saves,
    // States): idempotente y sin tocar contenido existente del usuario.
    if let Err(error) = start_core::ensure_base_folders(sdcard) {
        install_log(sdcard, &format!("install: carpetas base: {error}"));
    }
    progress("Extracting files...", 0);
    let staging = sdcard.join(STAGING_DIR);
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let extract_result = extract_zip(zip_path, &staging, &mut |done, total| {
        let pct = done
            .checked_mul(85)
            .and_then(|n| n.checked_div(total))
            .map(|v| v.min(85) as u8)
            .unwrap_or(85);
        progress("Extracting files...", pct);
    });
    let manifest = match extract_result {
        Ok(manifest) => manifest,
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    // Manifiesto persistido junto al staging (mismo formato que slot).
    let manifest_text = manifest.join("\n");
    let _ = fs::write(staging.join(MANIFEST_FILE), format!("{manifest_text}\n"));

    progress("Applying system files...", 85);
    let count = manifest.len().max(1);
    let apply_result = apply_package(sdcard, &staging, &manifest, &mut |done, total| {
        let pct = 85 + ((done * 10) / total.max(1).max(1)) as u8;
        progress("Applying system files...", pct.min(95));
    });
    let _ = count;
    apply_result?;

    progress("Installing bootlogo...", 97);
    let packaged_logo = staging.join("bootlogo.bmp");
    install_bootlogo(
        sdcard,
        packaged_logo.is_file().then_some(packaged_logo.as_path()),
    );

    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_file(zip_path);
    let _ = Command::new("sync").status();
    progress("Complete", 100);
    install_log(sdcard, "install: complete");
    Ok(())
}

/// Ruta del `launch.sh` recién instalado (para el `exec` final).
#[allow(dead_code)]
pub fn installed_launch_script(sdcard: &Path) -> PathBuf {
    sdcard
        .join(".system")
        .join("h700")
        .join("paks")
        .join("MinUI.pak")
        .join("launch.sh")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stored_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut out: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes()); // versión
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // método stored
            out.extend_from_slice(&0u16.to_le_bytes()); // hora
            out.extend_from_slice(&0u16.to_le_bytes()); // fecha
            out.extend_from_slice(&0u32.to_le_bytes()); // crc (la lectura lo ignora)
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);

            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        fs::write(path, out).unwrap();
    }

    #[test]
    fn install_applies_manifest_and_preserves_user_data() {
        let tmp = tempfile::tempdir().unwrap();
        let sdcard = tmp.path().join("sdcard");
        // Estado previo en la tarjeta.
        let old_bin = sdcard.join(".system/h700/bin/start-ui");
        fs::create_dir_all(old_bin.parent().unwrap()).unwrap();
        fs::write(&old_bin, b"OLD").unwrap();
        let stale = sdcard.join(".system/h700/cores/stale.so");
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, b"STALE").unwrap();
        let settings = sdcard.join(".system/h700/userdata/settings.toml");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::write(&settings, b"KEEP").unwrap();
        for rel in [
            "Roms/Game.rom",
            "Saves/s.sav",
            "States/s.state",
            "Cheats/x.cht",
        ] {
            let p = sdcard.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"USER").unwrap();
        }
        // Paquete de instalación (formato release).
        let zip_path = sdcard.join("StartUI.zip");
        write_stored_zip(
            &zip_path,
            &[
                (".system/h700/bin/start-ui", b"NEWBIN"),
                (".system/h700/cores/new.so", b"CORE"),
                ("bootlogo.bmp", b"BMfake"),
                ("version.txt", b"9.9.9\n"),
            ],
        );

        let mut seen: Vec<(String, u8)> = Vec::new();
        run_install_inner(
            &zip_path,
            &sdcard,
            &tmp.path().join("install.lock.dir"),
            &mut |phase, pct| {
                seen.push((phase.to_string(), pct));
            },
        )
        .expect("install debe completar en tmp");

        assert_eq!(fs::read(&old_bin).unwrap(), b"NEWBIN");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&old_bin).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "start-ui instalado ejecutable");
        }
        assert!(!stale.exists(), "stale.so podado por el manifiesto");
        assert_eq!(
            fs::read(sdcard.join(".system/h700/cores/new.so")).unwrap(),
            b"CORE"
        );
        assert_eq!(fs::read(&settings).unwrap(), b"KEEP", "userdata intacto");
        for rel in [
            "Roms/Game.rom",
            "Saves/s.sav",
            "States/s.state",
            "Cheats/x.cht",
        ] {
            assert_eq!(
                fs::read(sdcard.join(rel)).unwrap(),
                b"USER",
                "{rel} intacto"
            );
        }
        for folder in start_core::BASE_SD_FOLDERS {
            assert!(sdcard.join(folder).is_dir(), "{folder} creado al instalar");
        }
        assert!(
            !sdcard.join("Wallpapers/bg.png").exists(),
            "el Default va embebido: no se copia bg.png a la carpeta de fondos"
        );
        assert!(!zip_path.exists(), "zip borrado tras instalar");
        assert!(!sdcard.join(".system.new").exists(), "staging limpio");
        assert_eq!(seen.last().unwrap(), &("Complete".to_string(), 100));
        assert!(seen.iter().all(|(_, pct)| *pct <= 100));
    }

    #[test]
    fn install_applies_package_bezels_without_touching_roms() {
        let tmp = tempfile::tempdir().unwrap();
        let sdcard = tmp.path().join("sdcard");
        let game = sdcard.join("Roms/Nintendo (NES)/game.nes");
        fs::create_dir_all(game.parent().unwrap()).unwrap();
        fs::write(&game, b"USER").unwrap();

        let zip_path = sdcard.join("StartUI.zip");
        write_stored_zip(
            &zip_path,
            &[
                (".system/h700/bin/start-ui", b"NEWBIN"),
                ("Roms/Nintendo (NES)/Overlays/bezel.png", b"BEZELBYTES"),
                ("Roms/Nintendo (NES)/notbezel.txt", b"EVIL"),
                ("Roms/Game.rom", b"EVILROM"),
            ],
        );

        run_install_inner(
            &zip_path,
            &sdcard,
            &tmp.path().join("install.lock.dir"),
            &mut |_, _| {},
        )
        .expect("install debe completar en tmp");

        let bezel = sdcard.join("Roms/Nintendo (NES)/Overlays/bezel.png");
        assert_eq!(
            fs::read(&bezel).unwrap(),
            b"BEZELBYTES",
            "el bezel del paquete aterriza en Roms/<Sistema>/Overlays"
        );
        assert_eq!(fs::read(&game).unwrap(), b"USER", "la ROM queda intacta");
        assert!(
            !sdcard.join("Roms/Nintendo (NES)/notbezel.txt").exists(),
            "fuera de Overlays/ nada se aplica"
        );
        assert!(
            !sdcard.join("Roms/Game.rom").exists(),
            "una ROM en la raíz del paquete tampoco se aplica"
        );
    }

    #[test]
    fn install_extracts_deflated_entries() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let sdcard = tmp.path().join("sdcard");
        fs::create_dir_all(&sdcard).unwrap();
        // ZIP manual con una entrada DEFLATE (método 8).
        let data: &[u8] = b"DEFLATED-BINARY";
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        let comp = encoder.finish().unwrap();
        let name = ".system/h700/bin/start-ui";
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&comp);
        let cd_offset = out.len() as u32;
        let mut central: Vec<u8> = Vec::new();
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        let zip_path = sdcard.join("StartUI.zip");
        fs::write(&zip_path, &out).unwrap();

        run_install_inner(
            &zip_path,
            &sdcard,
            &tmp.path().join("install.lock.dir"),
            &mut |_, _| {},
        )
        .expect("install deflate debe completar");
        assert_eq!(
            fs::read(sdcard.join(".system/h700/bin/start-ui")).unwrap(),
            data
        );
    }

    #[test]
    fn bmp_extended_headers_and_32bpp_decode() {
        // BITMAPV5HEADER (124 bytes) + 32 bpp BGRA, 2x2 bottom-up:
        // la partición boot-resource de BaseOS usa este formato.
        let dib = 124usize;
        let offset = 14 + dib;
        let mut bytes = vec![0u8; offset + 16];
        bytes[0..2].copy_from_slice(b"BM");
        let file_len = bytes.len() as u32;
        bytes[2..6].copy_from_slice(&file_len.to_le_bytes());
        bytes[10..14].copy_from_slice(&(offset as u32).to_le_bytes());
        bytes[14..18].copy_from_slice(&(dib as u32).to_le_bytes());
        bytes[18..22].copy_from_slice(&2i32.to_le_bytes());
        bytes[22..26].copy_from_slice(&2i32.to_le_bytes());
        bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&32u16.to_le_bytes());
        // Fila inferior (primera en fichero): rojo, verde (BGRA).
        bytes[offset..offset + 4].copy_from_slice(&[0, 0, 255, 255]);
        bytes[offset + 4..offset + 8].copy_from_slice(&[0, 255, 0, 255]);
        // Fila superior: azul, blanco.
        bytes[offset + 8..offset + 12].copy_from_slice(&[255, 0, 0, 255]);
        bytes[offset + 12..offset + 16].copy_from_slice(&[255, 255, 255, 255]);

        assert_eq!(bmp_dimensions(&bytes), Some((2, 2)));
        let img = decode_bmp(&bytes).expect("V5 32bpp debe decodificar");
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(img.pixels[0], [0, 0, 255], "top-left azul");
        assert_eq!(img.pixels[1], [255, 255, 255], "top-right blanco");
        assert_eq!(img.pixels[2], [255, 0, 0], "bottom-left rojo");
        assert_eq!(img.pixels[3], [0, 255, 0], "bottom-right verde");

        // BITMAPV4HEADER (108 bytes) + 16 bpp RGB555, 1x1 rojo puro.
        let dib = 108usize;
        let offset = 14 + dib;
        let mut bytes = vec![0u8; offset + 4];
        bytes[0..2].copy_from_slice(b"BM");
        bytes[10..14].copy_from_slice(&(offset as u32).to_le_bytes());
        bytes[14..18].copy_from_slice(&(dib as u32).to_le_bytes());
        bytes[18..22].copy_from_slice(&1i32.to_le_bytes());
        bytes[22..26].copy_from_slice(&1i32.to_le_bytes());
        bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&16u16.to_le_bytes());
        bytes[offset..offset + 2].copy_from_slice(&0x7c00u16.to_le_bytes());
        assert_eq!(bmp_dimensions(&bytes), Some((1, 1)));
        let img = decode_bmp(&bytes).expect("V4 16bpp debe decodificar");
        assert_eq!(img.pixels, vec![[255, 0, 0]]);

        // Cabecera no estándar (< 40) sigue rechazándose.
        let mut tiny = vec![0u8; 54];
        tiny[0..2].copy_from_slice(b"BM");
        tiny[14..18].copy_from_slice(&12u32.to_le_bytes());
        assert_eq!(bmp_dimensions(&tiny), None);
        assert!(decode_bmp(&tiny).is_none());
    }

    #[test]
    fn boot_partition_parses_partname_from_uevent() {
        assert!(uevent_is_boot_partition(
            "MAJOR=179\nMINOR=2\nPARTNAME=volumn\n"
        ));
        assert!(uevent_is_boot_partition("PARTNAME=boot-resource\n"));
        assert!(!uevent_is_boot_partition("PARTNAME=boot\n"));
        assert!(!uevent_is_boot_partition("DEVNAME=mmcblk0p2\n"));

        let tmp = tempfile::tempdir().unwrap();
        let block = tmp.path();
        let p2 = block.join("mmcblk0p2");
        fs::create_dir_all(&p2).unwrap();
        fs::write(p2.join("uevent"), "MAJOR=179\nPARTNAME=volumn\n").unwrap();
        let p1 = block.join("mmcblk0p1");
        fs::create_dir_all(&p1).unwrap();
        fs::write(p1.join("uevent"), "PARTNAME=boot\n").unwrap();
        assert_eq!(
            find_boot_partition_in(block),
            Some(PathBuf::from("/dev/mmcblk0p2"))
        );
    }

    #[test]
    fn bmp24_roundtrips_and_resizes() {
        let img = BmpImage {
            width: 2,
            height: 2,
            pixels: vec![[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]],
        };
        let bytes = encode_bmp24(&img);
        let decoded = decode_bmp(&bytes).expect("bmp válido");
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(decoded.pixels, img.pixels);
        let big = resize_bmp_nearest(&decoded, 4, 4);
        assert_eq!((big.width, big.height), (4, 4));
        assert_eq!(big.pixels[0], [255, 0, 0]);
        assert_eq!(big.pixels[15], [255, 255, 255]);
    }
}
