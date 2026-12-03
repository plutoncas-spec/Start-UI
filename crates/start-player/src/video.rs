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
    blit_into(
        frame,
        width,
        height,
        0,
        0,
        width as i32,
        height as i32,
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        dst,
    );
}

/// Dibuja `src_w × src_h` del frame escalado al rectángulo destino indicado,
/// muestreo NEAREST. `src_*` se mapean proporcionalmente a `dst_*`.
#[allow(clippy::too_many_arguments)]
fn blit_into(
    frame: &[u32],
    width: u32,
    height: u32,
    src_x: i32,
    src_y: i32,
    src_w: i32,
    src_h: i32,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
    dst: &mut Framebuffer,
) {
    if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
        dst.clear(Color::BLACK);
        return;
    }
    let full =
        dst_x == 0 && dst_y == 0 && dst_w == dst.width() as i32 && dst_h == dst.height() as i32;
    if !full {
        dst.clear(Color::BLACK);
    }
    let sw = width as usize;
    let sh = height as usize;
    let stride = dst.width() as usize;
    let x0 = dst_x as usize;
    let y0 = dst_y as usize;
    let rw = dst_w as usize;
    let rh = dst_h as usize;
    let mut xmap: Vec<usize> = Vec::with_capacity(rw);
    for dx in 0..rw {
        let sx = src_x as f32 + (dx as f32) * src_w as f32 / dst_w as f32;
        xmap.push(sx.round().min(sw as f32 - 1.0) as usize);
    }
    let mut ymap: Vec<usize> = Vec::with_capacity(rh);
    for dy in 0..rh {
        let sy = src_y as f32 + (dy as f32) * src_h as f32 / dst_h as f32;
        ymap.push(sy.min((sh - 1) as f32) as usize);
    }
    let out = dst.pixels_mut();
    for (dy, &sy) in ymap.iter().enumerate() {
        let src_row = sy * sw;
        let dst_row = (y0 + dy) * stride + x0;
        let dst_line = &mut out[dst_row..dst_row + rw];
        let src = &frame[src_row..src_row + sw];
        for (dx, dst_px) in dst_line.iter_mut().enumerate() {
            *dst_px = unsafe { *src.get_unchecked(xmap[dx]) };
        }
    }
}

/// Variante con `Screen Scaling` de `Frontend`.
pub fn blit_frontend(
    frame: &[u32],
    width: u32,
    height: u32,
    aspect: f32,
    scaling: u8,
    dst: &mut Framebuffer,
) {
    if width == 0 || height == 0 || frame.len() < width as usize * height as usize {
        blit_nearest(frame, width, height, aspect, dst);
        return;
    }
    let out_w = dst.width();
    let out_h = dst.height();
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        DEFAULT_ASPECT
    };
    match scaling {
        0 => {
            // Original: escala entera pixel-perfect y centra el frame.
            let scale = (out_w / width).min(out_h / height).max(1);
            let dw = width * scale;
            let dh = height * scale;
            blit_into(
                frame,
                width,
                height,
                0,
                0,
                width as i32,
                height as i32,
                ((out_w - dw) as f32 * 0.5) as i32,
                ((out_h - dh) as f32 * 0.5) as i32,
                dw as i32,
                dh as i32,
                dst,
            );
        }
        1 => blit_nearest(frame, width, height, aspect, dst),
        2 => {
            // Cropped: cover, mantiene la proporción y recorta sin deformar.
            let content_w = if out_w as f32 / out_h as f32 > aspect {
                out_w as f32
            } else {
                out_h as f32 * aspect
            };
            let content_h = if out_w as f32 / out_h as f32 > aspect {
                content_w / aspect
            } else {
                out_h as f32
            };
            let scale = (content_w / width as f32).max(content_h / height as f32);
            let scaled_w = width as f32 * scale;
            let scaled_h = height as f32 * scale;
            let win_x = ((scaled_w - out_w as f32) / 2.0).max(0.0) as i32;
            let win_y = ((scaled_h - out_h as f32) / 2.0).max(0.0) as i32;
            let src_x = (win_x as f32 / scale) as i32;
            let src_y = (win_y as f32 / scale) as i32;
            let src_w = (out_w as f32 / scale) as i32;
            let src_h = (out_h as f32 / scale) as i32;
            blit_into(
                frame,
                width,
                height,
                src_x,
                src_y,
                src_w,
                src_h,
                0,
                0,
                out_w as i32,
                out_h as i32,
                dst,
            );
        }
        3 => blit_nearest(frame, width, height, out_w as f32 / out_h as f32, dst),
        _ => blit_nearest(frame, width, height, aspect, dst),
    }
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
