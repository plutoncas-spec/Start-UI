//! Bezels/superposiciones a pantalla completa (720×480) sobre el juego.
//!
//! Única ubicación buscada: `<rom_dir>/Overlays/` (con tolerancia a
//! `overlays/` en minúsculas), es decir, dentro de la carpeta del
//! sistema donde vive la ROM (`Roms/Nintendo (NES)/Overlays/`, …).
//! Nunca `<sdcard>/Overlays/` ni `.system/h700/overlays/`.
//! Selección persistida (`FrontendValues::overlay`): `0` = `None`
//! (defecto), `>=2` = índice en la lista descubierta de PNG válidos
//! (720×480) de esa carpeta, ordenada por nombre. El antiguo `1`
//! (`Auto`, eliminado) se trata como `None` al cargar/migrar. La
//! imagen se decodifica una sola vez a BGRA (el shader base invierte
//! R/B, como el OSD) y se sube a una textura GPU dedicada: cero coste
//! por frame salvo el quad texturizado.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// Ancho del panel objetivo: el overlay debe ser exactamente esta imagen.
pub const BEZEL_WIDTH: u32 = 720;
/// Alto del panel objetivo.
pub const BEZEL_HEIGHT: u32 = 480;

/// Imagen de bezel ya decodificada (BGRA, lista para subir a GPU).
#[derive(Debug, Clone)]
pub struct BezelImage {
    /// Ruta de origen (identifica la selección para no re-subir).
    pub path: PathBuf,
    /// Píxeles BGRA de `BEZEL_WIDTH`×`BEZEL_HEIGHT`.
    pub rgba: Vec<u8>,
}

impl BezelImage {
    /// Identidad de subida: mismo fichero + mismo tamaño ⇒ no re-subir.
    pub fn upload_id(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.path.hash(&mut hasher);
        self.rgba.len().hash(&mut hasher);
        // 0 está reservado para «sin bezel» en la GPU.
        hasher.finish().max(1)
    }
}

/// Directorio de overlays de una ROM: `<rom_dir>/Overlays/`, tolerando
/// `overlays/` en minúsculas si es la que existe en disco.
pub fn overlay_dir_for_rom(rom_path: &Path) -> PathBuf {
    let parent = rom_path.parent().unwrap_or_else(|| Path::new(""));
    let capitalized = parent.join("Overlays");
    if capitalized.is_dir() {
        return capitalized;
    }
    let lower = parent.join("overlays");
    if lower.is_dir() {
        return lower;
    }
    capitalized
}

/// Ficheros `.png` de `dir`, ordenados por nombre en minúsculas.
fn png_files_sorted(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        })
        .collect();
    files.sort_by(|a, b| {
        let key = |p: &Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        key(a).cmp(&key(b))
    });
    files
}

/// ¿Es un PNG válido como bezel? Solo se lee la cabecera (dimensiones
/// exactas 720×480); la decodificación completa ocurre al cargar.
pub fn is_valid_bezel_png(path: &Path) -> bool {
    image::ImageReader::open(path)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.into_dimensions().ok())
        .is_some_and(|(w, h)| w == BEZEL_WIDTH && h == BEZEL_HEIGHT)
}

/// Entradas seleccionables en `Settings -> Frontend -> Overlay`:
/// PNG válidos (720×480) de `dir`, ordenados por nombre.
pub fn discover_overlay_entries_in(dir: &Path) -> Vec<PathBuf> {
    png_files_sorted(dir)
        .into_iter()
        .filter(|path| is_valid_bezel_png(path))
        .collect()
}

/// Nombre limpio para el selector: stem sin `.png` (conserva el caso).
pub fn overlay_label(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Decodifica `path` como bezel válido (PNG exactamente 720×480).
/// Devuelve `None` en silencio ante cualquier error o tamaño distinto.
pub fn load_bezel(path: &Path) -> Option<BezelImage> {
    let image = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    if image.width() != BEZEL_WIDTH || image.height() != BEZEL_HEIGHT {
        return None;
    }
    let rgba = image.to_rgba8();
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.pixels() {
        bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    Some(BezelImage {
        path: path.to_path_buf(),
        rgba: bgra,
    })
}

/// Bezel efectivo para una selección persistida: `0` = None, `1` =
/// legado `Auto` (eliminado) tratado como None, `>=2` =
/// `entries[selección - 2]` (índice fuera de rango ⇒ None).
pub fn resolve_bezel(_rom_path: &Path, selection: u8, entries: &[PathBuf]) -> Option<BezelImage> {
    let path = match selection {
        0 | 1 => None,
        n => entries.get((n - 2) as usize).cloned(),
    }?;
    load_bezel(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_png(path: &Path, w: u32, h: u32, pixel: [u8; 4]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let img: image::RgbaImage = image::ImageBuffer::from_pixel(w, h, image::Rgba(pixel));
        img.save(path).unwrap();
    }

    fn bezel_png(path: &Path) {
        write_png(path, BEZEL_WIDTH, BEZEL_HEIGHT, [10, 20, 30, 255]);
    }

    /// `<rom_dir>/Overlays` para una ROM ficticia bajo `root`.
    fn rom_overlays(root: &Path) -> PathBuf {
        root.join("Roms/Nintendo (NES)/Overlays")
    }

    fn rom_path(root: &Path) -> PathBuf {
        root.join("Roms/Nintendo (NES)/game.nes")
    }

    #[test]
    fn only_rom_dir_overlays_is_read_never_global_or_system_dirs() {
        let dir = tempfile::tempdir().unwrap();
        // Globales/ocultas con bezel válido: deben ignorarse siempre.
        bezel_png(&dir.path().join("Overlays/nes overlay.png"));
        bezel_png(&dir.path().join(".system/h700/overlays/nes overlay.png"));
        let rom = rom_path(dir.path());
        assert!(discover_overlay_entries_in(&overlay_dir_for_rom(&rom)).is_empty());
        assert!(resolve_bezel(&rom, 2, &[]).is_none());
        // Y en cuanto existe <rom_dir>/Overlays/, se usa solo esa.
        let ov = rom_overlays(dir.path());
        bezel_png(&ov.join("nes overlay.png"));
        let entries = discover_overlay_entries_in(&overlay_dir_for_rom(&rom));
        assert_eq!(entries, [ov.join("nes overlay.png")]);
        assert!(resolve_bezel(&rom, 2, &entries).is_some());
    }

    #[test]
    fn lowercase_overlays_dir_is_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let ov = dir.path().join("Roms/Nintendo (NES)/overlays");
        bezel_png(&ov.join("nes overlay.png"));
        let rom = rom_path(dir.path());
        assert_eq!(overlay_dir_for_rom(&rom), ov);
        assert_eq!(
            discover_overlay_entries_in(&overlay_dir_for_rom(&rom)),
            [ov.join("nes overlay.png")]
        );
    }

    #[test]
    fn empty_rom_overlays_dir_discovers_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(rom_overlays(dir.path())).unwrap();
        let rom = rom_path(dir.path());
        let entries = discover_overlay_entries_in(&overlay_dir_for_rom(&rom));
        assert!(entries.is_empty());
        assert!(resolve_bezel(&rom, 2, &entries).is_none());
    }

    #[test]
    fn selection_none_and_legacy_auto_never_load() {
        // 0 = None (defecto); 1 = antiguo Auto eliminado ⇒ None seguro.
        let dir = tempfile::tempdir().unwrap();
        let ov = rom_overlays(dir.path());
        bezel_png(&ov.join("nes overlay.png"));
        let entries = discover_overlay_entries_in(&ov);
        let rom = rom_path(dir.path());
        assert!(resolve_bezel(&rom, 0, &entries).is_none());
        assert!(resolve_bezel(&rom, 1, &entries).is_none());
    }

    #[test]
    fn discover_lists_only_valid_sorted_pngs_and_selection_loads_them() {
        let dir = tempfile::tempdir().unwrap();
        let ov = rom_overlays(dir.path());
        bezel_png(&ov.join("snes overlay.png"));
        bezel_png(&ov.join("nes overlay.png"));
        // No válido (tamaño distinto): no entra en la lista.
        write_png(&ov.join("mini.png"), 64, 64, [0, 0, 0, 255]);
        // No PNG: ignorado aunque exista.
        std::fs::write(ov.join("sg overlay.psd"), b"fake").unwrap();

        let entries = discover_overlay_entries_in(&ov);
        let labels: Vec<String> = entries.iter().map(|p| overlay_label(p)).collect();
        assert_eq!(labels, ["nes overlay", "snes overlay"]);

        // Selección directa por índice (>=2): 2 -> primera entrada.
        let rom = rom_path(dir.path());
        let bezel = resolve_bezel(&rom, 2, &entries).expect("carga");
        assert_eq!(bezel.path, ov.join("nes overlay.png"));
        let bezel = resolve_bezel(&rom, 3, &entries).expect("carga");
        assert_eq!(bezel.path, ov.join("snes overlay.png"));
        // Índice fuera de rango (fichero borrado tras guardar): None.
        assert!(resolve_bezel(&rom, 9, &entries).is_none());
    }

    #[test]
    fn load_bezel_rejects_wrong_size_and_swaps_to_bgra() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.png");
        write_png(&small, 64, 64, [255, 0, 0, 255]);
        assert!(load_bezel(&small).is_none());
        let ok = dir.path().join("ok.png");
        write_png(&ok, BEZEL_WIDTH, BEZEL_HEIGHT, [255, 0, 0, 255]);
        let bezel = load_bezel(&ok).expect("720x480 válido");
        assert_eq!(&bezel.rgba[..4], &[0, 0, 255, 255], "RGB→BGRA");
        assert_eq!(bezel.rgba.len(), (BEZEL_WIDTH * BEZEL_HEIGHT * 4) as usize);
    }
}
