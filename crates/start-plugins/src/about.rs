use std::fmt::Write;

use start_core::{Action, Effect};
use start_gfx::{Framebuffer, Rect, TextRenderer};

use crate::registry::{Module, ModuleCtx};
use crate::rows::{block_y, draw_key_value, StackBuf, ROW_HEIGHT};

pub const ABOUT_ITEMS: usize = 6;
const LABELS: [&str; ABOUT_ITEMS] = [
    "Backend",
    "Platform",
    "Launch mode",
    "Battery",
    "Catalog",
    "ROMs",
];

/// Full-screen technical summary; read-only, dismissed with B.
#[derive(Debug, Default)]
pub struct AboutModule;

impl AboutModule {
    pub fn new() -> Self {
        Self
    }
}

impl Module for AboutModule {
    fn id(&self) -> &'static str {
        "about"
    }

    fn title(&self) -> &'static str {
        "About"
    }

    fn handle(&mut self, action: Action, ctx: &ModuleCtx<'_>) -> Effect {
        match action {
            Action::Back | Action::Menu => Effect::Route(ctx.back_route),
            _ => Effect::None,
        }
    }

    fn draw(&self, ctx: &ModuleCtx<'_>, fb: &mut Framebuffer, text: &TextRenderer, area: Rect) {
        let mut y = block_y(area, ABOUT_ITEMS);
        for (index, label) in LABELS.iter().enumerate() {
            let mut value = StackBuf::<128>::new();
            let value: &str = match index {
                0 => ctx.backend,
                1 => {
                    let _ = write!(value, "{} / {}", ctx.paths.platform, ctx.paths.device);
                    value.as_str()
                }
                2 => ctx.launch_mode,
                3 => match ctx.state.status.battery_percent {
                    Some(percent) if ctx.state.status.charging => {
                        let _ = write!(value, "{percent}% charging");
                        value.as_str()
                    }
                    Some(percent) => {
                        let _ = write!(value, "{percent}%");
                        value.as_str()
                    }
                    None => "unknown",
                },
                4 => {
                    let _ = write!(
                        value,
                        "{} systems / {} games",
                        ctx.catalog.systems.len(),
                        ctx.catalog.total_games()
                    );
                    value.as_str()
                }
                _ => ctx.paths.roms.to_str().unwrap_or("?"),
            };
            draw_key_value(fb, text, area, y, label, value, false);
            y += ROW_HEIGHT;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_core::{AppState, Catalog, Config, PlatformSnapshot, Route};
    use start_gfx::TextStyle;
    use start_ui::theme;

    #[test]
    fn about_shows_the_diagnostics_that_left_settings() {
        assert_eq!(
            LABELS,
            [
                "Backend",
                "Platform",
                "Launch mode",
                "Battery",
                "Catalog",
                "ROMs"
            ]
        );
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.status.battery_percent = Some(95);
        state.status.charging = true;
        let ctx = ModuleCtx {
            state: &state,
            catalog: &catalog,
            paths: &paths,
            backend: "device (fbdev + evdev)",
            launch_mode: "minarch",
            font: "embedded",
            back_route: Route::Settings,
        };
        let area = Rect::new(16, 60, 688, 360);
        let mut fb = Framebuffer::new(720, 480);
        let text = TextRenderer::embedded().unwrap();
        AboutModule::new().draw(&ctx, &mut fb, &text, area);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let first_y = block_y(area, ABOUT_ITEMS) + 4;
        let label_w = text.measure(TextStyle::Body, "Backend");
        assert!((area.x..area.x + label_w).any(|x| {
            (first_y..first_y + text.line_height(TextStyle::Body))
                .any(|y| px(x, y) == theme::MUTED.0)
        }));
        assert_eq!(
            AboutModule::new().handle(Action::Back, &ctx),
            Effect::Route(Route::Settings)
        );
    }
}
