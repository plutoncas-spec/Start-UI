//! General wallpaper following the NextUI/MinUI `.media` convention.
//!
//! The wallpaper is decoded and scaled to the screen once at startup. Every
//! screen then copies that cached frame, so drawing stays allocation-free and
//! cannot flicker. No per-system art is loaded or cached at all.

use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use image::ImageFormat;
use start_gfx::{Color, Framebuffer};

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
        let width = width.max(1) as usize;
        let height = height.max(1) as usize;

        let general = find_general_background(sdcard).and_then(|path| {
            log::info!("loading wallpaper: {}", path.display());
            decode(&path).map(|image| {
                let scaled = scale_nearest(&image.pixels, image.width, image.height, width, height);
                to_frame(&scaled, width, height)
            })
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
    let mut pngs: Vec<PathBuf> = fs::read_dir(sdcard.join("Wallpapers"))
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        })
        .collect();
    pngs.sort();
    pngs.into_iter().next()
}

fn decode(path: &Path) -> Option<Decoded> {
    let file = fs::File::open(path).ok()?;
    let image = image::load(BufReader::new(file), ImageFormat::Png).ok()?;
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

/// Integer nearest-neighbour: each destination pixel samples exactly one
/// source pixel, so pixel art stays sharp and no filtering costs frame time.
fn scale_nearest(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Vec::new();
    }
    let xs: Vec<usize> = (0..dw).map(|x| x * sw / dw).collect();
    let ys: Vec<usize> = (0..dh).map(|y| y * sh / dh).collect();
    let mut dst = vec![0u8; dw * dh * 4];
    for (y, sy) in ys.iter().enumerate() {
        let src_row = *sy * sw * 4;
        let dst_row = y * dw * 4;
        for (x, sx) in xs.iter().enumerate() {
            let from = src_row + *sx * 4;
            let to = dst_row + x * 4;
            dst[to..to + 4].copy_from_slice(&src[from..from + 4]);
        }
    }
    dst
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

    const WALLPAPER: &[u8] = include_bytes!("../../../assets/images/bg.png");

    fn catalog() -> Catalog {
        Catalog {
            systems: vec![System {
                name: "Game Boy Advance".into(),
                tag: "GBA".into(),
                dir: PathBuf::from("Game Boy Advance (GBA)"),
                games: vec![Game {
                    name: "Game".into(),
                    path: PathBuf::from("game.gba"),
                }],
            }],
            demo: false,
        }
    }

    fn write_wallpaper(sdcard: &Path) {
        fs::create_dir_all(sdcard.join(".media")).unwrap();
        fs::write(sdcard.join(".media/bg.png"), WALLPAPER).unwrap();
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
    fn missing_wallpaper_is_solid_black() {
        let dir = tempfile::tempdir().unwrap();
        let backdrops = Backdrops::load(dir.path(), 720, 480);
        let mut fb = Framebuffer::new(720, 480);
        backdrops.draw(&mut fb);
        assert!(fb.pixels().iter().all(|px| *px == Color::BLACK.0));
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

        state.route = Route::Games;
        state.overlay = start_core::Overlay::Menu;
        let fb = frame(&catalog, &state, &backdrops);
        assert_eq!(
            fb.pixels()[0],
            Color::rgb(9, 8, 12).0,
            "the menu reuses the same general wallpaper"
        );
    }
}
