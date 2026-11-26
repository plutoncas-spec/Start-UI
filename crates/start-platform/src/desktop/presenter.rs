use std::num::NonZeroU32;
use std::rc::Rc;

use softbuffer::{Context, Surface};
use start_gfx::Framebuffer;
use winit::window::Window;

use crate::PlatformError;

/// `winit` window plus a `softbuffer` surface.
///
/// The surface is scaled with nearest-neighbour blitting if the compositor
/// gives us a different pixel size (HiDPI), so the UI keeps its 720x480
/// logical layout.
pub struct DesktopPresenter {
    // Declaration order matters: the surface must drop before the context.
    surface: Surface<Rc<Window>, Rc<Window>>,
    #[allow(dead_code)]
    context: Context<Rc<Window>>,
    window: Rc<Window>,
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
        })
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
        framebuffer.blit_scaled_to(&mut buffer, width, height);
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
