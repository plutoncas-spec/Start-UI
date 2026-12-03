use std::num::NonZeroU32;
use std::rc::Rc;

use softbuffer::{Context, Surface};
use start_gfx::Framebuffer;
use winit::window::Window;

use crate::PlatformError;

/// `winit` window plus a `softbuffer` surface.
///
/// The surface is scaled with nearest-neighbour blitting so the UI keeps its
/// native pixel layout (720x480) without blur.
pub struct DesktopPresenter {
    // Declaration order matters: the surface must drop before the context.
    surface: Surface<Rc<Window>, Rc<Window>>,
    #[allow(dead_code)]
    context: Context<Rc<Window>>,
    window: Rc<Window>,
    scale: u32,
}

impl DesktopPresenter {
    pub fn new(window: Rc<Window>) -> Result<Self, PlatformError> {
        let context = Context::new(window.clone())
            .map_err(|error| PlatformError::Presenter(error.to_string()))?;
        let surface = Surface::new(&context, window.clone())
            .map_err(|error| PlatformError::Presenter(error.to_string()))?;
        Ok(Self {
            surface,
            context,
            window,
            scale: 1,
        })
    }

    pub fn set_scale(&mut self, scale: u32) {
        self.scale = scale.clamp(1, 4);
    }

    pub fn scale(&self) -> u32 {
        self.scale
    }

    pub fn present(&mut self, framebuffer: &Framebuffer) -> Result<(), PlatformError> {
        let size = self.window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);
        let width_nz = NonZeroU32::new(width)
            .ok_or_else(|| PlatformError::Presenter("window width is zero".into()))?;
        let height_nz = NonZeroU32::new(height)
            .ok_or_else(|| PlatformError::Presenter("window height is zero".into()))?;

        self.surface
            .resize(width_nz, height_nz)
            .map_err(|error| PlatformError::Presenter(error.to_string()))?;
        let mut buffer = self
            .surface
            .buffer_mut()
            .map_err(|error| PlatformError::Presenter(error.to_string()))?;
        // Nearest-neighbor integer scaling into window surface.
        let src_w = framebuffer.width();
        let src_h = framebuffer.height();
        let scale = self.scale.max(1);
        let dst_w = (src_w.saturating_mul(scale)).min(width);
        let dst_h = (src_h.saturating_mul(scale)).min(height);
        let off_x = ((width - dst_w) / 2) as i32;
        let off_y = ((height - dst_h) / 2) as i32;
        buffer.fill(0);
        for y in 0..dst_h {
            let sy = (y / scale).min(src_h.saturating_sub(1));
            let dst_row = (off_y + y as i32) as usize * width as usize;
            let src_row = sy as usize * src_w as usize;
            for x in 0..dst_w {
                let sx = (x / scale).min(src_w.saturating_sub(1));
                let dx = off_x + x as i32;
                if dx < 0 || dx >= width as i32 {
                    continue;
                }
                buffer[dst_row + dx as usize] = framebuffer.pixels()[src_row + sx as usize];
            }
        }
        buffer
            .present()
            .map_err(|error| PlatformError::Presenter(error.to_string()))?;
        Ok(())
    }

    pub fn set_visible(&self, visible: bool) {
        self.window.set_visible(visible);
    }

    pub fn focus(&self) {
        self.window.focus_window();
    }

    pub fn window(&self) -> &Window {
        &self.window
    }
}
