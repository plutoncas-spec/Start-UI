//! General wallpaper following the NextUI/MinUI `.media` convention.
//!
//! The wallpaper is decoded and scaled to the screen once at startup. Every
//! screen then copies that cached frame, so drawing stays allocation-free and
//! cannot flicker. No per-system art is loaded or cached at all.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Instant, SystemTime};

use image::ImageFormat;
use start_core::AccentColor;
use start_gfx::{Color, Framebuffer};

/// Fondo predeterminado integrado (`assets/images/bg/bg.png`): se usa
/// como respaldo embebido cuando la SD aún no tiene fondos personalizados
/// (primer arranque tras instalar), en vez de un fondo liso vacío.
pub const DEFAULT_WALLPAPER_PNG: &[u8] = include_bytes!("../../../assets/images/bg/bg.png");

/// One pre-scaled `0x00RRGGBB` wallpaper for the whole UI.
pub struct Backdrops {
    width: usize,
    height: usize,
    /// Empty means solid black.
    general: Vec<u32>,
}

impl Backdrops {
    /// No image: every screen falls back to solid black. Also used by tests.
    pub fn none() -> Self {
        Self {
            width: 0,
            height: 0,
            general: Vec::new(),
        }
    }

    /// Decode and scale the general wallpaper once, at startup.
    pub fn load(sdcard: &Path, width: u32, height: u32) -> Self {
        Self::load_with_choice(sdcard, None, width, height)
    }

    /// Como [`Backdrops::load`], pero elige el fondo cuyo nombre de archivo
    /// coincide con `selected_name` dentro de [`list_general_backgrounds`].
    /// Si `selected_name` es `None` o el archivo ya no existe en disco, cae
    /// back a [`find_general_background`].
    pub fn load_with_choice(
        sdcard: &Path,
        selected_name: Option<&str>,
        width: u32,
        height: u32,
    ) -> Self {
        let width = width.max(1) as usize;
        let height = height.max(1) as usize;

        let decoded = chosen_general_background(sdcard, selected_name)
            .and_then(|path| {
                log::info!("loading wallpaper: {}", path.display());
                decode(&path)
            })
            // Sin fondos en la SD: respaldo embebido predeterminado.
            .or_else(|| {
                log::info!("no wallpaper on SD; using embedded default bg.png");
                decode_default_wallpaper()
            });
        let general = decoded.map(|image| {
            let scaled = scale_nearest(&image.pixels, image.width, image.height, width, height);
            to_frame(&scaled, width, height)
        });

        let backdrops = Self {
            width,
            height,
            general: general.unwrap_or_default(),
        };
        if backdrops.general.is_empty() {
            log::info!("no wallpaper found; using solid black");
        }
        backdrops
    }

    /// Recarga el fondo general cacheado sin reconstruir `Backdrops`.
    pub fn reload_general(
        &mut self,
        sdcard: &Path,
        selected_name: Option<&str>,
        width: u32,
        height: u32,
    ) {
        *self = Self::load_with_choice(sdcard, selected_name, width, height);
    }

    /// Copy the cached wallpaper into the display. The same frame is used by
    /// Systems, games, the modal and settings.
    pub fn draw(&self, fb: &mut Framebuffer) {
        if self.general.len() != self.width * self.height || self.general.len() != fb.pixels().len()
        {
            fb.clear(Color::BLACK);
            return;
        }
        fb.pixels_mut().copy_from_slice(&self.general);
    }
}

/// Fondos extra de la SD: imágenes (`.png`/`.jpg`/`.jpeg`) de
/// `<sdcard>/Wallpapers` ordenadas por nombre y deduplicadas, **sin**
/// ningún `bg.png`: ese nombre es siempre el fondo predeterminado
/// embebido (slot 0 de la lista unificada en la UI), viva o no en disco
/// (`.media/bg.png` incluido). Si `Wallpapers` no tiene imágenes, se
/// buscan en `<sdcard>/assets/images/bg`.
pub fn list_general_backgrounds(sdcard: &Path) -> Vec<PathBuf> {
    #[allow(unused_mut)]
    let mut paths = list_general_backgrounds_sdcard(sdcard);
    // Modo escritorio (no `device`): sin extras en la SD, usar los del
    // repo en `<CARGO_MANIFEST_DIR>/../../assets/images/bg` (sin `bg.png`).
    #[cfg(not(feature = "device"))]
    {
        if paths.is_empty() {
            let repo_bg =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/images/bg");
            paths = scan_images(&repo_bg)
                .into_iter()
                .filter(|path| !is_default_wallpaper_name(path))
                .collect();
            paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        }
    }
    dedupe_by_name(paths)
}

/// `true` para el nombre del fondo predeterminado embebido (`bg.png`),
/// que nunca cuenta como fondo extra aunque exista en disco.
fn is_default_wallpaper_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("bg.png"))
}

/// Variante sin fallback al repo: solo extras de `<sdcard>`.
fn list_general_backgrounds_sdcard(sdcard: &Path) -> Vec<PathBuf> {
    let mut paths = scan_images(&sdcard.join("Wallpapers"));
    if paths.is_empty() {
        // `Wallpapers` vacío: extras en `<sdcard>/assets/images/bg`.
        paths = scan_images(&sdcard.join("assets").join("images").join("bg"));
    }
    paths.retain(|path| !is_default_wallpaper_name(path));
    paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    dedupe_by_name(paths)
}

/// Deduplica por nombre de archivo normalizado (minúsculas), conservando
/// la primera aparición.
fn dedupe_by_name(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let key = path
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if seen.insert(key) {
            out.push(path);
        }
    }
    out
}

/// Imágenes `.png`/`.jpg`/`.jpeg` (case-insensitive) directamente dentro
/// de `dir`, sin ordenar.
fn scan_images(dir: &Path) -> Vec<PathBuf> {
    match fs::read_dir(dir) {
        Ok(read_dir) => read_dir
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| {
                            ext.eq_ignore_ascii_case("png")
                                || ext.eq_ignore_ascii_case("jpg")
                                || ext.eq_ignore_ascii_case("jpeg")
                        })
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Fondo elegido: `None` (o el nombre legado `bg.png`) es el
/// predeterminado embebido; cualquier otro nombre se busca entre los
/// fondos extra de [`list_general_backgrounds`]. Sin coincidencia vuelve
/// `None` y el llamador usa el embebido.
fn chosen_general_background(sdcard: &Path, selected_name: Option<&str>) -> Option<PathBuf> {
    let name = selected_name?;
    if name.eq_ignore_ascii_case("bg.png") {
        return None;
    }
    list_general_backgrounds(sdcard)
        .into_iter()
        .find(|path| path.file_name().and_then(|n| n.to_str()) == Some(name))
}

/// `<sdcard>/.media/bg.png`, then `Wallpapers/bg.png`, then the first PNG in
/// `Wallpapers/`. Sorted for a deterministic fallback across SD card filesystems.
pub fn find_general_background(sdcard: &Path) -> Option<PathBuf> {
    let media = sdcard.join(".media").join("bg.png");
    if media.is_file() {
        return Some(media);
    }
    let wallpaper = sdcard.join("Wallpapers").join("bg.png");
    if wallpaper.is_file() {
        return Some(wallpaper);
    }
    let mut pngs = scan_images(&sdcard.join("Wallpapers"));
    pngs.sort();
    pngs.into_iter().next()
}

/// Decodifica el fondo predeterminado embebido (`bg/bg.png`).
fn decode_default_wallpaper() -> Option<Decoded> {
    let image =
        image::load_from_memory_with_format(DEFAULT_WALLPAPER_PNG, ImageFormat::Png).ok()?;
    let width = image.width() as usize;
    let height = image.height() as usize;
    let raw = image.into_rgba8().into_raw();
    Some(Decoded {
        pixels: raw,
        width,
        height,
    })
}

fn decode(path: &Path) -> Option<Decoded> {
    let image = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let width = image.width() as usize;
    let height = image.height() as usize;
    let raw = image.into_rgba8().into_raw();
    Some(Decoded {
        pixels: raw,
        width,
        height,
    })
}

struct Decoded {
    pixels: Vec<u8>,
    width: usize,
    height: usize,
}

/// Carátula RGBA cacheada por ruta: normalizada a 300x300 con la máscara
/// de esquinas redondeadas aplicada sobre su canal alfa.
#[derive(Debug, Clone)]
pub struct CoverImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Capacidad de la caché LRU de portadas ya procesadas (`300×300` RGBA).
pub(crate) const COVER_CACHE_CAPACITY: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CoverKey {
    Rom(PathBuf),
    Cover(PathBuf),
}

/// Cola LIFO del hilo trabajador de portadas.
///
/// La portada de la selección actual (`priority`) siempre se procesa
/// antes que cualquier prefetch. Cada trabajo lleva la **generación** de
/// selección con la que se encoló: al cambiar de selección, la generación
/// avanza y todo lo encolado con la vieja se descarta al extraerlo, sin
/// decodificarlo. Una portada ya en curso de decodificación no se puede
/// cancelar, pero solo hay una y su resultado solo poblará la caché.
#[derive(Default)]
struct CoverWorkQueue {
    /// Trabajo de la selección actual: máximo uno, siempre el primero.
    priority: Option<(CoverKey, std::time::Instant, u64)>,
    /// Prefetch de vecinas (FIFO, prioridad baja) de la generación vigente.
    prefetch: VecDeque<(CoverKey, std::time::Instant, u64)>,
    /// Generación de selección vigente; lo de otra generación es obsoleto.
    generation: u64,
    shutdown: bool,
}

impl CoverWorkQueue {
    /// Encola una vecina a prioridad baja si pertenece a la generación
    /// vigente y no está ya en cola ni como prioridad.
    fn push_prefetch(&mut self, key: CoverKey, enqueued_at: std::time::Instant, generation: u64) {
        if generation != self.generation {
            return;
        }
        if matches!(&self.priority, Some((queued, _, _)) if queued == &key) {
            return;
        }
        if self.prefetch.iter().any(|(queued, _, _)| queued == &key) {
            return;
        }
        self.prefetch.push_back((key, enqueued_at, generation));
    }

    /// Deja `key` como prioridad inmediata de `generation`, cancelando la
    /// prioridad y el prefetch anteriores. Devuelve las claves canceladas
    /// para limpiar `pending`.
    fn push_priority(
        &mut self,
        key: CoverKey,
        enqueued_at: std::time::Instant,
        generation: u64,
    ) -> Vec<CoverKey> {
        self.generation = generation;
        let mut removed = Vec::new();
        if let Some((old, _, _)) = self.priority.take() {
            if old != key {
                removed.push(old);
            }
        }
        for (queued, _, _) in self.prefetch.drain(..) {
            if queued != key {
                removed.push(queued);
            }
        }
        self.priority = Some((key, enqueued_at, generation));
        removed
    }

    /// Avanza la generación y cancela todo lo encolado (prioridad y
    /// prefetch). Devuelve las claves canceladas para limpiar `pending`.
    fn invalidate(&mut self, generation: u64) -> Vec<CoverKey> {
        self.generation = generation;
        let mut removed = Vec::new();
        if let Some((old, _, _)) = self.priority.take() {
            removed.push(old);
        }
        removed.extend(self.prefetch.drain(..).map(|(queued, _, _)| queued));
        removed
    }

    /// Cancela todo lo en cola salvo `keep` (si está). Devuelve las claves
    /// canceladas para limpiar `pending`.
    fn cancel_except(&mut self, keep: Option<&CoverKey>) -> Vec<CoverKey> {
        let mut removed = Vec::new();
        if let Some(job) = self.priority.take() {
            if Some(&job.0) == keep {
                self.priority = Some(job);
            } else {
                removed.push(job.0);
            }
        }
        let mut retained = VecDeque::new();
        for job in self.prefetch.drain(..) {
            if Some(&job.0) == keep {
                retained.push_back(job);
            } else {
                removed.push(job.0);
            }
        }
        self.prefetch = retained;
        removed
    }

    /// Extrae el siguiente trabajo válido: primero la prioridad vigente y
    /// después el prefetch FIFO, descartando lo de generaciones viejas.
    fn take_next(&mut self) -> Option<(CoverKey, std::time::Instant)> {
        loop {
            if let Some((key, enqueued_at, generation)) = self.priority.take() {
                if generation == self.generation {
                    return Some((key, enqueued_at));
                }
                continue;
            }
            match self.prefetch.pop_front() {
                Some((key, enqueued_at, generation)) if generation == self.generation => {
                    return Some((key, enqueued_at))
                }
                Some(_) => continue,
                None => return None,
            }
        }
    }
}

/// Trabajo de escritura de caché en disco: lo procesa un hilo escritor
/// dedicado para que el worker de decodificación nunca espere a `sync_all`.
struct CoverWriteJob {
    key: CoverKey,
    path: PathBuf,
    image: CoverImage,
}

/// Telemetría de una solicitud de portada, medida con `Instant` en el
/// trabajador y completada con la latencia de presentación en el hilo
/// principal. Se vuelca como una línea por portada (ver
/// [`log_cover_telemetry`]).
#[derive(Debug, Clone)]
pub struct CoverTelemetry {
    pub name: String,
    pub orig_w: u32,
    pub orig_h: u32,
    /// `RAM_HIT`, `SD_CACHE_HIT` o `SD_CACHE_MISS`.
    pub source: &'static str,
    /// Motivo exacto del miss (`no_cache_file`, `size_mismatch`…)
    /// o vacío en los hits.
    pub miss_reason: &'static str,
    /// Directorio de caché persistente usado (ruta en la microSD).
    pub cache_dir: String,
    pub queue_wait_ms: u128,
    pub disk_read_decode_ms: u128,
    pub resize_ms: u128,
    pub mask_ms: u128,
    pub cache_write_ms: u128,
    pub total_worker_ms: u128,
    /// Instante en que el trabajador terminó de procesar la portada.
    pub finished_at: std::time::Instant,
}

impl CoverTelemetry {
    fn blank(name: String, finished_at: std::time::Instant) -> Self {
        Self {
            name,
            orig_w: 0,
            orig_h: 0,
            source: "SD_CACHE_MISS",
            miss_reason: "",
            cache_dir: "-".to_string(),
            queue_wait_ms: 0,
            disk_read_decode_ms: 0,
            resize_ms: 0,
            mask_ms: 0,
            cache_write_ms: 0,
            total_worker_ms: 0,
            finished_at,
        }
    }
}

/// Escribe una línea de telemetría en `stderr` y, en builds de dispositivo,
/// también en `/tmp/start-ui-covers.log`. El archivo se trunca al superar
/// 64 KB para quedarse solo con los eventos más recientes sin crecer sin
/// límite en la tmpfs del dispositivo.
fn log_cover_line(line: &str) {
    eprintln!("{line}");
    #[cfg(feature = "device")]
    {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("/tmp/start-ui-covers.log")
        {
            if file.metadata().map(|meta| meta.len()).unwrap_or(0) > 64 * 1024 {
                if let Err(error) = file.set_len(0) {
                    log::debug!("cannot truncate cover log: {error}");
                }
            }
            let _ = writeln!(file, "{line}");
        }
    }
}

/// Vuelca la línea completa de una portada procesada por el trabajador.
/// `present_latency_ms` es el tiempo desde que el trabajador terminó la
/// portada hasta que el hilo principal la presentó, si ya se presentó
/// cuando se escribió la caché; `-1` si aún no constaba.
pub fn log_cover_telemetry(telemetry: &CoverTelemetry, present_latency_ms: Option<u128>) {
    let present = match present_latency_ms {
        Some(ms) => ms.to_string(),
        None => "-1".to_string(),
    };
    log_cover_line(&format!(
        "cover name={} source={} miss_reason={} cache_dir={} orig={}x{} queue_wait_ms={} disk_read_decode_ms={} read_decode_ms={} resize_ms={} mask_ms={} resize_mask_ms={} cache_write_ms={} total_worker_ms={} present_latency_ms={} present_ms={}",
        telemetry.name,
        telemetry.source,
        if telemetry.miss_reason.is_empty() {
            "-"
        } else {
            telemetry.miss_reason
        },
        telemetry.cache_dir,
        telemetry.orig_w,
        telemetry.orig_h,
        telemetry.queue_wait_ms,
        telemetry.disk_read_decode_ms,
        telemetry.disk_read_decode_ms,
        telemetry.resize_ms,
        telemetry.mask_ms,
        telemetry.resize_ms + telemetry.mask_ms,
        telemetry.cache_write_ms,
        telemetry.total_worker_ms,
        present,
        present,
    ));
}

/// Vuelca la latencia de presentación medida en el hilo principal cuando
/// el frame con la portada se dibuja/presenta tras recibirla.
pub fn log_cover_present(name: &str, present_latency_ms: u128) {
    log_cover_line(&format!(
        "cover-present name={name} present_latency_ms={present_latency_ms}"
    ));
}

/// Nombre visible de una clave de portada para la telemetría.
fn cover_key_name(key: &CoverKey) -> String {
    let path = match key {
        CoverKey::Rom(rom) => rom,
        CoverKey::Cover(cover) => cover,
    };
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "?".to_string())
}

/// Cola compartida entre el hilo principal y el trabajador.
type SharedCoverQueue = Arc<(Mutex<CoverWorkQueue>, Condvar)>;

fn lock_cover_queue(shared: &SharedCoverQueue) -> MutexGuard<'_, CoverWorkQueue> {
    shared
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Caché LRU asíncrona de portadas para la navegación en `Games` y similares.
///
/// La lectura de disco, la decodificación, el reescalado a `300×300` y la
/// aplicación de `cover_mask.png` ocurren en un hilo trabajador; el hilo
/// principal nunca se bloquea esperándolas. La clave de caché es la ruta
/// real de la ROM (`CoverKey::Rom`), independiente de la pantalla: un
/// `RAM_HIT` se sirve síncrono en la misma llamada a `select_key`, sin
/// esperar a un segundo `poll()`. Mientras la portada de la selección
/// actual sigue en curso (sin entrada aún), [`CoverCache::image`] mantiene
/// visible la última portada mostrada (hold-last-cover) para no parpadear
/// al placeholder vacío; solo un miss confirmado (entrada negativa) o la
/// ausencia de una selección previa devuelven `None`. Llamar a
/// [`CoverCache::poll`] una vez por frame incorpora los resultados.
///
/// La cola separa prioridad (selección actual) de prefetch (vecinas, FIFO
/// a baja prioridad) y lleva una generación por selección: al cambiar de
/// juego, lo encolado de la generación anterior se descarta sin
/// decodificar. Las portadas procesadas se reutilizan desde una caché
/// persistente en disco (directorio fijado con `with_disk_cache_dir`, ver
/// `load_cover_timed`), escrita por un hilo escritor dedicado para que el
/// worker de decodificación nunca espere a `sync_all`.
///
/// Las ausencias (`None`) son estables: se conservan en selección y en
/// prefetch mientras el `mtime` de su carpeta `.media/` no cambie; la
/// invalidación por `mtime` las purga para recargar portadas nuevas o
/// reemplazadas sin reiniciar.
type CoverResultReceiver = Receiver<(CoverKey, Option<CoverImage>, Option<CoverTelemetry>)>;

pub struct CoverCache {
    current: Option<CoverKey>,
    /// Última portada efectivamente mostrada (copia retenida): se sirve
    /// mientras la selección actual no tiene entrada todavía (en curso),
    /// y se descarta en cuanto la selección actual confirma miss.
    held_cover: Option<CoverImage>,
    /// Más reciente primero; incluye ausencias (`None`) estables hasta que
    /// el `mtime` de su `.media/` las invalide.
    entries: Vec<(CoverKey, Option<CoverImage>)>,
    pending: HashSet<CoverKey>,
    /// Generación de la selección vigente (avanza en cada cambio): lo
    /// encolado con otra generación es obsoleto y se descarta sin decode.
    generation: u64,
    /// Canal acotado hacia el hilo escritor de la caché en disco.
    write_tx: Option<SyncSender<CoverWriteJob>>,
    /// Último `mtime` visto por carpeta `.media/`; ver
    /// [`CoverCache::invalidate_changed_media_dirs`].
    media_mtimes: HashMap<PathBuf, SystemTime>,
    worker_queue: Option<SharedCoverQueue>,
    result_rx: Option<CoverResultReceiver>,
    /// Telemetría de la selección actual ya incorporada, pendiente de que
    /// el hilo principal la presente y vuelque `present_latency_ms`.
    current_telemetry: Option<CoverTelemetry>,
    /// `(finished_at, presented_at)` de la última portada presentada,
    /// compartido con el trabajador para cerrar su latencia al terminar
    /// de escribir la caché en disco.
    presented_at: Arc<Mutex<Option<(Instant, Instant)>>>,
    /// Directorio persistente de la caché en disco (microSD en device).
    /// `None` desactiva la caché persistente y siempre se decodifica.
    disk_cache_dir: Option<PathBuf>,
}

impl Drop for CoverCache {
    fn drop(&mut self) {
        if let Some(shared) = self.worker_queue.as_ref() {
            lock_cover_queue(shared).shutdown = true;
            shared.1.notify_all();
        }
    }
}

impl CoverCache {
    pub fn none() -> Self {
        Self {
            current: None,
            held_cover: None,
            entries: Vec::new(),
            pending: HashSet::new(),
            generation: 0,
            write_tx: None,
            media_mtimes: HashMap::new(),
            worker_queue: None,
            result_rx: None,
            current_telemetry: None,
            presented_at: Arc::new(Mutex::new(None)),
            disk_cache_dir: None,
        }
    }

    /// Fija el directorio persistente donde el trabajador guarda/lee las
    /// portadas ya procesadas. Debe llamarse antes de la primera petición
    /// (la sesión lo hace al construirse); sin él no hay caché en disco.
    pub fn with_disk_cache_dir(mut self, dir: PathBuf) -> Self {
        self.disk_cache_dir = Some(dir);
        self
    }

    /// Portada a dibujar ahora: la de la selección actual si ya llegó
    /// (RAM hit síncrono, también al cambiar de pantalla porque la clave
    /// es la ruta de la ROM); si aún está en curso (sin entrada), la
    /// última mostrada —sin parpadeo al placeholder—; `None` solo con
    /// miss confirmado de la selección actual o sin selección retenida.
    pub fn image(&self) -> Option<&CoverImage> {
        let current = self.current.as_ref()?;
        match self.entries.iter().find(|(key, _)| key == current) {
            Some((_, Some(image))) => Some(image),
            Some((_, None)) => None,
            None => self.held_cover.as_ref(),
        }
    }

    pub fn clear(&mut self) {
        self.current = None;
        self.current_telemetry = None;
        *self.presented_at.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.generation = self.generation.wrapping_add(1);
        self.cancel_queued_except(None);
    }

    /// Incorpora sin bloquear los resultados que el trabajador ya haya
    /// enviado y, si la selección actual ya ha terminado, libera el
    /// prefetch de vecinas que estaba diferido. Devuelve `true` si llegó
    /// algún resultado nuevo, para que el bucle principal repinte en el
    /// acto sin esperar a la siguiente entrada.
    pub fn poll(&mut self) -> bool {
        let mut ready = Vec::new();
        if let Some(rx) = self.result_rx.as_ref() {
            while let Ok(result) = rx.try_recv() {
                ready.push(result);
            }
        }
        let changed = !ready.is_empty();
        for (key, image, telemetry) in ready {
            self.pending.remove(&key);
            let is_current = self.current.as_ref() == Some(&key);
            let has_image = image.is_some();
            if is_current {
                // Hold-last-cover: la selección actual acaba de mostrarse
                // (se retiene como respaldo de la siguiente en curso) o
                // acaba de confirmar miss (se descarta lo retenido y se
                // muestra el placeholder al instante).
                if has_image {
                    self.held_cover = image.clone();
                } else {
                    self.held_cover = None;
                }
            }
            self.insert(key, image);
            if is_current && has_image {
                self.current_telemetry = telemetry;
            }
        }
        changed
    }

    /// ¿Hay portadas pedidas aún sin resultado? Lo usa el bucle principal
    /// para acortar su espera mientras el trabajador está ocupado.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Toma la telemetría de la portada actual recién incorporada (o de un
    /// `RAM_HIT` al seleccionarla), para medir su latencia de presentación.
    pub fn take_current_telemetry(&mut self) -> Option<CoverTelemetry> {
        self.current_telemetry.take()
    }

    /// Marca que la portada actual se está presentando ahora, para que el
    /// trabajador pueda cerrar su `present_latency_ms` al terminar de
    /// escribir la caché en disco ya con la imagen en pantalla.
    pub fn note_presented(&self, now: Instant) {
        if let Some(telemetry) = self.current_telemetry.as_ref() {
            let mut slot = self
                .presented_at
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.is_none() {
                *slot = Some((telemetry.finished_at, now));
            }
        }
    }

    /// Marca `rom` como selección actual y la solicita al trabajador si falta.
    ///
    /// Una ausencia cacheada es estable: se respeta en selección y en
    /// prefetch hasta que el `mtime` de su `.media/` la invalide (ver
    /// `invalidate_changed_media_dirs`).
    pub fn ensure_rom(&mut self, rom: Option<&Path>) {
        self.select_key(rom.map(|path| CoverKey::Rom(path.to_path_buf())));
    }

    /// Resuelve la portada de `rom` de forma **síncrona** en el hilo
    /// llamante (mismo `process_cover_key` que usa el trabajador), dejándola
    /// lista en RAM antes del primer frame — igual que el fondo, que se
    /// carga síncronamente en `Session::new`. Pensado solo para la portada
    /// inicial y para la selección destino al salir del splash: la
    /// navegación habitual sigue siendo asíncrona (`ensure_rom`).
    ///
    /// Si la clave ya está en RAM (imagen o miss estable) delega en
    /// `select_key` y retorna al instante. En caso contrario asegura el
    /// trabajador/escritor, actualiza `current`/generación como
    /// `select_key`, decodifica aquí mismo, inserta el resultado, retiene
    /// la imagen (o descarta lo retenido si es miss) y encola la escritura
    /// a disco por el canal acotado si hay payload.
    pub fn prime_sync(&mut self, rom: Option<&Path>) {
        let Some(key) = rom.map(|path| CoverKey::Rom(path.to_path_buf())) else {
            self.select_key(None);
            return;
        };
        self.poll();
        if self.entries.iter().any(|(k, _)| k == &key) {
            self.select_key(Some(key));
            return;
        }
        self.spawn_worker();
        let changed = self.current.as_ref() != Some(&key);
        self.current = Some(key.clone());
        if changed {
            self.generation = self.generation.wrapping_add(1);
            self.current_telemetry = None;
            *self.presented_at.lock().unwrap_or_else(|p| p.into_inner()) = None;
            self.invalidate_queued(self.generation);
        }
        let now = Instant::now();
        let (image, mut telemetry, write_payload) =
            process_cover_key(&key, now, now, self.disk_cache_dir.as_deref());
        telemetry.finished_at = Instant::now();
        self.pending.remove(&key);
        let has_image = image.is_some();
        self.held_cover = image.clone();
        self.insert(key.clone(), image);
        if has_image {
            self.current_telemetry = Some(telemetry);
        }
        if let Some((path, write_image)) = write_payload {
            if let Some(tx) = &self.write_tx {
                let _ = tx.try_send(CoverWriteJob {
                    key: CoverKey::Cover(path.clone()),
                    path,
                    image: write_image,
                });
            }
        }
    }

    /// Precarga portadas vecinas en segundo plano, en el orden dado y con
    /// prioridad baja **de inmediato** (sin esperar a que termine la
    /// selección actual): la cola con generaciones descarta lo obsoleto
    /// si el usuario sigue desplazándose. Las ausencias vecinas cacheadas
    /// no se reintentan mientras su `.media/` no cambie.
    pub fn prefetch_roms(&mut self, roms: &[PathBuf]) {
        self.poll();
        let keys: Vec<CoverKey> = roms
            .iter()
            .map(|rom| CoverKey::Rom(rom.clone()))
            .filter(|key| Some(key) != self.current.as_ref())
            .collect();
        self.enqueue_prefetch_batch(keys);
    }

    /// Compatibilidad: selecciona directamente una ruta de portada ya resuelta.
    pub fn ensure(&mut self, path: Option<PathBuf>) {
        self.select_key(path.map(CoverKey::Cover));
    }

    fn select_key(&mut self, key: Option<CoverKey>) {
        let changed = self.current != key;
        self.poll();
        self.current = key.clone();
        if changed {
            // Nueva generación: lo encolado de la selección anterior se
            // invalida (se descarta sin decodificar) y la prioridad pasa
            // a ser solo la nueva selección.
            self.generation = self.generation.wrapping_add(1);
            self.current_telemetry = None;
            *self.presented_at.lock().unwrap_or_else(|p| p.into_inner()) = None;
            self.invalidate_queued(self.generation);
        }
        let Some(key) = key else {
            return;
        };
        match self.entries.iter().position(|(k, _)| k == &key) {
            Some(pos) if self.entries[pos].1.is_some() => {
                // Acierto en RAM: telemetría a cero salvo la presentación,
                // que mide el hilo principal en este mismo frame.
                let (w, h) = self.entries[pos]
                    .1
                    .as_ref()
                    .map(|image| (image.width, image.height))
                    .unwrap_or((0, 0));
                self.touch(&key);
                // RAM hit síncrono (clave = ruta ROM, da igual la pantalla
                // de origen): queda retenida como última mostrada en esta
                // misma llamada, sin esperar a otro `poll()`.
                self.held_cover = self.entries[pos].1.clone();
                let mut telemetry = CoverTelemetry::blank(cover_key_name(&key), Instant::now());
                telemetry.source = "RAM_HIT";
                telemetry.orig_w = w;
                telemetry.orig_h = h;
                telemetry.finished_at = Instant::now();
                self.current_telemetry = Some(telemetry);
            }
            Some(_) => {
                // Ausencia cacheada: estable mientras el `mtime` de su
                // `.media/` no cambie (`invalidate_changed_media_dirs` la
                // purga en ese caso). No se borra ni se reintenta, y `image`
                // devuelve `None` al instante: se descarta lo retenido
                // para no seguir mostrando la portada del juego anterior.
                self.held_cover = None;
            }
            None => {
                self.request_one(key, true);
            }
        }
    }

    /// Avanza la generación en cola y cancela prioridad+prefetch vigentes,
    /// limpiando `pending` de lo cancelado.
    fn invalidate_queued(&mut self, generation: u64) {
        let Some(shared) = self.worker_queue.clone() else {
            return;
        };
        let removed = lock_cover_queue(&shared).invalidate(generation);
        for stale in removed {
            self.pending.remove(&stale);
        }
        shared.1.notify_all();
    }

    /// Invalidación ligera por `mtime` de las carpetas `.media/` de `roms`.
    ///
    /// Pensada para llamarse solo al cambiar de selección o de ruta (nunca
    /// por frame): si la carpeta de un juego cambió desde la última
    /// comprobación, se purgan sus entradas LRU —y las marcas en vuelo— para
    /// que la siguiente petición recargue cualquier portada nueva o
    /// reemplazada. Si la carpeta no existe, se olvida su `mtime` y se purgan
    /// igualmente sus entradas.
    pub fn invalidate_changed_media_dirs(&mut self, roms: &[PathBuf]) {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for rom in roms {
            if let Some(dir) = media_dir_for_rom(rom) {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
        }
        for dir in dirs {
            match fs::metadata(&dir).and_then(|meta| meta.modified()) {
                Ok(modified) => {
                    let changed = self
                        .media_mtimes
                        .get(&dir)
                        .map(|seen| *seen != modified)
                        .unwrap_or(false);
                    if changed {
                        self.purge_media_dir(&dir);
                    }
                    self.media_mtimes.insert(dir, modified);
                }
                Err(_) => {
                    self.media_mtimes.remove(&dir);
                    self.purge_media_dir(&dir);
                }
            }
        }
    }

    fn purge_media_dir(&mut self, dir: &Path) {
        self.entries
            .retain(|(key, _)| !entry_in_media_dir(key, dir));
        self.pending.retain(|key| !entry_in_media_dir(key, dir));
        // Lo aún en cola para esta carpeta tampoco debe procesarse: la
        // siguiente petición lo recargará ya invalidado.
        if let Some(shared) = self.worker_queue.clone() {
            let mut queue = lock_cover_queue(&shared);
            if matches!(&queue.priority, Some((key, _, _)) if entry_in_media_dir(key, dir)) {
                queue.priority = None;
            }
            queue
                .prefetch
                .retain(|(key, _, _)| !entry_in_media_dir(key, dir));
        }
        // El índice de resolución de esta carpeta caduca con su `mtime`:
        // la siguiente resolución lo reconstruirá escaneando una vez.
        drop_media_index(dir);
    }

    fn touch(&mut self, key: &CoverKey) -> bool {
        let Some(pos) = self.entries.iter().position(|(k, _)| k == key) else {
            return false;
        };
        let entry = self.entries.remove(pos);
        self.entries.insert(0, entry);
        true
    }

    fn insert(&mut self, key: CoverKey, image: Option<CoverImage>) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            self.entries.remove(pos);
        }
        self.entries.insert(0, (key, image));
        self.entries.truncate(COVER_CACHE_CAPACITY);
    }

    /// Registra `key` en `pending` si procede. Devuelve `true` solo para
    /// claves nuevas que hay que encolar. Una clave ya en caché —imagen o
    /// ausencia estable— devuelve `false` sin tocar su entrada.
    fn prepare_request(&mut self, key: &CoverKey) -> bool {
        if self.entries.iter().any(|(k, _)| k == key) {
            return false;
        }
        self.pending.insert(key.clone())
    }

    fn request_one(&mut self, key: CoverKey, priority: bool) {
        if !self.prepare_request(&key) {
            // Ya en vuelo (o ya cacheada): una prioridad aun así promueve
            // la clave a prioridad de la generación vigente, cancelando
            // lo demás en cola para procesarse lo antes posible.
            if priority {
                self.promote(&key);
            }
            return;
        }
        self.spawn_worker();
        let Some(shared) = self.worker_queue.clone() else {
            self.pending.remove(&key);
            self.result_rx = None;
            return;
        };
        let removed = {
            let mut queue = lock_cover_queue(&shared);
            if priority {
                queue.push_priority(key.clone(), Instant::now(), self.generation)
            } else {
                queue.push_prefetch(key.clone(), Instant::now(), self.generation);
                Vec::new()
            }
        };
        for stale in removed {
            if stale != key {
                self.pending.remove(&stale);
            }
        }
        shared.1.notify_all();
    }

    /// Promueve una clave ya en vuelo/encolada a prioridad de la generación
    /// vigente, cancelando el resto de la cola.
    fn promote(&mut self, key: &CoverKey) {
        let Some(shared) = self.worker_queue.clone() else {
            return;
        };
        let removed = {
            let mut queue = lock_cover_queue(&shared);
            queue.push_priority(key.clone(), Instant::now(), self.generation)
        };
        for stale in removed {
            if stale != *key {
                self.pending.remove(&stale);
            }
        }
        shared.1.notify_all();
    }

    /// Encola un lote de prefetch conservando su orden (FIFO): el primer
    /// vecino pedido es el primero en procesarse tras la prioridad.
    fn enqueue_prefetch_batch(&mut self, keys: Vec<CoverKey>) {
        let fresh: Vec<CoverKey> = keys
            .into_iter()
            .filter(|key| self.prepare_request(key))
            .collect();
        if fresh.is_empty() {
            return;
        }
        self.spawn_worker();
        let Some(shared) = self.worker_queue.clone() else {
            for key in &fresh {
                self.pending.remove(key);
            }
            self.result_rx = None;
            return;
        };
        {
            let mut queue = lock_cover_queue(&shared);
            for key in fresh.iter() {
                queue.push_prefetch(key.clone(), Instant::now(), self.generation);
            }
        }
        shared.1.notify_all();
    }

    /// Cancela lo encolado salvo `keep`, limpiando `pending` de lo cancelado
    /// para que esas claves puedan volver a pedirse más tarde.
    fn cancel_queued_except(&mut self, keep: Option<&CoverKey>) {
        let Some(shared) = self.worker_queue.clone() else {
            return;
        };
        let removed = lock_cover_queue(&shared).cancel_except(keep);
        for stale in removed {
            self.pending.remove(&stale);
        }
        shared.1.notify_all();
    }

    fn spawn_worker(&mut self) {
        if self.worker_queue.is_some() {
            return;
        }
        let shared: SharedCoverQueue =
            Arc::new((Mutex::new(CoverWorkQueue::default()), Condvar::new()));
        let worker_queue = shared.clone();
        let presented_at = self.presented_at.clone();
        let disk_cache_dir = self.disk_cache_dir.clone();
        let (result_tx, result_rx) =
            channel::<(CoverKey, Option<CoverImage>, Option<CoverTelemetry>)>();
        // Hilo escritor dedicado: la escritura de la caché en disco
        // (tmp + `sync_all` + rename) nunca bloquea al worker de
        // decodificación. Canal acotado con deduplicación por clave al
        // drenar: si se llena, `try_send` descarta la escritura (la
        // caché es oportunista y se regenerará en la próxima visita).
        if self.write_tx.is_none() && self.disk_cache_dir.is_some() {
            let (write_tx, write_rx) = sync_channel::<CoverWriteJob>(8);
            let writer_cache_dir = self.disk_cache_dir.clone();
            let _ = thread::Builder::new()
                .name("start-cover-writer".into())
                .spawn(move || {
                    while let Ok(first) = write_rx.recv() {
                        let mut batch: HashMap<CoverKey, (PathBuf, CoverImage)> = HashMap::new();
                        batch.insert(first.key, (first.path, first.image));
                        while let Ok(job) = write_rx.try_recv() {
                            batch.insert(job.key, (job.path, job.image));
                        }
                        if let Some(cache_dir) = writer_cache_dir.as_deref() {
                            for (path, image) in batch.values() {
                                if let Err(error) = write_cover_disk_cache(path, cache_dir, image) {
                                    log::debug!(
                                        "cannot persist cover cache for {}: {error}",
                                        path.display()
                                    );
                                }
                            }
                        }
                    }
                });
            self.write_tx = Some(write_tx);
        }
        let write_tx = self.write_tx.clone();
        thread::spawn(move || loop {
            let (key, enqueued_at) = {
                let mut queue = lock_cover_queue(&worker_queue);
                loop {
                    if queue.shutdown {
                        return;
                    }
                    if let Some(next) = queue.take_next() {
                        break next;
                    }
                    queue = worker_queue
                        .1
                        .wait(queue)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            };
            let popped_at = Instant::now();
            let (image, mut telemetry, write_payload) =
                process_cover_key(&key, enqueued_at, popped_at, disk_cache_dir.as_deref());
            telemetry.finished_at = Instant::now();
            // La portada se envía al hilo principal ANTES de escribir el
            // `.rgba` en la microSD, y la escritura la hace el hilo
            // escritor dedicado: el worker pasa al siguiente trabajo al
            // instante, sin esperar nunca a `sync_all`.
            if result_tx
                .send((key, image, Some(telemetry.clone())))
                .is_err()
            {
                return;
            }
            if let Some((path, write_image)) = write_payload {
                if let Some(tx) = &write_tx {
                    let _ = tx.try_send(CoverWriteJob {
                        key: CoverKey::Cover(path.clone()),
                        path,
                        image: write_image,
                    });
                }
            }
            telemetry.total_worker_ms = popped_at.elapsed().as_millis();
            let present_latency_ms = {
                let slot = presented_at
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                slot.and_then(|(finished_at, presented_at)| {
                    (finished_at == telemetry.finished_at).then(|| {
                        presented_at
                            .saturating_duration_since(finished_at)
                            .as_millis()
                    })
                })
            };
            log_cover_telemetry(&telemetry, present_latency_ms);
        });
        self.worker_queue = Some(shared);
        self.result_rx = Some(result_rx);
    }
}

fn media_dir_for_rom(rom: &Path) -> Option<PathBuf> {
    rom.parent().map(|dir| dir.join(".media"))
}

fn entry_in_media_dir(key: &CoverKey, dir: &Path) -> bool {
    match key {
        CoverKey::Rom(rom) => media_dir_for_rom(rom).as_deref() == Some(dir),
        CoverKey::Cover(path) => path.parent() == Some(dir),
    }
}

/// Índice en memoria por carpeta `.media/`: `stem en minúsculas -> ruta`.
/// Se construye con **una sola** lectura del directorio y se reutiliza
/// para todos los juegos de esa carpeta (lookup O(1), 0 syscalls tras el
/// primer escaneo). Lo invalida `purge_media_dir` cuando el `mtime` del
/// directorio cambia (detectado en `invalidate_changed_media_dirs`).
type MediaIndex = HashMap<PathBuf, HashMap<String, PathBuf>>;

fn media_index() -> &'static Arc<Mutex<MediaIndex>> {
    static INDEX: OnceLock<Arc<Mutex<MediaIndex>>> = OnceLock::new();
    INDEX.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

/// Descarta el índice de una carpeta `.media/` (su `mtime` cambió).
fn drop_media_index(dir: &Path) {
    media_index()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(dir);
}

/// Busca carátula en `<rom_dir>/.media/<rom_stem>.png` vía el índice por
/// carpeta (stem case-insensitive), sin releer el directorio en cada juego.
pub fn find_cover(rom: &Path) -> Option<PathBuf> {
    let media = media_dir_for_rom(rom)?;
    let stem = rom.file_stem()?.to_string_lossy().to_lowercase();
    let mut index = media_index()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entries) = index.get(&media) {
        return entries.get(&stem).cloned();
    }
    // Primer uso de esta carpeta: un único escaneo (ordenado para que la
    // elección entre variantes de caso sea determinista). Si la carpeta
    // no existe aún no se cachea nada: podrá aparecer en la próxima visita.
    let read_dir = fs::read_dir(&media).ok()?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false)
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        {
            paths.push(path);
        }
    }
    paths.sort();
    let mut entries: HashMap<String, PathBuf> = HashMap::new();
    for path in paths {
        if let Some(file_stem) = path.file_stem().and_then(|s| s.to_str()) {
            entries.entry(file_stem.to_lowercase()).or_insert(path);
        }
    }
    let found = entries.get(&stem).cloned();
    index.insert(media, entries);
    found
}

fn decode_rgba(path: &Path) -> Option<CoverImage> {
    let file = fs::File::open(path).ok()?;
    let image = image::load(BufReader::new(file), ImageFormat::Png).ok()?;
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    Some(CoverImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Tamaño único de las portadas en pantalla y de la máscara de esquinas.
pub(crate) const COVER_SIZE_PX: u32 = 300;

static COVER_MASK_ALPHA: OnceLock<Vec<u8>> = OnceLock::new();

/// Canal alfa de `assets/cover_mask.png`, decodificado una sola vez. La
/// silueta negra central es opaca y las esquinas exteriores transparentes;
/// sólo se usa el alfa, nunca el RGB negro de la máscara.
fn cover_mask_alpha() -> &'static [u8] {
    COVER_MASK_ALPHA.get_or_init(|| {
        let decoded = image::load_from_memory_with_format(
            include_bytes!("../../../assets/cover_mask.png"),
            ImageFormat::Png,
        )
        .ok()
        .map(|img| {
            if img.width() == COVER_SIZE_PX && img.height() == COVER_SIZE_PX {
                img
            } else {
                img.resize_exact(
                    COVER_SIZE_PX,
                    COVER_SIZE_PX,
                    image::imageops::FilterType::Triangle,
                )
            }
            .into_rgba8()
        });
        decoded
            .map(|rgba| rgba.pixels().map(|p| p[3]).collect())
            .unwrap_or_default()
    })
}

/// Multiplica el alfa de una portada `300x300` por el alfa de la máscara,
/// sin tocar los canales RGB.
fn apply_cover_mask(rgba: &mut [u8], mask_alpha: &[u8]) {
    for (dst, &mask_a) in rgba.chunks_exact_mut(4).zip(mask_alpha.iter()) {
        dst[3] = ((dst[3] as u16 * mask_a as u16) / 255) as u8;
    }
}

/// Base de la portada genérica para juegos sin carátula en disco
/// (`300x300`, ya a tamaño de portada real).
const GENERIC_COVER_PNG: &[u8] = include_bytes!("../../../assets/portada.png");
/// Icono pixel-art compuesto sobre la base genérica (24x24 nativo).
const GENERIC_COVER_ICON_PNG: &[u8] = include_bytes!("../../../assets/pixel icons/image.png");
/// Tinte del icono de la portada genérica (`#864DFF`), igual que el
/// resaltado `START` del splash.
pub(crate) const GENERIC_COVER_ICON_COLOR: (u8, u8, u8) = (134, 77, 255);
/// Y (dentro de los 300 px) del borde superior del icono compuesto:
/// mitad inferior, justo debajo del logo `START` de la base.
pub(crate) const GENERIC_COVER_ICON_Y_PX: usize = 168;
/// Lado del icono ya escalado 2x (24 nativo -> 48).
const GENERIC_COVER_ICON_SIZE_PX: u32 = 48;

/// Portada genérica compuesta una sola vez (`OnceLock`, coste 0 al
/// dibujar): base `portada.png` a 300x300 con la misma máscara de
/// esquinas redondeadas que las portadas reales, e icono `image.png`
/// escalado 2x nearest-neighbor, tintado a [`GENERIC_COVER_ICON_COLOR`]
/// conservando su alfa y compuesto centrado en `y ≈ 168`.
pub(crate) fn generic_cover() -> &'static CoverImage {
    static GENERIC: OnceLock<CoverImage> = OnceLock::new();
    GENERIC.get_or_init(|| {
        let decoded = image::load_from_memory_with_format(GENERIC_COVER_PNG, ImageFormat::Png).ok();
        let Some(base) = decoded else {
            return CoverImage {
                width: 0,
                height: 0,
                rgba: Vec::new(),
            };
        };
        let base = if base.width() == COVER_SIZE_PX && base.height() == COVER_SIZE_PX {
            base
        } else {
            base.resize_exact(
                COVER_SIZE_PX,
                COVER_SIZE_PX,
                image::imageops::FilterType::Nearest,
            )
        };
        let mut rgba = base.into_rgba8().into_raw();
        let size = COVER_SIZE_PX as usize;
        if let Ok(icon_img) =
            image::load_from_memory_with_format(GENERIC_COVER_ICON_PNG, ImageFormat::Png)
        {
            let icon = icon_img
                .resize_exact(
                    GENERIC_COVER_ICON_SIZE_PX,
                    GENERIC_COVER_ICON_SIZE_PX,
                    image::imageops::FilterType::Nearest,
                )
                .into_rgba8();
            let icon_raw = icon.as_raw();
            let icon_w = GENERIC_COVER_ICON_SIZE_PX as usize;
            let x0 = (size - icon_w) / 2;
            let y0 = GENERIC_COVER_ICON_Y_PX;
            for iy in 0..icon_w {
                for ix in 0..icon_w {
                    let src = (iy * icon_w + ix) * 4;
                    let alpha = u32::from(icon_raw[src + 3]);
                    if alpha == 0 {
                        continue;
                    }
                    let dst = ((y0 + iy) * size + (x0 + ix)) * 4;
                    let inv = 255 - alpha;
                    let tint_rgb = [
                        GENERIC_COVER_ICON_COLOR.0,
                        GENERIC_COVER_ICON_COLOR.1,
                        GENERIC_COVER_ICON_COLOR.2,
                    ];
                    for ch in 0..3 {
                        let tint = u32::from(tint_rgb[ch]);
                        let dst_c = u32::from(rgba[dst + ch]);
                        rgba[dst + ch] = ((tint * alpha + dst_c * inv + 127) / 255) as u8;
                    }
                    let dst_a = u32::from(rgba[dst + 3]);
                    rgba[dst + 3] = (alpha + (dst_a * inv + 127) / 255) as u8;
                }
            }
        }
        let mask = cover_mask_alpha();
        if mask.len() == size * size {
            apply_cover_mask(&mut rgba, mask);
        }
        CoverImage {
            width: COVER_SIZE_PX,
            height: COVER_SIZE_PX,
            rgba,
        }
    })
}

/// Logo `start-pixel.png` para la cabecera de About: nativo 128x64
/// escalado 2x (`256x128`) con nearest-neighbor, un solo `OnceLock`.
/// Sin tinte: conserva los colores del asset tal cual.
pub fn start_pixel_logo_2x() -> &'static CoverImage {
    static LOGO: OnceLock<CoverImage> = OnceLock::new();
    LOGO.get_or_init(|| {
        let Ok(decoded) = image::load_from_memory_with_format(
            include_bytes!("../../../assets/Bootlogo/start-pixel.png"),
            ImageFormat::Png,
        ) else {
            return CoverImage {
                width: 0,
                height: 0,
                rgba: Vec::new(),
            };
        };
        let width = decoded.width().saturating_mul(2);
        let height = decoded.height().saturating_mul(2);
        let scaled = decoded.resize_exact(width, height, image::imageops::FilterType::Nearest);
        CoverImage {
            width,
            height,
            rgba: scaled.into_rgba8().into_raw(),
        }
    })
}

/// Tamaño de la textura de sombra suave alrededor de la portada.
pub(crate) const COVER_SHADOW_SIZE_PX: u32 = 320;
const COVER_SHADOW_MARGIN_PX: usize = 10;
pub(crate) const COVER_SHADOW_BLUR_RADIUS: i32 = 6;
pub(crate) const COVER_SHADOW_MAX_ALPHA: u16 = 120;

static COVER_SHADOW: OnceLock<CoverImage> = OnceLock::new();

/// Sombra paralela precalculada desde el alfa de `cover_mask.png`: silueta
/// centrada con 10 px de margen, desenfoque de caja separable y negro puro
/// con opacidad máxima suave.
pub(crate) fn cover_shadow() -> &'static CoverImage {
    COVER_SHADOW.get_or_init(|| {
        let size = COVER_SHADOW_SIZE_PX as usize;
        let mut canvas = vec![0u8; size * size];
        let mask = cover_mask_alpha();
        if mask.len() == (COVER_SIZE_PX * COVER_SIZE_PX) as usize {
            let src = COVER_SIZE_PX as usize;
            for y in 0..src {
                let dst_row = (y + COVER_SHADOW_MARGIN_PX) * size;
                let src_row = y * src;
                for x in 0..src {
                    canvas[dst_row + x + COVER_SHADOW_MARGIN_PX] = mask[src_row + x];
                }
            }
        }
        let blurred = box_blur_alpha(&canvas, size, size, COVER_SHADOW_BLUR_RADIUS);
        let mut rgba = vec![0u8; size * size * 4];
        for (dst, &alpha) in rgba.chunks_exact_mut(4).zip(blurred.iter()) {
            dst[3] = ((alpha as u16 * COVER_SHADOW_MAX_ALPHA) / 255) as u8;
        }
        CoverImage {
            width: COVER_SHADOW_SIZE_PX,
            height: COVER_SHADOW_SIZE_PX,
            rgba,
        }
    })
}

/// Tamaño de la textura del anillo cristalino: portada más 3 px por lado.
pub(crate) const COVER_RING_SIZE_PX: u32 = 306;
const COVER_RING_MARGIN_PX: usize = 3;
const COVER_RING_RADIUS_PX: i32 = 3;
pub(crate) const COVER_RING_MAX_ALPHA: u16 = 62;

static COVER_RING_DEFAULT: OnceLock<CoverImage> = OnceLock::new();
static COVER_RING_CORAL: OnceLock<CoverImage> = OnceLock::new();
static COVER_RING_AMBER: OnceLock<CoverImage> = OnceLock::new();
static COVER_RING_EMERALD: OnceLock<CoverImage> = OnceLock::new();
static COVER_RING_CYAN: OnceLock<CoverImage> = OnceLock::new();
static COVER_RING_COBALT: OnceLock<CoverImage> = OnceLock::new();
static COVER_RING_VIOLET: OnceLock<CoverImage> = OnceLock::new();
static COVER_RING_ROSE: OnceLock<CoverImage> = OnceLock::new();

/// Anillo exterior translúcido precalculado desde el alfa de `cover_mask.png`.
///
/// Expansión radial (disco) de 3 px sobre la silueta suavizada menos la
/// máscara original: el anillo queda por fuera del borde de la portada,
/// translúcido con alfa máximo `COVER_RING_MAX_ALPHA` multiplicado por
/// la cobertura `(expandida − original)`, siguiendo la curva con
/// anti-aliasing. Se genera una sola vez por acento y se cachea; dibujarlo
/// es un `blit_rgba` directo. El RGB es el tinte fuerte del acento elegido
/// (blanco puro en `Default`, idéntico al comportamiento histórico).
#[allow(dead_code)]
pub(crate) fn cover_ring() -> &'static CoverImage {
    cover_ring_tinted(AccentColor::Default)
}

/// Anillo de portada con el tinte fuerte del acento dado (caché por acento:
/// cada variante se genera una sola vez en todo el proceso).
pub(crate) fn cover_ring_tinted(accent: AccentColor) -> &'static CoverImage {
    let strong = crate::theme::accent_tints(accent).strong;
    let rgb = [strong.r(), strong.g(), strong.b()];
    let slot = match accent {
        AccentColor::Default => &COVER_RING_DEFAULT,
        AccentColor::Coral => &COVER_RING_CORAL,
        AccentColor::Amber => &COVER_RING_AMBER,
        AccentColor::Emerald => &COVER_RING_EMERALD,
        AccentColor::Cyan => &COVER_RING_CYAN,
        AccentColor::Cobalt => &COVER_RING_COBALT,
        AccentColor::Violet => &COVER_RING_VIOLET,
        AccentColor::Rose => &COVER_RING_ROSE,
    };
    slot.get_or_init(|| generate_cover_ring(rgb))
}

fn generate_cover_ring(rgb: [u8; 3]) -> CoverImage {
    {
        let size = COVER_RING_SIZE_PX as usize;
        let mut original = vec![0u8; size * size];
        let mask = cover_mask_alpha();
        if mask.len() == (COVER_SIZE_PX * COVER_SIZE_PX) as usize {
            let src = COVER_SIZE_PX as usize;
            for y in 0..src {
                let dst_row = (y + COVER_RING_MARGIN_PX) * size;
                let src_row = y * src;
                for x in 0..src {
                    original[dst_row + x + COVER_RING_MARGIN_PX] = mask[src_row + x];
                }
            }
        }

        let mut expanded = vec![0u8; size * size];
        let radius = COVER_RING_RADIUS_PX;
        for sy in 0..size {
            for sx in 0..size {
                let value = original[sy * size + sx];
                if value == 0 {
                    continue;
                }
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx * dx + dy * dy > radius * radius {
                            continue;
                        }
                        let tx = sx as i32 + dx;
                        let ty = sy as i32 + dy;
                        if tx < 0 || ty < 0 || tx >= size as i32 || ty >= size as i32 {
                            continue;
                        }
                        let idx = ty as usize * size + tx as usize;
                        if value > expanded[idx] {
                            expanded[idx] = value;
                        }
                    }
                }
            }
        }

        let mut rgba = vec![0u8; size * size * 4];
        for (dst, (&expanded_alpha, &original_alpha)) in rgba
            .chunks_exact_mut(4)
            .zip(expanded.iter().zip(original.iter()))
        {
            dst[0] = rgb[0];
            dst[1] = rgb[1];
            dst[2] = rgb[2];
            let ring_coverage = expanded_alpha.saturating_sub(original_alpha);
            dst[3] = ((ring_coverage as u16 * COVER_RING_MAX_ALPHA) / 255) as u8;
        }
        CoverImage {
            width: COVER_RING_SIZE_PX,
            height: COVER_RING_SIZE_PX,
            rgba,
        }
    }
}

/// Desenfoque de caja separable (horizontal + vertical) sobre un canal alfa.
pub(crate) fn box_blur_alpha(src: &[u8], width: usize, height: usize, radius: i32) -> Vec<u8> {
    if src.len() != width.saturating_mul(height) || width == 0 || height == 0 {
        return Vec::new();
    }
    let radius = radius.max(0);
    let count = (2 * radius + 1) as u32;
    let mut tmp = vec![0u8; width * height];
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let mut sum = 0u32;
            for k in -radius..=radius {
                let sx = (x as i32 + k).clamp(0, width as i32 - 1) as usize;
                sum += src[row + sx] as u32;
            }
            tmp[row + x] = (sum / count) as u8;
        }
    }
    let mut out = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            let mut sum = 0u32;
            for k in -radius..=radius {
                let sy = (y as i32 + k).clamp(0, height as i32 - 1) as usize;
                sum += tmp[sy * width + x] as u32;
            }
            out[y * width + x] = (sum / count) as u8;
        }
    }
    out
}

/// Cabecera de la caché persistente de portadas (16 bytes): firma mágica
/// `SUICOV01` + tamaño exacto en bytes (`u64` little-endian) del archivo de
/// imagen original. La validación es solo por tamaño, nunca por `mtime`:
/// en FAT32/exFAT el `mtime` cambia entre arranques por zona horaria y
/// redondeo a 2 s y provocaba falsos misses tras reiniciar.
const COVER_DISK_CACHE_MAGIC: &[u8; 8] = b"SUICOV01";
const COVER_DISK_CACHE_HEADER_LEN: usize = 16;
/// Bytes RGBA crudos de una portada ya procesada: `300 × 300 × 4`.
const COVER_DISK_CACHE_BYTES: usize = (COVER_SIZE_PX * COVER_SIZE_PX * 4) as usize;

/// Tamaño en bytes del archivo original, única validación de la caché.
fn cover_original_len(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|metadata| metadata.len())
}

/// Hash FNV-1a de 64 bits sobre la ruta de la imagen: estable entre
/// arranques y plataformas (a diferencia de `DefaultHasher`, con semilla
/// aleatoria por proceso), para nombrar la entrada persistente.
fn cover_cache_hash(path: &Path) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in path.to_string_lossy().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Ruta de la entrada persistente: `<cache_dir>/<hash>.rgba`.
fn cover_disk_cache_path(path: &Path, cache_dir: &Path) -> PathBuf {
    cache_dir.join(format!("{:016x}.rgba", cover_cache_hash(path)))
}

/// Ruta del temporal de escritura: `<cache_dir>/<hash>.rgba.tmp`.
fn cover_disk_cache_tmp_path(cache_path: &Path) -> PathBuf {
    let mut tmp_name = cache_path.to_path_buf().into_os_string();
    tmp_name.push(".tmp");
    PathBuf::from(tmp_name)
}

/// Borrado oportunista de entradas/temp de caché: un `NotFound` es el caso
/// normal (nada que limpiar); cualquier otro error solo deja de ser
/// grave porque la caché es prescindible y se regenera al decodificar.
fn remove_file_best_effort(path: &Path, what: &str) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => log::debug!("cannot remove {what} {}: {error}", path.display()),
    }
}

/// Lee la portada ya procesada de la caché persistente si la cabecera
/// coincide con el tamaño actual del original. Solo lee el raster crudo
/// (360 KB) directamente al buffer destino, sin decodificar ni copiarlo.
#[cfg(test)]
fn read_cover_disk_cache(path: &Path, cache_dir: &Path) -> Option<CoverImage> {
    let original_len = cover_original_len(path)?;
    read_cover_disk_cache_reason(path, Some(cache_dir), original_len).0
}

/// Como [`read_cover_disk_cache`], pero devuelve también el motivo exacto
/// del miss para la telemetría (`no_cache_file`, `bad_magic`,
/// `size_mismatch`, …; vacío en acierto). Sin directorio de caché
/// configurado siempre es miss con motivo `no_disk_cache_dir`.
/// `original_len` lo pasa el llamante (ya leído con un único `metadata`):
/// el hit es **una sola apertura** del `.rgba`, sin stats ni limpiezas extra.
fn read_cover_disk_cache_reason(
    path: &Path,
    cache_dir: Option<&Path>,
    original_len: u64,
) -> (Option<CoverImage>, &'static str) {
    let Some(cache_dir) = cache_dir else {
        return (None, "no_disk_cache_dir");
    };
    let cache_path = cover_disk_cache_path(path, cache_dir);
    let mut file = match fs::File::open(&cache_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (None, "no_cache_file")
        }
        Err(_) => return (None, "cache_open_error"),
    };
    if file.metadata().map(|meta| meta.len()).unwrap_or(0)
        != (COVER_DISK_CACHE_HEADER_LEN + COVER_DISK_CACHE_BYTES) as u64
    {
        return (None, "bad_cache_size");
    }
    let mut header = [0u8; COVER_DISK_CACHE_HEADER_LEN];
    if file.read_exact(&mut header).is_err() {
        return (None, "cache_read_error");
    }
    if &header[0..8] != COVER_DISK_CACHE_MAGIC {
        return (None, "bad_magic");
    }
    let Some(cached_len) = header[8..16].try_into().ok().map(u64::from_le_bytes) else {
        return (None, "bad_header");
    };
    if cached_len != original_len {
        return (None, "size_mismatch");
    }
    let mut rgba = vec![0u8; COVER_DISK_CACHE_BYTES];
    if file.read_exact(&mut rgba).is_err() {
        return (None, "cache_read_error");
    }
    (
        Some(CoverImage {
            width: COVER_SIZE_PX,
            height: COVER_SIZE_PX,
            rgba,
        }),
        "",
    )
}

/// Guarda la portada ya procesada en la caché persistente con escritura
/// segura ante apagones: primero se limpia cualquier `.rgba.tmp` huérfano
/// de un corte anterior, se escribe el temporal completo y se hace
/// `sync_all`, y solo entonces se renombra atómicamente al `.rgba`
/// definitivo en el mismo directorio. Si algo falla a medias, el temporal
/// se borra y el `.rgba` anterior (si lo había) queda intacto.
fn write_cover_disk_cache(
    path: &Path,
    cache_dir: &Path,
    image: &CoverImage,
) -> std::io::Result<()> {
    if image.width != COVER_SIZE_PX
        || image.height != COVER_SIZE_PX
        || image.rgba.len() != COVER_DISK_CACHE_BYTES
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "cover image is not the pre-processed 300x300 raster",
        ));
    }
    let original_len = cover_original_len(path).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "cover metadata unavailable")
    })?;
    let cache_path = cover_disk_cache_path(path, cache_dir);
    fs::create_dir_all(cache_dir)?;
    let mut header = [0u8; COVER_DISK_CACHE_HEADER_LEN];
    header[0..8].copy_from_slice(COVER_DISK_CACHE_MAGIC);
    header[8..16].copy_from_slice(&original_len.to_le_bytes());

    let tmp_path = cover_disk_cache_tmp_path(&cache_path);
    remove_file_best_effort(&tmp_path, "stale temporary cover cache");

    let write_result = (|| {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(&header)?;
        file.write_all(&image.rgba)?;
        // El temporal debe estar en disco antes del rename: si la consola
        // se apaga justo después, el `.rgba` renombrado no puede quedar
        // con datos perdidos en la caché de páginas.
        file.sync_all()
    })();
    if let Err(error) = write_result {
        remove_file_best_effort(&tmp_path, "failed temporary cover cache");
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp_path, &cache_path) {
        remove_file_best_effort(&tmp_path, "failed temporary cover cache");
        return Err(error);
    }
    // Best effort: forzar también el directorio para que el rename sobreviva
    // al apagón en sistemas de archivos que lo soporten. Si falla, la
    // entrada sigue siendo válida aquí y el SO la volcará a su ritmo.
    if let Some(dir) = cache_path.parent() {
        if let Err(error) = fs::File::open(dir).and_then(|dir| dir.sync_all()) {
            log::debug!(
                "cannot sync cover cache directory {}: {error}",
                dir.display()
            );
        }
    }
    Ok(())
}

/// Resultado cronometrado de cargar una portada desde disco, sin escribir
/// todavía la caché persistente (eso lo decide el llamante: el trabajador
/// primero envía la imagen al hilo principal y escribe después).
struct TimedCoverLoad {
    image: CoverImage,
    orig_w: u32,
    orig_h: u32,
    source: &'static str,
    miss_reason: &'static str,
    disk_read_decode_ms: u128,
    resize_ms: u128,
    mask_ms: u128,
    needs_write: bool,
}

/// Carga una portada reutilizando la caché persistente si sigue vigente;
/// si no, la decodifica cronometrando cada fase. No escribe el `.rgba`:
/// devuelve `needs_write` para que el trabajador lo haga tras enviar la
/// imagen al hilo principal.
fn load_cover_timed(path: &Path, cache_dir: Option<&Path>) -> Option<TimedCoverLoad> {
    // Único `metadata` del camino de lectura: existencia + tamaño para
    // validar la entrada persistente (sin reaperturas ni stats repetidos).
    let Some(original_len) = cover_original_len(path) else {
        // El original ya no existe: su entrada en disco nunca podrá
        // validar otra vez, así que se limpia en vez de dejarla huérfana.
        if let Some(cache_dir) = cache_dir {
            let cache_path = cover_disk_cache_path(path, cache_dir);
            remove_file_best_effort(
                &cover_disk_cache_tmp_path(&cache_path),
                "orphaned temp cover cache",
            );
            remove_file_best_effort(&cache_path, "stale cover cache");
        }
        return None;
    };

    let read_start = Instant::now();
    // Hit: una sola apertura del `.rgba` pre-escalado, sin leer cabeceras
    // de imagen ni tocar temporales (el `.tmp` huérfano de un apagón lo
    // limpia la propia escritura al republicar, nunca la lectura).
    let (cached, miss_reason) = read_cover_disk_cache_reason(path, cache_dir, original_len);
    if let Some(image) = cached {
        return Some(TimedCoverLoad {
            image,
            orig_w: 0,
            orig_h: 0,
            source: "SD_CACHE_HIT",
            miss_reason: "",
            disk_read_decode_ms: read_start.elapsed().as_millis(),
            resize_ms: 0,
            mask_ms: 0,
            needs_write: false,
        });
    }
    let cache_attempt_ms = read_start.elapsed().as_millis();
    let (image, decoded_w, decoded_h, decode_ms, resize_ms, mask_ms) = decode_cover_timed(path)?;
    Some(TimedCoverLoad {
        image,
        orig_w: decoded_w,
        orig_h: decoded_h,
        source: "SD_CACHE_MISS",
        miss_reason,
        disk_read_decode_ms: cache_attempt_ms + decode_ms,
        resize_ms,
        mask_ms,
        needs_write: cache_dir.is_some(),
    })
}

/// Portada procesada reutilizando la caché persistente si sigue vigente;
/// si no, se decodifica una vez y el resultado se guarda para la próxima.
/// (Ruta completa para tests; el trabajador usa `load_cover_timed` para
/// enviar al hilo principal antes de escribir la caché.)
#[cfg(test)]
fn load_cover_cached(path: &Path, cache_dir: Option<&Path>) -> Option<CoverImage> {
    let timed = load_cover_timed(path, cache_dir)?;
    let image = timed.image;
    if timed.needs_write {
        // La caché es oportunista: si el disco no admite escritura se
        // sigue usando la portada recién decodificada y simplemente se
        // reintentará la próxima vez, sin perder la imagen por este fallo.
        if let Some(cache_dir) = cache_dir {
            if let Err(error) = write_cover_disk_cache(path, cache_dir, &image) {
                log::debug!("cannot persist cover cache for {}: {error}", path.display());
            }
        }
    }
    Some(image)
}

/// Procesa una clave en el trabajador midiendo cada fase. Devuelve la
/// imagen (si la hay), su telemetría sin cerrar (el llamante fija
/// `cache_write_ms`/`total_worker_ms` tras enviar y escribir) y, cuando la
/// portada viene de decodificar, la ruta y una copia para persistirla en
/// disco *después* de enviar el resultado al hilo principal.
fn process_cover_key(
    key: &CoverKey,
    enqueued_at: Instant,
    popped_at: Instant,
    cache_dir: Option<&Path>,
) -> (
    Option<CoverImage>,
    CoverTelemetry,
    Option<(PathBuf, CoverImage)>,
) {
    let mut telemetry = CoverTelemetry::blank(cover_key_name(key), popped_at);
    telemetry.cache_dir = cache_dir
        .map(|dir| dir.display().to_string())
        .unwrap_or_else(|| "-".to_string());
    telemetry.queue_wait_ms = popped_at.saturating_duration_since(enqueued_at).as_millis();

    let resolve_start = Instant::now();
    let cover_path = match key {
        CoverKey::Rom(rom) => find_cover(rom),
        CoverKey::Cover(path) => Some(path.clone()),
    };
    let resolve_ms = resolve_start.elapsed().as_millis();
    let Some(cover_path) = cover_path else {
        telemetry.miss_reason = "no_cover_file";
        telemetry.disk_read_decode_ms = resolve_ms;
        telemetry.finished_at = Instant::now();
        return (None, telemetry, None);
    };

    match load_cover_timed(&cover_path, cache_dir) {
        Some(timed) => {
            telemetry.orig_w = timed.orig_w;
            telemetry.orig_h = timed.orig_h;
            telemetry.source = timed.source;
            telemetry.miss_reason = timed.miss_reason;
            telemetry.disk_read_decode_ms = resolve_ms + timed.disk_read_decode_ms;
            telemetry.resize_ms = timed.resize_ms;
            telemetry.mask_ms = timed.mask_ms;
            telemetry.finished_at = Instant::now();
            let write_payload = timed.needs_write.then(|| (cover_path, timed.image.clone()));
            (Some(timed.image), telemetry, write_payload)
        }
        None => {
            telemetry.miss_reason = "decode_error";
            telemetry.disk_read_decode_ms = resolve_ms;
            telemetry.finished_at = Instant::now();
            (None, telemetry, None)
        }
    }
}

/// Downscale por **media de caja** entero (patrón `shrink` de slot):
/// cada píxel destino promedia el rectángulo fuente que le corresponde,
/// con aritmética entera. Sustituye al `resize_exact(Triangle)` de la
/// crate `image`, cuyo filtrado ponderado era el tramo caro del miss en
/// el Cortex-A53; al reducir (o identidad por bloques si se amplia) la
/// calidad es equivalente para portadas ya destinadas a 300×300.
fn box_average_downscale(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh, dw, dh) = (sw as usize, sh as usize, dw as usize, dh as usize);
    if dw == 0 || dh == 0 {
        return Vec::new();
    }
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || src.len() < sw * sh * 4 {
        return out;
    }
    for y in 0..dh {
        let y0 = y * sh / dh;
        let y1 = ((y + 1) * sh / dh).max(y0 + 1).min(sh);
        for x in 0..dw {
            let x0 = x * sw / dw;
            let x1 = ((x + 1) * sw / dw).max(x0 + 1).min(sw);
            let mut acc = [0u32; 4];
            for sy in y0..y1 {
                let row = sy * sw * 4;
                for sx in x0..x1 {
                    let i = row + sx * 4;
                    for c in 0..4 {
                        acc[c] += u32::from(src[i + c]);
                    }
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as u32;
            let o = (y * dw + x) * 4;
            for c in 0..4 {
                out[o + c] = ((acc[c] + n / 2) / n) as u8;
            }
        }
    }
    out
}

/// Decodifica una portada cronometrando decode/resize/máscara. La
/// normaliza a `300x300` con media de caja si no mide ya eso y le aplica
/// la máscara de esquinas redondeadas antes de cachearla. El enmascarado
/// se hace en sitio sobre el buffer ya escalado, sin copias intermedias
/// extra más allá de la conversión a RGBA de la propia librería.
#[allow(clippy::type_complexity)]
fn decode_cover_timed(path: &Path) -> Option<(CoverImage, u32, u32, u128, u128, u128)> {
    let decode_start = Instant::now();
    let file = fs::File::open(path).ok()?;
    let image = image::load(BufReader::new(file), ImageFormat::Png).ok()?;
    let decode_ms = decode_start.elapsed().as_millis();
    let (orig_w, orig_h) = (image.width(), image.height());

    let resize_start = Instant::now();
    let src_rgba = image.into_rgba8();
    let mut rgba = if orig_w == COVER_SIZE_PX && orig_h == COVER_SIZE_PX {
        src_rgba.into_raw()
    } else {
        box_average_downscale(
            src_rgba.as_raw(),
            orig_w,
            orig_h,
            COVER_SIZE_PX,
            COVER_SIZE_PX,
        )
    };
    let resize_ms = resize_start.elapsed().as_millis();

    let mask_start = Instant::now();
    let mask = cover_mask_alpha();
    if mask.len() == (COVER_SIZE_PX * COVER_SIZE_PX) as usize {
        apply_cover_mask(&mut rgba, mask);
    }
    let mask_ms = mask_start.elapsed().as_millis();

    Some((
        CoverImage {
            width: COVER_SIZE_PX,
            height: COVER_SIZE_PX,
            rgba,
        },
        orig_w,
        orig_h,
        decode_ms,
        resize_ms,
        mask_ms,
    ))
}

/// Decodifica una portada, la normaliza a `300x300` con media de caja si
/// no mide ya eso y le aplica la máscara de esquinas redondeadas antes de
/// cachearla.
#[cfg(test)]
fn decode_cover(path: &Path) -> Option<CoverImage> {
    decode_cover_timed(path).map(|(image, ..)| image)
}

/// Decodifica una miniatura PNG y la ajusta al visor con vecino más cercano.
///
/// Las miniaturas nuevas ya se guardan al tamaño exacto del visor y se devuelven
/// 1:1. Las antiguas (96×64, 3:2) se ajustan conservando su aspecto sobre negro,
/// nunca se estiran: así siguen siendo legibles hasta que el slot se regrabe.
pub fn decode_scaled_png(path: &Path, width: u32, height: u32) -> Option<CoverImage> {
    let image = decode_rgba(path)?;
    if image.width == width && image.height == height {
        return Some(image);
    }
    let rgba = fit_nearest(
        &image.rgba,
        image.width as usize,
        image.height as usize,
        width as usize,
        height as usize,
    );
    Some(CoverImage {
        width,
        height,
        rgba,
    })
}

/// Escala `nearest` conservando el aspecto y centrando sobre negro opaco.
/// Se usa para miniaturas heredadas; las nuevas ya tienen el aspecto del visor.
fn fit_nearest(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw.saturating_mul(dh).saturating_mul(4)];
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    let scale = (dw as f64 / sw as f64).min(dh as f64 / sh as f64);
    let nw = ((sw as f64 * scale).round().max(1.0) as usize).min(dw);
    let nh = ((sh as f64 * scale).round().max(1.0) as usize).min(dh);
    let scaled = scale_nearest(src, sw, sh, nw, nh);
    let ox = (dw - nw) / 2;
    let oy = (dh - nh) / 2;
    for y in 0..nh {
        let from = y * nw * 4;
        let to = ((y + oy) * dw + ox) * 4;
        out[to..to + nw * 4].copy_from_slice(&scaled[from..from + nw * 4]);
    }
    out
}

/// Integer nearest-neighbour: each destination pixel samples exactly one
/// source pixel, so pixel art stays sharp and no filtering costs frame time.
fn scale_nearest(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Vec::new();
    }
    let xs: Vec<usize> = (0..dw).map(|x| x * sw / dw).collect();
    let mut out = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        let sy = y * sh / dh;
        let src_row = sy * sw * 4;
        let dst_row = y * dw * 4;
        for (x, sx) in xs.iter().enumerate() {
            let si = src_row + sx * 4;
            let di = dst_row + x * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

fn to_frame(pixels: &[u8], width: usize, height: usize) -> Vec<u32> {
    let mut frame = vec![Color::BLACK.0; width * height];
    for (out, px) in frame.iter_mut().zip(pixels.chunks_exact(4)) {
        *out = Color::rgb(px[0], px[1], px[2]).blend(Color::BLACK, px[3]).0;
    }
    frame
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use start_core::{AppState, Catalog, Game, PlatformSnapshot, Route, System};
    use start_gfx::TextRenderer;

    use super::*;
    use crate::{render, Layout};

    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        catalog.systems.push(System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: PathBuf::from("Game Boy Advance (GBA)"),
            games: vec![Game {
                name: "Game".into(),
                path: PathBuf::from("game.gba"),
            }],
        });
        catalog
    }

    fn write_wallpaper(sdcard: &Path) {
        fs::create_dir_all(sdcard.join(".media")).unwrap();
        fs::write(sdcard.join(".media/bg.png"), DEFAULT_WALLPAPER_PNG).unwrap();
    }

    fn frame(catalog: &Catalog, state: &AppState, backdrops: &Backdrops) -> Framebuffer {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        render(
            &mut fb,
            &text,
            state,
            catalog,
            &layout,
            backdrops,
            None,
            false,
            Instant::now(),
        );
        fb
    }

    #[test]
    fn general_background_follows_nextui_paths() {
        let dir = tempfile::tempdir().unwrap();
        let sdcard = dir.path();
        assert_eq!(find_general_background(sdcard), None);

        let wallpapers = sdcard.join("Wallpapers");
        fs::create_dir_all(&wallpapers).unwrap();
        fs::write(wallpapers.join("zz.png"), b"").unwrap();
        fs::write(wallpapers.join("aa.png"), b"").unwrap();
        assert_eq!(
            find_general_background(sdcard),
            Some(wallpapers.join("aa.png"))
        );

        fs::write(wallpapers.join("bg.png"), b"").unwrap();
        assert_eq!(
            find_general_background(sdcard),
            Some(wallpapers.join("bg.png"))
        );

        fs::create_dir_all(sdcard.join(".media")).unwrap();
        fs::write(sdcard.join(".media/bg.png"), b"").unwrap();
        assert_eq!(
            find_general_background(sdcard),
            Some(sdcard.join(".media/bg.png").to_path_buf())
        );
    }

    #[test]
    fn background_list_excludes_default_bg_png_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let sdcard = dir.path();
        let wallpapers = sdcard.join("Wallpapers");
        fs::create_dir_all(&wallpapers).unwrap();
        fs::write(wallpapers.join("bg.png"), b"").unwrap();
        fs::write(wallpapers.join("other.png"), b"").unwrap();
        fs::create_dir_all(sdcard.join(".media")).unwrap();
        fs::write(sdcard.join(".media/bg.png"), b"").unwrap();

        // bg.png (disco o .media) nunca es un fondo extra: es el slot
        // Default embebido de la lista unificada.
        let list = list_general_backgrounds_sdcard(sdcard);
        let names: Vec<String> = list
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["other.png"], "solo extras: {list:?}");
    }

    #[test]
    fn background_scan_accepts_jpg_and_jpeg() {
        let dir = tempfile::tempdir().unwrap();
        let wallpapers = dir.path().join("Wallpapers");
        fs::create_dir_all(&wallpapers).unwrap();
        for name in ["a.jpg", "b.jpeg", "c.png", "d.txt"] {
            fs::write(wallpapers.join(name), b"").unwrap();
        }
        let mut names: Vec<String> = scan_images(&wallpapers)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["a.jpg", "b.jpeg", "c.png"]);
    }

    #[test]
    fn missing_wallpaper_uses_embedded_default() {
        let dir = tempfile::tempdir().unwrap();
        let backdrops = Backdrops::load(dir.path(), 720, 480);
        let mut fb = Framebuffer::new(720, 480);
        backdrops.draw(&mut fb);
        // Sin fondos en la SD manda el predeterminado embebido escalado,
        // no un fondo liso negro (su píxel superior izquierdo es (9,8,12)).
        assert_eq!(fb.pixels()[0], Color::rgb(9, 8, 12).0);
        assert!(!fb.pixels().iter().all(|px| *px == Color::BLACK.0));
    }

    #[test]
    fn wallpaper_is_scaled_once_and_used_behind_every_screen() {
        let dir = tempfile::tempdir().unwrap();
        let sdcard = dir.path();
        write_wallpaper(sdcard);
        let catalog = catalog();
        let backdrops = Backdrops::load(sdcard, 720, 480);
        let mut state = AppState::new(PlatformSnapshot::mock());

        // Top-left pixel of bg.png is (9, 8, 12) and the header title starts
        // below it, so the wallpaper survives unchanged on both screens.
        for route in [Route::Systems, Route::Games] {
            state.route = route;
            let fb = frame(&catalog, &state, &backdrops);
            assert_eq!(fb.pixels()[0], Color::rgb(9, 8, 12).0, "{route:?}");
        }

        // El menú principal no lleva cortina: reutiliza el mismo fondo
        // completo sin oscurecer, igual que Systems y Games.
        state.route = start_core::Route::Menu;
        let fb = frame(&catalog, &state, &backdrops);
        assert_eq!(
            fb.pixels()[0],
            Color::rgb(9, 8, 12).0,
            "the main menu reuses the same wallpaper undimmed"
        );
    }

    #[test]
    fn generic_cover_is_masked_300x300_with_tinted_icon() {
        let cover = generic_cover();
        assert_eq!((cover.width, cover.height), (COVER_SIZE_PX, COVER_SIZE_PX));
        let px = |x: usize, y: usize| {
            let i = (y * COVER_SIZE_PX as usize + x) * 4;
            (
                cover.rgba[i],
                cover.rgba[i + 1],
                cover.rgba[i + 2],
                cover.rgba[i + 3],
            )
        };
        // Máscara de portada real: esquinas transparentes, centro opaco.
        assert_eq!(px(0, 0).3, 0, "corner must be masked out");
        assert_eq!(px(150, 150).3, 255, "centre must stay opaque");
        // Icono 2x centrado en y=168: su píxel central tintado #864DFF.
        let icon_x = (COVER_SIZE_PX as usize - GENERIC_COVER_ICON_SIZE_PX as usize) / 2;
        let center = px(icon_x + 24, GENERIC_COVER_ICON_Y_PX + 24);
        assert_eq!(
            center,
            (
                GENERIC_COVER_ICON_COLOR.0,
                GENERIC_COVER_ICON_COLOR.1,
                GENERIC_COVER_ICON_COLOR.2,
                255
            ),
            "icon centre must be tinted #864DFF at ({}, {})",
            icon_x + 24,
            GENERIC_COVER_ICON_Y_PX + 24
        );
    }

    #[test]
    fn legacy_three_two_thumb_is_letterboxed_not_stretched() {
        // 96×64 legacy source into a square target: aspect must win over
        // filling the rectangle, so the first rows stay opaque black.
        let src: Vec<u8> = [220u8, 10, 30, 255]
            .into_iter()
            .cycle()
            .take(96 * 64 * 4)
            .collect();
        let out = fit_nearest(&src, 96, 64, 40, 40);
        assert_eq!(out.len(), 40 * 40 * 4);
        assert_eq!(&out[..4], &[0, 0, 0, 255]);
        let scaled_h = ((64.0f64 * 40.0 / 96.0).round().max(1.0) as usize).min(40);
        let top = (40 - scaled_h) / 2;
        assert!(top > 0);
        let first_content_y = top * 40 * 4;
        assert_eq!(
            &out[first_content_y..first_content_y + 4],
            &[220, 10, 30, 255]
        );
    }

    #[test]
    fn cover_mask_only_multiplies_alpha() {
        let mask = cover_mask_alpha();
        assert_eq!(mask.len(), (COVER_SIZE_PX * COVER_SIZE_PX) as usize);
        let idx = |x: usize, y: usize| y * COVER_SIZE_PX as usize + x;
        assert_eq!(mask[idx(0, 0)], 0, "corner must be transparent");
        assert_eq!(mask[idx(299, 0)], 0, "corner must be transparent");
        assert_eq!(mask[idx(0, 299)], 0, "corner must be transparent");
        assert_eq!(mask[idx(299, 299)], 0, "corner must be transparent");
        assert_eq!(mask[idx(150, 150)], 255, "centre must be opaque");

        let mut rgba = vec![200u8, 30, 30, 255, 200, 30, 30, 128, 200, 30, 30, 255];
        apply_cover_mask(&mut rgba, &[255, 128, 0]);
        assert_eq!(
            rgba,
            vec![200, 30, 30, 255, 200, 30, 30, 64, 200, 30, 30, 0]
        );
    }

    #[test]
    fn decode_cover_normalizes_to_300_and_masks_corners() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover.png");
        let img = image::RgbaImage::from_pixel(100, 50, image::Rgba([200, 30, 30, 255]));
        img.save(&path).unwrap();
        let cover = decode_cover(&path).expect("300x300 masked cover");
        assert_eq!(cover.width, COVER_SIZE_PX);
        assert_eq!(cover.height, COVER_SIZE_PX);
        let px = |x: usize, y: usize| {
            let i = (y * COVER_SIZE_PX as usize + x) * 4;
            &cover.rgba[i..i + 4]
        };
        assert_eq!(px(0, 0)[3], 0, "corner alpha masked out");
        assert_eq!(px(150, 150), &[200, 30, 30, 255], "centre keeps RGB");
    }

    #[test]
    fn cover_work_queue_priority_first_fifo_prefetch_and_generation_discard() {
        let key = |name: &str| CoverKey::Rom(PathBuf::from(name));
        let now = Instant::now();
        let mut queue = CoverWorkQueue::default();
        let pop_key = |queue: &mut CoverWorkQueue| queue.take_next().map(|(key, _)| key);

        // Prefetch FIFO en la generación 0: primero en entrar, primero en salir.
        queue.push_prefetch(key("a"), now, 0);
        queue.push_prefetch(key("b"), now, 0);
        assert_eq!(pop_key(&mut queue), Some(key("a")));

        // La prioridad de la generación 1 cancela todo lo anterior en cola.
        queue.push_prefetch(key("c"), now, 0);
        queue.push_prefetch(key("d"), now, 0);
        let removed = queue.push_priority(key("sel"), now, 1);
        assert_eq!(removed, vec![key("b"), key("c"), key("d")]);
        assert_eq!(pop_key(&mut queue), Some(key("sel")));
        assert_eq!(pop_key(&mut queue), None);

        // Una clave ya encolada promovida a prioridad se queda arriba.
        queue.push_prefetch(key("x"), now, 1);
        queue.push_prefetch(key("y"), now, 1);
        let removed = queue.push_priority(key("x"), now, 1);
        assert_eq!(removed, vec![key("y")]);
        assert_eq!(pop_key(&mut queue), Some(key("x")));

        // Al avanzar la generación, lo encolado se descarta sin extraerlo
        // para decodificar, y lo de la generación vieja no entra ya.
        queue.push_prefetch(key("a"), now, 1);
        queue.push_prefetch(key("b"), now, 1);
        assert_eq!(queue.invalidate(2), vec![key("a"), key("b")]);
        queue.push_prefetch(key("c"), now, 1);
        assert_eq!(pop_key(&mut queue), None);
        queue.push_prefetch(key("c"), now, 2);
        assert_eq!(pop_key(&mut queue), Some(key("c")));

        queue.push_prefetch(key("a"), now, 2);
        queue.push_prefetch(key("b"), now, 2);
        assert_eq!(queue.cancel_except(None), vec![key("a"), key("b")]);
        assert_eq!(pop_key(&mut queue), None);
    }

    #[test]
    fn box_average_downscale_averages_blocks() {
        // 4x4 -> 2x2: cada destino promedia su cuadrante 2x2 (2x2 -> 4x4
        // actúa como bloques sólidos al ampliar).
        let mut src = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let r = ((y >= 2) as u32 * 80 + (x >= 2) as u32 * 40) as u8;
                let i = (y * 4 + x) * 4;
                src[i] = r;
                src[i + 1] = 10;
                src[i + 2] = 20;
                src[i + 3] = 255;
            }
        }
        let out = box_average_downscale(&src, 4, 4, 2, 2);
        assert_eq!(
            out,
            vec![0, 10, 20, 255, 40, 10, 20, 255, 80, 10, 20, 255, 120, 10, 20, 255]
        );
    }

    #[test]
    fn decode_cover_downscales_large_png_to_300() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        let img = image::RgbaImage::from_pixel(600, 300, image::Rgba([200, 30, 30, 255]));
        img.save(&path).unwrap();
        let cover = decode_cover(&path).expect("300x300 cover");
        assert_eq!((cover.width, cover.height), (COVER_SIZE_PX, COVER_SIZE_PX));
        assert_eq!(center_rgba(&cover), [200, 30, 30, 255]);
    }

    #[test]
    fn find_cover_resolves_via_media_index() {
        let dir = tempfile::tempdir().unwrap();
        let rom_dir = dir.path().join("game");
        let media = rom_dir.join(".media");
        fs::create_dir_all(&media).unwrap();
        let img = image::RgbaImage::from_pixel(10, 10, image::Rgba([10, 20, 30, 255]));
        img.save(media.join("GaMe.PnG")).unwrap();
        img.save(media.join("other.png")).unwrap();
        let rom = rom_dir.join("game.rom");
        assert_eq!(find_cover(&rom), Some(media.join("GaMe.PnG")));
        // Segunda resolución: sale del índice ya construido.
        assert_eq!(find_cover(&rom), Some(media.join("GaMe.PnG")));
        assert_eq!(find_cover(&rom_dir.join("missing.rom")), None);
    }

    #[test]
    fn cover_disk_cache_round_trips_and_invalidates_on_replace() {
        let dir = tempfile::tempdir().unwrap();
        let rom = temp_rom_with_cover(dir.path(), "game");
        let cover_path = rom.parent().unwrap().join(".media").join("game.png");
        let cache_dir = dir.path().join(".system/res/cover_cache");
        let cache_path = cover_disk_cache_path(&cover_path, &cache_dir);
        assert!(
            cache_path.starts_with(&cache_dir),
            "la entrada vive en el directorio persistente, nunca junto al `.media` ni en `/tmp`"
        );

        let first = load_cover_cached(&cover_path, Some(&cache_dir)).expect("first decode");
        assert_eq!(center_rgba(&first), [200, 30, 30, 255]);
        assert!(cache_path.is_file(), "la primera decodificación persiste");
        assert_eq!(
            fs::metadata(&cache_path).unwrap().len(),
            (COVER_DISK_CACHE_HEADER_LEN + COVER_DISK_CACHE_BYTES) as u64
        );

        // Cabecera de 16 bytes: firma `SUICOV01` + tamaño del original.
        let bytes = fs::read(&cache_path).unwrap();
        assert_eq!(&bytes[0..8], COVER_DISK_CACHE_MAGIC);
        assert_eq!(
            u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            cover_original_len(&cover_path).unwrap()
        );

        // La lectura directa de la caché devuelve el mismo raster 300×300.
        let cached = read_cover_disk_cache(&cover_path, &cache_dir).expect("disk cache hit");
        assert_eq!(
            (cached.width, cached.height),
            (COVER_SIZE_PX, COVER_SIZE_PX)
        );
        assert_eq!(cached.rgba, first.rgba);

        // Reemplazar el original por otra imagen de distinto tamaño invalida
        // por tamaño: se decodifica la nueva y la caché se sobrescribe.
        let green = image::RgbaImage::from_pixel(30, 15, image::Rgba([0, 200, 0, 255]));
        green.save(&cover_path).unwrap();

        let reloaded =
            load_cover_cached(&cover_path, Some(&cache_dir)).expect("re-decode after replace");
        assert_eq!(
            center_rgba(&reloaded),
            [0, 200, 0, 255],
            "el tamaño viejo no debe servir la portada anterior"
        );
        let recached = read_cover_disk_cache(&cover_path, &cache_dir).expect("cache rewritten");
        assert_eq!(center_rgba(&recached), [0, 200, 0, 255]);
    }

    #[test]
    fn cover_disk_cache_cleans_orphan_tmp_and_deleted_original() {
        let dir = tempfile::tempdir().unwrap();
        let rom = temp_rom_with_cover(dir.path(), "game");
        let media = rom.parent().unwrap().join(".media");
        let cover_path = media.join("game.png");
        let cache_dir = dir.path().join(".system/res/cover_cache");
        let cache_path = cover_disk_cache_path(&cover_path, &cache_dir);
        let tmp_path = cover_disk_cache_tmp_path(&cache_path);

        // Un apagón a mitad de escritura dejó un temporal huérfano: la
        // carga lo limpia, decodifica y publica el `.rgba` por rename.
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(&tmp_path, b"basura a medias").unwrap();
        let first =
            load_cover_cached(&cover_path, Some(&cache_dir)).expect("decode despite orphan tmp");
        assert_eq!(center_rgba(&first), [200, 30, 30, 255]);
        assert!(!tmp_path.exists(), "el temporal huérfano debe limpiarse");
        assert!(cache_path.is_file(), "queda el `.rgba` definitivo");

        // Otro huérfano posterior tampoco se sirve nunca como caché, y al
        // borrar el original la entrada persistente se elimina con él.
        fs::write(&tmp_path, b"otra basura").unwrap();
        fs::remove_file(&cover_path).unwrap();
        assert!(
            load_cover_cached(&cover_path, Some(&cache_dir)).is_none(),
            "sin original no hay portada que servir"
        );
        assert!(!tmp_path.exists(), "el temporal huérfano debe limpiarse");
        assert!(
            !cache_path.exists(),
            "la caché sin original debe eliminarse"
        );
    }

    fn temp_rom_with_cover(dir: &Path, stem: &str) -> PathBuf {
        let rom_dir = dir.join(stem);
        let media = rom_dir.join(".media");
        fs::create_dir_all(&media).unwrap();
        let img = image::RgbaImage::from_pixel(20, 10, image::Rgba([200, 30, 30, 255]));
        img.save(media.join(format!("{stem}.png"))).unwrap();
        rom_dir.join(format!("{stem}.rom"))
    }

    #[test]
    fn cover_cache_loads_asynchronously_and_prefetches_neighbors() {
        let dir = tempfile::tempdir().unwrap();
        let roms: Vec<PathBuf> = ["game0", "game1", "game2", "game3"]
            .into_iter()
            .map(|stem| temp_rom_with_cover(dir.path(), stem))
            .collect();

        let mut cache = CoverCache::none();
        cache.ensure_rom(Some(&roms[1]));
        cache.prefetch_roms(&[roms[2].clone(), roms[0].clone(), roms[3].clone()]);

        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while Instant::now() < deadline {
            cache.poll();
            if cache.image().is_some() && cache.entries.len() >= 4 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let image = cache.image().expect("selected cover loaded by worker");
        assert_eq!(image.width, COVER_SIZE_PX);
        assert_eq!(image.height, COVER_SIZE_PX);
        assert_eq!(cache.entries.len(), 4);
        assert!(
            cache.entries.iter().all(|(_, image)| image.is_some()),
            "selection and neighbours must all be cached processed"
        );
    }

    fn poll_until<F: Fn(&CoverCache) -> bool>(cache: &mut CoverCache, condition: F) {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while Instant::now() < deadline {
            cache.poll();
            if condition(cache) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn center_rgba(image: &CoverImage) -> [u8; 4] {
        let i = (150 * COVER_SIZE_PX as usize + 150) * 4;
        image.rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn cover_cache_rapid_reselection_ends_on_the_latest_selection() {
        let dir = tempfile::tempdir().unwrap();
        let roms: Vec<PathBuf> = ["game0", "game1", "game2"]
            .into_iter()
            .map(|stem| temp_rom_with_cover(dir.path(), stem))
            .collect();

        let mut cache = CoverCache::none();
        // Desplazamiento rápido: las dos primeras selecciones quedan
        // obsoletas antes de que el trabajador pueda atenderlas.
        cache.ensure_rom(Some(&roms[0]));
        cache.ensure_rom(Some(&roms[1]));
        cache.ensure_rom(Some(&roms[2]));

        // `poll()` debe señalar la llegada para que el bucle principal
        // repinte en el acto sin esperar a la siguiente entrada.
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let mut saw_change = false;
        while Instant::now() < deadline {
            if cache.poll() {
                saw_change = true;
            }
            if cache.image().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(saw_change, "poll must report newly arrived covers");
        let image = cache.image().expect("latest selection must win");
        assert_eq!((image.width, image.height), (COVER_SIZE_PX, COVER_SIZE_PX));
        assert_eq!(
            cache.current,
            Some(CoverKey::Rom(roms[2].clone())),
            "la imagen mostrada es la de la última selección"
        );
    }

    #[test]
    fn cover_cache_negative_entry_is_stable_until_media_mtime_changes() {
        let dir = tempfile::tempdir().unwrap();
        let rom_dir = dir.path().join("game");
        let media = rom_dir.join(".media");
        fs::create_dir_all(&media).unwrap();
        let rom = rom_dir.join("game.rom");

        let mut cache = CoverCache::none();
        // Como hace la sesión al llegar: registrar el sello de la carpeta.
        cache.invalidate_changed_media_dirs(std::slice::from_ref(&rom));
        cache.ensure_rom(Some(&rom));
        poll_until(&mut cache, |cache| {
            cache
                .entries
                .iter()
                .any(|(key, image)| key == &CoverKey::Rom(rom.clone()) && image.is_none())
        });
        assert!(cache.image().is_none(), "cover starts missing");

        // La portada aparece en disco: sin revalidar el `mtime`, la
        // ausencia se mantiene estable en la misma selección y al volver.
        std::thread::sleep(std::time::Duration::from_millis(20));
        temp_rom_with_cover(dir.path(), "game");
        cache.ensure_rom(Some(&rom));
        cache.clear();
        cache.ensure_rom(Some(&rom));
        for _ in 0..10 {
            cache.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            cache.image().is_none(),
            "negative entry must hold until the media dir mtime is rechecked"
        );

        // Al revalidar el `mtime`, la ausencia (y su índice) se purga y
        // la siguiente petición ya encuentra la portada.
        cache.invalidate_changed_media_dirs(std::slice::from_ref(&rom));
        assert!(
            cache
                .entries
                .iter()
                .all(|(key, _)| key != &CoverKey::Rom(rom.clone())),
            "mtime change must purge the negative entry (and its index)"
        );
        cache.ensure_rom(Some(&rom));
        poll_until(&mut cache, |cache| cache.image().is_some());
        let image = cache
            .image()
            .expect("cover loaded after mtime invalidation");
        assert_eq!(center_rgba(image), [200, 30, 30, 255]);
    }

    #[test]
    fn cover_cache_invalidates_when_media_dir_mtime_changes() {
        let dir = tempfile::tempdir().unwrap();
        let rom = temp_rom_with_cover(dir.path(), "game");
        let media = dir.path().join("game").join(".media");

        let mut cache = CoverCache::none();
        cache.ensure_rom(Some(&rom));
        poll_until(&mut cache, |cache| cache.image().is_some());
        assert_eq!(center_rgba(cache.image().unwrap()), [200, 30, 30, 255]);

        // Sin cambios en disco la entrada permanece.
        cache.invalidate_changed_media_dirs(std::slice::from_ref(&rom));
        assert!(cache.image().is_some(), "unchanged mtime keeps the entry");

        // Portada reemplazada (nombre temporal + rename, como al copiar por
        // SFTP): el `mtime` del directorio cambia y la entrada se purga.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let green = image::RgbaImage::from_pixel(20, 10, image::Rgba([0, 200, 0, 255]));
        let tmp_cover = media.join(".tmp.png");
        green.save(&tmp_cover).unwrap();
        fs::rename(&tmp_cover, media.join("game.png")).unwrap();

        cache.invalidate_changed_media_dirs(std::slice::from_ref(&rom));
        assert!(
            cache
                .entries
                .iter()
                .all(|(key, _)| key != &CoverKey::Rom(rom.clone())),
            "changed media dir must purge the cached entry"
        );
        // Hold-last-cover: la entrada purgada aún no tiene reemplazo en
        // curso, así que la portada anterior sigue visible (sin flash
        // vacío) hasta que llegue la nueva.
        assert!(
            cache.image().is_some(),
            "held cover stays visible while the replacement loads"
        );

        cache.ensure_rom(Some(&rom));
        poll_until(&mut cache, |cache| {
            cache
                .image()
                .is_some_and(|image| center_rgba(image) == [0, 200, 0, 255])
        });
        assert_eq!(
            center_rgba(cache.image().unwrap()),
            [0, 200, 0, 255],
            "replaced cover must be reloaded and re-masked"
        );
    }

    #[test]
    fn cover_ram_hit_is_synchronous_without_poll() {
        let dir = tempfile::tempdir().unwrap();
        let roms: Vec<PathBuf> = ["game0", "game1"]
            .into_iter()
            .map(|stem| temp_rom_with_cover(dir.path(), stem))
            .collect();

        let mut cache = CoverCache::none();
        cache.ensure_rom(Some(&roms[0]));
        poll_until(&mut cache, |cache| cache.image().is_some());
        cache.ensure_rom(Some(&roms[1]));
        poll_until(&mut cache, |cache| cache.image().is_some());

        // Volver al primero (misma clave por ruta de ROM, otra "pantalla"):
        // RAM_HIT síncrono en esta misma llamada, sin `poll()` posterior.
        cache.ensure_rom(Some(&roms[0]));
        assert_eq!(cache.current, Some(CoverKey::Rom(roms[0].clone())));
        assert!(
            cache.image().is_some(),
            "RAM hit must show in the same frame, with no empty frame"
        );
    }

    #[test]
    fn cover_holds_last_shown_while_in_flight_but_not_on_confirmed_miss() {
        let dir = tempfile::tempdir().unwrap();
        let with_cover = temp_rom_with_cover(dir.path(), "game0");
        let pending = temp_rom_with_cover(dir.path(), "game2");
        // game1 sin portada: ROM en su carpeta con `.media/` vacía.
        let bare_dir = dir.path().join("game1");
        fs::create_dir_all(bare_dir.join(".media")).unwrap();
        let without_cover = bare_dir.join("game1.rom");

        let mut cache = CoverCache::none();
        cache.ensure_rom(Some(&with_cover));
        poll_until(&mut cache, |cache| cache.image().is_some());

        // Pendiente de decodificar (sin entrada aún): se mantiene la
        // última portada mostrada, sin parpadeo al placeholder vacío.
        cache.ensure_rom(Some(&pending));
        assert_eq!(cache.current, Some(CoverKey::Rom(pending.clone())));
        assert!(
            cache.image().is_some(),
            "in-flight cover must hold the last shown cover"
        );

        // Miss confirmado (entrada negativa): placeholder inmediato y lo
        // retenido se descarta (no resucita la portada anterior).
        cache.ensure_rom(Some(&without_cover));
        poll_until(&mut cache, |cache| {
            cache
                .entries
                .iter()
                .any(|(key, image)| key == &CoverKey::Rom(without_cover.clone()) && image.is_none())
        });
        assert!(
            cache.image().is_none(),
            "confirmed miss must show the placeholder at once"
        );

        // La primera sigue en RAM y se sirve síncrona al volver a ella.
        cache.ensure_rom(Some(&with_cover));
        assert!(cache.image().is_some());
    }

    #[test]
    fn cover_cache_lru_keeps_32_most_recent() {
        let mut cache = CoverCache::none();
        for index in 0..40 {
            cache.insert(
                CoverKey::Rom(PathBuf::from(format!("/roms/{index}.rom"))),
                Some(CoverImage {
                    width: 1,
                    height: 1,
                    rgba: vec![0, 0, 0, 255],
                }),
            );
        }

        assert_eq!(cache.entries.len(), COVER_CACHE_CAPACITY);
        assert_eq!(COVER_CACHE_CAPACITY, 32);
        assert!(matches!(
            &cache.entries[0].0,
            CoverKey::Rom(path) if path == Path::new("/roms/39.rom")
        ));
        assert!(!cache
            .entries
            .iter()
            .any(|(key, _)| key == &CoverKey::Rom(PathBuf::from("/roms/0.rom"))));

        assert!(cache.touch(&CoverKey::Rom(PathBuf::from("/roms/8.rom"))));
        assert!(matches!(
            &cache.entries[0].0,
            CoverKey::Rom(path) if path == Path::new("/roms/8.rom")
        ));
    }

    #[test]
    fn cover_shadow_is_soft_black_with_margin() {
        let shadow = cover_shadow();
        assert_eq!(shadow.width, COVER_SHADOW_SIZE_PX);
        assert_eq!(shadow.height, COVER_SHADOW_SIZE_PX);
        let px = |x: usize, y: usize| {
            let i = (y * COVER_SHADOW_SIZE_PX as usize + x) * 4;
            &shadow.rgba[i..i + 4]
        };
        assert_eq!(px(0, 0), &[0, 0, 0, 0]);
        assert_eq!(px(160, 160), &[0, 0, 0, 120]);
        assert!(shadow.rgba.chunks_exact(4).all(|p| p[3] <= 120));
        assert!(
            shadow.rgba.chunks_exact(4).enumerate().any(|(i, p)| {
                let x = i % COVER_SHADOW_SIZE_PX as usize;
                let y = i / COVER_SHADOW_SIZE_PX as usize;
                (x < COVER_SHADOW_MARGIN_PX
                    || x >= COVER_SHADOW_SIZE_PX as usize - COVER_SHADOW_MARGIN_PX
                    || y < COVER_SHADOW_MARGIN_PX
                    || y >= COVER_SHADOW_SIZE_PX as usize - COVER_SHADOW_MARGIN_PX)
                    && p[3] > 0
            }),
            "blur must spill into the margin ring"
        );
    }

    #[test]
    fn cover_ring_tinted_uses_the_strong_accent_tint() {
        // Coral fuerte #FFA888 (68 %) con exactamente el mismo perfil alfa
        // que la variante blanca histórica (solo cambia el RGB).
        let tinted = cover_ring_tinted(AccentColor::Coral);
        let plain = cover_ring();
        assert_eq!(tinted.width, plain.width);
        assert_eq!(tinted.height, plain.height);
        let mut visible = 0;
        for (t, p) in tinted.rgba.chunks_exact(4).zip(plain.rgba.chunks_exact(4)) {
            assert_eq!(t[3], p[3], "tint must not change the alpha profile");
            if t[3] > 0 {
                visible += 1;
                assert_eq!(
                    &t[0..3],
                    &[255, 168, 136],
                    "visible ring pixels must use the strong tint"
                );
            }
        }
        assert!(visible > 0, "ring must be visible somewhere");
        assert!(
            plain
                .rgba
                .chunks_exact(4)
                .any(|p| p[3] > 0 && p[0] == 255 && p[1] == 255 && p[2] == 255),
            "the default ring stays pure white"
        );
    }

    #[test]
    fn cover_ring_is_translucent_white_outside_the_cover() {
        let ring = cover_ring();
        assert_eq!(ring.width, COVER_RING_SIZE_PX);
        assert_eq!(ring.height, COVER_RING_SIZE_PX);
        let px = |x: usize, y: usize| {
            let i = (y * COVER_RING_SIZE_PX as usize + x) * 4;
            &ring.rgba[i..i + 4]
        };

        // Dondequiera que la máscara ya es opaca, el anillo es transparente:
        // nunca cubre píxeles opacos de la portada, sea cual sea el perfil
        // alfa (rampa suave o binario) de la máscara en disco.
        let mask = cover_mask_alpha();
        for my in 0..COVER_SIZE_PX as usize {
            for mx in 0..COVER_SIZE_PX as usize {
                if mask[my * COVER_SIZE_PX as usize + mx] == 255 {
                    assert_eq!(
                        px(mx + COVER_RING_MARGIN_PX, my + COVER_RING_MARGIN_PX)[3],
                        0,
                        "ring must not cover opaque cover pixel {mx},{my}"
                    );
                }
            }
        }
        assert_eq!(px(153, 153)[3], 0, "ring must not cover the cover centre");
        assert_eq!(px(0, 0)[3], 0, "far corner stays transparent");

        assert!(ring
            .rgba
            .chunks_exact(4)
            .all(|p| p[0] == 255 && p[1] == 255 && p[2] == 255 && p[3] <= 62));
        assert!(
            ring.rgba.chunks_exact(4).any(|p| p[3] >= 30),
            "ring must be visible on the straight edges"
        );
        assert!(
            ring.rgba.chunks_exact(4).any(|p| p[3] > 0 && p[3] < 62),
            "ring must fade smoothly on the rounded corners"
        );
    }
}
