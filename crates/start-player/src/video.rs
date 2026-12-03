//! Escalado software NEAREST sobre el framebuffer de Start-UI.
//!
//! El frame del core se estira a un rectángulo que respeta la relación de
//! aspecto declarada (4:3 si el core no la da) y se centra sobre negro puro.

use start_gfx::{Color, Framebuffer, Rect};

pub const OUT_W: u32 = 720;
pub const OUT_H: u32 = 480;

const DEFAULT_ASPECT: f32 = 4.0 / 3.0;

/// Rectángulo de destino dentro del panel 720×480.
pub fn fit_rect(aspect: f32) -> Rect {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        DEFAULT_ASPECT
    };
    let mut w = (f64::from(OUT_H) * f64::from(aspect)).round().max(1.0);
    let mut h = f64::from(OUT_H);
    if w > f64::from(OUT_W) {
        w = f64::from(OUT_W);
        h = (w / f64::from(aspect)).round().max(1.0);
    }
    let x = ((f64::from(OUT_W) - w) * 0.5).round() as i32;
    let y = ((f64::from(OUT_H) - h) * 0.5).round() as i32;
    Rect::new(x, y, w as i32, h as i32)
}

/// Dibuja un frame `width × height` en `0x00RRGGBB` centrado y sin filtrar.
/// Ruta caliente: precomputa mapa X y usa punteros para minimizar overhead.
pub fn blit_nearest(frame: &[u32], width: u32, height: u32, aspect: f32, dst: &mut Framebuffer) {
    if width == 0 || height == 0 || frame.len() < width as usize * height as usize {
        dst.clear(Color::BLACK);
        return;
    }
    let rect = fit_rect(aspect).intersect(Rect::new(0, 0, dst.width() as i32, dst.height() as i32));
    if rect.is_empty() {
        dst.clear(Color::BLACK);
        return;
    }
    let full =
        rect.x == 0 && rect.y == 0 && rect.w as u32 == dst.width() && rect.h as u32 == dst.height();
    if !full {
        dst.clear(Color::BLACK);
    }
    let sw = width as usize;
    let sh = height as usize;
    let rw = rect.w as usize;
    let rh = rect.h as usize;
    let stride = dst.width() as usize;
    let x0 = rect.x as usize;
    let y0 = rect.y as usize;

    let mut xmap: Vec<usize> = Vec::with_capacity(rw);
    for dx in 0..rw {
        xmap.push((dx * sw / rw).min(sw - 1));
    }

    let out = dst.pixels_mut();
    for dy in 0..rh {
        let sy = (dy * sh / rh).min(sh - 1);
        let src_row = sy * sw;
        let dst_row = (y0 + dy) * stride + x0;
        let dst_line = &mut out[dst_row..dst_row + rw];
        let src = &frame[src_row..src_row + sw];
        for (dx, dst_px) in dst_line.iter_mut().enumerate() {
            *dst_px = unsafe { *src.get_unchecked(*xmap.get_unchecked(dx)) };
        }
    }
}

/// Variante con `Screen Scaling` de `Frontend`. El valor 1 (Aspect) y el 2
/// (Aspect Screen) conservan el comportamiento histórico de `blit_nearest`.
pub fn blit_frontend(
    frame: &[u32],
    width: u32,
    height: u32,
    aspect: f32,
    scaling: u8,
    dst: &mut Framebuffer,
) {
    let effective = match scaling {
        2 => DEFAULT_ASPECT,
        3 => dst.width() as f32 / dst.height() as f32,
        // 0 = Native, 1 = Aspect (por defecto): conservan el aspecto del core.
        _ => aspect,
    };
    blit_nearest(frame, width, height, effective, dst);
}

/// Reduce un frame `0x00RRGGBB` a RGB8 con muestreo más cercano.
///
/// Se usa para la miniatura de los save states; no escala a 720×480.
pub fn thumbnail_rgb(frame: &[u32], width: u32, height: u32, out_w: u32, out_h: u32) -> Vec<u8> {
    if width == 0 || height == 0 || out_w == 0 || out_h == 0 {
        return Vec::new();
    }
    let needed = width as usize * height as usize;
    if frame.len() < needed {
        return Vec::new();
    }
    let mut out = vec![0u8; out_w as usize * out_h as usize * 3];
    for y in 0..out_h as usize {
        let sy = (y * height as usize / out_h as usize).min(height as usize - 1);
        for x in 0..out_w as usize {
            let sx = (x * width as usize / out_w as usize).min(width as usize - 1);
            let pixel = frame[sy * width as usize + sx];
            let at = (y * out_w as usize + x) * 3;
            out[at] = (pixel >> 16) as u8;
            out[at + 1] = (pixel >> 8) as u8;
            out[at + 2] = pixel as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_aspect_is_four_three() {
        assert_eq!(fit_rect(0.0), Rect::new(40, 0, 640, 480));
        assert_eq!(fit_rect(-1.0), Rect::new(40, 0, 640, 480));
    }

    #[test]
    fn gba_aspect_fills_the_panel() {
        assert_eq!(fit_rect(1.5), Rect::new(0, 0, 720, 480));
    }

    #[test]
    fn tall_aspect_letterboxes_left_and_right() {
        assert_eq!(fit_rect(0.5), Rect::new(240, 0, 240, 480));
    }

    #[test]
    fn nearest_blit_centers_on_pure_black() {
        let red = Color::rgb(0xff, 0x00, 0x00).0;
        let mut fb = Framebuffer::new(OUT_W, OUT_H);
        blit_nearest(&[red], 1, 1, 1.0, &mut fb);
        let px = fb.pixels();
        assert_eq!(px[0], Color::BLACK.0);
        assert_eq!(px[119], Color::BLACK.0);
        assert_eq!(px[120], red);
        assert_eq!(px[(OUT_H - 1) as usize * OUT_W as usize + 120], red);
    }
}
