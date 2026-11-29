use std::fmt::Write;

use start_core::{
    days_in_month, local_parts, step_timezone, timezone_by_name, timezone_label,
    timezone_offset_at, utc_minutes, Action, ClockSettings, Effect,
};
use start_gfx::{Framebuffer, Rect, TextRenderer};

use crate::registry::{Module, ModuleCtx};
use crate::rows::{block_y, draw_adjustable_key_value, StackBuf, ROW_HEIGHT};

pub const CLOCK_ITEMS: usize = 6;
const LABELS: [&str; CLOCK_ITEMS] = ["Year", "Month", "Day", "Hour", "Minute", "Timezone"];

const YEAR: usize = 0;
const MONTH: usize = 1;
const DAY: usize = 2;
const HOUR: usize = 3;
const MINUTE: usize = 4;
const TIMEZONE: usize = 5;

/// Full-screen date/time/timezone editor. A SAVE applies it to the system RTC.
#[derive(Debug, Default)]
pub struct ClockModule {
    sel: usize,
    clock: ClockSettings,
    /// UTC instant currently edited; preserved when the timezone changes.
    utc: i64,
}

impl ClockModule {
    pub fn new() -> Self {
        Self {
            sel: 0,
            clock: ClockSettings::default(),
            utc: 0,
        }
    }

    /// Change the selected field by `delta`, wrapping inside its natural range.
    fn step(&mut self, delta: i8) {
        if self.sel == TIMEZONE {
            // NextUI redraws `localtime()` after changing zone; here we do the
            // equivalent inside the editor so Time/Date move immediately while
            // the underlying UTC instant stays put.
            let next = step_timezone(self.clock.zone, delta);
            if let Some(zone) = timezone_by_name(next) {
                let offset = timezone_offset_at(zone.id, self.utc).unwrap_or(zone.offset);
                let (year, month, day, hour, minute) = local_parts(self.utc, offset);
                self.clock = ClockSettings {
                    year,
                    month,
                    day,
                    hour,
                    minute,
                    tz_offset: offset,
                    zone: zone.id,
                };
            }
            return;
        }

        match self.sel {
            YEAR => {
                self.clock.year = (self.clock.year as i32 + delta as i32).clamp(1970, 2100) as u16;
            }
            MONTH => {
                self.clock.month = wrap(self.clock.month, 1, 12, delta);
            }
            DAY => {
                let max = days_in_month(self.clock.year, self.clock.month);
                self.clock.day = wrap(self.clock.day, 1, max, delta);
            }
            HOUR => self.clock.hour = wrap(self.clock.hour, 0, 23, delta),
            MINUTE => self.clock.minute = wrap(self.clock.minute, 0, 59, delta),
            _ => {}
        }
        // A shorter month can invalidate the current day after changing year
        // or month, so keep it inside the new range.
        let max = days_in_month(self.clock.year, self.clock.month);
        self.clock.day = self.clock.day.clamp(1, max);
        self.utc = utc_minutes(
            self.clock.year,
            self.clock.month,
            self.clock.day,
            self.clock.hour,
            self.clock.minute,
            self.clock.tz_offset,
        );
    }
}

impl Module for ClockModule {
    fn id(&self) -> &'static str {
        "clock"
    }

    fn title(&self) -> &'static str {
        "Clock"
    }

    fn enter(&mut self, ctx: &ModuleCtx<'_>) {
        self.sel = 0;
        self.clock = ClockSettings::from_status(&ctx.state.status);
        self.utc = utc_minutes(
            self.clock.year,
            self.clock.month,
            self.clock.day,
            self.clock.hour,
            self.clock.minute,
            self.clock.tz_offset,
        );
    }

    fn handle(&mut self, action: Action, _ctx: &ModuleCtx<'_>) -> Effect {
        match action {
            Action::Back => Effect::Back,
            Action::Menu | Action::Start => Effect::None,
            Action::Up => {
                self.sel = (self.sel + CLOCK_ITEMS - 1) % CLOCK_ITEMS;
                Effect::None
            }
            Action::Down => {
                self.sel = (self.sel + 1) % CLOCK_ITEMS;
                Effect::None
            }
            Action::Left => {
                self.step(-1);
                Effect::None
            }
            Action::Right => {
                self.step(1);
                Effect::None
            }
            Action::Confirm if self.clock.valid() => Effect::SetClock(self.clock),
            _ => Effect::None,
        }
    }

    fn draw(&self, _ctx: &ModuleCtx<'_>, fb: &mut Framebuffer, text: &TextRenderer, area: Rect) {
        let mut y = block_y(area, CLOCK_ITEMS);
        for (index, label) in LABELS.iter().enumerate() {
            let mut value = StackBuf::<64>::new();
            let value: &str = match index {
                YEAR => {
                    let _ = write!(value, "{:04}", self.clock.year);
                    value.as_str()
                }
                MONTH => {
                    let _ = write!(value, "{:02}", self.clock.month);
                    value.as_str()
                }
                DAY => {
                    let _ = write!(value, "{:02}", self.clock.day);
                    value.as_str()
                }
                HOUR => {
                    let _ = write!(value, "{:02}", self.clock.hour);
                    value.as_str()
                }
                MINUTE => {
                    let _ = write!(value, "{:02}", self.clock.minute);
                    value.as_str()
                }
                _ => {
                    let zone = timezone_by_name(self.clock.zone)
                        .unwrap_or_else(|| start_core::timezone_by_offset(self.clock.tz_offset));
                    let _ = write!(value, "{}", timezone_label(zone, self.clock.tz_offset));
                    value.as_str()
                }
            };
            // Las seis filas del reloj se ajustan con Izquierda/Derecha.
            draw_adjustable_key_value(fb, text, area, y, label, value, index == self.sel);
            y += ROW_HEIGHT;
        }
    }
}

fn wrap(value: u8, min: u8, max: u8, delta: i8) -> u8 {
    let span = (max - min + 1) as i16;
    let current = value as i16 - min as i16;
    (min as i16 + (current + delta as i16).rem_euclid(span)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_core::{AppState, Catalog, Config, PlatformSnapshot, Route, TZ_MAX, TZ_MIN};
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
            back_route: Route::Settings,
        }
    }

    #[test]
    fn fields_wrap_and_step_the_sorted_iana_list() {
        let mut module = ClockModule::new();
        module.clock = ClockSettings {
            year: 2026,
            month: 2,
            day: 28,
            hour: 23,
            minute: 59,
            tz_offset: 0,
            zone: "Etc/UTC",
        };

        module.sel = YEAR;
        module.step(1);
        assert_eq!(module.clock.year, 2027);
        module.step(-1);
        assert_eq!(module.clock.year, 2026);

        module.sel = HOUR;
        module.step(1);
        assert_eq!(module.clock.hour, 0);
        module.sel = MINUTE;
        module.step(1);
        assert_eq!(module.clock.minute, 0);

        module.sel = TIMEZONE;
        module.utc = utc_minutes(2026, 2, 28, 0, 0, 0);
        let previous = step_timezone("America/Bogota", -1);
        module.clock.zone = previous;
        module.step(1);
        assert_eq!(module.clock.zone, "America/Bogota");
        assert_eq!(module.clock.tz_offset, -5);
    }

    #[test]
    fn timezone_change_keeps_the_utc_instant_and_updates_the_time() {
        let mut module = ClockModule::new();
        let utc = utc_minutes(2026, 1, 1, 0, 30, 0);
        let previous = step_timezone("America/Bogota", -1);
        let previous_zone = timezone_by_name(previous).unwrap();
        let previous_offset = timezone_offset_at(previous, utc).unwrap_or(previous_zone.offset);
        let (year, month, day, hour, minute) = local_parts(utc, previous_offset);
        module.clock = ClockSettings {
            year,
            month,
            day,
            hour,
            minute,
            tz_offset: previous_offset,
            zone: previous,
        };
        module.utc = utc;
        module.sel = TIMEZONE;

        // Moving one step lands on Bogota and rebases the displayed wall clock
        // to the same UTC instant (2025-12-31 19:30 at UTC-5).
        module.step(1);
        assert_eq!(module.clock.zone, "America/Bogota");
        assert_eq!(module.clock.tz_offset, -5);
        assert_eq!(
            (
                module.clock.year,
                module.clock.month,
                module.clock.day,
                module.clock.hour,
                module.clock.minute
            ),
            (2025, 12, 31, 19, 30)
        );
        assert_eq!(
            utc_minutes(
                module.clock.year,
                module.clock.month,
                module.clock.day,
                module.clock.hour,
                module.clock.minute,
                module.clock.tz_offset,
            ),
            utc
        );
        assert_eq!(
            timezone_label(timezone_by_name("America/Bogota").unwrap(), -5),
            "UTC-5 Bogota"
        );
    }

    #[test]
    fn entering_seeds_the_editor_and_confirm_saves() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.status.year = 2026;
        state.status.month = 11;
        state.status.day = 26;
        state.status.hour = 6;
        state.status.minute = 30;
        state.status.tz_offset = -5;
        state.status.timezone = "America/Bogota";
        let mut module = ClockModule::new();
        module.enter(&ctx(&state, &catalog, &paths));
        let effect = module.handle(Action::Confirm, &ctx(&state, &catalog, &paths));
        assert_eq!(
            effect,
            Effect::SetClock(ClockSettings {
                year: 2026,
                month: 11,
                day: 26,
                hour: 6,
                minute: 30,
                tz_offset: -5,
                zone: "America/Bogota",
            })
        );

        let area = Rect::new(16, 60, 688, 360);
        let mut fb = Framebuffer::new(720, 480);
        let text = TextRenderer::embedded().unwrap();
        module.draw(&ctx(&state, &catalog, &paths), &mut fb, &text, area);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let first_y = block_y(area, CLOCK_ITEMS) + 4;
        let label_w = text.measure(TextStyle::Body, "Year");
        assert!((area.x..area.x + label_w).any(|x| {
            (first_y..first_y + text.line_height(TextStyle::Body))
                .any(|y| px(x, y) == theme::SELECTED.0)
        }));
        assert_eq!(
            module.handle(Action::Back, &ctx(&state, &catalog, &paths)),
            Effect::Back
        );
        const { assert!(TZ_MAX == 14 && TZ_MIN == -12) };
    }

    #[test]
    fn clock_rows_use_the_shared_adjustable_selector() {
        let cfg = Config::default();
        let paths = cfg.resolved();
        let catalog = Catalog::default();
        let state = AppState::new(PlatformSnapshot::mock());
        let mut module = ClockModule::new();
        module.enter(&ctx(&state, &catalog, &paths));

        let area = Rect::new(16, 60, 688, 360);
        let text = TextRenderer::embedded().unwrap();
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
        let has_color = |x0: i32, color: Color, y: i32| {
            (x0..x0 + width).any(|x| (y..y + height).any(|py| px(x, py) == color.0))
        };
        let mut y = block_y(area, CLOCK_ITEMS) + 4;
        for (index, value) in [
            format!("{:04}", module.clock.year),
            format!("{:02}", module.clock.month),
        ]
        .into_iter()
        .enumerate()
        {
            let value_w = text.measure(style, &value);
            let left_x = right - width - gap - value_w - gap - width;
            let color = if index == 0 {
                Color::WHITE
            } else {
                theme::MUTED
            };
            assert!(
                has_color(left_x, color, y),
                "clock row {index} must draw the shared ◀ selector"
            );
            y += ROW_HEIGHT;
        }
    }
}
