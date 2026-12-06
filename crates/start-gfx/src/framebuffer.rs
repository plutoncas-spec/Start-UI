use std::io::{self, BufWriter, Write};
use std::path::Path;

use crate::color::Color;
use crate::rect::Rect;

/// CPU framebuffer in `0x00RRGGBB` format.
#[derive(Clone)]
pub struct Framebuffer {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    pub fn clear(&mut self, color: Color) {
        self.pixels.fill(color.0);
    }

    /// Aplica un tinte cálido/frío suave a todo el frame, en sitio y sin
    /// asignaciones. 50 es neutro; 0 calcienta y 100 enfría. Se llama al final
    /// del composido para que no altere tipografías, métricas ni geometría.
    pub fn apply_color_temperature(&mut self, percent: u8) {
        self.apply_color_grade(percent, 0, 0);
    }

    /// Post-proceso de color completo en una sola pasada: temperatura
    /// (`percent`: 50 neutro, 0 cálido, 100 frío), saturación
    /// (`0..=9`, mezcla contra luma con factor `1.0 + step/9*0.6`) y
    /// contraste (`0..=9`, escala `(c-0.5)*(1.0+step/9*0.2)+0.5` con clamp),
    /// las mismas fórmulas que el shader del emulador. En estado neutro
    /// (`50/0/0`) no toca ningún píxel: coste cero.
    pub fn apply_color_grade(&mut self, percent: u8, saturation: u8, contrast: u8) {
        let saturation = saturation.min(9);
        let contrast = contrast.min(9);
        let delta = (percent.min(100) as i32) - 50;
        if delta == 0 && saturation == 0 && contrast == 0 {
            return;
        }
        // Negative delta (warm) boosts red and cuts blue; positive does the reverse.
        let warm_or_cool = -delta * 46 / 50;
        let green = delta.unsigned_abs() * 8 / 50;
        let r_factor = 256 + warm_or_cool;
        let g_factor = 256 - green as i32;
        let b_factor = 256 - warm_or_cool;
        let sat_factor = 1.0f32 + (saturation as f32 / 9.0) * 0.6;
        let con_factor = 1.0f32 + (contrast as f32 / 9.0) * 0.2;
        let scale = |channel: u8, factor: i32| -> u32 {
            ((channel as i32 * factor + 128) / 256).clamp(0, 255) as u32
        };
        for pixel in &mut self.pixels {
            let color = Color(*pixel);
            let mut r = scale(color.r(), r_factor) as f32;
            let mut g = scale(color.g(), g_factor) as f32;
            let mut b = scale(color.b(), b_factor) as f32;
            if saturation != 0 {
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                r = luma + (r - luma) * sat_factor;
                g = luma + (g - luma) * sat_factor;
                b = luma + (b - luma) * sat_factor;
            }
            if contrast != 0 {
                r = (r - 127.5) * con_factor + 127.5;
                g = (g - 127.5) * con_factor + 127.5;
                b = (b - 127.5) * con_factor + 127.5;
            }
            let clamp255 = |value: f32| value.round().clamp(0.0, 255.0) as u32;
            *pixel = (clamp255(r) << 16) | (clamp255(g) << 8) | clamp255(b);
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let area = Rect::new(0, 0, self.width as i32, self.height as i32);
        let r = rect.intersect(area);
        if r.is_empty() {
            return;
        }
        let row_len = self.width as usize;
        for y in r.y..r.bottom() {
            let start = y as usize * row_len + r.x as usize;
            self.pixels[start..start + r.w as usize].fill(color.0);
        }
    }

    /// Rellena un rectángulo con color y alpha constante (0..=255), mezclado sobre el framebuffer.
    pub fn fill_rect_alpha(&mut self, rect: Rect, color: Color, alpha: u8) {
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            self.fill_rect(rect, color);
            return;
        }
        let area = Rect::new(0, 0, self.width as i32, self.height as i32);
        let r = rect.intersect(area);
        if r.is_empty() {
            return;
        }
        let a = alpha as u32;
        let inv = 255 - a;
        let cr = color.r() as u32;
        let cg = color.g() as u32;
        let cb = color.b() as u32;
        let row_len = self.width as usize;
        for y in r.y..r.bottom() {
            let start = y as usize * row_len + r.x as usize;
            for px in &mut self.pixels[start..start + r.w as usize] {
                let dst = *px;
                let r = (cr * a + ((dst >> 16) & 0xFF) * inv + 127) / 255;
                let g = (cg * a + ((dst >> 8) & 0xFF) * inv + 127) / 255;
                let b = (cb * a + (dst & 0xFF) * inv + 127) / 255;
                *px = (r << 16) | (g << 8) | b;
            }
        }
    }

    /// Dibuja una imagen RGBA 1:1 en (x,y) con alpha blending. Sin escalado.
    pub fn blit_rgba(&mut self, x: i32, y: i32, w: u32, h: u32, rgba: &[u8]) {
        let sw = w as i32;
        let sh = h as i32;
        if sw <= 0 || sh <= 0 || rgba.len() < (w as usize * h as usize * 4) {
            return;
        }
        let fb_w = self.width as i32;
        let fb_h = self.height as i32;
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + sw).min(fb_w);
        let y1 = (y + sh).min(fb_h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let src_stride = w as usize * 4;
        let dst_stride = self.width as usize;
        for dy in y0..y1 {
            let sy = (dy - y) as usize;
            let dst_row = dy as usize * dst_stride;
            let src_row = sy * src_stride;
            for dx in x0..x1 {
                let sx = (dx - x) as usize;
                let si = src_row + sx * 4;
                let sa = rgba[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let di = dst_row + dx as usize;
                let sr = rgba[si] as u32;
                let sg = rgba[si + 1] as u32;
                let sb = rgba[si + 2] as u32;
                if sa == 255 {
                    self.pixels[di] = (sr << 16) | (sg << 8) | sb;
                } else {
                    let dst = self.pixels[di];
                    let inv = 255 - sa;
                    let r = (sr * sa + ((dst >> 16) & 0xFF) * inv + 127) / 255;
                    let g = (sg * sa + ((dst >> 8) & 0xFF) * inv + 127) / 255;
                    let b = (sb * sa + (dst & 0xFF) * inv + 127) / 255;
                    self.pixels[di] = (r << 16) | (g << 8) | b;
                }
            }
        }
    }

    /// Draw an 8-bit coverage mask with the given color.
    ///
    /// The mask is indexed with `mask_stride`; the destination is clipped.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mask(
        &mut self,
        dest_x: i32,
        dest_y: i32,
        w: i32,
        h: i32,
        mask: &[u8],
        mask_stride: usize,
        color: Color,
    ) {
        self.draw_mask_alpha(dest_x, dest_y, w, h, mask, mask_stride, color, 255);
    }

    /// Like [`draw_mask`], but multiplies the mask by a constant alpha (0..=255).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mask_alpha(
        &mut self,
        dest_x: i32,
        dest_y: i32,
        w: i32,
        h: i32,
        mask: &[u8],
        mask_stride: usize,
        color: Color,
        alpha: u8,
    ) {
        self.draw_mask_alpha_clipped(
            dest_x,
            dest_y,
            w,
            h,
            mask,
            mask_stride,
            color,
            alpha,
            0,
            0,
            self.width as i32,
            self.height as i32,
        );
    }

    /// Like [`draw_mask_alpha`], but clipped to an explicit destination rect.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mask_alpha_clipped(
        &mut self,
        dest_x: i32,
        dest_y: i32,
        w: i32,
        h: i32,
        mask: &[u8],
        mask_stride: usize,
        color: Color,
        alpha: u8,
        clip_x: i32,
        clip_y: i32,
        clip_w: i32,
        clip_h: i32,
    ) {
        if w <= 0 || h <= 0 || alpha == 0 || clip_w <= 0 || clip_h <= 0 {
            return;
        }
        let x0 = dest_x.max(0).max(clip_x);
        let y0 = dest_y.max(0).max(clip_y);
        let x1 = (dest_x + w).min(self.width as i32).min(clip_x + clip_w);
        let y1 = (dest_y + h).min(self.height as i32).min(clip_y + clip_h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let width = self.width as usize;
        let cr = color.r() as u32;
        let cg = color.g() as u32;
        let cb = color.b() as u32;
        let alpha = alpha as u32;

        for y in y0..y1 {
            let src_start = (y - dest_y) as usize * mask_stride + (x0 - dest_x) as usize;
            let dst_start = y as usize * width + x0 as usize;
            let count = (x1 - x0) as usize;
            for i in 0..count {
                let m = mask[src_start + i] as u32;
                if m == 0 {
                    continue;
                }
                let a = (m * alpha + 127) / 255;
                if a == 0 {
                    continue;
                }
                let idx = dst_start + i;
                if a == 255 {
                    self.pixels[idx] = color.0;
                    continue;
                }
                let dst = self.pixels[idx];
                let inv = 255 - a;
                let r = (cr * a + ((dst >> 16) & 0xFF) * inv + 127) / 255;
                let g = (cg * a + ((dst >> 8) & 0xFF) * inv + 127) / 255;
                let b = (cb * a + (dst & 0xFF) * inv + 127) / 255;
                self.pixels[idx] = (r << 16) | (g << 8) | b;
            }
        }
    }

    /// Nearest-neighbour scale into a destination buffer (window scaling).
    pub fn blit_scaled_to(&self, dst: &mut [u32], dst_w: u32, dst_h: u32) {
        if dst_w == 0 || dst_h == 0 {
            return;
        }
        let needed = dst_w as usize * dst_h as usize;
        if dst.len() < needed {
            return;
        }
        if dst_w == self.width && dst_h == self.height {
            dst[..needed].copy_from_slice(&self.pixels);
            return;
        }

        let sw = self.width as u64;
        let sh = self.height as u64;
        for y in 0..dst_h {
            let sy = (y as u64 * sh / dst_h as u64) as usize;
            let src_row = &self.pixels[sy * self.width as usize..][..self.width as usize];
            let row_start = y as usize * dst_w as usize;
            let row = &mut dst[row_start..row_start + dst_w as usize];
            for (x, out) in row.iter_mut().enumerate() {
                let sx = (x as u64 * sw / dst_w as u64) as usize;
                *out = src_row[sx];
            }
        }
    }

    /// Write a binary PPM (P6) image. Used by `--screenshot`.
    pub fn screenshot_ppm(&self, path: &Path) -> io::Result<()> {
        let file = std::fs::File::create(path)?;
        let mut out = BufWriter::new(file);
        write!(out, "P6\n{} {}\n255\n", self.width, self.height)?;
        let mut row = Vec::with_capacity(self.width as usize * 3);
        for y in 0..self.height {
            row.clear();
            let start = y as usize * self.width as usize;
            for px in &self.pixels[start..start + self.width as usize] {
                row.push(((px >> 16) & 0xFF) as u8);
                row.push(((px >> 8) & 0xFF) as u8);
                row.push((px & 0xFF) as u8);
            }
            out.write_all(&row)?;
        }
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_is_clipped_to_bounds() {
        let mut fb = Framebuffer::new(10, 10);
        fb.clear(Color::BLACK);
        fb.fill_rect(Rect::new(-5, -5, 10, 10), Color::WHITE);
        assert_eq!(fb.pixels()[0], Color::WHITE.0);
        assert_eq!(fb.pixels()[4], Color::WHITE.0);
        assert_eq!(fb.pixels()[5], Color::BLACK.0);
        assert_eq!(fb.pixels()[50], Color::BLACK.0);
    }

    #[test]
    fn mask_respects_clipping() {
        let mut fb = Framebuffer::new(4, 4);
        fb.clear(Color::BLACK);
        let mask = [255u8; 4];
        fb.draw_mask(-1, 0, 2, 2, &mask, 2, Color::WHITE);
        assert_eq!(fb.pixels()[0], Color::WHITE.0);
        assert_eq!(fb.pixels()[1], Color::BLACK.0);
    }

    #[test]
    fn color_temperature_is_neutral_at_fifty_and_tints_in_both_directions() {
        let base = Color::rgb(128, 128, 128);
        let mut fb = Framebuffer::new(1, 1);
        fb.clear(base);
        fb.apply_color_temperature(50);
        assert_eq!(fb.pixels()[0], base.0);

        fb.clear(base);
        fb.apply_color_temperature(0);
        let warm = Color(fb.pixels()[0]);
        assert!(warm.r() > warm.b(), "warm grade must favour red");

        fb.clear(base);
        fb.apply_color_temperature(100);
        let cool = Color(fb.pixels()[0]);
        assert!(cool.b() > cool.r(), "cool grade must favour blue");
        assert_eq!(cool.r(), warm.b());
    }

    #[test]
    fn color_grade_is_neutral_at_defaults_and_boosts_when_active() {
        let base = Color::rgb(200, 100, 50);
        let mut fb = Framebuffer::new(1, 1);

        // Neutro completo (50/0/0): ni un píxel cambia.
        fb.clear(base);
        fb.apply_color_grade(50, 0, 0);
        assert_eq!(fb.pixels()[0], base.0);

        // Solo saturación al máximo (factor 1.6 contra la luma 117.65):
        // r = 117.65 + 82.35*1.6 = 249.4, g = 89.4, b = 9.4.
        fb.clear(base);
        fb.apply_color_grade(50, 9, 0);
        assert_eq!(fb.pixels()[0], Color::rgb(249, 89, 9).0);

        // Solo contraste al máximo (factor 1.2 alrededor de 127.5):
        // 214.5 -> 215, 94.5 -> 95, 34.5 -> 35.
        fb.clear(base);
        fb.apply_color_grade(50, 0, 9);
        assert_eq!(fb.pixels()[0], Color::rgb(215, 95, 35).0);

        // Fuera de rango se clampea a los topes 9.
        fb.clear(base);
        fb.apply_color_grade(50, 250, 250);
        let clamped = Color(fb.pixels()[0]);
        fb.clear(base);
        fb.apply_color_grade(50, 9, 9);
        assert_eq!(clamped.0, fb.pixels()[0]);
    }

    #[test]
    fn scaled_blit_copies_exact_size() {
        let mut fb = Framebuffer::new(2, 2);
        fb.clear(Color::rgb(1, 2, 3));
        let mut dst = vec![0u32; 4];
        fb.blit_scaled_to(&mut dst, 2, 2);
        assert!(dst.iter().all(|p| *p == 0x010203));
    }

    #[test]
    fn writes_ppm_header_and_pixels() {
        let mut fb = Framebuffer::new(2, 1);
        fb.clear(Color::rgb(255, 0, 128));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.ppm");
        fb.screenshot_ppm(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..11], b"P6\n2 1\n255\n");
        assert_eq!(&bytes[11..], &[255, 0, 128, 255, 0, 128]);
    }
}
