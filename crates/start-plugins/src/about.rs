use std::fmt::Write;

use start_core::{Action, Effect};
use start_gfx::{Color, Framebuffer, Rect, TextRenderer, TextStyle};
use start_ui::theme;

use crate::registry::{Module, ModuleCtx};
use crate::rows::{block_y, draw_key_value, StackBuf, ROW_HEIGHT};

pub const ABOUT_ITEMS: usize = 5;
const LABELS: [&str; ABOUT_ITEMS] = ["Version", "Platform", "Battery", "Systems", "ROMs"];

/// Pantalla About: logo START-UI + info de solo lectura.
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

    fn handle(&mut self, action: Action, _ctx: &ModuleCtx<'_>) -> Effect {
        match action {
            Action::Back => Effect::Back,
            Action::Menu | Action::Start => Effect::None,
            _ => Effect::None,
        }
    }

    fn draw(&self, ctx: &ModuleCtx<'_>, fb: &mut Framebuffer, text: &TextRenderer, area: Rect) {
        // Logo tricolor START-UI, mismo tamaño grande que nombres de lista Systems.
        let logo_style = TextStyle::Display;
        let logo_y = area.y + 8;
        let start_w = text.measure(logo_style, "START");
        let dash_w = text.measure(logo_style, "-");
        let ui_w = text.measure(logo_style, "UI");
        let total_w = start_w + dash_w + ui_w;
        let mut x = area.x + (area.w - total_w) / 2;
        x = text.draw(fb, logo_style, x, logo_y, "START", Color::WHITE);
        x = text.draw(fb, logo_style, x, logo_y, "-", theme::HEADER);
        let _ = text.draw(fb, logo_style, x, logo_y, "UI", theme::HEADER_UI);

        // Lista solo lectura, 5 filas, fuente de lista de juegos (Body via draw_key_value), sin cursor.
        // Bloque centrado en el área útil igual que el resto de vistas,
        // sin tapar el logo superior.
        let list_top = logo_y + text.line_height(logo_style) + 24;
        let mut y = block_y(area, ABOUT_ITEMS).max(list_top);

        for (index, label) in LABELS.iter().enumerate() {
            let mut value = StackBuf::<128>::new();
            let value: &str = match index {
                0 => "v1.0.0",
                1 => "H700 / RG34XX",
                2 => match ctx.state.status.battery_percent {
                    Some(percent) if ctx.state.status.charging => {
                        let _ = write!(value, "{percent}% · Charging");
                        value.as_str()
                    }
                    Some(percent) => {
                        let _ = write!(value, "{percent}% · Discharging");
                        value.as_str()
                    }
                    None => "Unknown",
                },
                3 => {
                    let _ = write!(value, "{}", ctx.catalog.systems.len());
                    value.as_str()
                }
                4 => {
                    let _ = write!(value, "{}", ctx.catalog.total_games());
                    value.as_str()
                }
                _ => "",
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

    #[test]
    fn about_shows_readonly_info() {
        assert_eq!(
            LABELS,
            ["Version", "Platform", "Battery", "Systems", "ROMs"]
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
            launch_mode: "player",
            font: "embedded",
            back_route: Route::Settings,
        };
        let area = Rect::new(16, 60, 688, 360);
        let mut fb = Framebuffer::new(720, 480);
        let text = TextRenderer::embedded().unwrap();
        AboutModule::new().draw(&ctx, &mut fb, &text, area);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        // Logo START-UI presente
        let logo_y = area.y + 8;
        let has_white = (area.x..area.right()).any(|x| {
            (logo_y..logo_y + text.line_height(TextStyle::Display))
                .any(|y| px(x, y) == Color::WHITE.0)
        });
        assert!(has_white, "START-UI logo should be drawn");

        assert_eq!(AboutModule::new().handle(Action::Back, &ctx), Effect::Back);
    }
}
