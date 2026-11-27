use std::fmt::{self, Write};
use std::time::Instant;

use start_core::{AppState, Catalog, PlatformSnapshot, Route, MENU_ITEMS};
use start_gfx::{Color, Framebuffer, Rect, TextRenderer, TextStyle, TEXT_OUTLINE_PX};

use crate::backdrop::Backdrops;
use crate::layout::Layout;
use crate::theme;

/// One bottom-bar shortcut: a white pixel-art badge with a cut-out key letter
/// and its small muted label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hint {
    key: &'static str,
    action: &'static str,
}

/// Menú in-game principal: orden desde borde derecho hacia izquierda A, B, Y.
/// En pantalla queda [Y] QUIT — [B] BACK — [A] SELECT (A en extremo derecho).
const HINTS_IN_GAME: &[Hint] = &[
    Hint {
        key: "Y",
        action: "QUIT",
    },
    Hint {
        key: "B",
        action: "BACK",
    },
    Hint {
        key: "A",
        action: "SELECT",
    },
];

/// 12x12 cells at 3x3 px each: a crisp 36x36 pixel-art medallion.
const BADGE_SCALE: i32 = 3;
const BADGE_DIAMETER: i32 = 12 * BADGE_SCALE;
/// Clean gap between the badge and its 16 px label.
const HINT_KEY_ACTION_GAP: i32 = 8;
/// Gap between complete shortcuts when there are two of them.
const HINT_GROUP_GAP: i32 = 24;
/// The `N GAMES` counter is a 2 px-block rectangle with one chamfered corner
/// block on each end, not an oval and not a plain text run.
const GAMES_BADGE_PAD_X: i32 = 10;
const GAMES_BADGE_PAD_Y: i32 = 6;
const GAMES_BADGE_BLOCK: i32 = 2;

fn selected_game_has_resume(state: &AppState, catalog: &Catalog) -> bool {
    let Some(system) = state.selected_system(catalog) else { return false; };
    let Some(game) = state.selected_game(catalog) else { return false; };
    start_core::has_resume(&system.tag, &game.path)
}

fn selected_recent_has_resume(state: &AppState) -> bool {
    let Some(g) = state.selected_recent() else { return false; };
    start_core::has_resume(&g.system_tag, &g.rom_path)
}

fn b_label(select_held: bool, is_root: bool) -> &'static str {
    if select_held && !is_root { "HOME" } else { "BACK" }
}

/// Active hints for the current view. M only on Systems/Games/RecentGames.
fn footer_hints<'a>(state: &AppState, catalog: &Catalog, select_held: bool, buf: &'a mut [Hint; 5]) -> &'a [Hint] {
    let is_root = state.is_root();
    let back = b_label(select_held, is_root);
    let mut n = 0usize;
    let mut push = |k: &'static str, a: &'static str| { buf[n] = Hint { key: k, action: a }; n += 1; };

    match state.route {
        Route::Menu => {
            push("B", "BACK");
            push("A", "SELECT");
            return &buf[..n];
        }
        Route::Settings => { push("B", back); push("A", "SELECT"); }
        Route::About => { push("B", back); }
        Route::Clock => { push("B", back); push("A", "SAVE"); }
        Route::Wifi => { push("X", "SCAN"); push("B", back); push("A", "SELECT"); }
        Route::WifiPassword => {
            push("Y", "SHIFT");
            push("X", "DEL");
            push("B", "BACK");
            push("A", "KEY");
        }
        Route::WifiInfo => { push("X", "FORGET"); push("B", back); }
        Route::Systems => { push("M", "MENU"); push("A", "OPEN"); }
        Route::Games => {
            let has_resume = selected_game_has_resume(state, catalog) && !select_held;
            push("M", "MENU");
            push("B", back);
            push("A", if has_resume { "RESUME" } else { "LAUNCH" });
        }
        Route::RecentGames => {
            if state.recent_games.is_empty() {
                push("B", back);
            } else {
                let has_resume = selected_recent_has_resume(state);
                let a = if select_held || !has_resume { "LAUNCH" } else { "RESUME" };
                let x = if select_held { "REMOVE ALL" } else { "REMOVE" };
                push("M", "MENU");
                push("X", x);
                push("B", back);
                push("A", a);
            }
        }
    }
    &buf[..n]
}

fn footer_width(text: &TextRenderer, hints: &[Hint]) -> i32 {
    hints
        .iter()
        .enumerate()
        .map(|(index, hint)| {
            BADGE_DIAMETER
                + HINT_KEY_ACTION_GAP
                + text.measure(TextStyle::Body, hint.action)
                + if index + 1 < hints.len() {
                    HINT_GROUP_GAP
                } else {
                    0
                }
        })
        .sum()
}

/// Tiny stack formatter used for counters and the clock.
struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.len + s.len() > N {
            return Err(fmt::Error);
        }
        self.buf[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// Full screen: shared shell plus the single-column body for the current view.
/// The menu replaces the route body entirely instead of floating over it.
#[allow(clippy::too_many_arguments)]
pub fn render(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    backdrops: &Backdrops,
    cover: Option<&crate::backdrop::CoverImage>,
    select_held: bool,
    now: Instant,
) {
    render_shell(fb, text, state, catalog, layout, backdrops, select_held);
    match state.route {
            Route::Menu => draw_menu_screen(fb, text, state, layout),
            Route::Systems => draw_systems_screen(fb, text, state, catalog, layout),
            Route::Games => draw_games_screen(fb, text, state, catalog, layout, cover, now),
            Route::RecentGames => draw_recent_screen(fb, text, state, layout, cover),
            Route::Wifi => draw_wifi_screen(fb, text, state, layout),
            Route::WifiPassword => draw_wifi_password_screen(fb, text, state, layout),
            Route::WifiInfo => draw_wifi_info_screen(fb, text, state, layout),
            // The app draws plugin modules between the shell and the overlays.
            Route::Settings | Route::About | Route::Clock => {}
        }
    render_overlays(fb, text, state, layout, now);
}

/// Background, header and footer. Used by plugin screens that draw their own body.
pub fn render_shell(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    backdrops: &Backdrops,
    select_held: bool,
) {
    backdrops.draw(fb);
    draw_header(fb, text, state, catalog, layout);
    draw_footer(fb, text, state, catalog, layout, select_held);
}

/// Toast only. The menu is a full-screen view selected by `render`, so it never
/// draws over the previous screen.
pub fn render_overlays(
    _fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    now: Instant,
) {
    let _ = (state, text, layout, now);
    // Toast flotante deshabilitado: no mostrar mensajes al entrar/salir de juegos.
}

/// Opciones del menú in-game. Comparte tipografía, medallones, reloj y
/// batería con el menú START-UI para que el relevo visual sea idéntico.
#[derive(Debug, Clone, Copy)]
pub struct InGameMenu<'a> {
    pub title: &'a str,
    pub selected: usize,
    pub slot: u8,
    pub save_exists: bool,
    pub load_exists: bool,
    pub status: PlatformSnapshot,
    pub message: Option<&'a str>,
    pub controls_mode: bool,
    pub controls: &'a [(&'a str, &'a str)],
    pub controls_selected: usize,
    pub capturing: bool,
}

/// Elementos del menú in-game, en el mismo orden que el selector de la sesión.
pub const IN_GAME_ITEMS: [&str; 5] = [
    "Continue",
    "Save State",
    "Load State",
    "Controls",
    "Restart",
];

/// Compone el menú sobre una copia del último frame del core: velo Negro al
/// 69 % (`RGBA(0,0,0,176)`), cabecera compacta, lista centrada a 24 px y los
/// medallones `B BACK` / `A SELECT` de la barra inferior.
pub fn render_in_game(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    menu: &InGameMenu<'_>,
    layout: &Layout,
) {
    for pixel in fb.pixels_mut() {
        *pixel = Color::BLACK.blend(Color(*pixel), 176).0;
    }

    let x = 16;
    let y = 8;
    let available = (status_left_x(text, layout.width, menu.status.wifi == Some(true)) - x - 8).max(0);
    // Mismo estilo/tamaño que el título del encabezado de la lista de juegos en Start-UI.
    text.draw_truncated(fb, TextStyle::Title, x, y, available, menu.title, theme::HEADER);
    draw_status(fb, text, &menu.status);

    if menu.controls_mode {
        render_controls(fb, text, menu, layout);
    } else {
        // Centrado vertical equilibrado entre encabezado y barra inferior in-game.
        let bar_h = BADGE_DIAMETER + 16;
        let top_area = layout.header.bottom();
        let bottom_area = (layout.height - bar_h).max(top_area);
        let block_h = IN_GAME_ITEMS.len() as i32 * theme::MENU_ROW_HEIGHT;
        let block_y = top_area + ((bottom_area - top_area - block_h) / 2).max(0);
        for (index, item) in IN_GAME_ITEMS.iter().enumerate() {
            let row_y = block_y + index as i32 * theme::MENU_ROW_HEIGHT;
            let row_h = theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET;
            let color = if index == menu.selected { theme::SELECTED } else { theme::MUTED };
            text.draw_centered(
                fb,
                TextStyle::Body,
                layout.width / 2,
                row_y + (row_h - text.line_height(TextStyle::Body)) / 2,
                item,
                color,
            );

            if index == 1 || index == 2 {
                let exists = if index == 1 { menu.save_exists } else { menu.load_exists };
                let label = if exists { format!("< {} > SAVED", menu.slot) } else { format!("< {} >", menu.slot) };
                let item_w = text.measure(TextStyle::Body, item);
                let label_style = TextStyle::Body;
                let value_color = if index == menu.selected { theme::SELECTED } else { theme::DIM };
                text.draw(
                    fb,
                    label_style,
                    layout.width / 2 + item_w / 2 + 16,
                    row_y + (row_h - text.line_height(label_style)) / 2,
                    &label,
                    value_color,
                );
            }
        }
    }

    // Barra inferior oscura exclusiva del Menú In-Game: pegada al borde inferior,
    // altura = alto_medallón + 16px (8px aire arriba/abajo alrededor del medallón).
    let bar_h = BADGE_DIAMETER + 16;
    let bar_y = (layout.height - bar_h).max(0);
    fb.fill_rect_alpha(Rect::new(0, bar_y, layout.width, bar_h), Color::BLACK, 204);
    const HINTS_CONTROLS: &[Hint] = &[Hint { key: "B", action: "BACK" }, Hint { key: "A", action: "SELECT" }];
    let hints = if menu.controls_mode { HINTS_CONTROLS } else { HINTS_IN_GAME };
    draw_hints(fb, text, hints, layout);
    let _ = menu.message; // Toasts deshabilitados temporalmente en todo el UI.
}

fn render_controls(fb: &mut Framebuffer, text: &TextRenderer, menu: &InGameMenu<'_>, layout: &Layout) {
    let row_h = theme::GAME_ROW_HEIGHT;
    let visible = menu.controls.len().min((layout.list.h / row_h).max(1) as usize);
    let start = menu.controls_selected.saturating_sub(visible.saturating_sub(1));
    let block_h = visible as i32 * row_h;
    let top = (layout.height - block_h) / 2;
    for (i, (label, mapped)) in menu.controls.iter().enumerate().skip(start).take(visible) {
        let y = top + (i - start) as i32 * row_h;
        let selected = i == menu.controls_selected;
        let color = if selected { theme::SELECTED } else { theme::MUTED };
        let left = layout.list.x + 40;
        let right = layout.list.right() - 40;
        text.draw(fb, TextStyle::Body, left, y + (row_h - text.line_height(TextStyle::Body)) / 2, label, color);
        let value = if menu.capturing && selected && *label != "Reset Defaults" { "Press button..." } else { *mapped };
        let vw = text.measure(TextStyle::Body, value);
        let value_color = if selected { theme::SELECTED } else { theme::DIM };
        text.draw(fb, TextStyle::Body, right - vw, y + (row_h - text.line_height(TextStyle::Body)) / 2, value, value_color);
    }
}

/// Large title for the current view. The full-screen menu takes precedence.
fn header_title<'a>(state: &AppState, catalog: &'a Catalog) -> &'a str {
    match state.route {
        Route::Menu => "START-UI",
        Route::Systems => "SYSTEMS",
        Route::Games => state
            .selected_system(catalog)
            .map(|system| system.name.as_str())
            .unwrap_or("GAMES"),
        Route::RecentGames => "RECENT GAMES",
        Route::Settings => "SETTINGS",
        Route::About => "ABOUT",
        Route::Clock => "CLOCK",
        Route::Wifi => "WI-FI",
        Route::WifiPassword => "WIFI PASSWORD",
        Route::WifiInfo => "WI-FI STATUS",
    }
}

/// Gap between the title and its item count in the header.
const HEADER_COUNT_GAP: i32 = 12;

/// Clean gap between the clock and the battery silhouette in the header.
const CLOCK_BATTERY_GAP: i32 = 12;
/// Compact 18x10 cell body at 2 px per cell: three 8 px digits plus 6 px of
/// margin on each side. Its height is the same as the `1 GAMES` counter.
const BATTERY_BODY_WIDTH: i32 = 36;
/// Terminal from `assets/bateria.png`: a 1x4 cell (2x8 px) white tab centred on
/// the left edge. It is exactly one frame thick and two fifths of the body
/// height, attached to a straight casing with 3 cells of shoulder above and
/// below. No steps are cut into the body.
const BATTERY_TERMINAL_WIDTH: i32 = 2;
const BATTERY_TERMINAL_HEIGHT: i32 = 8;
/// Exact flat colours used by the level bar (no blending, no antialiasing).
const BATTERY_CHARGING: Color = Color::rgb(61, 220, 132);
const BATTERY_LOW: Color = Color::rgb(255, 82, 82);
/// Exact 12x12 reference matrix: one character = one solid 3x3 px block.
const KEY_BADGE: [&str; 12] = [
    "....####....",
    "..########..",
    ".##########.",
    ".##########.",
    "############",
    "############",
    "############",
    "############",
    ".##########.",
    ".##########.",
    "..########..",
    "....####....",
];

/// Todas las cabeceras usan el mismo tamaño/estilo que Games.
fn header_styles(_state: &AppState) -> (TextStyle, TextStyle) {
    (TextStyle::Title, TextStyle::Body)
}

fn header_gap(_state: &AppState) -> i32 {
    HEADER_COUNT_GAP
}

/// Only the bare system total, written into a stack buffer so drawing stays
/// allocation-free. The games screen keeps its own counter under the header.
fn header_count(state: &AppState, catalog: &Catalog, out: &mut StackBuf<12>) {
    if state.route == Route::Systems {
        let _ = write!(out, "{}", catalog.systems.len());
    }
}

fn battery_body_height(text: &TextRenderer) -> i32 {
    text.line_height(TextStyle::Small) + 2 * GAMES_BADGE_PAD_Y
}

/// Full width of the battery cluster, including the terminal and the 2 px
/// black silhouette on both horizontal ends.
#[allow(dead_code)]
fn battery_cluster_width() -> i32 {
    BATTERY_BODY_WIDTH + BATTERY_TERMINAL_WIDTH + 2 * TEXT_OUTLINE_PX
}

fn status_pill_width(text: &TextRenderer, label: &str) -> i32 {
    let text_w = text.measure(TextStyle::Counter, label);
    let pad = GAMES_BADGE_PAD_Y; // uniforme en 4 lados
    ((text_w + 2 * pad) + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK
}

/// Leftmost pixel used by the clock/battery/wifi cluster, so long titles can be
/// clipped with `...` before reaching it.
fn status_left_x(text: &TextRenderer, width: i32, wifi_connected: bool) -> i32 {
    let time_w = text.measure(TextStyle::Body, "00:00");
    let right = width - 16;
    let body_x = right - TEXT_OUTLINE_PX - BATTERY_BODY_WIDTH;
    let cluster_left = body_x - BATTERY_TERMINAL_WIDTH - TEXT_OUTLINE_PX;
    let time_x = cluster_left - CLOCK_BATTERY_GAP - time_w;
    let gap = cluster_left - (time_x + time_w);
    let mut left = time_x - TEXT_OUTLINE_PX;
    if wifi_connected {
        let pill_w = status_pill_width(text, "Wi-Fi");
        left = time_x - gap - pill_w - TEXT_OUTLINE_PX;
    }
    left
}

fn draw_header(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
) {
    let x = 16;
    let y = 8;
    let (title_style, count_style) = header_styles(state);
    let mut count = StackBuf::<12>::new();
    header_count(state, catalog, &mut count);
    let count = count.as_str();
    let count_w = if count.is_empty() {
        0
    } else {
        text.measure(count_style, count)
    };
    let gap = if count.is_empty() {
        0
    } else {
        header_gap(state)
    };
    let badge_w = if state.demo { 58 } else { 0 };
    // Reserve room for both the count and the title before truncating, so the
    // whole cluster stays clear of the clock/battery block on the right.
    let available = (status_left_x(text, layout.width, state.status.wifi == Some(true)) - x - 8 - badge_w - gap - count_w).max(0);
    let title = header_title(state, catalog);
    let pen = if title == "START-UI" {
        let start_w = text.measure(title_style, "START");
        let dash_w = text.measure(title_style, "-");
        let ui_w = text.measure(title_style, "UI");
        let full_w = start_w + dash_w + ui_w;
        if available < full_w {
            text.draw_truncated(fb, title_style, x, y, available, title, theme::HEADER)
        } else {
            let p = text.draw(fb, title_style, x, y, "START", Color::rgb(255, 255, 255));
            let p = text.draw(fb, title_style, p, y, "-", theme::HEADER);
            text.draw(fb, title_style, p, y, "UI", theme::HEADER_UI)
        }
    } else {
        text.draw_truncated(fb, title_style, x, y, available, title, theme::HEADER)
    };

    let mut after_title = pen;
    if !count.is_empty() {
        let count_x = pen + gap;
        let count_y = y + (text.line_height(title_style) - text.line_height(count_style)) / 2;
        text.draw(fb, count_style, count_x, count_y, count, theme::DIM);
        after_title = count_x + count_w;
    }

    if state.demo {
        let badge = Rect::new(after_title + 12, y + 8, 46, 16);
        stroke_rect(fb, badge, theme::ACCENT_DIM);
        text.draw(
            fb,
            TextStyle::Small,
            badge.x + 8,
            badge.y + 2,
            "DEMO",
            theme::ACCENT,
        );
    }

    draw_status(fb, text, &state.status);
}

fn draw_status(fb: &mut Framebuffer, text: &TextRenderer, status: &PlatformSnapshot) {
    let right = fb.width() as i32 - 16;
    let line_y = 8;

    let mut time = StackBuf::<8>::new();
    if status.time_valid {
        let _ = write!(time, "{:02}:{:02}", status.hour, status.minute);
    } else {
        let _ = write!(time, "--:--");
    }
    let time_w = text.measure(TextStyle::Body, time.as_str());

    // Battery first from the right margin: body, then its left terminal, then
    // the clean gap and the clock. `text.draw` supplies the 2 px black outline.
    let body_x = right - TEXT_OUTLINE_PX - BATTERY_BODY_WIDTH;
    let cluster_left = body_x - BATTERY_TERMINAL_WIDTH - TEXT_OUTLINE_PX;
    let time_x = cluster_left - CLOCK_BATTERY_GAP - time_w;
    text.draw(
        fb,
        TextStyle::Body,
        time_x,
        line_y,
        time.as_str(),
        theme::SELECTED,
    );

    let gap = cluster_left - (time_x + time_w); // mismo gap reloj-batería
    if status.wifi == Some(true) {
        let wifi_label = "Wi-Fi";
        let text_h = text.line_height(TextStyle::Counter);
        let pad = GAMES_BADGE_PAD_Y;
        let pill_h = ((text_h + 2 * pad) + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
        let pill_y = line_y + (text.line_height(TextStyle::Body) - pill_h) / 2;
        let wifi_right = time_x - gap;
        let _wifi_rect = draw_status_pill(fb, text, wifi_right, pill_y, wifi_label);
    }

    // Centre the taller badge on the same 16 px text line as the clock.
    let body_h = battery_body_height(text);
    let body_y = line_y + (text.line_height(TextStyle::Body) - body_h) / 2;
    draw_battery(
        fb,
        text,
        body_x,
        body_y,
        status.battery_percent,
        status.charging,
    );
}

/// Pixel-art battery with the terminal on the left. `x,y` is the top-left of
/// the white chamfered body, before its 2 px black silhouette. The silhouette
/// matches `assets/bateria.png`: a plain chamfered rectangle with a small tab
/// centred on the straight left edge, not a stepped neck. Body and tab share
/// one continuous 2 px black outline.
///
/// Inside, a 2 px white frame, a 2 px black gap and a flat level well make the
/// casing distinct from the charge. The level fills the well from left to
/// right; the 8 px integer stays pure black over it.
fn draw_battery(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    x: i32,
    y: i32,
    percent: Option<u8>,
    charging: bool,
) {
    let body_w = BATTERY_BODY_WIDTH;
    let body_h = battery_body_height(text);
    let cols = body_w / GAMES_BADGE_BLOCK;
    let rows = body_h / GAMES_BADGE_BLOCK;
    let terminal_cols = BATTERY_TERMINAL_WIDTH / GAMES_BADGE_BLOCK;
    let terminal_rows = BATTERY_TERMINAL_HEIGHT / GAMES_BADGE_BLOCK;
    let terminal_start = (rows - terminal_rows) / 2;
    let terminal_end = terminal_start + terminal_rows;

    let body_filled = |row: i32, col: i32| {
        (0..rows).contains(&row)
            && (0..cols).contains(&col)
            && !((row == 0 || row == rows - 1) && (col == 0 || col == cols - 1))
    };
    let terminal_filled = |row: i32, col: i32| {
        (terminal_start..terminal_end).contains(&row) && (-terminal_cols..0).contains(&col)
    };
    let filled = |row: i32, col: i32| body_filled(row, col) || terminal_filled(row, col);

    // One silhouette for the stepped body and the terminal together: every
    // empty cell touching either shape becomes the 2 px outline (50% alpha).
    for row in -1..=rows {
        for col in -terminal_cols - 1..=cols {
            if filled(row, col) {
                continue;
            }
            let touches = (-1..=1)
                .any(|dr| (-1..=1).any(|dc| (dr != 0 || dc != 0) && filled(row + dr, col + dc)));
            if touches {
                fb.fill_rect_alpha(
                    Rect::new(
                        x + col * GAMES_BADGE_BLOCK,
                        y + row * GAMES_BADGE_BLOCK,
                        GAMES_BADGE_BLOCK,
                        GAMES_BADGE_BLOCK,
                    ),
                    Color::rgb(0, 0, 0),
                    128,
                );
            }
        }
    }

    let mut block = |row: i32, col: i32, color: Color| {
        fb.fill_rect(
            Rect::new(
                x + col * GAMES_BADGE_BLOCK,
                y + row * GAMES_BADGE_BLOCK,
                GAMES_BADGE_BLOCK,
                GAMES_BADGE_BLOCK,
            ),
            color,
        );
    };

    // Continuous white casing follows the stepped contour.
    for row in 0..rows {
        for col in 0..cols {
            if body_filled(row, col) {
                block(row, col, theme::SELECTED);
            }
        }
    }
    for row in terminal_start..terminal_end {
        for col in -terminal_cols..0 {
            block(row, col, theme::SELECTED);
        }
    }

    // Classify the body one cell in from the edge as the black separation gap;
    // everything deeper is the flat well holding the level and black label.
    let frame = |row: i32, col: i32| {
        body_filled(row, col)
            && (!body_filled(row - 1, col)
                || !body_filled(row + 1, col)
                || !body_filled(row, col - 1)
                || !body_filled(row, col + 1))
    };
    let gap = |row: i32, col: i32| {
        body_filled(row, col)
            && !frame(row, col)
            && (frame(row - 1, col)
                || frame(row + 1, col)
                || frame(row, col - 1)
                || frame(row, col + 1))
    };
    let core = |row: i32, col: i32| body_filled(row, col) && !frame(row, col) && !gap(row, col);

    for row in 0..rows {
        for col in 0..cols {
            if gap(row, col) {
                block(row, col, Color::BLACK);
            }
        }
    }

    let mut core_cells = 0;
    for row in 0..rows {
        for col in 0..cols {
            if core(row, col) {
                core_cells += 1;
            }
        }
    }
    let filled_cells = match percent {
        Some(0) | None => 0,
        Some(value) => ((value as i32 * core_cells + 50) / 100).clamp(1, core_cells),
    };
    let level_color = if charging {
        BATTERY_CHARGING
    } else if percent.is_some_and(|value| value < 20) {
        BATTERY_LOW
    } else {
        theme::SELECTED
    };
    let mut seen = 0;
    for col in 0..cols {
        for row in 0..rows {
            if core(row, col) {
                let color = if seen < filled_cells {
                    level_color
                } else {
                    theme::DIM
                };
                block(row, col, color);
                seen += 1;
            }
        }
    }

    let mut pct = StackBuf::<8>::new();
    match percent {
        Some(value) => {
            let _ = write!(pct, "{}", value);
        }
        None => {
            let _ = write!(pct, "--");
        }
    }
    let pct_w = text.measure(TextStyle::Small, pct.as_str());
    text.draw_plain(
        fb,
        TextStyle::Small,
        x + (body_w - pct_w) / 2,
        y + (body_h - text.line_height(TextStyle::Small)) / 2,
        pct.as_str(),
        Color::BLACK,
    );
}

/// Exact 12x12 reference matrix at 3x3 px per cell: a crisp 36x36 pure-white
/// medallion with the same stepped 8-bit edges as Press Start 2P at 24 px.
/// Each white cell is first expanded by one 3 px cell in pure black, so the
/// outside edge has a pixel-art outline without changing the 36x36 centre.
fn draw_key_badge(fb: &mut Framebuffer, x: i32, y: i32) {
    let is_white = |r: i32, c: i32| -> bool {
        if !(0..12).contains(&r) || !(0..12).contains(&c) {
            return false;
        }
        KEY_BADGE[r as usize].as_bytes()[c as usize] == b'#'
    };
    // Outline: union of 1-cell expansions, drawn once with 50% alpha.
    for row in -1i32..=12 {
        for col in -1i32..=12 {
            if is_white(row, col) {
                continue;
            }
            let touches = (-1..=1).any(|dr| (-1..=1).any(|dc| is_white(row + dr, col + dc)));
            if touches {
                fb.fill_rect_alpha(
                    Rect::new(
                        x + col * BADGE_SCALE,
                        y + row * BADGE_SCALE,
                        BADGE_SCALE,
                        BADGE_SCALE,
                    ),
                    Color::rgb(0, 0, 0),
                    128,
                );
            }
        }
    }
    for (row, line) in KEY_BADGE.iter().enumerate() {
        for (col, ch) in line.bytes().enumerate() {
            if ch == b'#' {
                fb.fill_rect(
                    Rect::new(
                        x + col as i32 * BADGE_SCALE,
                        y + row as i32 * BADGE_SCALE,
                        BADGE_SCALE,
                        BADGE_SCALE,
                    ),
                    Color::rgb(255, 255, 255),
                );
            }
        }
    }
}

fn badge_subpixel_q(text: &TextRenderer, ch: char) -> i32 {
    // Elige cuarto de píxel (-2..=2 => -0.5..+0.5) que minimiza el error de centrado.
    let mut best_q = 0;
    let mut best_err = i32::MAX;
    for q in -2..=2 {
        let ink = text.badge_glyph_ink(ch, q);
        if ink.width <= 0 {
            continue;
        }
        let left = (BADGE_DIAMETER - ink.width) / 2;
        let right = BADGE_DIAMETER - (left + ink.width);
        let err = (left - right).abs() * 4 + q.abs(); // desempate: menor desplazamiento
        if err < best_err {
            best_err = err;
            best_q = q;
        }
    }
    best_q
}

/// Draw a key glyph centred by its *visible* pixels, con ajuste subpixel fino.
/// Solo afecta a letras de medallón; el círculo se mantiene igual.
fn draw_key_letter(fb: &mut Framebuffer, text: &TextRenderer, x: i32, y: i32, key: &str) {
    let ch = key.chars().next().unwrap_or('A');
    let sub_q = badge_subpixel_q(text, ch);
    let ink = text.badge_glyph_ink(ch, sub_q);
    let (offset_x, offset_y) = if ink.width > 0 && ink.height > 0 {
        (
            (BADGE_DIAMETER - ink.width) / 2 - ink.offset_x,
            (BADGE_DIAMETER - ink.height) / 2 - ink.offset_y,
        )
    } else {
        (2 * BADGE_SCALE, 2 * BADGE_SCALE)
    };
    text.draw_badge_plain(
        fb,
        x + offset_x,
        y + offset_y,
        key,
        Color::BLACK,
        sub_q,
    );
}

fn draw_footer(fb: &mut Framebuffer, text: &TextRenderer, state: &AppState, catalog: &Catalog, layout: &Layout, select_held: bool) {
    let mut buf = [Hint { key: "", action: "" }; 5];
    let hints = footer_hints(state, catalog, select_held, &mut buf);
    draw_hints(fb, text, hints, layout);
}

/// Right-aligned medallions shared by launcher and in-game menu.
/// Orden global estricto desde derecha a izquierda: A, B, X, Y, M.
/// En pantalla (izq->der) se dibujan solo los activos en orden M,Y,X,B,A.
fn draw_hints(fb: &mut Framebuffer, text: &TextRenderer, hints: &[Hint], layout: &Layout) {
    let label_style = TextStyle::Body;
    // Medallones 8px despegados del borde inferior de pantalla en todo el UI.
    let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
    let label_y = badge_y + (BADGE_DIAMETER - text.line_height(label_style)) / 2;

    let mut ordered: [Hint; 5] = [Hint { key: "", action: "" }; 5];
    let mut n = 0usize;
    for key in ["M", "Y", "X", "B", "A"] {
        if let Some(h) = hints.iter().find(|h| h.key == key) {
            if n < ordered.len() {
                ordered[n] = *h;
                n += 1;
            }
        }
    }
    let ordered = &ordered[..n];

    let mut x = (layout.width - 16 - footer_width(text, ordered)).max(0);
    for (index, hint) in ordered.iter().enumerate() {
        draw_key_badge(fb, x, badge_y);
        draw_key_letter(fb, text, x, badge_y, hint.key);

        let label_x = x + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
        let label_w = text.measure(label_style, hint.action);
        text.draw(fb, label_style, label_x, label_y, hint.action, theme::BADGE_LABEL);

        x = label_x + label_w;
        if index + 1 < ordered.len() {
            x += HINT_GROUP_GAP;
        }
    }
}

/// Screen 1: every system in one full-width column, just its name.
fn draw_systems_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
) {
    // The header already shows both the view name and its item count.
    if catalog.systems.is_empty() {
        let center_x = layout.list.x + layout.list.w / 2;
        let center_y = layout.list.y + layout.list.h / 2;
        text.draw_centered(
            fb,
            TextStyle::Body,
            center_x,
            center_y - text.line_height(TextStyle::Body) / 2,
            "NO GAMES FOUND",
            theme::DIM,
        );
        return;
    }

    let start = state.system_scroll.min(catalog.systems.len());
    let end = (start + layout.rows).min(catalog.systems.len());
    let block_y = layout.systems_rows_y(end - start);
    for (visible, index) in (start..end).enumerate() {
        let system = &catalog.systems[index];
        let y = block_y + visible as i32 * theme::ROW_HEIGHT;
        let row = Rect::new(
            layout.list.x,
            y,
            layout.list.w,
            theme::ROW_HEIGHT - 2 * theme::ROW_INSET,
        );
        let selected = index == state.system_sel;

        // 32 px names centred on the full screen; colour is the only
        // selection cue. Games keep their own compact left-aligned rows.
        text.draw_centered(
            fb,
            TextStyle::Display,
            layout.width / 2,
            row.y + (row.h - text.line_height(TextStyle::Display)) / 2,
            &system.name,
            if selected {
                theme::SELECTED
            } else {
                theme::MUTED
            },
        );
    }
}

/// Píldora de estado con margen perimetral uniforme: pad = (h-text_h)/2, w = text_w + 2*pad.
/// Misma estética que numerador de juegos: chamfer 2px, relleno negro 160, contorno negro 50%.
fn draw_status_pill(fb: &mut Framebuffer, text: &TextRenderer, right: i32, y: i32, label: &str) -> Rect {
    let text_w = text.measure(TextStyle::Counter, label);
    let text_h = text.line_height(TextStyle::Counter);
    let pad = GAMES_BADGE_PAD_Y; // uniforme en 4 lados
    let w = ((text_w + 2 * pad) + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let h = ((text_h + 2 * pad) + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let cols = w / GAMES_BADGE_BLOCK;
    let rows = h / GAMES_BADGE_BLOCK;
    let x = right - w;

    let filled = |row: i32, col: i32| {
        (0..rows).contains(&row)
            && (0..cols).contains(&col)
            && !((row == 0 || row == rows - 1) && (col == 0 || col == cols - 1))
    };

    for row in -1..=rows {
        for col in -1..=cols {
            if filled(row, col) { continue; }
            let touches = (-1..=1).any(|dr| (-1..=1).any(|dc| (dr != 0 || dc != 0) && filled(row + dr, col + dc)));
            if touches {
                fb.fill_rect_alpha(
                    Rect::new(x + col * GAMES_BADGE_BLOCK, y + row * GAMES_BADGE_BLOCK, GAMES_BADGE_BLOCK, GAMES_BADGE_BLOCK),
                    Color::rgb(0, 0, 0),
                    128,
                );
            }
        }
    }

    for row in 0..rows {
        for col in 0..cols {
            if filled(row, col) {
                fb.fill_rect_alpha(
                    Rect::new(x + col * GAMES_BADGE_BLOCK, y + row * GAMES_BADGE_BLOCK, GAMES_BADGE_BLOCK, GAMES_BADGE_BLOCK),
                    Color::BLACK,
                    160,
                );
            }
        }
    }

    let text_x = x + (w - text_w) / 2;
    let text_y = y + (h - text_h) / 2;
    text.draw_plain(fb, TextStyle::Counter, text_x, text_y, label, theme::BADGE_LABEL);
    Rect::new(x, y, w, h)
}

fn draw_games_counter(fb: &mut Framebuffer, text: &TextRenderer, right: i32, y: i32, label: &str) {
    let _ = draw_status_pill(fb, text, right, y, label);
}


/// Screen Recent Games: estética idéntica a Games, con fuente en state.recent_games.
fn draw_recent_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    cover: Option<&crate::backdrop::CoverImage>,
) {
    let recents = &state.recent_games;
    if recents.is_empty() {
        text.draw_centered(
            fb,
            TextStyle::Display,
            layout.width / 2,
            (layout.height - text.line_height(TextStyle::Display)) / 2,
            "GAME OVER",
            theme::BADGE_LABEL,
        );
        return;
    }

    let count_y = layout.header.h + theme::PAD;
    let mut count = StackBuf::<12>::new();
    let _ = write!(count, "{}/{}", state.recent_sel + 1, recents.len());
    let counter_right = layout.width - theme::PAD;
    let raw_w = text.measure(TextStyle::Counter, count.as_str()) + 2 * GAMES_BADGE_PAD_X;
    let raw_h = text.line_height(TextStyle::Counter) + 2 * GAMES_BADGE_PAD_Y;
    let counter_w = (raw_w + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let counter_h = (raw_h + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let counter_rect = Rect::new(
        counter_right - counter_w,
        count_y + 2 - GAMES_BADGE_PAD_Y,
        counter_w,
        counter_h,
    );
    draw_games_counter(fb, text, counter_right, counter_rect.y, count.as_str());

    let cover_rect = cover.map(|img| {
        let w = img.width as i32;
        let h = img.height as i32;
        let x = counter_rect.x + counter_rect.w - w;
        let y = (layout.height - h) / 2;
        Rect::new(x, y, w, h)
    });
    if let (Some(img), Some(rect)) = (cover, cover_rect) {
        fb.blit_rgba(rect.x, rect.y, img.width, img.height, &img.rgba);
    }

    let list_w = cover_rect
        .map(|r| (r.x - 16 - layout.list.x).max(80))
        .unwrap_or(layout.list.w);

    let end = (state.recent_scroll + layout.game_rows).min(recents.len());
    for (visible, index) in (state.recent_scroll..end).enumerate() {
        let game = &recents[index];
        let y = layout.list.y + visible as i32 * theme::GAME_ROW_HEIGHT;
        let row = Rect::new(
            layout.list.x,
            y,
            list_w,
            theme::GAME_ROW_HEIGHT - 2 * theme::ROW_INSET,
        );
        let selected = index == state.recent_sel;
        text.draw_truncated(
            fb,
            TextStyle::Body,
            row.x + theme::ROW_TEXT_PAD,
            row.y + (row.h - text.line_height(TextStyle::Body)) / 2,
            (row.w - theme::ROW_TEXT_PAD * 2).max(0),
            &game.name,
            if selected { theme::SELECTED } else { theme::MUTED },
        );
    }
}
fn draw_wifi_screen(fb: &mut Framebuffer, text: &TextRenderer, state: &AppState, layout: &Layout) {
    let wifi = &state.wifi;
    let list = layout.list;

    if wifi.networks.is_empty() {
        let msg = if wifi.scanning() {
            "Scanning..."
        } else if wifi.status.is_empty() {
            "No networks found"
        } else {
            wifi.status.as_str()
        };
        text.draw_centered(
            fb,
            TextStyle::Body,
            layout.width / 2,
            list.y + (list.h - text.line_height(TextStyle::Body)) / 2,
            msg,
            theme::MUTED,
        );
        return;
    }

    // Misma geometría que Games: list_rect, GAME_ROW_HEIGHT, game_rows y margen inferior.
    let end = (wifi.scroll + layout.game_rows).min(wifi.networks.len());
    for (vis, i) in (wifi.scroll..end).enumerate() {
        let net = &wifi.networks[i];
        let y = list.y + vis as i32 * theme::GAME_ROW_HEIGHT;
        let row = Rect::new(
            list.x,
            y,
            list.w,
            theme::GAME_ROW_HEIGHT - 2 * theme::ROW_INSET,
        );
        let selected = i == wifi.sel;
        let connected_color = theme::HEADER_UI; // #874BFF
        let fg = if selected {
            Color::WHITE
        } else if net.connected {
            connected_color
        } else {
            theme::MUTED
        };
        let text_y = row.y + (row.h - text.line_height(TextStyle::Body)) / 2;
        let left_x = row.x + theme::ROW_TEXT_PAD;
        let right_x = row.right() - theme::ROW_TEXT_PAD;

        let mut right = StackBuf::<32>::new();
        if net.connected {
            let _ = write!(right, "CONNECTED");
        } else if net.secured {
            let _ = write!(right, "LOCK {:>3}%", net.signal);
        } else {
            let _ = write!(right, "{:>3}%", net.signal);
        }
        let right_w = text.measure(TextStyle::Body, right.as_str());
        let right_draw_x = (right_x - right_w).max(left_x);
        text.draw(
            fb,
            TextStyle::Body,
            right_draw_x,
            text_y,
            right.as_str(),
            fg,
        );

        let name_w = (right_draw_x - left_x - 12).max(40);
        text.draw_truncated(
            fb,
            TextStyle::Body,
            left_x,
            text_y,
            name_w,
            &net.ssid,
            fg,
        );
    }

    if !wifi.status.is_empty() && !wifi.scanning() {
        text.draw_truncated(
            fb,
            TextStyle::Small,
            layout.list.x + theme::ROW_TEXT_PAD,
            layout.list.bottom() - 20,
            layout.list.w - theme::ROW_TEXT_PAD * 2,
            &wifi.status,
            theme::DIM,
        );
    }
}

fn draw_wifi_password_screen(fb: &mut Framebuffer, text: &TextRenderer, state: &AppState, layout: &Layout) {
    let wifi = &state.wifi;
    let title = if wifi.ssid.is_empty() { "WIFI PASSWORD".to_string() } else { wifi.ssid.clone() };
    text.draw_truncated(fb, TextStyle::Body, layout.list.x + theme::ROW_TEXT_PAD, layout.list.y, layout.list.w - theme::ROW_TEXT_PAD * 2, &title, theme::HEADER);

    let box_y = layout.list.y + 34;
    let box_rect = Rect::new(layout.list.x + theme::ROW_TEXT_PAD, box_y, layout.list.w - theme::ROW_TEXT_PAD * 2, 36);
    stroke_rect(fb, box_rect, theme::BORDER);
    let mut shown = String::new();
    if wifi.show_password {
        shown.push_str(&wifi.password);
    } else {
        for _ in wifi.password.chars() { shown.push('*'); }
    }
    if shown.is_empty() { shown.push_str("Enter password"); }
    let shown_color = if wifi.password.is_empty() { theme::DIM } else { theme::SELECTED };
    text.draw_truncated(fb, TextStyle::Body, box_rect.x + 10, box_rect.y + 10, box_rect.w - 20, &shown, shown_color);
    if !wifi.password.is_empty() {
        let cursor_x = box_rect.x + 10 + text.measure(TextStyle::Body, &shown).min(box_rect.w - 24);
        fb.fill_rect(Rect::new(cursor_x + 2, box_rect.y + 8, 2, box_rect.h - 16), theme::SELECTED);
    }

    let layout_keys = start_core::wifi_osk_layout(wifi.layout);
    let grid_y = box_y + 54;
    let cell_w = ((layout.list.w - theme::ROW_TEXT_PAD * 2) / start_core::WIFI_OSK_COLS as i32).max(20);
    let cell_h = 32;
    let grid_x = layout.list.x + theme::ROW_TEXT_PAD;

    for (r, row_keys) in layout_keys.iter().enumerate().take(start_core::WIFI_OSK_ROWS) {
        let mut c = 0usize;
        while c < start_core::WIFI_OSK_COLS {
            let key = row_keys[c];
            let mut span = 1usize;
            while c + span < start_core::WIFI_OSK_COLS && row_keys[c + span] == key { span += 1; }
            let is_blank = matches!(key, start_core::WifiOskKey::Char('\0'));
            if !is_blank {
                let x = grid_x + c as i32 * cell_w;
                let y = grid_y + r as i32 * cell_h;
                let w = (span as i32 * cell_w - 4).max(16);
                let rect = Rect::new(x, y, w, cell_h - 4);
                let selected = r == wifi.osk_row && (wifi.osk_col >= c && wifi.osk_col < c + span);
                let fg = if selected { Color::BLACK } else { theme::MUTED };
                let bg = if selected { Color::WHITE } else { Color::rgb(28, 28, 28) };
                fb.fill_rect(rect, bg);
                if !selected {
                    stroke_rect(fb, rect, theme::BORDER);
                }
                let mut buf = [0u8; 4];
                let label: &str = match key {
                    start_core::WifiOskKey::Char(ch) => ch.encode_utf8(&mut buf),
                    start_core::WifiOskKey::Space => "SPACE",
                    start_core::WifiOskKey::Enter => "DONE",
                    start_core::WifiOskKey::Shift => "SHIFT",
                    start_core::WifiOskKey::Backspace => "DEL",
                };
                let style = TextStyle::Body; // mismo tamaño que lista de juegos
                let ty = rect.y + (rect.h - text.line_height(style)) / 2;
                if selected {
                    text.draw_centered_plain(fb, style, rect.x + rect.w / 2, ty, label, fg);
                } else {
                    text.draw_centered(fb, style, rect.x + rect.w / 2, ty, label, fg);
                }
            }
            c += span;
        }
    }

    let status = if wifi.connecting() { "Connecting..." } else { wifi.status.as_str() };
    if !status.is_empty() {
        let y = layout.list.bottom() - text.line_height(TextStyle::Body) - 8;
        text.draw_centered(fb, TextStyle::Body, layout.width / 2, y, status, Color::WHITE);
    }
}

fn draw_wifi_info_screen(fb: &mut Framebuffer, text: &TextRenderer, state: &AppState, layout: &Layout) {
    let info = &state.wifi.info;
    let lh = text.line_height(TextStyle::Body) + 10;
    let label_w = 150;
    let rows: [(&str, String); 6] = [
        ("STATUS", "Connected".to_string()),
        ("SSID", info.ssid.clone()),
        ("IP", if info.ip.is_empty() { "-".to_string() } else { info.ip.clone() }),
        ("MAC", if info.mac.is_empty() { "-".to_string() } else { info.mac.clone() }),
        ("GATEWAY", if info.gateway.is_empty() { "-".to_string() } else { info.gateway.clone() }),
        ("SIGNAL", format!("{}% {}", info.signal, if info.secured { "SECURED" } else { "OPEN" })),
    ];

    let block_h = rows.len() as i32 * lh - 10;
    let mut max_value_w = 0i32;
    for (_, value) in &rows {
        max_value_w = max_value_w.max(text.measure(TextStyle::Body, value));
    }
    let block_w = (label_w + max_value_w).min(layout.list.w - theme::ROW_TEXT_PAD * 2);
    let x = layout.list.x + (layout.list.w - block_w) / 2;
    let mut y = layout.list.y + (layout.list.h - block_h) / 2;
    let w = block_w;

    for (label, value) in rows {
        text.draw(fb, TextStyle::Body, x, y, label, theme::BADGE_LABEL);
        text.draw_truncated(fb, TextStyle::Body, x + label_w, y, (w - label_w).max(40), &value, theme::MUTED);
        y += lh;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_marquee_clipped(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    style: TextStyle,
    x: i32,
    y: i32,
    max_w: i32,
    label: &str,
    sep: &str,
    offset: i32,
    color: Color,
) {
    if max_w <= 0 { return; }
    let full_w = text.measure(style, label);
    let sep_w = text.measure(style, sep);
    let cycle = (full_w + sep_w).max(1);
    let mut draw_x = x - (offset % cycle);
    // dibuja dos ciclos para cubrir el área visible durante el loop
    for _ in 0..2 {
        text.draw_clipped(fb, style, draw_x, y, x, max_w, label, color);
        draw_x += full_w;
        text.draw_clipped(fb, style, draw_x, y, x, max_w, sep, color);
        draw_x += sep_w;
        if draw_x >= x + max_w { break; }
    }
}
fn draw_games_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    cover: Option<&crate::backdrop::CoverImage>,
    now: Instant,
) {
    // The header shows only the system name; its game total sits under it,
    // right-aligned, as it did before the header count was introduced.
    let games = catalog.games(state.system_sel);
    let count_y = layout.header.h + theme::PAD;
    let mut count = StackBuf::<12>::new();
    let _ = write!(count, "{} GAMES", games.len());
    let counter_right = layout.width - theme::PAD;
    let raw_w = text.measure(TextStyle::Counter, count.as_str()) + 2 * GAMES_BADGE_PAD_X;
    let raw_h = text.line_height(TextStyle::Counter) + 2 * GAMES_BADGE_PAD_Y;
    let counter_w = (raw_w + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let counter_h = (raw_h + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let counter_rect = Rect::new(
        counter_right - counter_w,
        count_y + 2 - GAMES_BADGE_PAD_Y,
        counter_w,
        counter_h,
    );
    draw_games_counter(fb, text, counter_right, counter_rect.y, count.as_str());

    // Carátula solo en Games, 1:1 RGBA, centrada verticalmente y alineada al borde
    // derecho del contador. La lista se recorta a la izquierda de la carátula.
    let cover_rect = cover.map(|img| {
        let w = img.width as i32;
        let h = img.height as i32;
        let x = counter_rect.x + counter_rect.w - w;
        let y = (layout.height - h) / 2;
        Rect::new(x, y, w, h)
    });
    if let (Some(img), Some(r)) = (cover, cover_rect) {
        fb.blit_rgba(r.x, r.y, img.width, img.height, &img.rgba);
    }
    let list_w = if let Some(r) = cover_rect {
        let right_margin = (layout.width - (r.x + r.w)).max(0);
        let max_list_right = r.x - right_margin;
        (max_list_right - layout.list.x).max(1)
    } else {
        layout.list.w
    };

    if games.is_empty() {
        let center_x = layout.list.x + list_w / 2;
        let center_y = layout.list.y + layout.list.h / 2;
        text.draw_centered(
            fb,
            TextStyle::Body,
            center_x,
            center_y - 22,
            "NO GAMES FOUND",
            theme::MUTED,
        );
        text.draw_centered(
            fb,
            TextStyle::Small,
            center_x,
            center_y + 2,
            "Copy ROMs into the Roms folder",
            theme::DIM,
        );
        return;
    }

    let end = (state.game_scroll + layout.game_rows).min(games.len());
    let text_max_w = (list_w - theme::ROW_TEXT_PAD * 2).max(0);
    for (visible, index) in (state.game_scroll..end).enumerate() {
        let game = &games[index];
        let y = layout.list.y + visible as i32 * theme::GAME_ROW_HEIGHT;
        let row = Rect::new(layout.list.x, y, list_w, theme::GAME_ROW_HEIGHT - 2 * theme::ROW_INSET);
        let selected = index == state.game_sel;
        let color = if selected { theme::SELECTED } else { theme::MUTED };
        let text_y = row.y + (row.h - text.line_height(TextStyle::Body)) / 2;
        let full_w = text.measure(TextStyle::Body, &game.name);
        if !selected || full_w <= text_max_w {
            text.draw_truncated(fb, TextStyle::Body, row.x + theme::ROW_TEXT_PAD, text_y, text_max_w, &game.name, color);
        } else {
            let sep = "   ";
            let sep_w = text.measure(TextStyle::Body, sep);
            let cycle = full_w + sep_w;
            let start = state.marquee_started.unwrap_or(now);
            let elapsed = now.saturating_duration_since(start).as_millis() as i32;
            let pause_ms = 800i32;
            let speed_px_per_s = 40i32;
            let offset = if elapsed <= pause_ms { 0 } else { ((elapsed - pause_ms) * speed_px_per_s / 1000) % cycle.max(1) };
            draw_marquee_clipped(fb, text, TextStyle::Body, row.x + theme::ROW_TEXT_PAD, text_y, text_max_w, &game.name, sep, offset, color);
        }
    }
}

/// Full-screen menu: a centred column of 24 px options in 48 px rows, one
/// whole size below the 32 px `SYSTEMS` list. No panel, fill, accent bar or
/// duplicated hint text inside it. The shell draws the background, the
/// `START-UI` title, the status cluster and the A/B badges.
fn draw_menu_screen(fb: &mut Framebuffer, text: &TextRenderer, state: &AppState, layout: &Layout) {
    const ITEMS: [&str; MENU_ITEMS] = ["Recent Games", "Settings", "Reset", "Power Off"];

    let block_y = layout.menu_rows_y(MENU_ITEMS);
    for (index, item) in ITEMS.iter().enumerate() {
        let y = block_y + index as i32 * theme::MENU_ROW_HEIGHT;
        let row = Rect::new(
            layout.list.x,
            y,
            layout.list.w,
            theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET,
        );
        text.draw_centered(
            fb,
            TextStyle::List,
            layout.width / 2,
            row.y + (row.h - text.line_height(TextStyle::List)) / 2,
            item,
            if index == state.menu_sel {
                theme::SELECTED
            } else {
                theme::MUTED
            },
        );
    }
}

#[allow(dead_code)]
fn draw_toast(fb: &mut Framebuffer, text: &TextRenderer, message: &str, layout: &Layout) {
    let _ = (fb, text, message, layout);
    // Toasts deshabilitados temporalmente en todo el UI.
}

fn stroke_rect(fb: &mut Framebuffer, rect: Rect, color: Color) {
    if rect.is_empty() {
        return;
    }
    fb.fill_rect(Rect::new(rect.x, rect.y, rect.w, 1), color);
    fb.fill_rect(Rect::new(rect.x, rect.bottom() - 1, rect.w, 1), color);
    fb.fill_rect(Rect::new(rect.x, rect.y, 1, rect.h), color);
    fb.fill_rect(Rect::new(rect.right() - 1, rect.y, 1, rect.h), color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog_with_system(name: &str) -> Catalog {
        let mut catalog = Catalog::default();
        catalog.systems.push(start_core::System {
            name: name.into(),
            tag: "GBA".into(),
            dir: std::path::PathBuf::from(name),
            games: (0..2)
                .map(|index| start_core::Game {
                    name: format!("Game {index}"),
                    path: std::path::PathBuf::from(format!("game{index}.gba")),
                })
                .collect(),
        });
        catalog
    }

    fn draw(
        fb: &mut Framebuffer,
        text: &TextRenderer,
        state: &AppState,
        catalog: &Catalog,
        layout: &Layout,
    ) {
        render(
            fb,
            text,
            state,
            catalog,
            layout,
            &Backdrops::none(),
            None,
            false,
            Instant::now(),
        );
    }

    #[test]
    fn header_title_follows_the_current_view() {
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        assert_eq!(header_title(&state, &catalog), "SYSTEMS");
        state.route = Route::Games;
        assert_eq!(header_title(&state, &catalog), "Game Boy Advance");
        state.route = Route::Menu;
        assert_eq!(header_title(&state, &catalog), "START-UI");
        state.route = Route::Settings;
        assert_eq!(header_title(&state, &catalog), "SETTINGS");
        state.route = Route::About;
        assert_eq!(header_title(&state, &catalog), "ABOUT");
        state.route = Route::Clock;
        assert_eq!(header_title(&state, &catalog), "CLOCK");
    }

    #[test]
    fn header_count_is_a_bare_dim_number() {
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let mut count = StackBuf::<12>::new();
        header_count(&state, &catalog, &mut count);
        assert_eq!(count.as_str(), "1");

        // The games screen keeps its counter under the header, not in the title.
        state.route = Route::Games;
        let mut count = StackBuf::<12>::new();
        header_count(&state, &catalog, &mut count);
        assert_eq!(count.as_str(), "");

        state.route = Route::Systems;
        state.route = Route::Menu;
        let mut count = StackBuf::<12>::new();
        header_count(&state, &catalog, &mut count);
        assert_eq!(count.as_str(), "");
    }

    #[test]
    fn header_count_reflects_only_visible_systems_with_games() {
        // The scanner removes empty folders before building the catalog, so
        // only systems that actually have ROMs reach the header counter.
        let mut catalog = Catalog::default();
        for (name, games) in [("Game Boy Advance", 2), ("Nintendo", 1)] {
            let dir = std::path::PathBuf::from(name);
            catalog.systems.push(start_core::System {
                name: name.into(),
                tag: "TAG".into(),
                dir: dir.clone(),
                games: (0..games)
                    .map(|i| start_core::Game {
                        name: format!("Game {i}"),
                        path: dir.join(format!("game{i}.rom")),
                    })
                    .collect(),
            });
        }
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        let mut count = StackBuf::<12>::new();
        header_count(&state, &catalog, &mut count);
        assert_eq!(count.as_str(), "2", "empty folders must not reach the UI");
    }

    #[test]
    fn empty_catalog_draws_centered_no_games_found() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let message = "NO GAMES FOUND";
        let w = text.measure(TextStyle::Body, message);
        let h = text.line_height(TextStyle::Body);
        let x = (layout.width - w) / 2;
        let y = layout.list.y + layout.list.h / 2 - h / 2;
        let has_text = (y..y + h)
            .any(|py| (x..x + w).any(|px| fb.pixels()[(py * 720 + px) as usize] != Color::BLACK.0));
        assert!(
            has_text,
            "the empty Systems screen must show a centered message"
        );
    }

    #[test]
    fn all_headers_use_games_title_style() {
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        assert_eq!(header_styles(&state), (TextStyle::Title, TextStyle::Body));
        assert_eq!(header_gap(&state), HEADER_COUNT_GAP);

        let mut other = AppState::new(start_core::PlatformSnapshot::mock());
        other.route = Route::Games;
        assert_eq!(header_styles(&other), (TextStyle::Title, TextStyle::Body));
        assert_eq!(header_gap(&other), HEADER_COUNT_GAP);

        other.route = Route::Systems;
        other.route = Route::Menu;
        assert_eq!(header_styles(&other), (TextStyle::Title, TextStyle::Body));
        assert_eq!(header_gap(&other), HEADER_COUNT_GAP);
    }

    #[test]
    fn header_count_sits_beside_the_title_in_dim_gray() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let (title_style, count_style) = header_styles(&state);
        let count_w = text.measure(count_style, "1");
        let count_x = 16 + text.measure(title_style, "SYSTEMS") + header_gap(&state);
        let count_y = 8 + (text.line_height(title_style) - text.line_height(count_style)) / 2;
        let dim = theme::DIM.0;
        let has_dim = (count_x..count_x + count_w).any(|x| {
            (count_y..count_y + text.line_height(count_style))
                .any(|y| fb.pixels()[(y * 720 + x) as usize] == dim)
        });
        assert!(
            has_dim,
            "the count must be drawn in dim gray next to the 16 px title"
        );
    }

    #[test]
    fn battery_matches_the_reference_tab_on_a_straight_chamfered_body() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(background);
        let (x, y) = (100, 20);
        draw_battery(&mut fb, &text, x, y, Some(100), false);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let body_h = battery_body_height(&text);
        assert_eq!(
            body_h,
            text.line_height(TextStyle::Small) + 2 * GAMES_BADGE_PAD_Y
        );
        assert_eq!(body_h, 20, "same body height as the N GAMES counter");
        assert_eq!(body_h / GAMES_BADGE_BLOCK, 10);
        assert_eq!(BATTERY_BODY_WIDTH / GAMES_BADGE_BLOCK, 18);

        // Reference proportions: one frame-thick tab, four of ten cells tall,
        // centred on a straight left casing (no steps).
        assert_eq!(BATTERY_TERMINAL_WIDTH, GAMES_BADGE_BLOCK);
        assert_eq!(BATTERY_TERMINAL_HEIGHT / GAMES_BADGE_BLOCK, 4);
        let terminal_y = y + (body_h - BATTERY_TERMINAL_HEIGHT) / 2;
        assert_eq!(terminal_y - y, 6);
        assert_eq!(y + body_h - (terminal_y + BATTERY_TERMINAL_HEIGHT), 6);
        assert_eq!(px(x - 1, terminal_y + 4), theme::SELECTED.0);
        assert_eq!(px(x - 2, terminal_y), theme::SELECTED.0);
        assert_eq!(px(x - 1, terminal_y + 7), theme::SELECTED.0);
        let outline = Color::rgb(0, 0, 0).blend(background, 128).0;
        assert_eq!(px(x - 3, terminal_y + 4), outline);
        assert_eq!(px(x - 5, terminal_y + 4), background.0);
        assert_eq!(px(x - 1, terminal_y - TEXT_OUTLINE_PX), outline);
        assert_eq!(
            px(x - 1, terminal_y + BATTERY_TERMINAL_HEIGHT),
            outline
        );

        // The casing stays flush left above and below the tab, as in the PNG.
        assert_eq!(px(x + 1, y + 2), theme::SELECTED.0, "upper left casing");
        assert_eq!(px(x + 1, y + 16), theme::SELECTED.0, "lower left casing");
        assert_eq!(px(x + 3, y + 2), Color::BLACK.0, "inner gap");
        assert_eq!(px(x + 5, y + 4), theme::SELECTED.0, "inner well");
        assert_eq!(px(x - 2, y + 2), outline, "casing outline");
        assert_eq!(px(x - 4, y + 2), background.0, "no tab above the neck");
        assert_eq!(px(x - 5, y + 16), background.0, "no tab below the neck");

        // Right corners keep the single 2x2 chamfer and the 2 px silhouette.
        assert_eq!(px(x + 34, y), outline, "top-right chamfer");
        assert_eq!(px(x + 32, y), theme::SELECTED.0);
        assert_eq!(px(x + 34, y + 18), outline, "bottom-right chamfer");
        assert_eq!(px(x + 32, y + 18), theme::SELECTED.0);
        assert_eq!(px(x + 10, y - TEXT_OUTLINE_PX), outline);
        assert_eq!(px(x + 10, y - TEXT_OUTLINE_PX - 2), background.0);
        assert_eq!(px(x + BATTERY_BODY_WIDTH, y + 10), outline);
        assert_eq!(px(x + BATTERY_BODY_WIDTH + 2, y + 10), background.0);
    }

    #[test]
    fn battery_level_and_8px_negative_integer_live_inside_the_body() {
        let text = TextRenderer::embedded().unwrap();
        let x = 100;
        let y = 20;
        let body_h = battery_body_height(&text);
        assert_eq!(body_h, 20);
        assert_eq!(text.line_height(TextStyle::Small), 8);
        assert_eq!(text.measure(TextStyle::Small, "100"), 24);

        // Row 2 is clear of the 8 px glyphs: white frame, 2 px black gap,
        // then the level well. Row 7 holds the last filled cell of the level.
        let frame_x = x + 1;
        let gap_x = x + 3;
        let core_x = x + 5;
        let core_right = x + 30;
        let sample_y = y + 4;
        let right_y = y + 14;
        let px = |fb: &Framebuffer, x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let has_black_label = |fb: &Framebuffer, label: &str| {
            let w = text.measure(TextStyle::Small, label);
            let tx = x + (BATTERY_BODY_WIDTH - w) / 2;
            let ty = y + (body_h - text.line_height(TextStyle::Small)) / 2;
            (tx..tx + w).any(|xx| {
                (ty..ty + text.line_height(TextStyle::Small))
                    .any(|yy| px(fb, xx, yy) == Color::BLACK.0)
            })
        };

        let mut full = Framebuffer::new(720, 480);
        full.clear(Color::BLACK);
        draw_battery(&mut full, &text, x, y, Some(100), false);
        assert_eq!(px(&full, frame_x, sample_y), theme::SELECTED.0);
        assert_eq!(px(&full, gap_x, sample_y), Color::BLACK.0);
        assert_eq!(px(&full, core_x, sample_y), theme::SELECTED.0);
        assert_eq!(px(&full, core_right, right_y), theme::SELECTED.0);
        assert!(has_black_label(&full, "100"), "100 must be black on white");

        let mut partial = Framebuffer::new(720, 480);
        partial.clear(Color::BLACK);
        draw_battery(&mut partial, &text, x, y, Some(95), false);
        assert_eq!(px(&partial, core_x, sample_y), theme::SELECTED.0);
        assert_eq!(px(&partial, core_right, right_y), theme::DIM.0);
        assert!(has_black_label(&partial, "95"));

        let mut low = Framebuffer::new(720, 480);
        low.clear(Color::BLACK);
        draw_battery(&mut low, &text, x, y, Some(10), false);
        assert_eq!(px(&low, core_x, sample_y), BATTERY_LOW.0);
        assert_eq!(px(&low, core_right, right_y), theme::DIM.0);

        let mut charging = Framebuffer::new(720, 480);
        charging.clear(Color::BLACK);
        draw_battery(&mut charging, &text, x, y, Some(100), true);
        assert_eq!(px(&charging, core_x, sample_y), BATTERY_CHARGING.0);
        assert!(has_black_label(&charging, "100"));

        let mut unknown = Framebuffer::new(720, 480);
        unknown.clear(Color::BLACK);
        draw_battery(&mut unknown, &text, x, y, None, false);
        assert_eq!(px(&unknown, core_x, sample_y), theme::DIM.0);
        assert_eq!(px(&unknown, core_right, right_y), theme::DIM.0);
        assert!(has_black_label(&unknown, "--"));
    }

    #[test]
    fn header_puts_the_white_clock_before_the_battery_with_no_outside_percentage() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let right = layout.width - 16;
        let body_x = right - TEXT_OUTLINE_PX - BATTERY_BODY_WIDTH;
        let cluster_left = body_x - BATTERY_TERMINAL_WIDTH - TEXT_OUTLINE_PX;
        assert_eq!(cluster_left, right - battery_cluster_width());
        assert!((10..=12).contains(&CLOCK_BATTERY_GAP));

        let time = format!("{:02}:{:02}", state.status.hour, state.status.minute);
        let time_w = text.measure(TextStyle::Body, &time);
        let time_x = cluster_left - CLOCK_BATTERY_GAP - time_w;
        let has_white_clock = (time_x..time_x + time_w).any(|xx| {
            (8..8 + text.line_height(TextStyle::Body)).any(|yy| px(xx, yy) == theme::SELECTED.0)
        });
        assert!(has_white_clock, "the clock must be pure white");
        let has_old_gray = (time_x..time_x + time_w).any(|xx| {
            (8..8 + text.line_height(TextStyle::Body)).any(|yy| px(xx, yy) == theme::FG.0)
        });
        assert!(!has_old_gray, "the old gray clock must be gone");

        let body_h = battery_body_height(&text);
        let body_y = 8 + (text.line_height(TextStyle::Body) - body_h) / 2;
        assert_eq!(
            px(body_x + 10, body_y + 1),
            theme::SELECTED.0,
            "the stepped battery body reaches the standard right margin"
        );
        for xx in (cluster_left - 8)..cluster_left {
            for yy in 0..(body_y + body_h) {
                assert_eq!(px(xx, yy), Color::BLACK.0, "keep the gap clean");
            }
        }
        for xx in right..layout.width {
            for yy in 0..(body_y + body_h + TEXT_OUTLINE_PX) {
                assert_eq!(px(xx, yy), Color::BLACK.0, "no percentage outside");
            }
        }
    }

    #[test]
    fn systems_rows_have_no_game_count() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        // No subtitle row under the header.
        for y in 56..70 {
            for x in 16..704 {
                assert_eq!(fb.pixels()[(y * 720 + x) as usize], Color::BLACK.0);
            }
        }
        // No per-row count on the right of the selected system row.
        let row_y = layout.systems_rows_y(1);
        for y in row_y..(row_y + theme::ROW_HEIGHT - 2 * theme::ROW_INSET) {
            for x in 660..700 {
                assert_eq!(
                    fb.pixels()[(y * 720 + x) as usize],
                    Color::BLACK.0,
                    "system rows must not show a game count"
                );
            }
        }
    }

    #[test]
    fn systems_names_are_32px_and_centered() {
        let text = TextRenderer::embedded().unwrap();
        let name = "Game Boy Advance";
        let catalog = catalog_with_system(name);
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        assert_eq!(text.measure(TextStyle::Display, "M"), 32);
        let expected_x = (720 - text.measure(TextStyle::Display, name)) / 2;
        let row_y = layout.systems_rows_y(1);
        let row_h = theme::ROW_HEIGHT - 2 * theme::ROW_INSET;
        let text_y = row_y + (row_h - text.line_height(TextStyle::Display)) / 2;
        assert!(
            row_y > layout.list.y,
            "a single row must be vertically centred"
        );

        let white = theme::SELECTED.0;
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_y = i32::MAX;
        let mut max_y = i32::MIN;
        for y in row_y..(row_y + row_h) {
            for x in 0..720 {
                if fb.pixels()[(y * 720 + x) as usize] == white {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!(min_x != i32::MAX, "selected system name must be drawn");
        assert!(
            (min_x - expected_x).abs() <= 4,
            "name must start near the centred x={expected_x}, got {min_x}"
        );
        assert!(
            min_y >= text_y && max_y < text_y + text.line_height(TextStyle::Display),
            "glyphs must be centred inside the 32 px row"
        );
        let mid = (min_x + max_x) / 2;
        assert!((mid - 360).abs() <= 8, "name must be centred on screen");
    }

    #[test]
    fn games_names_stay_left_aligned_at_16px() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let x = layout.list.x + theme::ROW_TEXT_PAD;
        let y = layout.list.y
            + (theme::GAME_ROW_HEIGHT - 2 * theme::ROW_INSET - text.line_height(TextStyle::Body))
                / 2;
        let white = theme::SELECTED.0;
        let has_white = (y..y + text.line_height(TextStyle::Body))
            .any(|py| (x..x + 96).any(|px| fb.pixels()[(py * 720 + px) as usize] == white));
        assert!(
            has_white,
            "game names keep the original left-aligned 16 px rows"
        );
        assert_eq!(text.measure(TextStyle::Body, "M"), 16);
    }

    #[test]
    fn games_counter_is_right_aligned_below_the_header() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let label = "2 GAMES";
        let text_w = text.measure(TextStyle::Counter, label);
        let capsule_w = text_w + 2 * GAMES_BADGE_PAD_X;
        let capsule_h = text.line_height(TextStyle::Counter) + 2 * GAMES_BADGE_PAD_Y;
        let right = layout.width - theme::PAD;
        let left = right - capsule_w;
        let top = layout.header.h + theme::PAD + 2 - GAMES_BADGE_PAD_Y;
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        assert_eq!(GAMES_BADGE_PAD_X, 10);
        assert_eq!(GAMES_BADGE_PAD_Y, 6);
        assert_eq!(GAMES_BADGE_BLOCK, 2);

        // Relleno semitransparente oscuro para legibilidad.
        let fill = Color::BLACK.blend(Color::BLACK, 160).0;
        assert_eq!(px(left, top + capsule_h / 2), fill);
        assert_eq!(px(right - 1, top + capsule_h / 2), fill);

        // El texto usa el color de etiquetas de medallones.
        let has_label = (left + GAMES_BADGE_PAD_X..left + GAMES_BADGE_PAD_X + text_w).any(|x| {
            (top + GAMES_BADGE_PAD_Y..top + GAMES_BADGE_PAD_Y + text.line_height(TextStyle::Counter))
                .any(|y| px(x, y) == theme::BADGE_LABEL.0)
        });
        assert!(has_label, "games counter text must use badge label color");
        let has_white =
            (left..right).any(|x| (top..top + capsule_h).any(|y| px(x, y) == theme::SELECTED.0));
        assert!(!has_white, "the old white counter must be gone");
    }

    #[test]
    fn games_counter_label_is_a_rectangle_with_one_block_chamfers() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let label = "2 GAMES";
        let pad = GAMES_BADGE_PAD_Y;
        let raw_w = text.measure(TextStyle::Counter, label) + 2 * pad;
        let raw_h = text.line_height(TextStyle::Counter) + 2 * pad;
        let w = (raw_w + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
        let h = (raw_h + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
        let right = 100;
        let x = right - w;
        let y = 40;
        let mut fb = Framebuffer::new(200, 100);
        fb.clear(background);
        draw_games_counter(&mut fb, &text, right, y, label);
        let px = |x: i32, y: i32| fb.pixels()[(y * 200 + x) as usize];
        let mid = y + h / 2;
        let bottom = y + h - GAMES_BADGE_BLOCK;
        let fill = Color::BLACK.blend(background, 160).0;
        let outline = Color::rgb(0, 0, 0).blend(background, 128).0;

        // Top edge: exactly one 2x2 corner block is cut; the next row is full.
        assert_eq!(px(x + GAMES_BADGE_BLOCK, y), fill);
        assert_eq!(px(x, y), outline);
        assert_eq!(px(x + GAMES_BADGE_BLOCK, y - 2), outline);
        assert_eq!(px(x + GAMES_BADGE_BLOCK, y - 4), background.0);
        assert_eq!(px(x, y + GAMES_BADGE_BLOCK), fill);
        assert_eq!(px(right - 4, y), fill);
        assert_eq!(px(right - 2, y), outline);

        // Middle rows are a clean rectangle with outline on each side.
        assert_eq!(px(x, mid), fill);
        assert_eq!(px(x - 2, mid), outline);
        assert_eq!(px(x - 4, mid), background.0);
        assert_eq!(px(right - 1, mid), fill);
        assert_eq!(px(right + 1, mid), outline);
        assert_eq!(px(right + 3, mid), background.0);

        // Bottom edge mirrors the top: one block, not a stepped oval.
        assert_eq!(px(x + GAMES_BADGE_BLOCK, bottom), fill);
        assert_eq!(px(x, bottom), outline);
        assert_eq!(px(right - 4, bottom), fill);
        assert_eq!(px(right - 2, bottom), outline);
    }

    #[test]
    fn long_header_title_is_clipped_before_the_status() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system(
            "Game Boy Advance with an extremely long system name that must be clipped",
        );
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let status = status_left_x(&text, layout.width, state.status.wifi == Some(true));
        assert!(
            status > 16,
            "the status cluster must leave room for a title"
        );
        for y in 8..32 {
            for x in (status - 4)..status {
                assert_eq!(
                    fb.pixels()[(y * 720 + x) as usize],
                    Color::BLACK.0,
                    "the title must not reach the clock/battery area"
                );
            }
        }
    }

    #[test]
    fn footer_hints_show_active_buttons_in_global_order_and_fit() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let available = 720 - 32;
        let cases = [
            (Route::Systems, false),
            (Route::Games, false),
            (Route::RecentGames, false),
            (Route::Settings, false),
            (Route::About, false),
            (Route::Clock, false),
            (Route::Menu, false),
        ];
        for (route, select_held) in cases {
            state.route = route;
            let mut buf = [Hint { key: "", action: "" }; 5];
            let hints = footer_hints(&state, &catalog, select_held, &mut buf);
            let mut ordered: Vec<Hint> = hints.to_vec();
            ordered.sort_by_key(|h| match h.key { "M"=>0,"Y"=>1,"X"=>2,"B"=>3,"A"=>4,_=>99 });
            assert_eq!(ordered.as_slice(), hints, "hints must follow global M,Y,X,B,A order for {route:?}");
            for hint in hints {
                assert!(matches!(hint.key, "A"|"B"|"X"|"Y"|"M"));
                assert!(!hint.action.contains("D-PAD") && !hint.action.contains("NAV"), "redundant label in footer hint {hint:?}");
            }
            let width = footer_width(&text, hints);
            assert!(width <= available, "footer hints {hints:?} are {width}px, only {available}px available");
        }
    }

    #[test]
    fn footer_hints_follow_the_active_view() {
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let mut buf = [Hint { key: "", action: "" }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint { key: "M", action: "MENU" },
                Hint { key: "A", action: "OPEN" },
            ]
        );
        state.route = Route::Games;
        let mut buf = [Hint { key: "", action: "" }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint { key: "M", action: "MENU" },
                Hint { key: "B", action: "BACK" },
                Hint { key: "A", action: "LAUNCH" },
            ]
        );
        state.route = Route::Settings;
        let mut buf = [Hint { key: "", action: "" }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint { key: "B", action: "BACK" },
                Hint { key: "A", action: "SELECT" },
            ]
        );
        state.route = Route::About;
        let mut buf = [Hint { key: "", action: "" }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[Hint { key: "B", action: "BACK" }]
        );
        state.route = Route::Clock;
        let mut buf = [Hint { key: "", action: "" }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint { key: "B", action: "BACK" },
                Hint { key: "A", action: "SAVE" },
            ]
        );
        state.route = Route::Menu;
        let mut buf = [Hint { key: "", action: "" }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint { key: "B", action: "BACK" },
                Hint { key: "A", action: "SELECT" },
            ]
        );
    }

    #[test]
    fn key_badge_matches_the_exact_12x12_matrix() {
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_key_badge(&mut fb, 100, 100);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        for (row, line) in KEY_BADGE.iter().enumerate() {
            for (col, ch) in line.bytes().enumerate() {
                let expected = if ch == b'#' {
                    Color::rgb(255, 255, 255).0
                } else {
                    Color::BLACK.0
                };
                for dy in 0..BADGE_SCALE {
                    for dx in 0..BADGE_SCALE {
                        assert_eq!(
                            px(
                                100 + col as i32 * BADGE_SCALE + dx,
                                100 + row as i32 * BADGE_SCALE + dy
                            ),
                            expected,
                            "badge cell {col},{row}"
                        );
                    }
                }
            }
        }
        assert_eq!(BADGE_DIAMETER, 36);

        let background = Color::rgb(40, 40, 40);
        let mut outlined = Framebuffer::new(720, 480);
        outlined.clear(background);
        draw_key_badge(&mut outlined, 100, 100);
        let opx = |x: i32, y: i32| outlined.pixels()[(y * 720 + x) as usize];
        let outline = Color::rgb(0, 0, 0).blend(background, 128).0;
        let fill = Color::rgb(255, 255, 255).0;
        assert_eq!(opx(112, 100), fill, "top cell is pure white");
        assert_eq!(opx(109, 100), outline, "3 px stepped outline");
        assert_eq!(
            opx(100, 100),
            background.0,
            "outline stops outside the circle"
        );
        assert_eq!(opx(100, 112), fill, "middle cell is pure white");
        assert_eq!(opx(97, 112), outline);
        assert_eq!(opx(96, 112), background.0);
    }

    #[test]
    fn footer_badges_are_36px_with_ink_centered_keys() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let mut buf = [Hint { key: "", action: "" }; 5];
        let hints = footer_hints(&state, &catalog, false, &mut buf);
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let label_y = badge_y + (BADGE_DIAMETER - text.line_height(TextStyle::Body)) / 2;
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        assert_eq!(BADGE_DIAMETER, 36);
        assert_eq!(BADGE_SCALE, 3);
        assert_eq!(text.measure(TextStyle::Body, "A"), 16);
        assert_eq!(
            label_y - badge_y,
            10,
            "16 px label centred in the 36 px badge"
        );
        assert_eq!(layout.height - (badge_y + BADGE_DIAMETER), 8);
        let mut x = layout.width - 16 - footer_width(&text, hints);
        for hint in hints {
            let ch = hint.key.chars().next().unwrap();
            let ink = text.glyph_ink(TextStyle::Badge, ch);
            assert!(ink.width > 0 && ink.height > 0);
            assert!(ink.width < BADGE_DIAMETER && ink.height < BADGE_DIAMETER);

            // Centrado por ink visible + nudge fino: base +1px derecha, X/Y -1px.
            let black: Vec<(i32, i32)> = (x..x + BADGE_DIAMETER)
                .flat_map(|px_x| (badge_y..badge_y + BADGE_DIAMETER).map(move |px_y| (px_x, px_y)))
                .filter(|&(px_x, px_y)| px(px_x, px_y) == Color::BLACK.0)
                .collect();
            assert!(!black.is_empty(), "{} letter must be drawn", hint.key);

            let label_x = x + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
            let label_w = text.measure(TextStyle::Body, hint.action);
            let label_color = (label_x..label_x + label_w).any(|px_x| {
                (label_y..label_y + text.line_height(TextStyle::Body))
                    .any(|py| px(px_x, py) == theme::BADGE_LABEL.0)
            });
            assert!(label_color, "{} label must use badge label color at 16 px", hint.action);

            x = label_x + label_w + HINT_GROUP_GAP;
        }
        // Last label finishes exactly at the right margin.
        assert_eq!(x - HINT_GROUP_GAP, layout.width - 16);
    }

    #[test]
    fn rows_center_glyphs_for_both_list_sizes() {
        let text = TextRenderer::embedded().unwrap();
        for (row_height, style, size) in [
            (theme::ROW_HEIGHT, TextStyle::Display, 32),
            (theme::GAME_ROW_HEIGHT, TextStyle::Body, 16),
        ] {
            let row_h = row_height - 2 * theme::ROW_INSET;
            let glyph_h = text.line_height(style);
            assert_eq!(glyph_h, size);
            assert_eq!(
                (row_h - glyph_h) % 2,
                0,
                "glyphs must center on the pixel grid"
            );
            assert!(row_h >= glyph_h);
        }
    }

    #[test]
    fn selection_uses_only_pure_white_text() {
        assert_eq!(theme::SELECTED, Color::rgb(255, 255, 255));
        assert_eq!(theme::MUTED, Color::MUTED);
    }

    #[test]
    fn menu_is_a_full_screen_centered_list_without_a_panel() {
        const ITEMS: [&str; MENU_ITEMS] = ["Recent Games", "Settings", "Reset", "Power Off"];
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        state.route = Route::Menu;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        assert_eq!(header_title(&state, &catalog), "START-UI");
        assert_eq!(header_styles(&state), (TextStyle::Title, TextStyle::Body));

        // The old floating panel is gone in every colour it used.
        let panel_colors = [
            Color::rgb(9, 9, 9).0,
            Color::rgb(4, 4, 4).0,
            theme::BORDER.0,
        ];
        assert!(fb
            .pixels()
            .iter()
            .all(|pixel| !panel_colors.contains(pixel)));

        // The header says START-UI, not the game list's system name.
        let menu_w = text.measure(TextStyle::Title, "START-UI");
        let system_w = text.measure(TextStyle::Title, "Game Boy Advance");
        assert!(
            (16 + menu_w + 8..16 + system_w).all(|x| (8..8 + text.line_height(TextStyle::Title)).all(|y| px(x, y) != theme::HEADER.0)),
            "the previous screen's header title must not be drawn"
        );

        // The four options are centred in 24 px type inside 48 px rows, with
        // white only on the selection and no fill or accent bar at the edge.
        assert_eq!(text.measure(TextStyle::Title, "M"), 24);
        assert_eq!(
            text.measure(TextStyle::Display, "M"),
            32,
            "the Systems list must stay at 32 px"
        );
        assert_eq!(
            text.measure(TextStyle::Body, "M"),
            16,
            "Games and Settings must stay at 16 px"
        );
        let block_y = layout.menu_rows_y(ITEMS.len());
        for (index, item) in ITEMS.iter().enumerate() {
            let row_y = block_y + index as i32 * theme::MENU_ROW_HEIGHT;
            let row_h = theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET;
            let text_y = row_y + (row_h - text.line_height(TextStyle::Title)) / 2;
            let left = layout.width / 2 - text.measure(TextStyle::Title, item) / 2;
            let expected = if index == state.menu_sel {
                theme::SELECTED.0
            } else {
                theme::MUTED.0
            };
            let has_color = (left..left + text.measure(TextStyle::Title, item)).any(|x| {
                (text_y..text_y + text.line_height(TextStyle::Title)).any(|y| px(x, y) == expected)
            });
            assert!(has_color, "{item} must be a centred 24 px option");
            assert_eq!(
                px(layout.list.x, row_y),
                Color::BLACK.0,
                "menu rows have no fill or accent bar"
            );
        }

        // The game list underneath is not drawn at all.
        let game_x = layout.list.x + theme::ROW_TEXT_PAD;
        let game_y = layout.list.y
            + (theme::GAME_ROW_HEIGHT - 2 * theme::ROW_INSET - text.line_height(TextStyle::Body))
                / 2;
        let game_w = text.measure(TextStyle::Body, "Game 0");
        assert!(
            (game_x..game_x + game_w)
                .flat_map(|x| {
                    (game_y..game_y + text.line_height(TextStyle::Body)).map(move |y| px(x, y))
                })
                .all(|pixel| pixel != theme::SELECTED.0 && pixel != theme::MUTED.0),
            "the menu must not draw the game list behind it"
        );

        let mut buf = [Hint { key: "", action: "" }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint { key: "B", action: "BACK" },
                Hint { key: "A", action: "SELECT" },
            ]
        );
    }
}
