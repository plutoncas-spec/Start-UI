//! Transiciones internas UI <-> juego para start-player.
//!
//! Constante interna para alternar durante pruebas:
//! - `Fade`: fundido suave.
//! - `Zoom`: expansión/contracción desde/hacia el centro.
//! - `Cartridge`: deslizamiento vertical suave.
//! - `StartCrt`: CRT vertical propio de Start-UI (doble etapa, GPU).

use std::time::{Duration, Instant};

use start_gfx::{Color, Framebuffer};

use crate::gpu::Gpu;

/// Transición activa (solo constante interna, sin opción en Settings).
/// Alternar aquí para pruebas: Fade | Zoom | Cartridge | StartCrt.
pub const ACTIVE_TRANSITION: TransitionKind = TransitionKind::Fade;

/// Duración fija de transición (~0.28s a 60 FPS).
pub const TRANSITION_DURATION: Duration = Duration::from_millis(280);

/// Duración CRT Start-UI entrada: 180ms, directo y nítido.
pub const CRT_DURATION: Duration = Duration::from_millis(180);
/// Duración CRT Start-UI salida (Quit/power-off): 260ms.
pub const CRT_OUT_DURATION: Duration = Duration::from_millis(260);

/// Grosor mínimo de línea CRT.
const CRT_LINE_PX: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    Fade,
    Zoom,
    Cartridge,
    /// CRT vertical propio de Start-UI: doble etapa, ancho W fijo, altura H animada,
    /// centrado en y = panel_h/2, brillo shader por GPU.
    StartCrt,
}

pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// cubic_out: 1 - (1-t)^3 (ease-out usada por las animaciones de
/// entrada/salida de juego en `session`, 4 pasos por fase con VSync).
pub fn cubic_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

/// cubic_in: t^3
fn cubic_in(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

pub fn compose(
    from: &Framebuffer,
    to: &Framebuffer,
    progress: f32,
    kind: TransitionKind,
    out: &mut Framebuffer,
) {
    let t = ease(progress.clamp(0.0, 1.0));
    match kind {
        TransitionKind::Fade => compose_fade(from, to, t, out),
        TransitionKind::Zoom => compose_zoom(from, to, t, out),
        TransitionKind::Cartridge => compose_cartridge(from, to, t, out),
        TransitionKind::StartCrt => {
            // CPU fallback: colapso/expansión vertical (nunca fade plano).
            compose_start_crt_cpu(from, to, progress, out);
        }
    }
}

fn ensure_same_size(
    from: &Framebuffer,
    to: &Framebuffer,
    out: &mut Framebuffer,
) -> Option<(usize, usize)> {
    let w = from.width();
    let h = from.height();
    if to.width() != w || to.height() != h || out.width() != w || out.height() != h {
        out.clear(Color::BLACK);
        return None;
    }
    Some((w as usize, h as usize))
}

fn compose_fade(from: &Framebuffer, to: &Framebuffer, t: f32, out: &mut Framebuffer) {
    let Some((w, h)) = ensure_same_size(from, to, out) else {
        return;
    };
    let a = (t * 255.0).round().clamp(0.0, 255.0) as u32;
    let ia = 255 - a;
    let src = from.pixels();
    let dst = to.pixels();
    let out_px = out.pixels_mut();
    for i in 0..(w * h) {
        let fp = src[i];
        let tp = dst[i];
        let r = (((fp >> 16) & 0xFF) * ia + ((tp >> 16) & 0xFF) * a + 127) / 255;
        let g = (((fp >> 8) & 0xFF) * ia + ((tp >> 8) & 0xFF) * a + 127) / 255;
        let b = ((fp & 0xFF) * ia + (tp & 0xFF) * a + 127) / 255;
        out_px[i] = (r << 16) | (g << 8) | b;
    }
}

fn compose_zoom(from: &Framebuffer, to: &Framebuffer, t: f32, out: &mut Framebuffer) {
    let Some((w, h)) = ensure_same_size(from, to, out) else {
        return;
    };
    out.clear(Color::BLACK);
    let out_px = out.pixels_mut();
    let src = from.pixels();
    let dst = to.pixels();
    out_px.copy_from_slice(src);
    let scale = 0.82 + 0.18 * t;
    let sw = ((w as f32) * scale).round().max(1.0) as usize;
    let sh = ((h as f32) * scale).round().max(1.0) as usize;
    let x0 = ((w as i32 - sw as i32) / 2).max(0) as usize;
    let y0 = ((h as i32 - sh as i32) / 2).max(0) as usize;
    let alpha = (t * 255.0).round().clamp(0.0, 255.0) as u32;
    for dy in 0..sh {
        let oy = y0 + dy;
        if oy >= h {
            break;
        }
        let sy = (dy * h / sh).min(h - 1);
        for dx in 0..sw {
            let ox = x0 + dx;
            if ox >= w {
                break;
            }
            let sx = (dx * w / sw).min(w - 1);
            let tp = dst[sy * w + sx];
            let oi = oy * w + ox;
            if alpha >= 255 {
                out_px[oi] = tp;
            } else {
                let fp = out_px[oi];
                let ia = 255 - alpha;
                let r = (((fp >> 16) & 0xFF) * ia + ((tp >> 16) & 0xFF) * alpha + 127) / 255;
                let g = (((fp >> 8) & 0xFF) * ia + ((tp >> 8) & 0xFF) * alpha + 127) / 255;
                let b = ((fp & 0xFF) * ia + (tp & 0xFF) * alpha + 127) / 255;
                out_px[oi] = (r << 16) | (g << 8) | b;
            }
        }
    }
}

fn compose_cartridge(from: &Framebuffer, to: &Framebuffer, t: f32, out: &mut Framebuffer) {
    let Some((w, h)) = ensure_same_size(from, to, out) else {
        return;
    };
    let out_px = out.pixels_mut();
    let src = from.pixels();
    let dst = to.pixels();
    out_px.copy_from_slice(src);
    let y_off = ((1.0 - t) * h as f32).round() as i32;
    for dy in 0..h as i32 {
        let oy = dy + y_off;
        if oy < 0 || oy >= h as i32 {
            continue;
        }
        let src_row = dy as usize * w;
        let dst_row = oy as usize * w;
        out_px[dst_row..dst_row + w].copy_from_slice(&dst[src_row..src_row + w]);
    }
}

/// Estado de un frame de StartCrt.
struct CrtFrame {
    dst_h: f32,
    brightness: f32,
    phosphor: f32,
    fade_to_black: f32, // 0 = frame visible, 1 = negro puro
}

/// Entrada (180ms): abre desde línea 2px central hasta altura completa con cubic_out.
/// Ancho W fijo, brillo natural 1.0, sin pausas ni sobreexposición.
fn start_crt_in(elapsed_ms: f32, full_h: f32) -> CrtFrame {
    let t = (elapsed_ms / 180.0).clamp(0.0, 1.0);
    let h = CRT_LINE_PX + (full_h - CRT_LINE_PX) * cubic_out(t);
    CrtFrame {
        dst_h: h,
        brightness: 1.0,
        phosphor: 0.0,
        fade_to_black: 0.0,
    }
}

/// Salida (260ms): Power-Off inverso.
/// Fase 1 0-180ms: colapso vertical cubic_in, ancho W fijo, fosforo 0->0.90.
/// Fase 2 180-260ms: haz 2px atenúa uBright->0.0 a negro puro.
fn start_crt_out(elapsed_ms: f32, full_h: f32) -> CrtFrame {
    let e = elapsed_ms.clamp(0.0, 260.0);
    if e <= 180.0 {
        let t = (e / 180.0).clamp(0.0, 1.0);
        let h = full_h - (full_h - CRT_LINE_PX) * cubic_in(t);
        CrtFrame {
            dst_h: h.max(CRT_LINE_PX),
            brightness: 1.0,
            phosphor: 0.90 * t,
            fade_to_black: 0.0,
        }
    } else {
        let t = ((e - 180.0) / 80.0).clamp(0.0, 1.0);
        CrtFrame {
            dst_h: CRT_LINE_PX.min(full_h),
            brightness: 1.0 - t,
            phosphor: 0.90,
            fade_to_black: 0.0,
        }
    }
}

/// Ejecuta transición StartCrt por GPU (100% GL_NEAREST, sin escalado CPU).
/// `direction_in=true`: entrada al juego. false: salida (Quit/power-off).
pub fn run_start_crt_gpu(gpu: &mut Gpu, frame: &Framebuffer, direction_in: bool) {
    let w = gpu.w as f32;
    let h = gpu.h as f32;
    let dst_w = w; // ancho fijo
    let center_y = h / 2.0;
    let start = Instant::now();
    let frame_dt = Duration::from_millis(16);
    let duration = if direction_in {
        CRT_DURATION
    } else {
        CRT_OUT_DURATION
    };

    loop {
        let elapsed = start.elapsed();
        let ms = elapsed.as_secs_f32() * 1000.0;
        let cf = if direction_in {
            start_crt_in(ms, h)
        } else {
            start_crt_out(ms, h)
        };
        let dst_h = cf.dst_h.clamp(CRT_LINE_PX, h);
        let dst_y = (center_y - dst_h / 2.0).round();
        let bright = cf.brightness * (1.0 - cf.fade_to_black).max(0.0);
        gpu.present_scaled_bright_phosphor(
            frame.pixels(),
            frame.width(),
            frame.height(),
            0.0,
            dst_y,
            dst_w,
            dst_h,
            bright,
            cf.phosphor,
        );

        if elapsed >= duration {
            if direction_in {
                gpu.present_scaled_bright_phosphor(
                    frame.pixels(),
                    frame.width(),
                    frame.height(),
                    0.0,
                    0.0,
                    w,
                    h,
                    1.0,
                    0.0,
                );
            } else {
                gpu.present_scaled_bright_phosphor(
                    frame.pixels(),
                    frame.width(),
                    frame.height(),
                    0.0,
                    center_y - CRT_LINE_PX / 2.0,
                    dst_w,
                    CRT_LINE_PX,
                    0.0,
                    0.0,
                );
            }
            break;
        }

        let next = start
            + Duration::from_secs_f32(
                ((elapsed.as_secs_f32() / frame_dt.as_secs_f32()).floor() + 1.0)
                    * frame_dt.as_secs_f32(),
            );
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
    }
}

fn compose_start_crt_cpu(
    from: &Framebuffer,
    to: &Framebuffer,
    progress: f32,
    out: &mut Framebuffer,
) {
    // Para transición genérica CPU: usar frame destino para entrada, origen para salida se decide por caller.
    // Aquí aproximamos: progress 0->1 muestra `from` colapsado/expandido hacia `to` como entrada.
    let w = from.width() as usize;
    let h = from.height() as usize;
    if to.width() as usize != w || to.height() as usize != h {
        out.clear(Color::BLACK);
        return;
    }
    let ms = progress.clamp(0.0, 1.0) * 180.0;
    let cf = start_crt_in(ms, h as f32);
    let dst_h = cf.dst_h.clamp(CRT_LINE_PX, h as f32);
    let top = ((h as f32 - dst_h) * 0.5).round().max(0.0) as usize;
    let bottom = (top + dst_h.round() as usize).min(h);
    let src = to.pixels();
    let dst = out.pixels_mut();
    dst.fill(0);
    for y in top..bottom {
        let src_y = (((y - top) as f32 + 0.5) * h as f32 / dst_h).floor() as usize;
        let src_y = src_y.min(h - 1);
        let src_row = src_y * w;
        let dst_row = y * w;
        dst[dst_row..dst_row + w].copy_from_slice(&src[src_row..src_row + w]);
    }
}
/// Fallback CPU para StartCrt cuando no hay GPU: colapso/expansión vertical CRT.
/// Nunca usa fade plano.
pub fn run_start_crt_cpu<F>(frame: &Framebuffer, direction_in: bool, mut present: F)
where
    F: FnMut(&Framebuffer),
{
    let w = frame.width() as usize;
    let h = frame.height() as usize;
    let mut out = Framebuffer::new(frame.width(), frame.height());
    let start = Instant::now();
    let frame_dt = Duration::from_millis(16);
    let duration = if direction_in {
        CRT_DURATION
    } else {
        CRT_OUT_DURATION
    };
    loop {
        let elapsed = start.elapsed();
        let ms = elapsed.as_secs_f32() * 1000.0;
        let cf = if direction_in {
            start_crt_in(ms, h as f32)
        } else {
            start_crt_out(ms, h as f32)
        };
        let dst_h = cf.dst_h.clamp(CRT_LINE_PX, h as f32);
        let top = ((h as f32 - dst_h) * 0.5).round().max(0.0) as usize;
        let bottom = (top + dst_h.round() as usize).min(h);
        let bright = (cf.brightness * (1.0 - cf.fade_to_black).max(0.0)).clamp(0.0, 1.0);
        let phosphor = cf.phosphor.clamp(0.0, 1.0);
        let src = frame.pixels();
        let dst = out.pixels_mut();
        dst.fill(0);
        for y in top..bottom {
            let src_y = (((y - top) as f32 + 0.5) * h as f32 / dst_h).floor() as usize;
            let src_y = src_y.min(h - 1);
            let src_row = src_y * w;
            let dst_row = y * w;
            for x in 0..w {
                let p = src[src_row + x];
                let r = ((p >> 16) & 0xFF) as f32;
                let g = ((p >> 8) & 0xFF) as f32;
                let b = (p & 0xFF) as f32;
                let r = ((r + (255.0 - r) * phosphor) * bright).clamp(0.0, 255.0) as u32;
                let g = ((g + (255.0 - g) * phosphor) * bright).clamp(0.0, 255.0) as u32;
                let b = ((b + (255.0 - b) * phosphor) * bright).clamp(0.0, 255.0) as u32;
                dst[dst_row + x] = (r << 16) | (g << 8) | b;
            }
        }
        present(&out);
        if elapsed >= duration {
            break;
        }
        let next = start
            + Duration::from_secs_f32(
                ((elapsed.as_secs_f32() / frame_dt.as_secs_f32()).floor() + 1.0)
                    * frame_dt.as_secs_f32(),
            );
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
    }
}

/// Compatibilidad: transición por GPU antigua, redirige a StartCrt.
pub fn run_crt_vertical_gpu(gpu: &mut Gpu, frame: &Framebuffer, direction_in: bool) {
    run_start_crt_gpu(gpu, frame, direction_in);
}

/// Ejecuta una transición presentando frames compuestos.
/// Para `StartCrt` sin GPU, caller debe usar fallback; aquí hacemos fade CPU.
pub fn run_transition<F>(from: &Framebuffer, to: &Framebuffer, kind: TransitionKind, mut present: F)
where
    F: FnMut(&Framebuffer),
{
    let w = from.width();
    let h = from.height();
    if to.width() != w || to.height() != h {
        present(to);
        return;
    }
    let mut out = Framebuffer::new(w, h);
    let start = Instant::now();
    let frame_dt = Duration::from_millis(16);
    let duration = match kind {
        TransitionKind::StartCrt => CRT_DURATION,
        _ => TRANSITION_DURATION,
    };
    loop {
        let elapsed = start.elapsed();
        let p = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
        compose(from, to, p, kind, &mut out);
        present(&out);
        if p >= 1.0 {
            break;
        }
        let next = start
            + Duration::from_secs_f32(
                ((elapsed.as_secs_f32() / frame_dt.as_secs_f32()).floor() + 1.0)
                    * frame_dt.as_secs_f32(),
            );
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_bounds() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
    }

    #[test]
    fn cubic_curves_bounds() {
        assert!((cubic_out(0.0) - 0.0).abs() < 1e-6);
        assert!((cubic_out(1.0) - 1.0).abs() < 1e-6);
        assert!((cubic_in(0.0) - 0.0).abs() < 1e-6);
        assert!((cubic_in(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn start_crt_in_direct_curve() {
        let a = start_crt_in(0.0, 480.0);
        assert!((a.dst_h - 2.0).abs() < 0.1);
        assert!((a.brightness - 1.0).abs() < 1e-6);
        let b = start_crt_in(180.0, 480.0);
        assert!((b.dst_h - 480.0).abs() < 0.1);
        assert!((b.brightness - 1.0).abs() < 1e-6);
        let mid = start_crt_in(90.0, 480.0);
        assert!(mid.dst_h > 2.0 && mid.dst_h < 480.0);
    }

    #[test]
    fn start_crt_out_poweroff() {
        let a = start_crt_out(0.0, 480.0);
        assert!((a.dst_h - 480.0).abs() < 0.1);
        assert_eq!(a.phosphor, 0.0);
        assert!((a.brightness - 1.0).abs() < 1e-6);
        let mid = start_crt_out(90.0, 480.0);
        assert!(mid.dst_h < 480.0 && mid.dst_h > 2.0);
        assert!(mid.phosphor > 0.0 && mid.phosphor < 0.90);
        let line = start_crt_out(180.0, 480.0);
        assert!((line.dst_h - 2.0).abs() < 0.1);
        assert!((line.phosphor - 0.90).abs() < 0.05);
        assert!((line.brightness - 1.0).abs() < 1e-6);
        let end = start_crt_out(260.0, 480.0);
        assert!((end.dst_h - 2.0).abs() < 0.1);
        assert!(end.brightness <= 0.01);
    }
}
