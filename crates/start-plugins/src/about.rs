use std::fmt::Write;

use start_core::{Action, Effect};
use start_gfx::{Framebuffer, Rect, TextRenderer};

use crate::registry::{Module, ModuleCtx};
use crate::rows::{block_y, draw_key_value, StackBuf, ROW_HEIGHT};

pub const ABOUT_ITEMS: usize = 6;
/// Versión visible en About: única fuente `version` del workspace
/// (`Cargo.toml` raíz, heredada por todos los crates), leída en
/// compilación vía `CARGO_PKG_VERSION` — sin textos fijos a mano.
pub const ABOUT_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const LABELS: [&str; ABOUT_ITEMS] = ["Version", "Platform", "Battery", "", "Systems", "ROMs"];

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
        // Logo `start-pixel.png` a 2x (256x128, nearest), centrado justo
        // debajo de la cabecera; las filas bajan bajo el logo con un
        // margen limpio y simétrico en el área de contenido.
        let logo = start_ui::backdrop::start_pixel_logo_2x();
        let logo_w = logo.width as i32;
        let logo_h = logo.height as i32;
        let logo_y = area.y + 8;
        if logo.width > 0 {
            let logo_x = area.x + (area.w - logo_w) / 2;
            fb.blit_rgba(logo_x, logo_y, logo.width, logo.height, &logo.rgba);
        }

        // Lista solo lectura, 6 filas, fuente de lista de juegos (Body via draw_key_value), sin cursor.
        // Bloque centrado en el área útil igual que el resto de vistas,
        // sin tapar el logo superior ni invadir los medallones inferiores.
        let list_top = logo_y + logo_h + 16;
        let mut y = block_y(area, ABOUT_ITEMS).max(list_top);

        for (index, &label) in LABELS.iter().enumerate() {
            let label = if index == 3 {
                start_ui::i18n::about_sd_label(start_ui::i18n::UiLang::current())
            } else {
                label
            };
            let mut value = StackBuf::<128>::new();
            let sd_value;
            let value: &str = match index {
                0 => ABOUT_VERSION,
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
                    // Fila SD (etiqueta localizada va en el índice 3, sobre
                    // Systems/ROMs): valor ya formateado al entrar en About.
                    sd_value = ctx.state.sd_storage.clone().unwrap_or_else(|| "--".into());
                    sd_value.as_str()
                }
                4 => {
                    let _ = write!(value, "{}", ctx.catalog.systems.len());
                    value.as_str()
                }
                5 => {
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
    use start_gfx::Color;

    #[test]
    fn about_shows_readonly_info() {
        assert_eq!(ABOUT_VERSION, concat!("v", env!("CARGO_PKG_VERSION")));
        assert_eq!(ABOUT_VERSION, "v0.1.0");
        assert_eq!(
            LABELS,
            ["Version", "Platform", "Battery", "", "Systems", "ROMs"]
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

        // Logo start-pixel 2x presente (256x128 en la banda superior).
        let logo = start_ui::backdrop::start_pixel_logo_2x();
        assert_eq!((logo.width, logo.height), (256, 128));
        let logo_y = area.y + 8;
        let has_ink = (area.x..area.right())
            .any(|x| (logo_y..logo_y + logo.height as i32).any(|y| px(x, y) != Color::BLACK.0));
        assert!(has_ink, "start-pixel logo should be drawn");

        // Filas de información en blanco normal (FG), sin línea de
        // plataforma: la mención a BaseOS vive solo en el README.
        let fg = start_ui::theme::FG.0;
        let rows_fg = (200..400).any(|yy| (0..720).any(|xx| px(xx, yy) == fg));
        assert!(
            rows_fg,
            "About info rows must use the normal foreground white"
        );
        // Orden vertical: SD (4ª fila) sobre Systems (5ª) y ROMs (6ª),
        // todas en FG y sobre la franja de medallones.
        let row_fg = |y0: i32, y1: i32| (y0..y1).any(|yy| (0..720).any(|xx| px(xx, yy) == fg));
        assert!(row_fg(316, 352), "SD row must be drawn in foreground white");
        assert!(row_fg(352, 388), "Systems row must follow the SD row");
        assert!(row_fg(388, 424), "ROMs row must be last, above the badges");

        assert_eq!(AboutModule::new().handle(Action::Back, &ctx), Effect::Back);
    }
}
