use std::fmt::Write;

use start_core::{Action, Effect, Route};
use start_gfx::{Framebuffer, Rect, TextRenderer};
use start_ui::layout::ListLayout;
use start_ui::theme;

use crate::registry::{Module, ModuleCtx};
use crate::rows::{draw_adjustable_value, draw_label, draw_value, StackBuf, ROW_HEIGHT};

pub const SETTINGS_ITEMS: usize = 8;
/// Orden de la pantalla: pantalla/audio, conectividad y sistema.
const LABELS: [&str; SETTINGS_ITEMS] = [
    "Brightness",
    "Saturation",
    "Contrast",
    "Night Light",
    "Volume",
    "Wi-Fi",
    "Bluetooth",
    "Date & Time",
];

const BRIGHTNESS: usize = 0;
const SATURATION: usize = 1;
const CONTRAST: usize = 2;
/// Etiqueta corta de `color_temperature` (misma lógica y persistencia).
const NIGHT_LIGHT: usize = 3;
const VOLUME: usize = 4;
const WIFI: usize = 5;
const BLUETOOTH: usize = 6;
const DATE_TIME: usize = 7;

/// Y del bloque completo centrado en `area` (paso vertical uniforme entre
/// las ocho filas, sin huecos entre grupos).
fn settings_top(area: Rect) -> i32 {
    ListLayout::block_base_top_in(area, SETTINGS_ITEMS)
}

/// Interactive settings only. Diagnostics moved to the full-screen ABOUT view.
#[derive(Debug, Default)]
pub struct SettingsModule {
    sel: usize,
}

impl SettingsModule {
    pub fn new() -> Self {
        Self { sel: 0 }
    }
}

impl Module for SettingsModule {
    fn id(&self) -> &'static str {
        "settings"
    }

    fn title(&self) -> &'static str {
        "Settings"
    }

    fn handle(&mut self, action: Action, ctx: &ModuleCtx<'_>) -> Effect {
        match action {
            Action::Back => Effect::Back,
            Action::Menu | Action::Start => Effect::None,
            Action::Up => {
                self.sel = (self.sel + SETTINGS_ITEMS - 1) % SETTINGS_ITEMS;
                Effect::None
            }
            Action::Down => {
                self.sel = (self.sel + 1) % SETTINGS_ITEMS;
                Effect::None
            }
            Action::Left => match self.sel {
                // Las filas Wi-Fi/Bluetooth no alternan el radio:
                // Izquierda no hace nada y Derecha/A entran en su pantalla.
                WIFI | BLUETOOTH => Effect::None,
                BRIGHTNESS => Effect::Brightness(ctx.state.status.brightness.saturating_sub(1)),
                SATURATION => Effect::Saturation(ctx.state.saturation.saturating_sub(1)),
                CONTRAST => Effect::Contrast(ctx.state.contrast.saturating_sub(1)),
                NIGHT_LIGHT => {
                    Effect::ColorTemperature(ctx.state.status.color_temperature.saturating_sub(5))
                }
                VOLUME => Effect::Volume(-1),
                _ => Effect::None,
            },
            Action::Right => match self.sel {
                WIFI => Effect::Route(Route::Wifi),
                BLUETOOTH => Effect::Route(Route::Bluetooth),
                BRIGHTNESS => Effect::Brightness((ctx.state.status.brightness + 1).min(10)),
                SATURATION => Effect::Saturation((ctx.state.saturation + 1).min(9)),
                CONTRAST => Effect::Contrast((ctx.state.contrast + 1).min(9)),
                NIGHT_LIGHT => {
                    Effect::ColorTemperature((ctx.state.status.color_temperature + 5).min(100))
                }
                VOLUME => Effect::Volume(1),
                _ => Effect::None,
            },
            Action::Confirm => match self.sel {
                WIFI => Effect::Route(Route::Wifi),
                BLUETOOTH => Effect::Route(Route::Bluetooth),
                DATE_TIME => Effect::Route(Route::Clock),
                _ => Effect::None,
            },
            _ => Effect::None,
        }
    }

    fn draw(&self, ctx: &ModuleCtx<'_>, fb: &mut Framebuffer, text: &TextRenderer, area: Rect) {
        // The shell owns the SETTINGS header; this is only the clean 16 px list.
        let mut y = settings_top(area);
        for (index, label) in LABELS.iter().enumerate() {
            let mut value = StackBuf::<128>::new();
            let value: &str = match index {
                BRIGHTNESS => {
                    let _ = write!(value, "{}/10", ctx.state.status.brightness);
                    value.as_str()
                }
                SATURATION => {
                    if ctx.state.saturation == 0 {
                        "Off"
                    } else {
                        let _ = write!(value, "{}", ctx.state.saturation);
                        value.as_str()
                    }
                }
                CONTRAST => {
                    if ctx.state.contrast == 0 {
                        "Off"
                    } else {
                        let _ = write!(value, "{}", ctx.state.contrast);
                        value.as_str()
                    }
                }
                NIGHT_LIGHT => {
                    let _ = write!(value, "{}/100", ctx.state.status.color_temperature);
                    value.as_str()
                }
                VOLUME => {
                    let _ = write!(value, "{}/20", ctx.state.status.volume);
                    value.as_str()
                }
                WIFI => match ctx.state.status.wifi {
                    Some(true) => "Online >",
                    _ => "Offline >",
                },
                BLUETOOTH => {
                    if ctx.state.bt_intent {
                        "Online >"
                    } else {
                        "Offline >"
                    }
                }
                DATE_TIME => {
                    let status = &ctx.state.status;
                    if !status.time_valid {
                        let _ = write!(value, "--:--");
                    } else if ctx.state.clock_24h {
                        let _ = write!(value, "{:02}:{:02}", status.hour, status.minute);
                    } else {
                        let hour12 = match status.hour % 12 {
                            0 => 12,
                            h => h,
                        };
                        let meridiem = if status.hour < 12 { "AM" } else { "PM" };
                        let _ = write!(value, "{hour12}:{:02} {meridiem}", status.minute);
                    }
                    value.as_str()
                }
                _ => "",
            };
            let selected = index == self.sel;
            if selected {
                start_ui::render::draw_selection_strip(
                    fb,
                    Rect::new(area.x, y, area.w, ListLayout::STRIP_BASE_HEIGHT),
                );
            }
            // Sin morado en ninguna fila: foco blanco, resto gris neutro.
            let active = false;
            draw_label(fb, text, area, y, label, selected, active);
            let color = theme::focus_color(selected, active);
            // Brightness, Saturation, Contrast, Night Light y Volume se
            // ajustan con Izquierda/Derecha; Wi-Fi/Bluetooth se muestran
            // como valor plano `Online >`/`Offline >` que entra a su
            // pantalla con A/Derecha, y Date & Time es un salto de pantalla.
            if matches!(
                index,
                BRIGHTNESS | SATURATION | CONTRAST | NIGHT_LIGHT | VOLUME
            ) {
                draw_adjustable_value(fb, text, area, y, value, color, selected);
            } else {
                draw_value(fb, text, area, y, value, color, selected);
            }
            y += ROW_HEIGHT;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_core::{AppState, Catalog, Config, PlatformSnapshot};
    use start_gfx::{Color, TextStyle};
    use start_ui::theme;

    fn ctx<'a>(
        state: &'a AppState,
        catalog: &'a Catalog,
        paths: &'a start_core::ResolvedPaths,
    ) -> ModuleCtx<'a> {
        ModuleCtx {
            state,
            catalog,
            paths,
            backend: "test",
            launch_mode: "auto",
            font: "embedded",
            back_route: Route::Systems,
        }
    }

    #[test]
    fn settings_rows_include_color_saturation_and_contrast() {
        assert_eq!(
            LABELS,
            [
                "Brightness",
                "Saturation",
                "Contrast",
                "Night Light",
                "Volume",
                "Wi-Fi",
                "Bluetooth",
                "Date & Time"
            ]
        );
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let state = AppState::new(PlatformSnapshot::mock());
        let area = Rect::new(16, 60, 688, 360);
        let mut fb = Framebuffer::new(720, 480);
        let text = TextRenderer::embedded().unwrap();
        SettingsModule::new().draw(&ctx(&state, &catalog, &paths), &mut fb, &text, area);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let title_w = text.measure(TextStyle::Title, "SETTINGS");
        let title_h = text.line_height(TextStyle::Title);
        assert!(
            (area.x..area.x + title_w)
                .flat_map(|x| (area.y..area.y + title_h).map(move |y| (x, y)))
                .all(|(x, y)| px(x, y) == 0),
            "the settings body must not draw a second SETTINGS title"
        );

        let first_y = settings_top(area) + 4;
        let label_w = text.measure(TextStyle::Body, "Brightness");
        assert!((area.x..area.x + label_w).any(|x| {
            (first_y..first_y + text.line_height(TextStyle::Body))
                .any(|y| px(x, y) == theme::SELECTED.0)
        }));
        // Franja translúcida tras la fila seleccionada (Brightness).
        assert_eq!(
            px(area.x + area.w / 2, settings_top(area) + ROW_HEIGHT / 2),
            Color::rgb(69, 71, 74).0,
            "selection strip fills behind the focused Settings row"
        );
        let value_w = text.measure(TextStyle::Body, "7/10");
        let value_right = area.right() - 8;
        let has_value_color = |fb: &Framebuffer, color: Color| {
            (value_right - value_w..value_right).any(|x| {
                (first_y..first_y + text.line_height(TextStyle::Body))
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == color.0)
            })
        };
        assert!(
            has_value_color(&fb, Color::WHITE),
            "the focused Brightness row is pure white"
        );

        let mut module = SettingsModule::new();
        module.sel = SATURATION;
        let mut idle_fb = Framebuffer::new(720, 480);
        idle_fb.clear(Color::BLACK);
        module.draw(&ctx(&state, &catalog, &paths), &mut idle_fb, &text, area);
        assert!(
            has_value_color(&idle_fb, theme::MUTED),
            "unfocused Brightness value is neutral grey, never purple"
        );
        assert!(
            !has_value_color(&idle_fb, theme::ACTIVE),
            "no purple highlight may appear on the Settings rows"
        );
        assert_eq!(text.line_height(TextStyle::Body), 16);
        assert!(
            (area.x..area.right()).all(|x| px(x, first_y + ROW_HEIGHT - 2) == 0),
            "settings rows must not draw separator bars below the strip"
        );
    }

    #[test]
    fn date_time_row_shows_the_current_time_in_12h_format() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.status.hour = 13;
        state.status.minute = 5;
        state.status.time_valid = true;
        state.clock_24h = false;
        let area = Rect::new(16, 60, 688, 360);
        let mut fb = Framebuffer::new(720, 480);
        let text = TextRenderer::embedded().unwrap();
        SettingsModule::new().draw(&ctx(&state, &catalog, &paths), &mut fb, &text, area);
        // Fila DATE_TIME: el valor es "1:05 PM" en gris (sin foco,
        // la fila no está seleccionada: gris MUTED).
        let y0 = settings_top(area) + DATE_TIME as i32 * ROW_HEIGHT + 4;
        let value_w = text.measure(TextStyle::Body, "1:05 PM");
        let right = area.right() - 8;
        let has_white = (right - value_w..right).any(|x| {
            (y0..y0 + text.line_height(TextStyle::Body))
                .any(|y| fb.pixels()[(y * 720 + x) as usize] == theme::MUTED.0)
        });
        assert!(has_white, "Date & Time row shows 1:05 PM in neutral grey");
    }

    #[test]
    fn adjustable_settings_rows_use_the_shared_selector() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let state = AppState::new(PlatformSnapshot::mock());
        let area = Rect::new(16, 60, 688, 360);
        let text = TextRenderer::embedded().unwrap();
        let mut module = SettingsModule::new();
        module.sel = BRIGHTNESS; // Brightness con foco, Volume sin foco.
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        module.draw(&ctx(&state, &catalog, &paths), &mut fb, &text, area);

        let style = TextStyle::Body;
        let scale = (text.glyph_ink(style, 'a').height / 5).max(1);
        let height = 5 * scale;
        let width = (height * 1155 + 500) / 1000;
        let gap = 4 * scale;
        let right = area.right() - 8;
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let selector_left = |_row: usize, value: &str| {
            let value_w = text.measure(style, value);
            right - width - gap - value_w - gap - width
        };
        let row_y = |row: usize| settings_top(area) + 4 + row as i32 * ROW_HEIGHT;
        let has_color = |x0: i32, x1: i32, y: i32, color: Color| {
            (x0..x1).any(|x| (y..y + height).any(|py| px(x, py) == color.0))
        };

        let brightness = format!("{}/10", state.status.brightness);
        let x = selector_left(BRIGHTNESS, &brightness);
        assert!(
            has_color(x, x + width, row_y(BRIGHTNESS), Color::WHITE),
            "the focused Brightness row has a white ◀"
        );

        let volume = format!("{}/20", state.status.volume);
        let x = selector_left(VOLUME, &volume);
        assert!(
            has_color(x, x + width, row_y(VOLUME), theme::MUTED),
            "the idle Volume row has a muted ◀"
        );

        // Bluetooth y Date & Time no cambian su valor con Izquierda/Derecha
        // (son pantallas): nunca dibujan el selector ◀ ▶.
        for (row, value) in [(BLUETOOTH, "Offline >"), (DATE_TIME, "12:00")] {
            let x = selector_left(row, value);
            assert!(
                !has_color(x, x + width, row_y(row), Color::WHITE)
                    && !has_color(x, x + width, row_y(row), theme::MUTED),
                "non-adjustable rows must not draw the selector"
            );
        }
    }

    #[test]
    fn dpad_and_confirm_drive_the_interactive_actions() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.status.wifi = Some(false);
        state.status.brightness = 5;
        state.status.volume = 10;
        let mut module = SettingsModule::new();

        // Fila 0: Brightness (grupo Pantalla y Audio).
        assert_eq!(module.sel, BRIGHTNESS);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::Brightness(4)
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::Brightness(6)
        );

        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, SATURATION);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::Saturation(0)
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::Saturation(1)
        );

        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, CONTRAST);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::Contrast(0)
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::Contrast(1)
        );

        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, NIGHT_LIGHT);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::ColorTemperature(45)
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::ColorTemperature(55)
        );

        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, VOLUME);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::Volume(-1)
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::Volume(1)
        );

        // Grupo Conectividad: Wi-Fi/Bluetooth nunca alternan el radio con
        // la cruceta; Izquierda no hace nada y Derecha/A entran.
        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, WIFI);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Wifi)
        );
        assert_eq!(
            module.handle(Action::Confirm, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Wifi)
        );

        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, BLUETOOTH);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Bluetooth)
        );
        assert_eq!(
            module.handle(Action::Confirm, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Bluetooth)
        );

        // Grupo Sistema: Date & Time abre con A (no con cruceta).
        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, DATE_TIME);
        assert_eq!(
            module.handle(Action::Left, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
        assert_eq!(
            module.handle(Action::Confirm, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Clock)
        );

        // Con ocho filas, bajar desde Date & Time vuelve a Brightness.
        module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        assert_eq!(module.sel, BRIGHTNESS);
        assert_eq!(
            module.handle(Action::Back, &ctx(&state, &catalog, &paths)),
            Effect::Back
        );
    }

    #[test]
    fn x_and_start_never_activate_an_a_row() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let state = AppState::new(PlatformSnapshot::mock());
        let mut module = SettingsModule::new();

        assert_eq!(
            module.handle(Action::X, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
        assert_eq!(
            module.handle(Action::Start, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
        // Con el nuevo orden la fila 0 es Brightness (A no abre nada);
        // Wi-Fi es ahora la 6ª fila (índice WIFI).
        assert_eq!(
            module.handle(Action::Confirm, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
        for _ in 0..WIFI {
            module.handle(Action::Down, &ctx(&state, &catalog, &paths));
        }
        assert_eq!(module.sel, WIFI);
        assert_eq!(
            module.handle(Action::Confirm, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Wifi)
        );
        assert_eq!(
            module.handle(Action::Start, &ctx(&state, &catalog, &paths)),
            Effect::None
        );
    }

    #[test]
    fn back_from_a_subscreen_keeps_the_settings_cursor() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let state = AppState::new(PlatformSnapshot::mock());
        let mut module = SettingsModule::new();

        // Cursor en Date & Time: Confirm abre el submenú y B regresa; la
        // fila de Settings debe seguir en Date & Time, no en Brightness.
        module.sel = DATE_TIME;
        assert_eq!(
            module.handle(Action::Confirm, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Clock)
        );
        assert_eq!(module.sel, DATE_TIME);
        assert_eq!(
            module.handle(Action::Back, &ctx(&state, &catalog, &paths)),
            Effect::Back
        );
        assert_eq!(module.sel, DATE_TIME);

        // Igual con Wi-Fi desde su fila.
        module.sel = WIFI;
        assert_eq!(
            module.handle(Action::Right, &ctx(&state, &catalog, &paths)),
            Effect::Route(Route::Wifi)
        );
        assert_eq!(
            module.handle(Action::Back, &ctx(&state, &catalog, &paths)),
            Effect::Back
        );
        assert_eq!(module.sel, WIFI);
    }

    #[test]
    fn settings_strip_uses_the_shared_list_layout_geometry() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let state = AppState::new(PlatformSnapshot::mock());
        // Misma área que entrega `content_area` en producción.
        let area = Rect::new(
            96,
            ListLayout::AREA_TOP_Y,
            ListLayout::COLUMN_WIDTH,
            ListLayout::AREA_HEIGHT,
        );
        let text = TextRenderer::embedded().unwrap();
        let strip_color = Color::rgb(69, 71, 74).0;
        let bounds = |fb: &Framebuffer| -> (i32, i32, i32, i32) {
            let (mut xmin, mut xmax, mut ymin, mut ymax) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
            for y in 0..fb.height() as i32 {
                for x in 0..fb.width() as i32 {
                    if fb.pixels()[(y * 720 + x) as usize] == strip_color {
                        xmin = xmin.min(x);
                        xmax = xmax.max(x);
                        ymin = ymin.min(y);
                        ymax = ymax.max(y);
                    }
                }
            }
            (xmin, xmax, ymin, ymax)
        };
        let render_sel = |sel: usize| {
            let mut module = SettingsModule::new();
            module.sel = sel;
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            module.draw(&ctx(&state, &catalog, &paths), &mut fb, &text, area);
            fb
        };
        let b0 = bounds(&render_sel(0));
        let b1 = bounds(&render_sel(1));
        assert_eq!(
            (b0.2 + b0.3) / 2 + ListLayout::ROW_STEP,
            (b1.2 + b1.3) / 2,
            "Settings rows must pitch by the shared ROW_STEP"
        );
        assert_eq!(
            b0.3 - b0.2,
            b1.3 - b1.2,
            "strip height must not change per row"
        );
        assert_eq!(
            (b0.0, b0.1),
            (
                area.x - ListLayout::STRIP_TEXT_PAD_PX,
                area.right() + ListLayout::STRIP_TEXT_PAD_PX - 1
            ),
            "Settings strip must span the shared column plus 14 px pads"
        );
        assert_eq!(ROW_HEIGHT, ListLayout::ROW_STEP);
    }
}
