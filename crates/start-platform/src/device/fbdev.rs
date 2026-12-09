use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;

use start_gfx::Framebuffer;

use crate::device::console::Console;
use crate::device::IoctlRequest;
use crate::PlatformError;

const FBIOGET_VSCREENINFO: IoctlRequest = 0x4600;
const FBIOPUT_VSCREENINFO: IoctlRequest = 0x4601;
const FBIOGET_FSCREENINFO: IoctlRequest = 0x4602;
const FBIOPAN_DISPLAY: IoctlRequest = 0x4606;
const FBIOBLANK: IoctlRequest = 0x4611;
const FBIO_WAITFORVSYNC: IoctlRequest = 0x4004_4620;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbBitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbVarScreeninfo {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: FbBitfield,
    green: FbBitfield,
    blue: FbBitfield,
    transp: FbBitfield,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    pixclock: u32,
    left_margin: u32,
    right_margin: u32,
    upper_margin: u32,
    lower_margin: u32,
    hsync_len: u32,
    vsync_len: u32,
    sync: u32,
    vmode: u32,
    rotate: u32,
    colorspace: u32,
    reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbFixScreeninfo {
    id: [u8; 16],
    smem_start: libc::c_ulong,
    smem_len: u32,
    type_: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: libc::c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

/// Direct `/dev/fb0` presenter with optional page flipping and vsync.
pub struct FbdevPresenter {
    fd: RawFd,
    map: *mut u8,
    map_len: usize,
    var: FbVarScreeninfo,
    width: u32,
    height: u32,
    bpp: u32,
    line_length: usize,
    double: bool,
    page: usize,
    console: Option<Console>,
}

// SAFETY: the presenter is only used from the main thread.

impl FbdevPresenter {
    pub fn open() -> Result<Self, PlatformError> {
        let path = CString::new("/dev/fb0").unwrap();
        // SAFETY: valid C string; errors are checked below.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(PlatformError::Framebuffer(format!(
                "cannot open /dev/fb0: {}",
                io::Error::last_os_error()
            )));
        }

        let mut var = FbVarScreeninfo::default();
        if let Err(error) = ioctl_ptr(fd, FBIOGET_VSCREENINFO, &mut var) {
            // SAFETY: fd was just opened.
            unsafe { libc::close(fd) };
            return Err(PlatformError::Framebuffer(format!(
                "FBIOGET_VSCREENINFO failed: {error}"
            )));
        }
        let mut fix = FbFixScreeninfo::default();
        if let Err(error) = ioctl_ptr(fd, FBIOGET_FSCREENINFO, &mut fix) {
            // SAFETY: fd was just opened.
            unsafe { libc::close(fd) };
            return Err(PlatformError::Framebuffer(format!(
                "FBIOGET_FSCREENINFO failed: {error}"
            )));
        }

        if var.bits_per_pixel != 32 && var.bits_per_pixel != 16 {
            // SAFETY: fd was just opened.
            unsafe { libc::close(fd) };
            return Err(PlatformError::Framebuffer(format!(
                "unsupported framebuffer depth: {} bpp",
                var.bits_per_pixel
            )));
        }

        let mut line_length = fix.line_length as usize;
        if line_length == 0 {
            line_length = var.xres as usize * (var.bits_per_pixel as usize / 8);
        }
        let map_len = fix.smem_len as usize;
        if map_len == 0 || line_length == 0 {
            // SAFETY: fd was just opened.
            unsafe { libc::close(fd) };
            return Err(PlatformError::Framebuffer(
                "framebuffer reports zero size".into(),
            ));
        }

        // SAFETY: mmap arguments come from the kernel-reported geometry.
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if map == libc::MAP_FAILED {
            // SAFETY: fd was just opened.
            unsafe { libc::close(fd) };
            return Err(PlatformError::Framebuffer(format!(
                "mmap /dev/fb0 failed: {}",
                io::Error::last_os_error()
            )));
        }

        let double = var.yres_virtual >= var.yres.saturating_mul(2)
            && map_len
                >= line_length
                    .saturating_mul(var.yres as usize)
                    .saturating_mul(2);
        let page = page_for_yoffset(var.yres, var.yoffset, var.yres_virtual);

        // Never clear the mapping here. The kernel bootlogo is already on the
        // panel and must stay visible until the first complete Start-UI frame
        // is copied and flipped by `present`. Writing zeros (or forcing a pan
        // to page 0) is what produces the black gap after the bootlogo.
        let console = Console::acquire();
        let presenter = Self {
            fd,
            map: map as *mut u8,
            map_len,
            var,
            width: var.xres,
            height: var.yres,
            bpp: var.bits_per_pixel,
            line_length,
            double,
            page,
            console,
        };
        Ok(presenter)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn is_double_buffered(&self) -> bool {
        self.double
    }

    pub fn info(&self) -> String {
        format!(
            "{}x{} {}bpp stride={} double_buffer={} virtual={}x{}",
            self.width,
            self.height,
            self.bpp,
            self.line_length,
            self.double,
            self.var.xres_virtual,
            self.var.yres_virtual
        )
    }

    /// Open the framebuffer just to report its geometry.
    pub fn probe() -> Result<String, PlatformError> {
        let presenter = Self::open()?;
        Ok(presenter.info())
    }

    pub fn present(&mut self, framebuffer: &Framebuffer) -> Result<(), PlatformError> {
        let width = framebuffer.width().min(self.width);
        let height = framebuffer.height().min(self.height);
        if width == 0 || height == 0 {
            return Ok(());
        }

        if self.double {
            self.wait_vsync();
            // Ping-pong clásico sobre las páginas 0/1 del presenter: con
            // triple buffer del kernel (página real 2) el back es la 0.
            let back = if self.page == 0 { 1 } else { 0 };
            self.write_page(framebuffer, width, height, back);
            if self.pan(back) {
                self.page = back;
            } else {
                // Pan falló: no escribir a ciegas en la 0 (podría no ser
                // la visible y el frame viejo quedaría congelado);
                // resincronizar desde el kernel y dibujar en la página
                // visible real derivada de su `yoffset`.
                log::warn!("fbdev present: pan a página {back} falló; resync desde kernel");
                self.resync();
                let visible = self.page;
                self.write_page(framebuffer, width, height, visible);
            }
        } else {
            self.write_page(framebuffer, width, height, 0);
            self.wait_vsync();
        }
        Ok(())
    }

    /// Entrega del primer frame: pisa el bootlogo en la página visible y deja
    /// la oculta sincronizada, sin esperar a ningún evento de entrada.
    ///
    /// A diferencia de `present()`, escribe en ambas páginas antes de fijar
    /// `yoffset`, de modo que un último repintado tardío del BaseOS no pueda
    /// recuperar el logotipo al conmutar de buffer.
    pub fn present_boot_handoff(&mut self, framebuffer: &Framebuffer) -> Result<(), PlatformError> {
        let width = framebuffer.width().min(self.width);
        let height = framebuffer.height().min(self.height);
        if width == 0 || height == 0 {
            return Ok(());
        }

        let visible = self.page;
        self.wait_vsync();
        self.write_page(framebuffer, width, height, visible);
        if self.double {
            self.write_page(framebuffer, width, height, 1usize.saturating_sub(visible));
        }
        let pan_ok = self.pan(visible);
        self.blank(false);
        self.wait_vsync();
        self.page = visible;
        log::info!(
            "boot handoff: visible_page={visible} pan_ok={pan_ok} {}",
            self.info()
        );
        Ok(())
    }

    /// Escala un frame 0x00RRGGBB directamente al fbdev con NEAREST, evitando
    /// un framebuffer intermedio 720x480. Usado por start-player en hot path.
    pub fn present_nearest(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        aspect: f32,
    ) -> Result<(), PlatformError> {
        if sw == 0 || sh == 0 || src.len() < sw as usize * sh as usize {
            return Ok(());
        }
        let rect = fit_rect(aspect, self.width, self.height);
        if self.double {
            self.wait_vsync();
            let back = if self.page == 0 { 1 } else { 0 };
            self.write_nearest_page(src, sw as usize, sh as usize, rect, back);
            if self.pan(back) {
                self.page = back;
            } else {
                log::warn!("fbdev present_nearest: pan a página {back} falló; resync desde kernel");
                self.resync();
                let visible = self.page;
                self.write_nearest_page(src, sw as usize, sh as usize, rect, visible);
            }
        } else {
            self.write_nearest_page(src, sw as usize, sh as usize, rect, 0);
            self.wait_vsync();
        }
        Ok(())
    }

    fn write_nearest_page(
        &mut self,
        src: &[u32],
        sw: usize,
        sh: usize,
        rect: (usize, usize, usize, usize),
        page: usize,
    ) {
        let (x0, y0, rw, rh) = rect;
        let page_stride = self.line_length * self.height as usize;
        let base = page * page_stride;
        if base + page_stride > self.map_len || self.bpp != 32 || self.line_length % 4 != 0 {
            return;
        }
        let stride_u32 = self.line_length / 4;
        let dst_map: &mut [u32] = unsafe {
            std::slice::from_raw_parts_mut((self.map as *mut u32).add(base / 4), page_stride / 4)
        };
        let black = 0u32;
        if x0 > 0 || y0 > 0 || x0 + rw < self.width as usize || y0 + rh < self.height as usize {
            for d in dst_map[..stride_u32 * self.height as usize].iter_mut() {
                *d = black;
            }
        }
        thread_local! { static XMAP: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) }; }
        XMAP.with(|cell| {
            let mut xmap = cell.borrow_mut();
            if xmap.len() != rw {
                xmap.clear();
                xmap.resize(rw, 0);
                for dx in 0..rw {
                    xmap[dx] = (dx * sw / rw).min(sw - 1);
                }
            }
            for dy in 0..rh {
                let sy = (dy * sh / rh).min(sh - 1);
                let src_row = &src[sy * sw..sy * sw + sw];
                let dst_off = (y0 + dy) * stride_u32 + x0;
                let dst_line = &mut dst_map[dst_off..dst_off + rw];
                for (dx, dp) in dst_line.iter_mut().enumerate() {
                    *dp = unsafe { *src_row.get_unchecked(*xmap.get_unchecked(dx)) };
                }
            }
        });
    }

    pub fn blank(&self, blank: bool) {
        // SAFETY: fd is valid for the lifetime of the presenter.
        unsafe {
            libc::ioctl(self.fd, FBIOBLANK, if blank { 4 } else { 0 });
        }
    }

    /// Limpia a negro toda la memoria fbdev mapeada (ambos buffers si existen).
    /// Debe llamarse antes de abrir EGL/GLES sobre /dev/fb0 en H700/libmali:
    /// EGL puede hacer flip al segundo buffer, y si tiene basura/blanco se ve 1 frame.
    pub fn clear_all_black(&mut self) {
        unsafe {
            std::ptr::write_bytes(self.map, 0, self.map_len);
        }
        // Llevar el `yoffset` del kernel a 0 (o resincronizar desde él si
        // falla): no basta con anotarlo en la copia local, el driver
        // seguiría mostrando la página que EGL dejó rotando.
        if self.pan(0) {
            self.page = 0;
        } else {
            log::warn!("fbdev clear_all_black: pan a 0 falló; resync desde kernel");
            self.resync();
        }
    }

    /// Resincroniza fbdev tras volver de EGL/GLES releyendo la geometría
    /// **real** del kernel: Mali rota el `yoffset` entre buffers
    /// (0/480/960) durante `eglSwapBuffers`, así que la página visible se
    /// deriva del `yoffset` actual (p. ej. 960 → página 2) en vez de
    /// forzar 0 con la copia cacheada — síntoma anterior: frames de la UI
    /// escritos en un buffer distinto del visible sobre el frame del juego.
    /// Solo se panea a 0 si el offset no está alineado a una página, y
    /// cualquier fallo se registra en log en vez de silenciarse.
    pub fn resync(&mut self) {
        let mut var = FbVarScreeninfo::default();
        match ioctl_ptr(self.fd, FBIOGET_VSCREENINFO, &mut var) {
            Ok(()) => {
                self.var = var;
            }
            Err(error) => {
                log::warn!("fbdev resync: FBIOGET_VSCREENINFO failed: {error}; usando var cacheada")
            }
        }
        let mut fix = FbFixScreeninfo::default();
        match ioctl_ptr(self.fd, FBIOGET_FSCREENINFO, &mut fix) {
            Ok(()) => {
                if fix.line_length > 0 {
                    self.line_length = fix.line_length as usize;
                }
            }
            Err(error) => {
                log::warn!("fbdev resync: FBIOGET_FSCREENINFO failed: {error}")
            }
        }
        if self.var.yres > 0 {
            self.height = self.var.yres;
        }
        if self.var.xres > 0 {
            self.width = self.var.xres;
        }
        self.double = self.var.yres_virtual >= self.var.yres.saturating_mul(2)
            && self.map_len
                >= self
                    .line_length
                    .saturating_mul(self.var.yres as usize)
                    .saturating_mul(2);
        self.page = page_for_yoffset(self.var.yres, self.var.yoffset, self.var.yres_virtual);

        // SAFETY: fd válido durante toda la vida del presenter.
        unsafe {
            libc::ioctl(self.fd, FBIOBLANK, 0); // FB_BLANK_UNBLANK
        }

        if self.var.yres > 0 && self.var.yoffset % self.var.yres != 0 {
            if self.pan(0) {
                self.page = 0;
                log::info!("fbdev resync: yoffset desalineado; paneado a página 0");
            } else {
                log::warn!(
                    "fbdev resync: yoffset={} desalineado y el pan a 0 falló; página real derivada={}",
                    self.var.yoffset,
                    self.page
                );
            }
        }
        log::info!(
            "fbdev resync: page={} yoffset={} double={} virtual={}x{}",
            self.page,
            self.var.yoffset,
            self.double,
            self.var.xres_virtual,
            self.var.yres_virtual
        );
    }

    fn write_page(&mut self, framebuffer: &Framebuffer, width: u32, height: u32, page: usize) {
        let page_stride = self.line_length * self.height as usize;
        let base = page * page_stride;
        if base + page_stride > self.map_len {
            return;
        }
        let src_width = framebuffer.width() as usize;
        let src_pixels = framebuffer.pixels();

        if self.bpp == 32 {
            if self.line_length % 4 != 0 {
                return;
            }
            for y in 0..height as usize {
                let src = &src_pixels[y * src_width..y * src_width + width as usize];
                let offset = (base + y * self.line_length) / 4;
                // SAFETY: offset and width are within the mapped page.
                let dst = unsafe {
                    std::slice::from_raw_parts_mut(
                        (self.map as *mut u32).add(offset),
                        width as usize,
                    )
                };
                dst.copy_from_slice(src);
            }
        } else if self.bpp == 16 {
            if self.line_length % 2 != 0 {
                return;
            }
            for y in 0..height as usize {
                let src = &src_pixels[y * src_width..y * src_width + width as usize];
                let offset = (base + y * self.line_length) / 2;
                // SAFETY: offset and width are within the mapped page.
                let dst = unsafe {
                    std::slice::from_raw_parts_mut(
                        (self.map as *mut u16).add(offset),
                        width as usize,
                    )
                };
                for (out, pixel) in dst.iter_mut().zip(src) {
                    let r = (pixel >> 16) & 0xFF;
                    let g = (pixel >> 8) & 0xFF;
                    let b = pixel & 0xFF;
                    *out = (((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)) as u16;
                }
            }
        }
    }

    fn pan(&mut self, page: usize) -> bool {
        let mut var = self.var;
        var.yoffset = page as u32 * self.height;
        // SAFETY: var is a valid kernel structure.
        let mut result = unsafe { libc::ioctl(self.fd, FBIOPAN_DISPLAY, &mut var as *mut _) };
        if result < 0 {
            // Some drivers only honour FBIOPUT_VSCREENINFO.
            result = unsafe { libc::ioctl(self.fd, FBIOPUT_VSCREENINFO, &mut var as *mut _) };
        }
        if result < 0 {
            false
        } else {
            self.var.yoffset = var.yoffset;
            true
        }
    }

    fn wait_vsync(&self) {
        let mut arg: u32 = 0;
        // SAFETY: FBIO_WAITFORVSYNC takes a pointer to a u32.
        unsafe {
            libc::ioctl(self.fd, FBIO_WAITFORVSYNC, &mut arg as *mut u32);
        }
    }
}

impl Drop for FbdevPresenter {
    fn drop(&mut self) {
        drop(self.console.take());
        // SAFETY: both the mapping and the fd are owned by this struct.
        unsafe {
            libc::munmap(self.map as *mut libc::c_void, self.map_len);
            libc::close(self.fd);
        }
    }
}

/// Página visible según el `yoffset` real del kernel. Soporta triple
/// buffer (Mali/EGL rota 0/480/960 con `yres_virtual=1440`):
/// `(yoffset / yres) % buffers`; sin multibuffer siempre 0.
fn page_for_yoffset(yres: u32, yoffset: u32, yres_virtual: u32) -> usize {
    if yres == 0 {
        return 0;
    }
    let buffers = (yres_virtual / yres).max(1) as usize;
    if buffers <= 1 {
        0
    } else {
        ((yoffset / yres) as usize) % buffers
    }
}

/// Which page the bootlogo is currently displayed on. `present` writes the
/// other page and flips to it, so `open` must leave this untouched.
fn fit_rect(aspect: f32, out_w: u32, out_h: u32) -> (usize, usize, usize, usize) {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        4.0 / 3.0
    };
    let mut w = (f64::from(out_h) * f64::from(aspect)).round().max(1.0);
    let mut h = f64::from(out_h);
    if w > f64::from(out_w) {
        w = f64::from(out_w);
        h = (w / f64::from(aspect)).round().max(1.0);
    }
    let x = ((f64::from(out_w) - w) * 0.5).round() as usize;
    let y = ((f64::from(out_h) - h) * 0.5).round() as usize;
    (x, y, w as usize, h as usize)
}

fn ioctl_ptr<T>(fd: RawFd, request: IoctlRequest, arg: &mut T) -> io::Result<()> {
    // SAFETY: the caller guarantees `arg` points to a structure of the size
    // expected by `request`.
    let result = unsafe { libc::ioctl(fd, request, arg as *mut T) };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::page_for_yoffset;

    #[test]
    fn page_for_yoffset_supports_triple_buffer() {
        // Mali/EGL rota tres buffers de 480 bajo un virtual de 1440.
        assert_eq!(page_for_yoffset(480, 0, 1440), 0);
        assert_eq!(page_for_yoffset(480, 480, 1440), 1);
        assert_eq!(page_for_yoffset(480, 960, 1440), 2);
        assert_eq!(page_for_yoffset(480, 1440, 1440), 0);
        assert_eq!(page_for_yoffset(480, 500, 1440), 1);
    }

    #[test]
    fn page_for_yoffset_clamps_single_and_double_buffer() {
        assert_eq!(page_for_yoffset(480, 0, 480), 0);
        assert_eq!(page_for_yoffset(480, 480, 480), 0);
        assert_eq!(page_for_yoffset(480, 480, 960), 1);
        assert_eq!(page_for_yoffset(480, 960, 960), 0);
        assert_eq!(page_for_yoffset(0, 480, 1440), 0);
    }
}
