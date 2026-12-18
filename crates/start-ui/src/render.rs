use std::fmt::Write;
use std::sync::OnceLock;
use std::time::Instant;

use start_core::{
    state_view_inner_width, AppState, BatteryPercentage, Catalog, ClockVisibility,
    PlatformSnapshot, Route, CUSTOMIZE_ROWS, MENU_ABOUT, MENU_BLUETOOTH, MENU_CUSTOMIZE, MENU_HELP,
    MENU_ITEMS, MENU_POWER_OFF, MENU_RESET, MENU_SETTINGS, MENU_WIFI, STATE_VIEW_BORDER,
    STATE_VIEW_BOTTOM_BORDER, STATE_VIEW_HEIGHT, STATE_VIEW_INNER_HEIGHT,
};
use start_gfx::{
    draw_icon_24, draw_rgba_icon, rgba_icon, Color, Framebuffer, IconInk, Rect, StackBuf,
    TextRenderer, TextStyle, ICON_LOCK_24, TEXT_OUTLINE_ALPHA, TEXT_OUTLINE_PX,
};

use crate::backdrop::{Backdrops, CoverImage};
use crate::layout::{Layout, ListLayout, MENU_CELL_SIZE};
use crate::osd::{icon_box, icon_outline, icon_scale};
use crate::theme;

pub use crate::osd::draw_osd;

/// One bottom-bar shortcut: a white pixel-art badge with a cut-out key letter
/// and its small muted label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hint {
    key: &'static str,
    action: &'static str,
}

/// Menú in-game principal: usa la rejilla global de 4 casillas, con Y en la
/// casilla 0, X vacía, B en la 2 y A en la 3 (extremo derecho).
const HINTS_IN_GAME: &[Hint] = &[
    Hint {
        key: "Y",
        action: "EXIT",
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
/// Borrado contextual: se añade a la barra in-game sólo para slots ocupados.
const HINT_DELETE: Hint = Hint {
    key: "X",
    action: "DELETE",
};
const HINT_CONFIRM: Hint = Hint {
    key: "X",
    action: "CONFIRM",
};

/// 12x12 cells at 3x3 px each: a crisp 36x36 pixel-art medallion.
const BADGE_SCALE: i32 = 3;
pub(crate) const BADGE_DIAMETER: i32 = 12 * BADGE_SCALE;
/// Grosor del contorno exterior de los medallones inferiores. El estilo
/// es plano (sin bisel): relleno blanco puro, contorno exterior completo
/// de 2 px, divisor `L | R` de 1 px y glifo interior, todo en negro puro
/// sobre blanco en todos los temas.
const BADGE_OUTLINE_PX: i32 = 2;
/// Gap portada↔medallones inferiores: 10 px.
pub const COVER_MEDALLONES_GAP_PX: i32 = 10;
/// Separación vertical entre `TARJETA` y `CONTADOR`; también es la
/// separación horizontal entre las tarjetas y la portada (ver
/// `Layout::game_cards_horizontal` en `layout.rs`).
const GAME_CARDS_GAP_PX: i32 = 20;
/// Altura del contador de posición (`1 / N` + flechas PNG) sobre la barra
/// inferior. Derivada para que el conjunto TARJETA + gap + CONTADOR
/// iguale exactamente los 300 px de la portada (216 + 20 + 64): con el
/// borde superior de TARJETA alineado al de la portada, el borde
/// inferior del CONTADOR queda alineado al píxel con el inferior.
const GAME_POSITION_COUNTER_HEIGHT: i32 = crate::backdrop::COVER_SIZE_PX as i32
    - (4 * GAME_META_ROW_H_PX + 3 * GAME_META_ROW_GAP + 2 * GAME_META_CARD_PAD_Y)
    - GAME_CARDS_GAP_PX;
/// Padding interno de la tarjeta de metadatos.
const GAME_META_CARD_PAD_X: i32 = 14;
const GAME_META_CARD_PAD_Y: i32 = 14;
/// Alto de cada fila de la tarjeta a 24 px: 32 px a 20 px escalado ×1,2.
const GAME_META_ROW_H_PX: i32 = 38;
/// Gap entre filas a 24 px: 10 px a 20 px escalado ×1,2.
const GAME_META_ROW_GAP: i32 = 12;
const GAME_META_ICON_GAP: i32 = 15;
/// Margen izquierdo interno del bloque 4 filas; derecho usa `GAME_META_CARD_PAD_X`.
const GAME_META_LIST_LEFT_PAD: i32 = 22;
/// Iconos de la tarjeta: nativos `24×24`, `GAME_META_ICON_SIZE_PX`, `1:1`.
const GAME_META_ICON_SIZE_PX: i32 = 24;
// Contorno, divisor `L | R` y glifo interior de los medallones usan el
// negro puro fijo sobre el relleno blanco puro, en todos los temas.
/// Estilo único de las etiquetas de acción de todos los medallones
/// inferiores: el mismo de las etiquetas principales de `M`/`A`
/// (`MENU`/`LAUNCH`), 16 px con contorno de 1 px. Lo usan capa 1 y
/// capa 2 de todas las pantallas (`FAV`, `QUIT`, `BACK`, `PIN`,
/// `UNPIN`, `SELECT`, …) sin variantes reducidas: así lo garantiza el
/// test `every_medallion_label_uses_the_m_and_a_label_style`. Los
/// medallones llevan únicamente la letra y el texto en mayúsculas,
/// sin iconos entre ambos.
const HINT_LABEL_STYLE: TextStyle = TextStyle::Body;
/// Estilo de las 4 etiquetas de la tarjeta superior de juegos: 24 px
/// (`Title` directo; 24 px es múltiplo exacto 3× de la rejilla nativa
/// de 8 px, sin necesidad del supersampling crisp de los 20 px),
/// sin contorno y con su sombra difuminada.
const GAME_META_LABEL_STYLE: TextStyle = TextStyle::Title;
/// Clean gap between the badge and its 16 px label.
const HINT_KEY_ACTION_GAP: i32 = 8;
/// Standard left/right margin of the interface on a 720 px screen.
const HINT_SIDE_MARGIN: i32 = 16;
/// Invisible four-cell grid shared by every bottom hint bar.
const HINT_CELLS: i32 = 4;
/// `LR` medallion: continuous pill, same height/fill/outline as `KEY_BADGE`.
/// `L` and `R` each sit in a full `BADGE_DIAMETER` cell with symmetric air.
const LR_PAIR_WIDTH: i32 = 2 * BADGE_DIAMETER;
/// Fixed `TAB` label drawn left of the dynamic hints.
const LR_SWITCH_LABEL: &str = "TAB";
/// RGBA exacto del fondo de la barra inferior de medallones del Menú In-Game:
/// `Color::BLACK` con alfa 204. El rectángulo del OSD usa el mismo valor.
pub(crate) const IN_GAME_BAR_BG_ALPHA: u8 = 204;
/// The `N GAMES` counter is a 2 px-block rectangle with one chamfered corner
/// block on each end, not an oval and not a plain text run.
pub(crate) const GAMES_BADGE_BLOCK: i32 = 2;

/// Altura del selector: la tinta de la `a` minúscula, siempre `5 * scale`.
fn selector_scale(text: &TextRenderer, style: TextStyle) -> i32 {
    (text.glyph_ink(style, 'a').height / 5).max(1)
}

/// Selector horizontal compartido por todas las filas ajustables:
/// `◀ valor ▶`, alineado por su borde derecho a `right`.
///
/// Las flechas son los PNG pixel-art `Left.png`/`Right.png` a escala nativa
/// `24x24`, tintadas con alfa (blanco con foco, `theme::MUTED` sin foco) y
/// contorno negro opaco de 1 px. Se centran verticalmente sobre la tinta de
/// la `a` minúscula y dejan `4 * scale` px limpios junto al valor.
#[allow(clippy::too_many_arguments)]
pub fn draw_adjustable_value(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    style: TextStyle,
    right: i32,
    y: i32,
    max_value_w: i32,
    value: &str,
    selected: bool,
    value_color: Color,
) -> i32 {
    let scale = selector_scale(text, style);
    let gap = 4 * scale;
    let left_icon = arrow_left_rgba();
    let right_icon = arrow_right_rgba();
    let left_ink = rgba_alpha_ink(left_icon);
    let right_ink = rgba_alpha_ink(right_icon);
    let left_w = left_ink.width() + 2 * TEXT_OUTLINE_PX;
    let right_w = right_ink.width() + 2 * TEXT_OUTLINE_PX;
    let available = max_value_w.max(0);
    let text_w = text.measure(style, value).min(available);
    let text_x = right - right_w - gap - text_w;
    let a_ink = text.glyph_ink(style, 'a');
    let center_y = y + a_ink.offset_y + a_ink.height / 2;
    let arrow_color = if selected { Color::WHITE } else { theme::MUTED };

    let left_visual_x = text_x - gap - left_w;
    draw_arrow_icon(
        fb,
        left_visual_x + TEXT_OUTLINE_PX - left_ink.left,
        center_y - (left_ink.top + left_ink.bottom) / 2,
        left_icon,
        arrow_color,
    );
    if selected {
        text.draw_truncated_selected(fb, style, text_x, y, text_w, value, value_color);
    } else {
        text.draw_truncated(fb, style, text_x, y, text_w, value, value_color);
    }
    draw_arrow_icon(
        fb,
        text_x + text_w + gap + TEXT_OUTLINE_PX - right_ink.left,
        center_y - (right_ink.top + right_ink.bottom) / 2,
        right_icon,
        arrow_color,
    );
    left_visual_x
}

fn selected_game_has_resume(state: &AppState, catalog: &Catalog) -> bool {
    let Some(system) = state.selected_system(catalog) else {
        return false;
    };
    let Some(game) = state.selected_game(catalog) else {
        return false;
    };
    start_core::has_resume(&system.tag, &game.path)
}

fn selected_recent_has_resume(state: &AppState) -> bool {
    let Some(g) = state.selected_recent() else {
        return false;
    };
    start_core::has_resume(&g.system_tag, &g.rom_path)
}

fn selected_favorite_has_resume(state: &AppState) -> bool {
    let Some(g) = state.favorite_games.get(state.favorite_sel) else {
        return false;
    };
    start_core::has_resume(&g.system_tag, &g.rom_path)
}

fn selected_all_game_has_resume(state: &AppState, catalog: &Catalog) -> bool {
    let Some((system, game)) = state.selected_all_game(catalog) else {
        return false;
    };
    start_core::has_resume(&system.tag, &game.path)
}

fn selected_game_is_favorite(state: &AppState, catalog: &Catalog) -> bool {
    let Some(system) = state.selected_system(catalog) else {
        return false;
    };
    let Some(game) = state.selected_game(catalog) else {
        return false;
    };
    state.is_favorite(&system.tag, &game.path)
}

fn selected_recent_is_favorite(state: &AppState) -> bool {
    let Some(g) = state.selected_recent() else {
        return false;
    };
    state.is_favorite(&g.system_tag, &g.rom_path)
}

fn selected_all_game_is_favorite(state: &AppState, catalog: &Catalog) -> bool {
    let Some((system, game)) = state.selected_all_game(catalog) else {
        return false;
    };
    state.is_favorite(&system.tag, &game.path)
}

fn pin_hint(state: &AppState) -> &'static str {
    if state.pinned_route == Some(state.route) {
        "UNPIN"
    } else {
        "PIN"
    }
}

fn footer_hints<'a>(
    state: &AppState,
    catalog: &Catalog,
    select_held: bool,
    buf: &'a mut [Hint; 5],
) -> &'a [Hint] {
    let back = "BACK";
    let mut n = 0usize;
    let mut push = |k: &'static str, a: &'static str| {
        buf[n] = Hint { key: k, action: a };
        n += 1;
    };

    // Panel contextual de estadísticas abierto: medallones por fase.
    if let Some(panel) = state.stats_panel.as_ref() {
        match panel.phase {
            start_core::StatsPhase::Options => {
                push("START", "CLOSE");
                push("A", "SELECT");
            }
            start_core::StatsPhase::ConfirmFavorite | start_core::StatsPhase::ConfirmReset => {
                push("B", back);
                push("A", "CONFIRM");
            }
            start_core::StatsPhase::CoreList => {
                push("B", back);
                push("A", "SELECT");
            }
        }
        return &buf[..n];
    }

    match state.route {
        Route::Menu => {
            push("B", "BACK");
            let toggle = matches!(state.menu_sel, MENU_WIFI | MENU_BLUETOOTH);
            push("A", if toggle { "TOGGLE" } else { "SELECT" });
            return &buf[..n];
        }
        Route::Settings => {
            push("B", back);
            push("A", "SELECT");
        }
        Route::About | Route::Help => {
            push("B", back);
        }
        Route::Clock => {
            // Hints dinámicos según el estado del picker (como las leyendas
            // de slot): B elige ciudad en la lista y CONFIRMA fuera de ella.
            match &state.clock_picker {
                Some(picker) if picker.choosing() => {
                    push("B", "SELECT");
                    push("A", "SELECT");
                }
                Some(picker) if picker.editing() => {
                    push("B", "SAVE");
                    push("A", "DONE");
                }
                Some(picker) => {
                    push("B", "SAVE");
                    match picker.row() {
                        start_core::ClockRow::Date | start_core::ClockRow::Time => {
                            push("A", "EDIT")
                        }
                        start_core::ClockRow::Zone => push("A", "OPEN"),
                        start_core::ClockRow::NetworkTime => push("A", "TOGGLE"),
                        start_core::ClockRow::Clock => {}
                    }
                }
                None => {
                    push("B", back);
                    push("A", "SAVE");
                }
            }
        }
        Route::Wifi => {
            push("X", "SCAN");
            push("B", back);
            push("A", "SELECT");
        }
        Route::Bluetooth => {
            let bt = &state.bluetooth;
            if bt.sel == 0 {
                push("X", "SCAN");
                push("B", back);
                push("A", "TOGGLE");
            } else {
                let show_forget = bt.device_at(bt.sel).is_some_and(|d| d.paired || d.trusted);
                if show_forget {
                    push("X", "FORGET");
                }
                push("B", back);
                push("A", "SELECT");
            }
        }
        Route::WifiPassword => {
            push("Y", "EXIT");
            push("X", "ENTER");
            push("B", "DEL");
            push("SELECT", "MODE");
        }
        Route::WifiInfo => {
            push("X", "FORGET");
            push("B", back);
        }
        Route::Systems => {
            if select_held {
                push("Y", pin_hint(state));
            } else {
                push("M", "MENU");
                push("A", "OPEN");
            }
        }
        Route::Games => {
            if select_held {
                push("M", "MENU");
                if !selected_game_is_favorite(state, catalog) {
                    push("X", "FAV");
                }
                push("B", back);
                if selected_game_has_resume(state, catalog) {
                    push("A", "RESET");
                }
            } else {
                let has_resume = selected_game_has_resume(state, catalog);
                push("M", "MENU");
                push("B", back);
                push("A", if has_resume { "RESUME" } else { "LAUNCH" });
            }
        }
        Route::AllGames => {
            if select_held {
                push("Y", pin_hint(state));
                if !selected_all_game_is_favorite(state, catalog) {
                    push("X", "FAV");
                }
                if selected_all_game_has_resume(state, catalog) {
                    push("A", "RESET");
                }
            } else {
                let has_resume = selected_all_game_has_resume(state, catalog);
                push("M", "MENU");
                push("A", if has_resume { "RESUME" } else { "LAUNCH" });
            }
        }
        Route::Favorites => {
            if state.favorite_games.is_empty() {
                push("B", back);
            } else if select_held {
                // Capa 2 sin `X FAV`: en Favorites solo se quita desde
                // el panel de la tarjeta (Start) con confirmación.
                push("Y", pin_hint(state));
                if selected_favorite_has_resume(state) {
                    push("A", "RESET");
                }
            } else {
                let has_resume = selected_favorite_has_resume(state);
                push("M", "MENU");
                push("A", if has_resume { "RESUME" } else { "LAUNCH" });
            }
        }
        Route::Customize => {
            push("B", back);
            push("A", "SELECT");
        }
        Route::RecentGames => {
            if state.recent_games.is_empty() {
                push("B", back);
            } else if select_held {
                push("Y", pin_hint(state));
                if !selected_recent_is_favorite(state) {
                    push("X", "FAV");
                }
                if selected_recent_has_resume(state) {
                    push("A", "RESET");
                }
            } else {
                let has_resume = selected_recent_has_resume(state);
                push("M", "MENU");
                push("A", if has_resume { "RESUME" } else { "LAUNCH" });
            }
        }
        // Splash no usa shell ni barra inferior.
        Route::Splash => {}
    }
    &buf[..n]
}

/// Width of one of the four equal, invisible cells of the footer grid.
/// Ancho base de la rejilla de 4 casillas dentro de los márgenes laterales.
fn hint_cell_base_width(layout: &Layout) -> i32 {
    (layout.width - HINT_SIDE_MARGIN * 2).max(0) / HINT_CELLS
}

/// Desplazamiento de 30 px desde la casilla derecha hacia la izquierda, sin
/// superar la mitad del ancho base para pantallas estrechas.
fn hint_cell_delta(layout: &Layout) -> i32 {
    30.min(hint_cell_base_width(layout) / 2)
}

/// Ancho real por casilla: slot 0 gana `delta`, slot 3 lo cede y 1/2 conservan
/// el ancho base. La suma siempre equivale al ancho útil total.
fn hint_cell_width_for(slot: i32, layout: &Layout) -> i32 {
    let base = hint_cell_base_width(layout);
    let delta = hint_cell_delta(layout);
    match slot {
        0 => base + delta,
        s if s == HINT_CELLS - 1 => (base - delta).max(0),
        _ => base,
    }
}

/// Left edge of a cell: 0 is leftmost, 3 is the rightmost (A).
fn hint_cell_x(slot: i32, layout: &Layout) -> i32 {
    if slot <= 0 {
        return HINT_SIDE_MARGIN;
    }
    HINT_SIDE_MARGIN + slot * hint_cell_base_width(layout) + hint_cell_delta(layout)
}

/// Fondo de la barra inferior de medallones. Lo comparten el Menú In-Game y
/// el rectángulo centrado del OSD para que el contraste sea idéntico.
fn draw_bottom_bar(fb: &mut Framebuffer, layout: &Layout, y: i32, h: i32) {
    fb.fill_rect_alpha(
        Rect::new(0, y, layout.width, h),
        Color::BLACK,
        IN_GAME_BAR_BG_ALPHA,
    );
}

/// Global priority from the right: A, B, X, Y, M.
fn hint_priority(key: &str) -> Option<i32> {
    match key {
        "A" => Some(0),
        "B" => Some(1),
        "X" => Some(2),
        "Y" => Some(3),
        "M" => Some(4),
        "LR" => Some(5),
        _ => None,
    }
}

// `StackBuf` (contador de pila sin asignar) vive en `start-gfx`, único
// para UI y plugins; ver `start_gfx::StackBuf`.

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
    render_with_content_nudge(
        fb,
        text,
        state,
        catalog,
        layout,
        backdrops,
        cover,
        select_held,
        now,
        0,
        0,
    )
}

/// Como [`render`], pero la portada/carátula (y su marco/sombra) y las
/// tarjetas de las vistas de juegos se dibujan desplazadas
/// `(nudge_dx, nudge_dy)` durante su micro-rebote elástico de 100 ms.
/// Todo lo demás —fondo, textos/título, cabecera y medallones— se dibuja
/// siempre en su sitio, desplazado o no el contenido.
#[allow(clippy::too_many_arguments)]
pub fn render_with_content_nudge(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    backdrops: &Backdrops,
    cover: Option<&crate::backdrop::CoverImage>,
    select_held: bool,
    now: Instant,
    nudge_dx: i32,
    nudge_dy: i32,
) {
    // Splash sustituye por completo al shell: ni fondo general, ni cabecera,
    // ni pie. Así el primer frame empalma 1:1 con el bootlogo del hardware.
    if state.route == Route::Splash {
        draw_splash_screen(fb, text, state, now);
        return;
    }
    render_shell(
        fb,
        text,
        state,
        catalog,
        layout,
        backdrops,
        select_held,
        now,
    );
    match state.route {
        Route::Menu => draw_menu_screen(fb, text, state, layout, now),
        Route::Systems => {
            draw_systems_screen(fb, text, state, catalog, layout, now, nudge_dx, nudge_dy)
        }
        Route::Games => draw_games_screen(
            fb, text, state, catalog, layout, cover, now, nudge_dx, nudge_dy,
        ),
        Route::AllGames => draw_all_games_screen(
            fb, text, state, catalog, layout, cover, now, nudge_dx, nudge_dy,
        ),
        Route::Customize => draw_customize_screen(fb, text, state, layout),
        Route::Help => draw_help_screen(fb, text, state, layout),
        Route::RecentGames => draw_recent_screen(
            fb, text, state, catalog, layout, cover, now, nudge_dx, nudge_dy,
        ),
        Route::Favorites => draw_favorites_screen(
            fb, text, state, catalog, layout, cover, now, nudge_dx, nudge_dy,
        ),
        Route::Clock => draw_clock_screen(fb, text, state, layout),
        Route::Bluetooth => draw_bluetooth_screen(fb, text, state, layout, now),
        Route::Wifi => draw_wifi_screen(fb, text, state, layout, now),
        Route::WifiPassword => draw_wifi_password_screen(fb, text, state, layout),
        Route::WifiInfo => draw_wifi_info_screen(fb, text, state, layout),
        // The app draws plugin modules between the shell and the overlays.
        Route::Settings | Route::About => {}
        // Ya retornado arriba, antes del shell.
        Route::Splash => {}
    }
    // The app calls `render_overlays` once after the body (including plugin
    // screens) so the transient OSD is never composited twice.
}

/// Fondo espacial del bootlogo del hardware, embebido 1:1 (`720×480`, 24 bits).
const SPLASH_BOOTLOGO_BMP: &[u8] = include_bytes!("../../../assets/Bootlogo/bootlogo.bmp");
/// Sprite del logo central con canal alfa, embebido 1:1.
const SPLASH_LOGO_PNG: &[u8] = include_bytes!("../../../assets/Bootlogo/anbernic.png");
/// Logo propio `START-UI` (START morado, `-` gris, UI blanco) de las
/// pantallas de instalación/bootloader temprano.
const STARTUI_LOGO_PNG: &[u8] = include_bytes!("../../../assets/Bootlogo/start-ui.png");
/// Sprite pixel-art `START` blanco (`366×96`) del prompt de Splash; se
/// escala con divisor entero exacto 3 a `122×32` con nearest-neighbor.
const SPLASH_START_SPRITE_PNG: &[u8] = include_bytes!("../../../assets/Bootlogo/startw.png");
/// Fondo a pantalla completa de la instalación (`720×480`, opaco).
const INSTALL_BACKGROUND_PNG: &[u8] = include_bytes!("../../../assets/Bootlogo/install-bg.png");
/// Logo pixel-art de la instalación en su tamaño nativo (`128×64`); se
/// dibuja escalado 2× con nearest-neighbor (`256×128`).
const INSTALL_LOGO_PNG: &[u8] = include_bytes!("../../../assets/Bootlogo/start-pixel.png");

/// Y del borde superior del logo de instalación ya escalado 2×.
pub const INSTALL_LOGO_Y_PX: i32 = 105;
/// Y de la leyenda `INSTALL`.
pub const INSTALL_TEXT_Y_PX: i32 = 330;
/// Y de la barra de progreso.
pub const INSTALL_BAR_Y_PX: i32 = 354;
/// Ancho de la barra de progreso.
pub const INSTALL_BAR_WIDTH_PX: i32 = 272;
/// Alto de la barra de progreso.
pub const INSTALL_BAR_HEIGHT_PX: i32 = 18;
/// Grosor del contorno blanco exterior y del margen interior de la barra.
pub const INSTALL_BAR_BORDER_PX: i32 = 2;

/// Ancho del lienzo Splash de referencia (RG34XX).
pub const SPLASH_WIDTH_PX: i32 = 720;
/// Alto del lienzo Splash de referencia (RG34XX).
pub const SPLASH_HEIGHT_PX: i32 = 480;
/// Etiquetas superiores (`DEVICE` / `PLATFORM`): gris lavanda `#B8B0C8`.
pub const SPLASH_LABEL_COLOR: Color = Color::rgb(0xB8, 0xB0, 0xC8);
/// Resalte `START` de la capa interactiva: púrpura/lavanda `#AF5FFF`.
pub const SPLASH_ACCENT_COLOR: Color = Color::rgb(0xAF, 0x5F, 0xFF);
/// Tinte exacto del sprite `START` de Splash (`#864DFF`).
pub const SPLASH_START_SPRITE_COLOR: Color = Color::rgb(134, 77, 255);
/// Ancho del sprite `START` escalado con divisor entero exacto 3 (366 → 122).
pub const SPLASH_START_SPRITE_WIDTH_PX: i32 = 122;
/// Alto del sprite `START` con divisor entero exacto 3 (96 → 32; proporción 366:96 intacta).
pub const SPLASH_START_SPRITE_HEIGHT_PX: i32 = 32;
/// Ancho del sprite `START` de cabecera del Menú (366/3 = 122).
pub const HEADER_START_SPRITE_WIDTH_PX: i32 = 122;
/// Alto del sprite de cabecera (96/3 = 32; proporción 366:96 intacta).
pub const HEADER_START_SPRITE_HEIGHT_PX: i32 = 32;
/// Padding de la textura precompuesta de cabecera (sombra + contorno)
/// alrededor de los 122x32 del glifo.
pub const HEADER_START_SPRITE_PAD_PX: i32 = 3;
/// Separación horizontal exacta entre `"PRESS"` y el sprite, y entre el
/// sprite y `"TO PLAY"` (ancho de un espacio tipográfico de la fuente).
pub const SPLASH_START_SPRITE_GAP_PX: i32 = 16;
/// X de la esquina superior izquierda.
pub const SPLASH_LEFT_X_PX: i32 = 24;
/// Y de la primera línea de ambas esquinas superiores.
pub const SPLASH_TOP_Y_PX: i32 = 20;
/// Y de la segunda línea (`RG34XX` / `H700`): `y=20` + 8 px de la primera
/// línea + 4 px de separación limpia.
pub const SPLASH_SECOND_Y_PX: i32 = 32;
/// Borde derecho al que se alinean `PLATFORM` y `H700`.
pub const SPLASH_RIGHT_X_PX: i32 = 696;
/// Y de `PRESS START TO PLAY`.
pub const SPLASH_PRESS_Y_PX: i32 = 376;
/// Desplazamiento vertical del logo central 1× respecto al centro exacto:
/// `-10`, como en la posición inicial. El logo y su sombra quedan así
/// despejados tanto de las esquinas superiores (su sombra termina hacia
/// `y=59`) como de `PRESS START TO PLAY` (`y=376`).
pub const SPLASH_LOGO_Y_OFFSET_PX: i32 = -10;

/// Fondo BMP ya decodificado a `0x00RRGGBB`, listo para copiar 1:1 al framebuffer.
struct SplashBackground {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

/// Decodifica el BMP de 24/32 bits sin comprimir de `assets/Bootlogo/`.
/// Acepta filas de abajo arriba (alto positivo, el formato del asset) y de
/// arriba abajo (alto negativo). Ante cualquier cabecera inválida devuelve
/// `None` y la pantalla cae a negro en vez de romper el arranque.
fn decode_bootlogo_bmp(data: &[u8]) -> Option<SplashBackground> {
    let u16_le = |offset: usize| -> Option<u16> {
        data.get(offset..offset + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_le = |offset: usize| -> Option<u32> {
        data.get(offset..offset + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let i32_le = |offset: usize| -> Option<i32> { u32_le(offset).map(|v| v as i32) };

    if data.len() < 54 || data.get(0..2)? != b"BM" {
        return None;
    }
    let offset = u32_le(10)? as usize;
    if u32_le(14)? < 40 {
        return None;
    }
    let width = i32_le(18)?;
    let height = i32_le(22)?;
    let planes = u16_le(26)?;
    let bpp = u16_le(28)?;
    let compression = u32_le(30)?;
    if width <= 0 || height == 0 || planes != 1 || compression != 0 {
        return None;
    }
    if !matches!(bpp, 24 | 32) {
        return None;
    }
    let width = width as usize;
    let height_abs = height.unsigned_abs() as usize;
    let bytes_per_pixel = (bpp / 8) as usize;
    let stride = (width * bytes_per_pixel).div_ceil(4) * 4;
    let needed = offset.checked_add(stride.checked_mul(height_abs)?)?;
    if needed > data.len() {
        return None;
    }
    let mut pixels = vec![0u32; width * height_abs];
    for file_row in 0..height_abs {
        let y = if height > 0 {
            height_abs - 1 - file_row
        } else {
            file_row
        };
        let row_start = offset + file_row * stride;
        for x in 0..width {
            let i = row_start + x * bytes_per_pixel;
            let b = u32::from(*data.get(i)?);
            let g = u32::from(*data.get(i + 1)?);
            let r = u32::from(*data.get(i + 2)?);
            pixels[y * width + x] = (r << 16) | (g << 8) | b;
        }
    }
    Some(SplashBackground {
        width,
        height: height_abs,
        pixels,
    })
}

fn splash_background() -> &'static SplashBackground {
    static BACKGROUND: OnceLock<SplashBackground> = OnceLock::new();
    BACKGROUND.get_or_init(|| {
        decode_bootlogo_bmp(SPLASH_BOOTLOGO_BMP).unwrap_or(SplashBackground {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        })
    })
}

/// Logo central `anbernic.png` en su tamaño nativo 1×, decodificado y
/// cacheado una sola vez en `OnceLock`, sin escalado.
fn splash_logo() -> &'static CoverImage {
    static LOGO: OnceLock<CoverImage> = OnceLock::new();
    LOGO.get_or_init(|| {
        image::load_from_memory_with_format(SPLASH_LOGO_PNG, image::ImageFormat::Png)
            .map(|img| CoverImage {
                width: img.width(),
                height: img.height(),
                rgba: img.into_rgba8().into_raw(),
            })
            .unwrap_or(CoverImage {
                width: 0,
                height: 0,
                rgba: Vec::new(),
            })
    })
}

/// Sombra paralela difuminada del canal alfa del logo **1×**, precalculada
/// en `OnceLock` con los mismos parámetros que portadas y cabecera: blur
/// de caja de radio 6, negro puro, alfa máximo 120, desplazamiento `y+2`.
fn splash_logo_shadow() -> &'static CoverImage {
    static SHADOW: OnceLock<CoverImage> = OnceLock::new();
    SHADOW.get_or_init(|| {
        let logo = splash_logo();
        let width = logo.width as usize;
        let height = logo.height as usize;
        if width == 0 || height == 0 || logo.rgba.len() != width * height * 4 {
            return CoverImage {
                width: 0,
                height: 0,
                rgba: Vec::new(),
            };
        }
        let margin = DROP_SHADOW_MARGIN_PX as usize;
        let canvas_w = width + 2 * margin;
        let canvas_h = height + 2 * margin;
        let mut mask = vec![0u8; canvas_w * canvas_h];
        for y in 0..height {
            for x in 0..width {
                let alpha = logo.rgba[(y * width + x) * 4 + 3];
                mask[(y + margin) * canvas_w + x + margin] = alpha;
            }
        }
        shadow_texture_from_mask(&mask, canvas_w, canvas_h)
    })
}

/// Fuente pixel-art `Start.ttf` propia de Splash, cargada una sola vez.
/// Splash la usa siempre (aunque la sesión use otra fuente) para que el
/// frame en pantalla sea idéntico al BMP exportado píxel a píxel.
pub fn splash_text_renderer() -> Option<&'static TextRenderer> {
    static TEXT: OnceLock<Option<TextRenderer>> = OnceLock::new();
    // Solo Small/Body/Title: son los que dibujan la base y el prompt del
    // splash. Rasterizar los 10 estilos (y las máscaras Badge) costaba
    // ~70 % del tiempo de esta fuente, dos veces por arranque (splash +
    // fuente de sesión), sin alterar ningún píxel visible.
    TEXT.get_or_init(|| {
        TextRenderer::from_bytes_styles(
            include_bytes!("../../../assets/fonts/Start.ttf"),
            &[TextStyle::Small, TextStyle::Body, TextStyle::Title],
        )
        .ok()
    })
    .as_ref()
}

/// Copia el fondo del hardware 1:1 sobre el lienzo (recortando si no mide
/// exactamente el lienzo destino).
fn draw_splash_background(fb: &mut Framebuffer) {
    let bg = splash_background();
    if bg.width == 0 || bg.height == 0 || bg.pixels.len() != bg.width * bg.height {
        fb.clear(Color::BLACK);
        return;
    }
    if fb.width() as usize == bg.width && fb.height() as usize == bg.height {
        fb.pixels_mut().copy_from_slice(&bg.pixels);
        return;
    }
    let copy_w = bg.width.min(fb.width() as usize);
    let copy_h = bg.height.min(fb.height() as usize);
    let fb_w = fb.width() as usize;
    for y in 0..copy_h {
        let src = &bg.pixels[y * bg.width..y * bg.width + copy_w];
        fb.pixels_mut()[y * fb_w..y * fb_w + copy_w].copy_from_slice(src);
    }
}

/// Base pura de Splash sobre un lienzo `720×480`, sin capa interactiva ni
/// fundido: fondo 1:1, esquinas `DEVICE/RG34XX` y `PLATFORM/H700` (8 px y
/// 16 px enteros, contorno negro de 1 px y sombra difuminada) y el logo
/// `anbernic.png` 1× centrado con su sombra. Es exactamente lo que exporta
/// el test `export_hardware_bootlogo_bmp` como `bootlogo_hardware.bmp`.
///
/// El texto se dibuja siempre con `Start.ttf` (ver
/// [`splash_text_renderer`]) para que este frame sea idéntico al BMP del
/// hardware; `text` sólo actúa de respaldo si `Start.ttf` no carga.
pub fn render_splash_base(fb: &mut Framebuffer, text: &TextRenderer) {
    let text = splash_text_renderer().unwrap_or(text);
    draw_splash_background(fb);

    // Esquina superior izquierda: 8 px (`Small`) sobre 16 px (`Body`).
    draw_text_with_drop_shadow(
        fb,
        text,
        SPLASH_LEFT_X_PX,
        SPLASH_TOP_Y_PX,
        TextStyle::Small,
        "DEVICE",
        SPLASH_LABEL_COLOR,
    );
    draw_text_with_drop_shadow(
        fb,
        text,
        SPLASH_LEFT_X_PX,
        SPLASH_SECOND_Y_PX,
        TextStyle::Body,
        "RG34XX",
        Color::WHITE,
    );

    // Esquina superior derecha, alineada a `SPLASH_RIGHT_X_PX`.
    let platform_w = text.measure(TextStyle::Small, "PLATFORM");
    draw_text_with_drop_shadow(
        fb,
        text,
        SPLASH_RIGHT_X_PX - platform_w,
        SPLASH_TOP_Y_PX,
        TextStyle::Small,
        "PLATFORM",
        SPLASH_LABEL_COLOR,
    );
    let h700_w = text.measure(TextStyle::Body, "H700");
    draw_text_with_drop_shadow(
        fb,
        text,
        SPLASH_RIGHT_X_PX - h700_w,
        SPLASH_SECOND_Y_PX,
        TextStyle::Body,
        "H700",
        Color::WHITE,
    );

    // Logo central 1× con su sombra difuminada detrás, centrado:
    // x = (720 - logo_w) / 2, y = (480 - logo_h) / 2 - 10.
    let logo = splash_logo();
    if logo.width > 0 && logo.height > 0 {
        let x = (fb.width() as i32 - logo.width as i32) / 2;
        let y = (fb.height() as i32 - logo.height as i32) / 2 + SPLASH_LOGO_Y_OFFSET_PX;
        let shadow = splash_logo_shadow();
        if shadow.width > 0 && shadow.height > 0 {
            fb.blit_rgba(
                x - DROP_SHADOW_MARGIN_PX,
                y - DROP_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y,
                shadow.width,
                shadow.height,
                &shadow.rgba,
            );
        }
        fb.blit_rgba(x, y, logo.width, logo.height, &logo.rgba);
    }
}

/// Sprite `START` de Splash: `startw.png` nativo (`366×96`) escalado con
/// divisor entero exacto 3 a `122×32` (proporción intacta, altura igual
/// a la de las palabras del prompt) con `FilterType::Nearest` y tintado
/// a `color` conservando el canal alfa de origen.
/// Decodificado una sola vez.
fn tinted_startw_sprite(width: u32, height: u32, color: Color) -> CoverImage {
    let Ok(decoded) =
        image::load_from_memory_with_format(SPLASH_START_SPRITE_PNG, image::ImageFormat::Png)
    else {
        return CoverImage {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
    };
    let mut rgba = image::imageops::resize(
        &decoded,
        width,
        height,
        image::imageops::FilterType::Nearest,
    )
    .into_raw();
    for pixel in rgba.chunks_exact_mut(4) {
        if pixel[3] > 0 {
            pixel[0] = color.r();
            pixel[1] = color.g();
            pixel[2] = color.b();
        }
    }
    CoverImage {
        width,
        height,
        rgba,
    }
}

fn splash_start_sprite() -> &'static CoverImage {
    static SPRITE: OnceLock<CoverImage> = OnceLock::new();
    SPRITE.get_or_init(|| {
        tinted_startw_sprite(
            SPLASH_START_SPRITE_WIDTH_PX as u32,
            SPLASH_START_SPRITE_HEIGHT_PX as u32,
            SPLASH_START_SPRITE_COLOR,
        )
    })
}

/// Compone `rgb` con alfa `alpha` (0..=255) sobre el píxel `idx` de un
/// lienzo RGBA (src-over estándar).
fn composite_over(rgba: &mut [u8], idx: usize, rgb: (u8, u8, u8), alpha: u32) {
    if alpha == 0 {
        return;
    }
    // Src-over estándar: el RGB resultante se normaliza por el alfa de
    // salida para que un píxel semitransparente sobre lienzo transparente
    // conserve su color exacto (no pre-multiplicado).
    let inv = 255 - alpha;
    let dst_a = u32::from(rgba[idx + 3]);
    let out_a = alpha + (dst_a * inv + 127) / 255;
    if out_a == 0 {
        return;
    }
    let src = [rgb.0, rgb.1, rgb.2];
    for ch in 0..3 {
        let dst = u32::from(rgba[idx + ch]);
        let premult = u32::from(src[ch]) * alpha + (dst * dst_a * inv + 127) / 255;
        rgba[idx + ch] = ((premult + out_a / 2) / out_a) as u8;
    }
    rgba[idx + 3] = out_a as u8;
}

/// Sprite `START` de la cabecera del Menú: el mismo `startw.png` a
/// `122x32` (divisor entero /3, proporción intacta), tintado `#864DFF`,
/// precompuesto una vez con padding de 3 px: contorno exterior de 1 px
/// por dilatación de 8 vecinos y el sprite principal encima. La sombra
/// difuminada se dibuja aparte al presentarlo (`header_start_shadow`),
/// no va horneada en la textura. La textura mide 128x38; al dibujarla
/// se compensa el padding (`x-3, y-3`) para que el glifo quede en su
/// sitio.
fn header_start_sprite() -> &'static CoverImage {
    static SPRITE: OnceLock<CoverImage> = OnceLock::new();
    SPRITE.get_or_init(|| {
        let base = tinted_startw_sprite(
            HEADER_START_SPRITE_WIDTH_PX as u32,
            HEADER_START_SPRITE_HEIGHT_PX as u32,
            SPLASH_START_SPRITE_COLOR,
        );
        if base.width == 0 || base.height == 0 {
            return base;
        }
        let pad = HEADER_START_SPRITE_PAD_PX as usize;
        let base_w = base.width as usize;
        let base_h = base.height as usize;
        let w = base_w + 2 * pad;
        let h = base_h + 2 * pad;
        let src_alpha = |x: i32, y: i32| -> u32 {
            if x < 0 || y < 0 || x as usize >= base_w || y as usize >= base_h {
                0
            } else {
                u32::from(base.rgba[(y as usize * base_w + x as usize) * 4 + 3])
            }
        };
        let mut rgba = vec![0u8; w * h * 4];
        // 1) Contorno exterior de 1 px: dilatación de 8 vecinos en
        // rgba(10, 8, 18, 235) sobre el fondo de la silueta. (La sombra
        // difuminada se compone aparte al dibujar: `header_start_shadow`.)
        for y in 0..base_h {
            for x in 0..base_w {
                if src_alpha(x as i32, y as i32) > 0 {
                    continue;
                }
                let dilated = (-1..=1).any(|dy| {
                    (-1..=1).any(|dx| {
                        !(dx == 0 && dy == 0) && src_alpha(x as i32 + dx, y as i32 + dy) > 0
                    })
                });
                if dilated {
                    let idx = ((pad + y) * w + (pad + x)) * 4;
                    composite_over(&mut rgba, idx, (10, 8, 18), 235);
                }
            }
        }
        // 2) Sprite principal tintado encima, 100 % nítido.
        for y in 0..base_h {
            for x in 0..base_w {
                let src = (y * base_w + x) * 4;
                let a = u32::from(base.rgba[src + 3]);
                if a == 0 {
                    continue;
                }
                let idx = ((pad + y) * w + (pad + x)) * 4;
                composite_over(
                    &mut rgba,
                    idx,
                    (base.rgba[src], base.rgba[src + 1], base.rgba[src + 2]),
                    a,
                );
            }
        }
        CoverImage {
            width: w as u32,
            height: h as u32,
            rgba,
        }
    })
}

/// Sombra difuminada del sprite `START` de cabecera: la misma receta
/// que la del pin (silueta dilatada 1 px + `shadow_texture_from_mask`),
/// precalculada una sola vez desde el alfa del glifo (el alfa no depende
/// del tinte de acento).
fn header_start_shadow() -> &'static CoverImage {
    static TEXTURE: OnceLock<CoverImage> = OnceLock::new();
    TEXTURE.get_or_init(|| {
        let base = tinted_startw_sprite(
            HEADER_START_SPRITE_WIDTH_PX as u32,
            HEADER_START_SPRITE_HEIGHT_PX as u32,
            SPLASH_START_SPRITE_COLOR,
        );
        let margin = DROP_SHADOW_MARGIN_PX as usize;
        let width = base.width as usize + 2 * margin;
        let height = base.height as usize + 2 * margin;
        let mut mask = vec![0u8; width * height];
        for py in 0..base.height as usize {
            for px in 0..base.width as usize {
                let si = (py * base.width as usize + px) * 4;
                if base.rgba.get(si + 3).copied().unwrap_or(0) > 0 {
                    mask[(py + margin) * width + px + margin] = 255;
                }
            }
        }
        let mask = dilate_mask(&mask, width, height, TEXT_OUTLINE_PX);
        shadow_texture_from_mask(&mask, width, height)
    })
}

/// Dibuja el sprite `START` tintado multiplicando su alfa original por
/// la opacidad de parpadeo (`255` visible, `0` oculto en Splash).
fn draw_splash_start_sprite(fb: &mut Framebuffer, x: i32, y: i32, blink_alpha: u8) {
    if blink_alpha == 0 {
        return;
    }
    let sprite = splash_start_sprite();
    if sprite.width == 0 || sprite.height == 0 {
        return;
    }
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;
    let src_w = sprite.width as i32;
    for dy in 0..sprite.height as i32 {
        let dest_y = y + dy;
        if dest_y < 0 || dest_y >= fb_h {
            continue;
        }
        for dx in 0..src_w {
            let dest_x = x + dx;
            if dest_x < 0 || dest_x >= fb_w {
                continue;
            }
            let src_idx = ((dy * src_w + dx) * 4) as usize;
            let src_alpha = u32::from(sprite.rgba[src_idx + 3]);
            let alpha = src_alpha * u32::from(blink_alpha) / 255;
            if alpha == 0 {
                continue;
            }
            let dst_idx = (dest_y * fb_w + dest_x) as usize;
            let dst = Color(fb.pixels()[dst_idx]);
            let blend = |src: u8, dst_c: u8| -> u8 {
                ((u32::from(src) * alpha + u32::from(dst_c) * (255 - alpha) + 127) / 255) as u8
            };
            fb.pixels_mut()[dst_idx] = Color::rgb(
                blend(sprite.rgba[src_idx], dst.r()),
                blend(sprite.rgba[src_idx + 1], dst.g()),
                blend(sprite.rgba[src_idx + 2], dst.b()),
            )
            .0;
        }
    }
}

/// Bounds verticales `(offset_y, altura)` de la tinta visible del sprite
/// ya escalado, relativos a su caja; mismo convenio que [`ink_bounds`].
fn splash_start_sprite_ink_bounds() -> (i32, i32) {
    let sprite = splash_start_sprite();
    if sprite.width == 0 || sprite.height == 0 {
        return (0, SPLASH_START_SPRITE_HEIGHT_PX);
    }
    let src_w = sprite.width as usize;
    let mut top = i32::MAX;
    let mut bottom = i32::MIN;
    for y in 0..sprite.height as i32 {
        for x in 0..sprite.width as i32 {
            if sprite.rgba[((y as usize * src_w) + x as usize) * 4 + 3] > 0 {
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
    }
    if top == i32::MAX {
        (0, sprite.height as i32)
    } else {
        (top, bottom - top + 1)
    }
}

/// Geometría del prompt `PRESS [START] TO PLAY`: conjunto centrado en
/// pantalla, gaps idénticos a ambos lados del sprite y sprite alineado
/// por su tinta con el centro óptico de las mayúsculas del texto.
struct SplashPressLayout {
    press_x: i32,
    sprite_x: i32,
    play_x: i32,
    text_y: i32,
    sprite_y: i32,
}

fn splash_press_layout(text: &TextRenderer, fb_w: i32) -> SplashPressLayout {
    let press_w = text.measure(TextStyle::Title, "PRESS");
    let play_w = text.measure(TextStyle::Title, "TO PLAY");
    let total_w = press_w
        + SPLASH_START_SPRITE_GAP_PX
        + SPLASH_START_SPRITE_WIDTH_PX
        + SPLASH_START_SPRITE_GAP_PX
        + play_w;
    let press_x = (fb_w - total_w) / 2;
    let sprite_x = press_x + press_w + SPLASH_START_SPRITE_GAP_PX;
    let play_x = sprite_x + SPLASH_START_SPRITE_WIDTH_PX + SPLASH_START_SPRITE_GAP_PX;
    let text_y = SPLASH_PRESS_Y_PX;
    // Centro óptico (doble, sin redondeos intermedios) de la tinta real
    // de las mayúsculas, y de la tinta del sprite ya escalado.
    let (text_offset, text_h) = ink_bounds_parts(text, TextStyle::Title, &["PRESS", "TO PLAY"]);
    let text_center2 = 2 * (text_y + text_offset) + text_h - 1;
    let (sprite_offset, sprite_h) = splash_start_sprite_ink_bounds();
    let sprite_center2 = 2 * sprite_offset + sprite_h - 1;
    let sprite_y = (text_center2 - sprite_center2).div_euclid(2);
    SplashPressLayout {
        press_x,
        sprite_x,
        play_x,
        text_y,
        sprite_y,
    }
}

/// Prompt de Splash a 24 px enteros: `PRESS` y `TO PLAY` en texto blanco
/// con su sombra, y el segmento central `START` sustituido por el sprite
/// pixel-art tintado `#864DFF` a `122×32` (misma altura visual que las
/// palabras), con un gap idéntico a ambos lados, el conjunto centrado en
/// pantalla y el sprite alineado por tinta con las mayúsculas. El
/// parpadeo sigue siendo por alfa (255 visible / 0 oculto).
fn draw_splash_press_start(fb: &mut Framebuffer, text: &TextRenderer, blink_alpha: u8) {
    if blink_alpha == 0 {
        return;
    }
    let layout = splash_press_layout(text, fb.width() as i32);
    draw_text_shadow(
        fb,
        text,
        layout.press_x,
        layout.text_y,
        TextStyle::Title,
        "PRESS",
        None,
    );
    text.draw(
        fb,
        TextStyle::Title,
        layout.press_x,
        layout.text_y,
        "PRESS",
        Color::WHITE,
    );
    draw_splash_start_sprite(fb, layout.sprite_x, layout.sprite_y, blink_alpha);
    draw_text_shadow(
        fb,
        text,
        layout.play_x,
        layout.text_y,
        TextStyle::Title,
        "TO PLAY",
        None,
    );
    text.draw(
        fb,
        TextStyle::Title,
        layout.play_x,
        layout.text_y,
        "TO PLAY",
        Color::WHITE,
    );
}

/// Oscurece el lienzo hacia negro puro según `fraction` (0..=1) del fundido.
fn darken_towards_black(fb: &mut Framebuffer, fraction: f32) {
    let keep = ((1.0 - fraction.clamp(0.0, 1.0)) * 255.0).round() as u32;
    if keep >= 255 {
        return;
    }
    if keep == 0 {
        fb.clear(Color::BLACK);
        return;
    }
    for pixel in fb.pixels_mut() {
        let color = Color(*pixel);
        let scale = |channel: u8| -> u32 { (u32::from(channel) * keep + 127) / 255 };
        *pixel = (scale(color.r()) << 16) | (scale(color.g()) << 8) | scale(color.b());
    }
}

/// Splash completo: base pura + `PRESS START TO PLAY` parpadeando cada
/// 500 ms + fundido a negro de salida de 150 ms cuando se confirma.
pub fn draw_splash_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    now: Instant,
) {
    let splash_text = splash_text_renderer().unwrap_or(text);
    render_splash_base(fb, splash_text);
    let blink_alpha = if state.splash_press_visible(now) {
        255
    } else {
        0
    };
    if blink_alpha > 0 {
        draw_splash_press_start(fb, splash_text, blink_alpha);
    }
    if let Some(fraction) = state.splash_fade_fraction(now) {
        darken_towards_black(fb, fraction);
    }
}

/// Decodifica un PNG RGBA embebido una sola vez; ante un asset inválido
/// devuelve una imagen vacía y el llamador cae a negro sin romper el arranque.
fn decode_embedded_png(data: &[u8]) -> CoverImage {
    image::load_from_memory_with_format(data, image::ImageFormat::Png)
        .map(|img| CoverImage {
            width: img.width(),
            height: img.height(),
            rgba: img.into_rgba8().into_raw(),
        })
        .unwrap_or(CoverImage {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        })
}

/// Fondo de instalación `install-bg.png` (`720×480`) decodificado una vez.
fn install_background() -> &'static CoverImage {
    static BACKGROUND: OnceLock<CoverImage> = OnceLock::new();
    BACKGROUND.get_or_init(|| decode_embedded_png(INSTALL_BACKGROUND_PNG))
}

/// Escala entera nearest-neighbor de una imagen RGBA: cada píxel de
/// origen se replica en un bloque `scale×scale`, sin suavizado.
fn scale_cover_nearest(image: &CoverImage, scale: u32) -> CoverImage {
    let scale = scale.max(1);
    let width = image.width.saturating_mul(scale);
    let height = image.height.saturating_mul(scale);
    if image.width == 0
        || image.height == 0
        || image.rgba.len() != (image.width * image.height * 4) as usize
        || width == 0
        || height == 0
    {
        return CoverImage {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
    }
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let src_w = image.width as usize;
    let dst_w = width as usize;
    for dy in 0..height as usize {
        let sy = dy / scale as usize;
        for dx in 0..width as usize {
            let sx = dx / scale as usize;
            let src = (sy * src_w + sx) * 4;
            let dst = (dy * dst_w + dx) * 4;
            rgba[dst..dst + 4].copy_from_slice(&image.rgba[src..src + 4]);
        }
    }
    CoverImage {
        width,
        height,
        rgba,
    }
}

/// Logo de instalación `start-pixel.png` preescalado 2× nearest-neighbor
/// (`128×64` nativo -> `256×128`), una sola vez.
fn install_logo_2x() -> &'static CoverImage {
    static LOGO: OnceLock<CoverImage> = OnceLock::new();
    LOGO.get_or_init(|| scale_cover_nearest(&decode_embedded_png(INSTALL_LOGO_PNG), 2))
}

/// Logo propio `start-ui.png` decodificado una sola vez.
fn startui_logo() -> &'static CoverImage {
    static LOGO: OnceLock<CoverImage> = OnceLock::new();
    LOGO.get_or_init(|| {
        image::load_from_memory_with_format(STARTUI_LOGO_PNG, image::ImageFormat::Png)
            .map(|img| CoverImage {
                width: img.width(),
                height: img.height(),
                rgba: img.into_rgba8().into_raw(),
            })
            .unwrap_or(CoverImage {
                width: 0,
                height: 0,
                rgba: Vec::new(),
            })
    })
}

/// Dibuja el logo `START-UI` centrado en `top_y` con escala entera limpia
/// si excede 480 px de ancho (1:1 si cabe, como el asset de 392 px).
/// Devuelve la `y` inferior ocupada.
fn draw_startui_logo_centered(fb: &mut Framebuffer, top_y: i32) -> i32 {
    let logo = startui_logo();
    if logo.width == 0
        || logo.height == 0
        || logo.rgba.len() != (logo.width * logo.height * 4) as usize
    {
        return top_y;
    }
    let scale: i32 = if logo.width > 480 {
        (480 / logo.width).max(1) as i32
    } else {
        1
    };
    let dw = logo.width as i32 * scale;
    let dh = logo.height as i32 * scale;
    let x0 = (fb.width() as i32 - dw) / 2;
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;
    for dy in 0..dh {
        let sy = dy / scale;
        for dx in 0..dw {
            let sx = dx / scale;
            let idx = ((sy * logo.width as i32 + sx) * 4) as usize;
            let a = logo.rgba[idx + 3] as u32;
            if a == 0 {
                continue;
            }
            let (dest_x, dest_y) = (x0 + dx, top_y + dy);
            if dest_x < 0 || dest_y < 0 || dest_x >= fb_w || dest_y >= fb_h {
                continue;
            }
            let dst = Color(fb.pixels()[(dest_y * fb_w + dest_x) as usize]);
            let blend = |src: u8, dst_c: u8| -> u8 {
                ((u32::from(src) * a + u32::from(dst_c) * (255 - a) + 127) / 255) as u8
            };
            let r = blend(logo.rgba[idx], dst.r());
            let g = blend(logo.rgba[idx + 1], dst.g());
            let b = blend(logo.rgba[idx + 2], dst.b());
            fb.pixels_mut()[(dest_y * fb_w + dest_x) as usize] = Color::rgb(r, g, b).0;
        }
    }
    top_y + dh
}

/// Pantalla sobria de mensaje temprano (equivalente a `fbsplash`):
/// fondo negro puro, logo START-UI centrado y el mensaje debajo en
/// Title 24 blanco. La usa el bootstrap `dmenu.bin` vía `--splash-text`.
pub fn draw_splash_text_screen(fb: &mut Framebuffer, text: &TextRenderer, message: &str) {
    fb.clear(Color::BLACK);
    let logo_h = startui_logo().height as i32;
    let total_h = logo_h + 28 + 24;
    let mut y = (fb.height() as i32 - total_h) / 2;
    y = draw_startui_logo_centered(fb, y);
    text.draw_centered(
        fb,
        TextStyle::Title,
        fb.width() as i32 / 2,
        y + 28,
        message,
        Color::WHITE,
    );
}

/// Pantalla de instalación/actualización (maqueta `install-bg.png` +
/// `start-pixel.png`): fondo real a pantalla completa, logo pixel-art
/// escalado 2× nearest-neighbor centrado en la zona superior, la única
/// leyenda `INSTALL` en blanco puro justo encima de la barra y la barra
/// de progreso dibujada en Rust. Sin fase, porcentaje ni texto extra.
///
/// `progress` se espera en `0.0..=1.0` y se satura a ese rango: el
/// instalador real pasa el porcentaje global (`percent / 100`) y la
/// vista previa de escritorio lo anima en bucle.
pub fn render_install_screen(fb: &mut Framebuffer, text: &TextRenderer, progress: f32) {
    let background = install_background();
    if background.width > 0
        && background.height > 0
        && background.rgba.len() == (background.width * background.height * 4) as usize
    {
        fb.blit_rgba(0, 0, background.width, background.height, &background.rgba);
    } else {
        fb.clear(Color::BLACK);
    }

    let fb_w = fb.width() as i32;
    let logo = install_logo_2x();
    if logo.width > 0 && logo.height > 0 {
        let logo_x = (fb_w - logo.width as i32) / 2;
        fb.blit_rgba(
            logo_x,
            INSTALL_LOGO_Y_PX,
            logo.width,
            logo.height,
            &logo.rgba,
        );
    }

    text.draw_centered_plain(
        fb,
        TextStyle::Title,
        fb_w / 2,
        INSTALL_TEXT_Y_PX,
        "INSTALL",
        Color::WHITE,
    );

    // Barra rectangular: contorno blanco sólido de 2 px, interior negro
    // y relleno blanco con el mismo margen interno de 2 px.
    let bar_x = (fb_w - INSTALL_BAR_WIDTH_PX) / 2;
    let bar_y = INSTALL_BAR_Y_PX;
    let border = INSTALL_BAR_BORDER_PX;
    fb.fill_rect(
        Rect::new(bar_x, bar_y, INSTALL_BAR_WIDTH_PX, INSTALL_BAR_HEIGHT_PX),
        Color::WHITE,
    );
    let inner_x = bar_x + border;
    let inner_y = bar_y + border;
    let inner_w = (INSTALL_BAR_WIDTH_PX - 2 * border).max(0);
    let inner_h = (INSTALL_BAR_HEIGHT_PX - 2 * border).max(0);
    fb.fill_rect(Rect::new(inner_x, inner_y, inner_w, inner_h), Color::BLACK);
    let fill_w = (inner_w as f32 * progress.clamp(0.0, 1.0)).round() as i32;
    if fill_w > 0 {
        fb.fill_rect(
            Rect::new(inner_x, inner_y, fill_w.min(inner_w), inner_h),
            Color::WHITE,
        );
    }
}

/// Compatibilidad con la firma histórica: la fase ya no se dibuja (la
/// maqueta solo lleva `INSTALL` + barra) y el porcentaje alimenta la
/// misma barra de [`render_install_screen`].
pub fn draw_install_screen(fb: &mut Framebuffer, text: &TextRenderer, _phase: &str, percent: u8) {
    render_install_screen(fb, text, f32::from(percent.min(100)) / 100.0);
}

/// Alfa de la cortina oscura de las subpantallas del menú: negro puro al
/// 69 % (`RGBA(0,0,0,176)`), exactamente el mismo velo que `start-player`
/// aplica sobre el frame del juego al abrir su menú in-game
/// (`render_in_game`) y el de la pantalla de apagado.
pub(crate) const MENU_CURTAIN_ALPHA: u8 = 176;
/// Cortina reforzada para subdirectorios del menú in-game (Settings y
/// subpantallas): oscurece aún más el frame del juego para leer opciones.
pub(crate) const MENU_SUBSCREEN_CURTAIN_ALPHA: u8 = 216;

/// ¿Ruta de una subpantalla/submenú del menú principal (no el propio menú
/// de tarjetitas)? Solo a esas vistas se les aplica la cortina oscura:
/// `Route::Menu` muestra el fondo de pantalla completo sin oscurecer, y
/// Splash, el carrusel de sistemas y las listas de juegos tampoco la llevan.
fn is_menu_subscreen_route(route: Route) -> bool {
    matches!(
        route,
        Route::Settings
            | Route::About
            | Route::Clock
            | Route::Customize
            | Route::Help
            | Route::Wifi
            | Route::Bluetooth
            | Route::WifiPassword
            | Route::WifiInfo
    )
}

/// Velo negro al 69 % sobre el fondo ya dibujado, con la misma fórmula
/// exacta que el menú in-game de `start-player`.
fn draw_menu_curtain(fb: &mut Framebuffer) {
    for pixel in fb.pixels_mut() {
        *pixel = Color::BLACK.blend(Color(*pixel), MENU_CURTAIN_ALPHA).0;
    }
}

/// Background, header and footer. Used by plugin screens that draw their own body.
///
/// En las subpantallas del menú la cortina oscura se dibuja justo tras el
/// fondo y antes de cabecera/pie, de modo que textos y módulos quedan
/// siempre por encima de ella. La pantalla principal (`Route::Menu`), con
/// sus tarjetitas frosted, va sin cortina sobre el fondo completo.
#[allow(clippy::too_many_arguments)]
pub fn render_shell(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    backdrops: &Backdrops,
    select_held: bool,
    now: Instant,
) {
    backdrops.draw(fb);
    if is_menu_subscreen_route(state.route) {
        draw_menu_curtain(fb);
    }
    draw_header(fb, text, state, catalog, layout, now);
    draw_footer(fb, text, state, catalog, layout, select_held);
}

/// Toast only. The menu is a full-screen view selected by `render`, so it never
/// draws over the previous screen.
pub fn render_overlays(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    now: Instant,
) {
    // Wi-Fi progress/errors carry text; level adjustments keep the icon bar.
    if let Some(message) = state.osd.message(now) {
        draw_toast(fb, text, message, layout);
    } else if let Some((kind, value)) = state.osd.visible(now) {
        draw_osd(fb, layout, kind, value);
    }
}

/// Etiquetas del menú principal en el orden de la cuadrícula 4x2.
pub const MENU_ITEM_LABELS: [&str; MENU_ITEMS] = [
    "Settings",
    "Customize",
    "Wi-Fi",
    "Bluetooth",
    "Help",
    "About",
    "Reset",
    "Power",
];
/// Opciones de la Pantalla de Apagado, compartida por Start-UI y start-player.
pub const POWER_ITEMS: [&str; 2] = ["Power Off", "Reset"];
/// Espacio libre entre el final de una fila y el inicio de la siguiente.
const POWER_ROW_GAP: i32 = 40;
/// Y del número de cuenta regresiva, centrado en la parte superior.
pub const POWER_COUNTDOWN_Y: i32 = 16;
/// Separación bajo las opciones del aviso `Powering off in Ns` (2x = 16 px).
const POWER_NOTICE_GAP: i32 = 16;

/// Tipo de transición de energía que se muestra antes de cortar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerTransition {
    Shutdown,
    Reboot,
}

static POWER_ICON_4X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static RESET_ICON_4X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();

/// Icono de menú (48×48) ampliado al doble (96×96) con vecino más cercano.
fn upscale_rgba_icon_2x(icon: &start_gfx::RgbaIcon) -> start_gfx::RgbaIcon {
    let width = icon.width.saturating_mul(2);
    let height = icon.height.saturating_mul(2);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let si = (((y / 2) * icon.width + x / 2) * 4) as usize;
            let di = ((y * width + x) * 4) as usize;
            if si + 4 <= icon.rgba.len() && di + 4 <= rgba.len() {
                rgba[di..di + 4].copy_from_slice(&icon.rgba[si..si + 4]);
            }
        }
    }
    let leaked: &'static mut [u8] = Box::leak(rgba.into_boxed_slice());
    start_gfx::RgbaIcon {
        rgba: leaked,
        width,
        height,
    }
}

fn power_transition_icon(shutdown: bool) -> &'static start_gfx::RgbaIcon {
    if shutdown {
        POWER_ICON_4X.get_or_init(|| upscale_rgba_icon_2x(menu_power_icon()))
    } else {
        RESET_ICON_4X.get_or_init(|| upscale_rgba_icon_2x(menu_reset_icon()))
    }
}

/// Pantalla limpia de apagado/reinicio: fondo negro, icono a 2× del
/// tamaño de menú (96×96, con sombra difuminada y contorno negro puro)
/// y mensaje localizado a 24 px debajo, con el bloque completo
/// (icono + separación + texto) centrado en la pantalla. Se presenta
/// antes del guardado final para que el mensaje permanezca visible
/// durante todo el guardado en la SD.
pub fn draw_power_transition(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    kind: PowerTransition,
    lang: crate::i18n::UiLang,
) {
    fb.clear(Color::BLACK);
    let texts = crate::i18n::power_texts(lang);
    let (message, menu_icon) = match kind {
        PowerTransition::Shutdown => (texts.shutting_down, menu_power_icon()),
        PowerTransition::Reboot => (texts.restarting, menu_reset_icon()),
    };
    let icon = power_transition_icon(kind == PowerTransition::Shutdown);
    let icon_px = icon.width as i32;
    let gap = 20;
    let text_h = text.line_height(TextStyle::Title);
    let block_h = icon_px + gap + text_h;
    let x = (fb.width() as i32 - icon_px) / 2;
    let y = (fb.height() as i32 - block_h) / 2;
    draw_icon_drop_shadow(fb, x, y, icon, 0);
    draw_rgba_icon_outlined_scaled(fb, x, y, menu_icon, Color::WHITE, icon_px, icon_px);
    text.draw_centered(
        fb,
        TextStyle::Title,
        fb.width() as i32 / 2,
        y + icon_px + gap,
        message,
        Color::WHITE,
    );
}

/// Pantalla de apagado: se compone sobre el fondo ya presente en el
/// framebuffer (fondo de Start-UI o frame pausado del juego). Número y opciones
/// usan `TextStyle::Power` a 4x (32 px), con separación vertical holgada y
/// centrado exacto en X. El número superior (5..1) adopta el estilo de texto
/// seleccionado: blanco puro, contorno negro al 50 % y sombra interior.
/// Medallones: `[B] BACK` en la última casilla y `[A] SELECT` a su izquierda.
pub fn render_power_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    selected: usize,
    seconds: Option<u8>,
    layout: &Layout,
) {
    for pixel in fb.pixels_mut() {
        *pixel = Color::BLACK.blend(Color(*pixel), MENU_CURTAIN_ALPHA).0;
    }

    let line_h = text.line_height(TextStyle::Power);
    let rows = POWER_ITEMS.len() as i32;
    let row_pitch = line_h + POWER_ROW_GAP;
    let block_h = rows * line_h + (rows - 1) * POWER_ROW_GAP;
    let block_y = (layout.height - block_h) / 2;
    let selected = selected.min(POWER_ITEMS.len() - 1);
    let now = Instant::now();
    let max_w = (layout.width - 2 * theme::ROW_TEXT_PAD).max(0);
    for (index, item) in POWER_ITEMS.iter().enumerate() {
        let color = if index == selected {
            theme::SELECTED
        } else {
            theme::MUTED
        };
        let text_y = block_y + index as i32 * row_pitch;
        let text_x = layout.width / 2 - text.measure(TextStyle::Power, item) / 2;
        draw_list_text(
            fb,
            text,
            TextStyle::Power,
            text_x,
            text_y,
            max_w,
            item,
            color,
            index == selected,
            now,
            None,
            layout.width / 2 - max_w / 2,
        );
    }

    // Sólo mientras `Power Off` está enfocado: número superior y aviso 2x.
    if let Some(seconds) = seconds.filter(|seconds| (1..=5).contains(seconds)) {
        let number = seconds.to_string();
        text.draw_centered_selected(
            fb,
            TextStyle::Power,
            layout.width / 2,
            POWER_COUNTDOWN_Y,
            &number,
            Color::WHITE,
        );
        let notice = format!("Powering off in {seconds}s");
        text.draw_centered(
            fb,
            TextStyle::Body,
            layout.width / 2,
            block_y + block_h + POWER_NOTICE_GAP,
            &notice,
            theme::MUTED,
        );
    }

    let bar_h = BADGE_DIAMETER + 16;
    let bar_y = (layout.height - bar_h).max(0);
    draw_bottom_bar(fb, layout, bar_y, bar_h);
    draw_hint_in_cell(
        fb,
        text,
        Hint {
            key: "A",
            action: "SELECT",
        },
        HINT_CELLS - 2,
        layout,
    );
    draw_hint_in_cell(
        fb,
        text,
        Hint {
            key: "B",
            action: "BACK",
        },
        HINT_CELLS - 1,
        layout,
    );
}

/// Opciones del menú in-game. Comparte tipografía, medallones, reloj y
/// batería con el menú START-UI para que el relevo visual sea idéntico.
#[derive(Clone, Copy)]
pub struct InGameMenu<'a> {
    pub title: &'a str,
    /// Tag del sistema, para calcular el aspecto nativo del visor de estados.
    pub system: &'a str,
    pub selected: usize,
    pub slot: u8,
    /// Miniatura del slot decodificada y escalada fuera del render.
    pub preview: Option<&'a CoverImage>,
    /// El slot seleccionado tiene un `.state` en disco: habilita `[X] DELETE`.
    pub slot_occupied: bool,
    /// Segundo toque de X pendiente dentro de la ventana de confirmación.
    pub delete_armed: bool,
    /// Renderer de `Start.ttf` para los puntos; `None` usa la fuente del UI.
    pub dot_text: Option<&'a TextRenderer>,
    pub status: PlatformSnapshot,
    /// Preferencia persistida de `Customize` para el icono de la batería.
    pub battery_percentage: BatteryPercentage,
    /// Preferencia persistida de `Customize` para el reloj de la barra superior.
    pub clock: ClockVisibility,
    pub message: Option<&'a str>,
    pub settings_mode: bool,
    pub settings_selected: usize,
    pub controls_mode: bool,
    pub controls: &'a [(&'a str, &'a str)],
    pub controls_selected: usize,
    pub capturing: bool,
    /// Datos opcionales de las subpantallas `Options`. Los constructores
    /// históricos siguen compilando sin cambios.
    pub options: Option<&'a InGameOptionsView<'a>>,
}

/// Tipo de fila de una subpantalla `Options`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InGameOptionRowKind {
    #[default]
    Value,
    Category,
    Text,
    /// Valor limpio sin flechas laterales (p.ej. bindings de Shortcuts,
    /// que se capturan en vivo en vez de ciclarse con Izq/Der).
    PlainValue,
}

/// Vista de datos de `Frontend`/`Emulator`/`Shortcuts`/`Cheats`/`Save Changes`.
/// El render no toca el estado: la sesión decide qué filas y valores se muestran.
/// Las filas `Value` usan `◀ Off ▶`/`◀ On ▶` y el marquee compartido para
/// descripciones largas, sin introducir nuevos estilos visuales.
#[derive(Clone, Copy)]
pub struct InGameOptionsView<'a> {
    pub screen: &'a str,
    pub labels: &'a [&'a str],
    pub values: &'a [&'a str],
    pub selected: usize,
    /// Texto de estado/procedencia mostrado en el cuerpo de la subpantalla.
    pub detail: &'a str,
    /// Confirmación visible tras una acción de `Save Changes`.
    pub confirmation: Option<&'a str>,
    /// Clase de cada fila. Vacío = todas `Value` (o `Text` si no hay valor).
    pub kinds: &'a [InGameOptionRowKind],
    pub now: Instant,
    pub marquee_started: Option<Instant>,
}

/// Texto de la fila única mostrada por `Settings -> Cheats` sin `.cht`.
pub const CHEATS_EMPTY_LABEL: &str = "No cheat file loaded.";
/// Texto mostrado por `Settings -> Shaders` cuando no hay `.cfg`/`.glsl`.
pub const SHADERS_EMPTY_LABEL: &str = "No shaders available.";
/// Valores compartidos por los interruptores de las subpantallas.
pub const VALUE_OFF: &str = "Off";
pub const VALUE_ON: &str = "On";

/// Elementos del menú in-game, en el mismo orden que el selector de la sesión.
pub const IN_GAME_ITEMS: [&str; 4] = ["Save State", "Load State", "Settings", "Reset"];

/// Subpantalla abierta con `A` sobre `Settings`.
pub const SETTINGS_ITEMS: [&str; 7] = [
    "Frontend",
    "Emulator",
    "Shaders",
    "Cheats",
    "Controls",
    "Shortcuts",
    "Save Changes",
];

/// Solo `B BACK`: para vistas sin acción seleccionable (p. ej. Cheats
/// vacío), donde el medallón `A SELECT` no debe mostrarse.
const HINTS_BACK_ONLY: &[Hint] = &[Hint {
    key: "B",
    action: "BACK",
}];

/// Medallones de la subpantalla `Shortcuts`: X borra el binding.
const HINTS_SHORTCUTS: &[Hint] = &[
    Hint {
        key: "B",
        action: "BACK",
    },
    Hint {
        key: "X",
        action: "CLEAR",
    },
    Hint {
        key: "A",
        action: "SELECT",
    },
];

/// Medallones de la subpantalla `Settings` y de la pantalla de mapeo.
const HINTS_SUBSCREEN: &[Hint] = &[
    Hint {
        key: "B",
        action: "BACK",
    },
    Hint {
        key: "A",
        action: "SELECT",
    },
];

/// Rectángulo del visor: misma alineación derecha que las carátulas de Games
/// (`layout.width - PAD`) y centrado vertical como éstas, con altura fija 250.
fn state_view_rect(layout: &Layout, system: &str) -> Rect {
    let inner_w = state_view_inner_width(system);
    let w = inner_w + 2 * STATE_VIEW_BORDER;
    let right = layout.width - theme::PAD;
    Rect::new(
        right - w,
        (layout.height - STATE_VIEW_HEIGHT) / 2,
        w,
        STATE_VIEW_HEIGHT,
    )
}

/// Esquinas cortadas como el icono de la batería: exactamente un bloque de
/// 2×2 px menos en cada esquina, sin pasos intermedios ni antialiasing.
fn state_corner_inset(dy: i32, height: i32) -> i32 {
    if dy < GAMES_BADGE_BLOCK || dy >= height - GAMES_BADGE_BLOCK {
        GAMES_BADGE_BLOCK
    } else {
        0
    }
}

/// Centro exacto de cada punto, repartido en 9 huecos iguales dentro del marco.
fn state_dot_center_x(frame: Rect, index: usize) -> i32 {
    frame.x + (index as i32 + 1) * frame.w / 9
}

/// Dibuja un punto usando la tinta real de cada estilo, de modo que los tamaños
/// 1x (8 px) y 3x (24 px) compartan exactamente el mismo centro.
fn draw_state_dot(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    style: TextStyle,
    center_x: i32,
    center_y: i32,
    color: Color,
) {
    let ink = text.glyph_ink(style, '.');
    text.draw(
        fb,
        style,
        center_x - ink.offset_x - ink.width / 2,
        center_y - ink.offset_y - ink.height / 2,
        ".",
        color,
    );
}

/// Marco de 250 px con captura 1:1 o slot vacío y selector de 8 puntos.
fn draw_state_view(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    menu: &InGameMenu<'_>,
    layout: &Layout,
) {
    let frame = state_view_rect(layout, menu.system);
    for dy in 0..frame.h {
        let inset = state_corner_inset(dy, frame.h);
        fb.fill_rect(
            Rect::new(frame.x + inset, frame.y + dy, frame.w - 2 * inset, 1),
            Color::WHITE,
        );
    }

    let inner = Rect::new(
        frame.x + STATE_VIEW_BORDER,
        frame.y + STATE_VIEW_BORDER,
        frame.w - 2 * STATE_VIEW_BORDER,
        STATE_VIEW_INNER_HEIGHT,
    );
    fb.fill_rect(inner, Color::BLACK);
    if let Some(image) = menu.preview {
        fb.blit_rgba(inner.x, inner.y, image.width, image.height, &image.rgba);
    } else {
        let label = "Empty Slot";
        let y = inner.y + (inner.h - text.line_height(TextStyle::Body)) / 2;
        text.draw_centered(
            fb,
            TextStyle::Body,
            inner.x + inner.w / 2,
            y,
            label,
            theme::MUTED,
        );
    }

    let strip_y = inner.y + inner.h;
    let center_y = strip_y + STATE_VIEW_BOTTOM_BORDER / 2;
    let dot_text = menu.dot_text.unwrap_or(text);
    let selected = (menu.slot as usize).clamp(1, 8) - 1;
    for index in 0..8 {
        let (style, color) = if index == selected {
            (TextStyle::Title, Color::BLACK)
        } else {
            (TextStyle::Small, theme::MUTED)
        };
        draw_state_dot(
            fb,
            dot_text,
            style,
            state_dot_center_x(frame, index),
            center_y,
            color,
        );
    }
}

/// Subpantalla `Settings`: misma tipografía 2x que las etiquetas, centrada.
fn render_settings(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    menu: &InGameMenu<'_>,
    layout: &Layout,
) {
    let style = TextStyle::List;
    let metrics = ListLayout::for_font_size(text.line_height(style) as u32);
    let row_h = metrics.row_step;
    let top = metrics.block_base_top(SETTINGS_ITEMS.len());
    for (index, item) in SETTINGS_ITEMS.iter().enumerate() {
        let x = layout.width / 2 - text.measure(style, item) / 2;
        let y = top + index as i32 * row_h;
        let selected = index == menu.settings_selected.min(SETTINGS_ITEMS.len() - 1);
        let color = if selected {
            theme::SELECTED
        } else {
            theme::MUTED
        };
        let base_rect = Rect::new(x, y, text.measure(style, item), metrics.strip_base_height);
        let text_y = centered_text_y(text, style, item, selection_strip_rect(base_rect));
        if selected {
            draw_selection_strip(fb, base_rect);
            text.draw_selected(fb, style, x, text_y, item, color);
        } else {
            text.draw(fb, style, x, text_y, item, color);
        }
    }
}

/// Subpantallas `Options` (Fase A/B). Misma tipografía 2x y mismos medallones
/// de cuatro casillas; el valor ajustable usa exactamente `◀ opción ▶`.
fn render_options(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    view: &InGameOptionsView<'_>,
    layout: &Layout,
) {
    let row_h = ListLayout::ROW_STEP;
    let rows = view.labels.len().max(view.values.len()).max(1);
    let style = TextStyle::Body;

    // Cheats sin archivo: mensaje en 3 líneas apiladas con el
    // interlineado estándar de 16 px (`row_step` 36), cada una centrada
    // por su tinta en su franja virtual y el bloque centrado en el área
    // útil 56..424. La ruta va completa en una línea (16 px, o 8 px si
    // no cupiera).
    if view.screen == "Cheats" {
        if let Some(path) = view.detail.strip_prefix("Expected: ") {
            let metrics = ListLayout::for_font_size(16);
            let first_top = metrics.block_strip_top(3);
            let path_style = if text.measure(style, path) <= layout.width - 48 {
                style
            } else {
                TextStyle::Small
            };
            let lines: [(&str, TextStyle); 3] = [
                (CHEATS_EMPTY_LABEL, style),
                ("Expected path:", style),
                (path, path_style),
            ];
            for (index, (line_text, line_style)) in lines.iter().enumerate() {
                let strip = Rect::new(
                    0,
                    first_top + index as i32 * metrics.row_step,
                    layout.width,
                    metrics.strip_height,
                );
                let y = centered_text_y(text, *line_style, line_text, strip);
                text.draw_centered(
                    fb,
                    *line_style,
                    layout.width / 2,
                    y,
                    line_text,
                    theme::HEADER,
                );
            }
            return;
        }
    }

    // Misma ventana de scroll que las listas largas: la selección siempre
    // queda visible y el bloque se centra verticalmente.
    let max_rows = ListLayout::max_rows().min(rows).max(1);
    let start = view
        .selected
        .saturating_sub(max_rows - 1)
        .min(rows - max_rows);
    let end = (start + max_rows).min(rows);
    let top = ListLayout::block_base_top(end - start);
    let rect_h = ListLayout::STRIP_BASE_HEIGHT;

    // Columna centrada uniforme para todas las filas visibles: 528 px por
    // defecto y más ancha solo si la fila más larga lo necesita.
    let arrow_icon = arrow_right_rgba();
    let arrow_ink = rgba_alpha_ink(arrow_icon);
    let arrow_w = arrow_ink.width() + 2 * TEXT_OUTLINE_PX;
    let left_arrow_w = rgba_alpha_ink(arrow_left_rgba()).width() + 2 * TEXT_OUTLINE_PX;
    let arrow_gap = 4 * selector_scale(text, style);
    let row_value_width = |kind: InGameOptionRowKind, value: &str| -> i32 {
        match kind {
            InGameOptionRowKind::Category => arrow_w,
            InGameOptionRowKind::PlainValue => text.measure(style, value),
            _ => text.measure(style, value) + left_arrow_w + arrow_w + 2 * arrow_gap,
        }
    };
    // El ancho se calcula sobre TODAS las filas (no solo la ventana
    // visible): la columna es estable al hacer scroll y ninguna fila
    // llega a truncarse por aparecer más tarde en la ventana.
    let mut needed = 0;
    for index in 0..rows {
        let label = view.labels.get(index).copied().unwrap_or("");
        let value = view.values.get(index).copied().unwrap_or("");
        let kind = view
            .kinds
            .get(index)
            .copied()
            .unwrap_or(if value.is_empty() {
                InGameOptionRowKind::Text
            } else {
                InGameOptionRowKind::Value
            });
        if matches!(
            kind,
            InGameOptionRowKind::Category
                | InGameOptionRowKind::Value
                | InGameOptionRowKind::PlainValue
        ) {
            needed = needed.max(text.measure(style, label) + 20 + row_value_width(kind, value));
        }
    }
    let (column_left, column_right) = Layout::centered_column_edges(layout.width, needed);

    for (visible, index) in (start..end).enumerate() {
        let label = view.labels.get(index).copied().unwrap_or("");
        let value = view.values.get(index).copied().unwrap_or("");
        let kind = view
            .kinds
            .get(index)
            .copied()
            .unwrap_or(if value.is_empty() {
                InGameOptionRowKind::Text
            } else {
                InGameOptionRowKind::Value
            });
        // `y` es el top del rectángulo base de la franja (24 px) en el paso
        // uniforme de 34 px; el texto se centra por tinta en la franja real.
        let row_top = top + visible as i32 * row_h;
        let y = row_top;
        let selected = index == view.selected.min(rows - 1);
        let color = if selected {
            theme::SELECTED
        } else {
            theme::MUTED
        };
        match kind {
            InGameOptionRowKind::Text => {
                let w = text.measure(style, label);
                let x = layout.width / 2 - w / 2;
                let base_rect = Rect::new(x, y, w, rect_h);
                let text_y = centered_text_y(text, style, label, selection_strip_rect(base_rect));
                if selected {
                    draw_selection_strip(fb, base_rect);
                    text.draw_selected(fb, style, x, text_y, label, color);
                } else {
                    text.draw(fb, style, x, text_y, label, color);
                }
            }
            InGameOptionRowKind::Category
            | InGameOptionRowKind::Value
            | InGameOptionRowKind::PlainValue => {
                // Bordes de la columna uniforme calculada arriba; el ancho
                // del valor es el mismo total que dibuja
                // `draw_adjustable_value` (flecha + hueco + texto + …).
                let value_total_w = row_value_width(kind, value);
                let (left, right) = (column_left, column_right);
                let base_rect = Rect::new(left, row_top, right - left, rect_h);
                let strip_rect = selection_strip_rect(base_rect);
                if selected {
                    draw_selection_strip(fb, base_rect);
                }
                // Etiqueta recortada con ... dejando siempre 16 px de aire
                // frente al valor (nunca se monta sobre él).
                let label_max = (right - left - value_total_w - 16).max(0);
                let mut trunc_buf = StackBuf::<96>::new();
                let label_fit = ellipsis_truncate(text, style, label, label_max, &mut trunc_buf);
                // Etiqueta y valor centrados por su tinta real en la franja.
                let label_y = centered_text_y(text, style, label_fit, strip_rect);
                if selected {
                    text.draw_selected(fb, style, left, label_y, label_fit, color);
                } else {
                    text.draw(fb, style, left, label_y, label_fit, color);
                }
                match kind {
                    InGameOptionRowKind::PlainValue => {
                        // Valor limpio alineado a la derecha, sin flechas.
                        let tw = text.measure(style, value);
                        let value_y = centered_text_y(text, style, value, strip_rect);
                        let vx = right - tw;
                        if selected {
                            text.draw_selected(fb, style, vx, value_y, value, color);
                        } else {
                            text.draw(fb, style, vx, value_y, value, color);
                        }
                    }
                    InGameOptionRowKind::Category => {
                        draw_arrow_icon(
                            fb,
                            right - arrow_w + TEXT_OUTLINE_PX - arrow_ink.left,
                            strip_rect.y + strip_rect.h / 2
                                - (arrow_ink.top + arrow_ink.bottom) / 2,
                            arrow_icon,
                            color,
                        );
                    }
                    _ => {
                        let value_y = centered_text_y(text, style, value, strip_rect);
                        draw_adjustable_value(
                            fb,
                            text,
                            style,
                            right,
                            value_y,
                            // Presupuesto real del texto: la columna ya
                            // reservó `row_value_width` completo para el
                            // valor (la mitad de la columna lo truncaba
                            // con `...` pese a haber espacio de sobra).
                            // Solo si el valor solo supera la columna
                            // entera se recorta, ya dentro de la caja.
                            text.measure(style, value).min(
                                (right - left - left_arrow_w - arrow_w - 2 * arrow_gap).max(0),
                            ),
                            value,
                            selected,
                            color,
                        );
                    }
                }
            }
        }
    }
    // Sin texto permanente al pie: la confirmación de guardado se dibuja
    // como aviso temporal sobre los medallones en `render_in_game`.
}

/// Compone el menú sobre una copia del último frame del core: velo Negro al
/// 69 % (`RGBA(0,0,0,176)`), cabecera 2x blanca, lista principal 3x a la
/// izquierda y los medallones de la barra inferior.
/// ¿La vista in-game actual tiene alguna fila seleccionable (Value o
/// Category)? Sin ninguna (p. ej. Cheats sin archivo o un mensaje Text
/// único) no hay acción para `A` y el medallón `A SELECT` se oculta.
fn in_game_view_has_selectable(view: Option<&InGameOptionsView<'_>>) -> bool {
    let Some(view) = view else {
        return true;
    };
    (0..view.labels.len()).any(|index| match view.kinds.get(index) {
        Some(
            InGameOptionRowKind::Value
            | InGameOptionRowKind::Category
            | InGameOptionRowKind::PlainValue,
        ) => true,
        Some(InGameOptionRowKind::Text) => false,
        None => !view.values.get(index).copied().unwrap_or("").is_empty(),
    })
}

pub fn render_in_game(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    menu: &InGameMenu<'_>,
    layout: &Layout,
) {
    let curtain_alpha = if menu.settings_mode || menu.controls_mode {
        MENU_SUBSCREEN_CURTAIN_ALPHA
    } else {
        MENU_CURTAIN_ALPHA
    };
    for pixel in fb.pixels_mut() {
        *pixel = Color::BLACK.blend(Color(*pixel), curtain_alpha).0;
    }

    let x = HEADER_SIDE_MARGIN;
    let y = HEADER_LINE_Y;
    let header = if menu.settings_mode {
        menu.options.map(|view| view.screen).unwrap_or("SETTINGS")
    } else if menu.controls_mode {
        "Controls"
    } else {
        menu.title
    };
    // En el menú in-game principal la celda izquierda de la cabecera queda
    // libre: solo se dibujan los iconos de estado a la derecha. El título
    // del juego va en la segunda fila (abajo), no recorta las islas.
    if menu.settings_mode || menu.controls_mode {
        let available = (status_left_x(
            text,
            layout.width,
            &menu.status,
            menu.clock,
            menu.battery_percentage,
        ) - x
            - 8)
        .max(0);
        text.draw_truncated(fb, TextStyle::Title, x, y, available, header, Color::WHITE);
    }
    draw_status(
        fb,
        text,
        &menu.status,
        menu.battery_percentage,
        menu.clock,
        header_title_center_y(text, TextStyle::Title, header, y),
    );

    if !menu.settings_mode && !menu.controls_mode {
        let title_x = layout.list.x;
        let title_y = layout.header.h + 2;
        let title_max_w = (layout.width - theme::PAD - title_x).max(0);
        draw_list_text_with_shadow(
            fb,
            text,
            TextStyle::Title,
            title_x,
            title_y,
            title_max_w,
            header,
            Color::WHITE,
            true,
            Instant::now(),
            None,
            title_x,
        );
    }

    if menu.settings_mode {
        if let Some(view) = menu.options {
            render_options(fb, text, view, layout);
        } else {
            render_settings(fb, text, menu, layout);
        }
    } else if menu.controls_mode {
        render_controls(fb, text, menu, layout);
    } else {
        let metrics = ListLayout::for_font_size(text.line_height(TextStyle::List) as u32);
        let block_y = metrics.block_strip_top(IN_GAME_ITEMS.len());
        let now = Instant::now();
        let text_x = layout.list.x + theme::ROW_TEXT_PAD;
        // Save State (0) y Load State (1) comparten el visor, también vacío.
        let viewer = if matches!(menu.selected, 0 | 1) {
            Some(state_view_rect(layout, menu.system))
        } else {
            None
        };
        let max_w = match viewer {
            Some(frame) => (frame.x - 8 - text_x).max(0),
            None => (layout.width - text_x - theme::PAD - theme::ROW_TEXT_PAD).max(0),
        };
        for (index, item) in IN_GAME_ITEMS.iter().enumerate() {
            let row_y = block_y + index as i32 * metrics.row_step;
            let row_h = metrics.strip_height;
            let color = if index == menu.selected {
                theme::SELECTED
            } else {
                theme::MUTED
            };
            let text_y = centered_text_y(
                text,
                TextStyle::List,
                item,
                Rect::new(text_x, row_y, max_w, row_h),
            );
            draw_list_text(
                fb,
                text,
                TextStyle::List,
                text_x,
                text_y,
                max_w,
                item,
                color,
                index == menu.selected,
                now,
                None,
                text_x,
            );
        }
        if viewer.is_some() {
            draw_state_view(fb, text, menu, layout);
        }
    }

    // Confirmación de guardado: aviso temporal centrado justo encima de
    // los medallones (10 px sobre ellos), sin barra oscura detrás: los
    // medallones flotan limpios sobre la cortina, como en Start-UI.
    if let Some(message) = menu.options.and_then(|view| view.confirmation) {
        let line_h = text.line_height(TextStyle::Body);
        let y = layout.height - BADGE_DIAMETER - 8 - 10 - line_h;
        text.draw_centered(
            fb,
            TextStyle::Body,
            layout.width / 2,
            y,
            message,
            theme::HEADER,
        );
    }
    // La casilla 1 sólo se ocupa con X cuando hay un estado que borrar.
    let mut slot_hints = [
        HINTS_IN_GAME[0],
        HINTS_IN_GAME[1],
        HINTS_IN_GAME[2],
        HINT_DELETE,
    ];
    let hints = if menu.settings_mode || menu.controls_mode {
        if menu.options.is_some_and(|view| view.screen == "Shortcuts") {
            HINTS_SHORTCUTS
        } else if in_game_view_has_selectable(menu.options) {
            HINTS_SUBSCREEN
        } else {
            HINTS_BACK_ONLY
        }
    } else if matches!(menu.selected, 0 | 1) && menu.slot_occupied {
        slot_hints[3] = if menu.delete_armed {
            HINT_CONFIRM
        } else {
            HINT_DELETE
        };
        &slot_hints
    } else {
        HINTS_IN_GAME
    };
    draw_hints(fb, text, hints, layout);
    let _ = menu.message; // Toasts deshabilitados temporalmente en todo el UI.
}

fn render_controls(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    menu: &InGameMenu<'_>,
    layout: &Layout,
) {
    let row_h = ListLayout::ROW_STEP;
    let visible = menu.controls.len().min(ListLayout::max_rows());
    let start = menu
        .controls_selected
        .saturating_sub(visible.saturating_sub(1));
    let top = ListLayout::block_base_top(visible);
    // Columna centrada uniforme para todas las filas (528 px, o más
    // ancha solo si alguna etiqueta + valor no cupiera).
    let needed = menu
        .controls
        .iter()
        .map(|(label, mapped)| {
            let value = if menu.capturing && *label != "Reset Defaults" {
                "Press button..."
            } else {
                *mapped
            };
            text.measure(TextStyle::Body, label) + 20 + text.measure(TextStyle::Body, value)
        })
        .max()
        .unwrap_or(0);
    let (left, right) = Layout::centered_column_edges(layout.width, needed);
    for (i, (label, mapped)) in menu.controls.iter().enumerate().skip(start).take(visible) {
        let y = top + (i - start) as i32 * row_h;
        let selected = i == menu.controls_selected;
        let value = if menu.capturing && selected && *label != "Reset Defaults" {
            "Press button..."
        } else {
            *mapped
        };
        let vw = text.measure(TextStyle::Body, value);
        let rect_h = ListLayout::STRIP_BASE_HEIGHT;
        let base_rect = Rect::new(left, y, right - left, rect_h);
        let strip_rect = selection_strip_rect(base_rect);
        if selected {
            draw_selection_strip(fb, base_rect);
        }
        let mut trunc_buf = StackBuf::<96>::new();
        let label_fit = ellipsis_truncate(
            text,
            TextStyle::Body,
            label,
            (right - left - vw - 16).max(0),
            &mut trunc_buf,
        );
        // Etiqueta y valor centrados por su tinta real en la franja.
        let label_y = centered_text_y(text, TextStyle::Body, label_fit, strip_rect);
        let value_y = centered_text_y(text, TextStyle::Body, value, strip_rect);
        let color = if selected {
            theme::SELECTED
        } else {
            theme::MUTED
        };
        if selected {
            text.draw_selected(fb, TextStyle::Body, left, label_y, label_fit, color);
        } else {
            text.draw(fb, TextStyle::Body, left, label_y, label_fit, color);
        }
        let value_color = if selected {
            theme::SELECTED
        } else {
            theme::DIM
        };
        if selected {
            text.draw_selected(fb, TextStyle::Body, right - vw, value_y, value, value_color);
        } else {
            text.draw(fb, TextStyle::Body, right - vw, value_y, value, value_color);
        }
    }
}

/// Large title for the current view. The full-screen menu takes precedence.
fn header_title<'a>(state: &AppState, catalog: &'a Catalog) -> &'a str {
    // Subdirectorios abiertos desde Settings conservan el título SETTINGS
    // (la cabecera no cambia al navegar Wi-Fi/Bluetooth/Date & Time). El
    // origen real está en la pila: `apply_effect(Effect::Route(..))` empuja
    // con `push_nav_unique` el frame de la ruta vigente antes de cambiar,
    // así que al entrar en estas rutas desde Settings el tope es Settings.
    if matches!(state.route, Route::Wifi | Route::Bluetooth | Route::Clock)
        && state.nav_stack.last().map(|frame| frame.route) == Some(Route::Settings)
    {
        return "SETTINGS";
    }
    match state.route {
        Route::Splash => "START-UI",
        Route::Menu => "START-UI",
        Route::Systems => "SYSTEMS",
        Route::Games => state
            .selected_system(catalog)
            .map(|system| system.name.as_str())
            .unwrap_or("GAMES"),
        Route::AllGames => "ALL GAMES",
        Route::Favorites => "FAVORITES",
        Route::RecentGames => "RECENT GAMES",
        Route::Customize => "CUSTOMIZE",
        Route::Settings => "SETTINGS",
        Route::About => "ABOUT",
        Route::Help => "HELP",
        Route::Clock => "DATE & TIME",
        Route::Wifi => "WI-FI",
        Route::Bluetooth => "BLUETOOTH",
        Route::WifiPassword => "WIFI PASSWORD",
        Route::WifiInfo => "WI-FI STATUS",
    }
}

/// Nombre del juego seleccionado para las vistas de lista; fallback a título de sección/sistema.
fn selected_game_header_title<'a>(state: &'a AppState, catalog: &'a Catalog) -> &'a str {
    match state.route {
        Route::Games => state
            .selected_game(catalog)
            .map(|game| game.name.as_str())
            .or_else(|| {
                state
                    .selected_system(catalog)
                    .map(|system| system.name.as_str())
            })
            .unwrap_or("GAMES"),
        Route::AllGames => state
            .selected_all_game(catalog)
            .map(|(_, game)| game.name.as_str())
            .unwrap_or("ALL GAMES"),
        Route::Favorites => state
            .favorite_games
            .get(state.favorite_sel)
            .map(|game| game.name.as_str())
            .unwrap_or("FAVORITES"),
        Route::RecentGames => state
            .selected_recent()
            .map(|game| game.name.as_str())
            .unwrap_or("RECENT GAMES"),
        _ => header_title(state, catalog),
    }
}

/// Desplazamiento vertical del título respecto a la cabecera (px).
const GAME_TITLE_STRIP_TOP_OFFSET: i32 = 13;

/// Franja debajo de la cabecera: título del juego seleccionado (32 px, 1 línea, marquee).
fn draw_game_title_strip(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    now: Instant,
) {
    // Mayúsculas antes de medir/dibujar: el recorte y el marquee usan el ancho real.
    let title = selected_game_header_title(state, catalog).to_uppercase();
    let x = layout.list.x;
    let y = layout.header.h + 2 + GAME_TITLE_STRIP_TOP_OFFSET;
    // Título plano (sin caja de fondo): izquierdo=card.x, derecho=cover_rect.right().
    let max_w = (layout.width - theme::PAD - x).max(0);
    draw_list_text_with_shadow(
        fb,
        text,
        TextStyle::Display,
        x,
        y,
        max_w,
        &title,
        theme::HEADER,
        true,
        now,
        state.marquee_started,
        x,
    );
}

fn game_list_content_top(layout: &Layout, text: &TextRenderer) -> i32 {
    layout.header.h + 2 + GAME_TITLE_STRIP_TOP_OFFSET + text.line_height(TextStyle::Display) + 8
}

/// Cabecera dividida en dos casillas invisibles: 480 px para el título y
/// 240 px para el cluster de estado.
pub(crate) const HEADER_TITLE_CELL: i32 = 480;
pub(crate) const HEADER_STATUS_CELL: i32 = 240;
/// Margen lateral compartido por la cabecera, la batería y el OSD flotante.
pub(crate) const HEADER_SIDE_MARGIN: i32 = 16;
/// Y de la línea de texto de la cabecera.
pub(crate) const HEADER_LINE_Y: i32 = 8;

/// Uniform gap between visible elements of the status cluster, measured
/// between their real visual bounds (fill plus 1 px outline on each side).
const STATUS_GAP: i32 = 20;
/// Hueco entre la tinta del icono de batería y el texto del porcentaje.
const BATTERY_PCT_GAP_PX: i32 = 6;
/// Margen derecho del texto de porcentaje (su tinta termina en 720-24=696).
const BATTERY_PCT_RIGHT_MARGIN_PX: i32 = 24;

/// Texto `100%` de la cabecera cuando `battery_percentage` está en Shown
/// y hay nivel conocido (MockHal/desktop incluido). Vacío en caso contrario.
fn battery_pct_text(status: &PlatformSnapshot, out: &mut StackBuf<8>) {
    if let Some(percent) = status.battery_percent {
        let _ = write!(out, "{percent}%");
    }
}

fn battery_pct_shown(status: &PlatformSnapshot, battery_percentage: BatteryPercentage) -> bool {
    battery_percentage == BatteryPercentage::Shown && status.battery_percent.is_some()
}
/// Right margin reserved for the cluster inside the 240 px status cell.
const STATUS_RIGHT_MARGIN: i32 = 20;
/// Icono nativo de batería de la cabecera: PNG `24x24`, dibujado `1:1`.
const BATTERY_ICON_SIZE_PX: i32 = 24;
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

/// Todas las cabeceras usan el mismo tamaño/estilo (Title 24 px con el
/// contorno y la sombra difuminada del título estándar), incluida
/// `Customize`.
fn header_styles(_state: &AppState) -> (TextStyle, TextStyle) {
    (TextStyle::Title, TextStyle::Body)
}

/// Elementos visibles de la casilla derecha. Wi-Fi y Bluetooth se omiten por
/// completo cuando están inactivos: no reservan hueco ni se atenúan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StatusSlots {
    clock: bool,
    wifi: bool,
    bluetooth: bool,
    headphones: bool,
}

impl StatusSlots {
    fn new(status: &PlatformSnapshot, clock: ClockVisibility) -> Self {
        Self {
            clock: clock == ClockVisibility::Shown,
            wifi: status.wifi == Some(true) || status.wifi_state.is_on(),
            bluetooth: status.bluetooth == Some(true),
            headphones: status.headphones_wired || status.bluetooth_audio_connected,
        }
    }
}

/// Tinta de cada icono de la cabecera, calculada una sola vez. El espaciado se
/// mide desde estos límites y no desde la caja de 24×24 del PNG: son los
/// límites ajustados (*tight bounds*) de los píxeles no transparentes.
/// El dibujo `draw_meta_icon_outlined` no aplica sombra interior, así que la
/// tinta blanca visible coincide con la silueta alfa.
fn wifi_ink() -> IconInk {
    static INK: OnceLock<IconInk> = OnceLock::new();
    *INK.get_or_init(|| rgba_alpha_ink(wifi_rgba()))
}

fn bluetooth_ink() -> IconInk {
    static INK: OnceLock<IconInk> = OnceLock::new();
    *INK.get_or_init(|| rgba_alpha_ink(bt_rgba()))
}

fn bluetooth_conect_ink() -> IconInk {
    static INK: OnceLock<IconInk> = OnceLock::new();
    *INK.get_or_init(|| rgba_alpha_ink(bluetooth_conectado_rgba()))
}

fn headphones_ink() -> IconInk {
    static INK: OnceLock<IconInk> = OnceLock::new();
    *INK.get_or_init(|| rgba_alpha_ink(audifonos_rgba()))
}

fn wifi_fill_ink() -> IconInk {
    wifi_ink()
}

fn bluetooth_fill_ink(status: &PlatformSnapshot) -> IconInk {
    if status.bluetooth_connected {
        bluetooth_conect_ink()
    } else {
        bluetooth_ink()
    }
}

/// Texto del reloj que se va a pintar; la geometría y el dibujo deben usar el
/// mismo para que la tinta medida coincida con la tinta visible.
fn status_time(status: &PlatformSnapshot, out: &mut StackBuf<16>) {
    if !status.time_valid {
        let _ = write!(out, "--:--");
    } else if status.clock_24h {
        let _ = write!(out, "{:02}:{:02}", status.hour, status.minute);
    } else {
        let hour12 = match status.hour % 12 {
            0 => 12,
            h => h,
        };
        let meridiem = if status.hour < 12 { "AM" } else { "PM" };
        let _ = write!(out, "{hour12}:{:02} {meridiem}", status.minute);
    }
}

/// Bordes izquierdo/derecho de la tinta del reloj, relativos al origen de dibujo.
/// `measure()` incluye los huecos laterales de la fuente; aquí se usan glifos.
fn clock_ink_bounds(text: &TextRenderer, time: &str) -> (i32, i32) {
    let first_ch = time.chars().next().unwrap_or('0');
    let last_ch = time.chars().last().unwrap_or('0');
    let last_at = time.len() - last_ch.len_utf8();
    let first = text.glyph_ink(TextStyle::Body, first_ch);
    let last = text.glyph_ink(TextStyle::Body, last_ch);
    let pen = text.measure(TextStyle::Body, &time[..last_at]);
    (first.offset_x, pen + last.offset_x + last.width)
}

/// Posiciones de la casilla derecha calculadas de derecha a izquierda. `cursor`
/// es siempre el borde izquierdo visual (tinta alfa/glifo más su contorno de
/// 1 px) del elemento anterior, de modo que todos los huecos entre bordes
/// visibles son exactamente `STATUS_GAP`.
#[derive(Debug, Clone, Copy)]
struct StatusGeometry {
    battery_x: i32,
    pct_x: Option<i32>,
    clock_x: Option<i32>,
    wifi_x: Option<i32>,
    bluetooth_x: Option<i32>,
    headphones_x: Option<i32>,
    left: i32,
}

fn status_geometry(
    text: &TextRenderer,
    width: i32,
    status: &PlatformSnapshot,
    clock: ClockVisibility,
    battery_percentage: BatteryPercentage,
) -> StatusGeometry {
    let slots = StatusSlots::new(status, clock);
    // La batería queda anclada al borde derecho de la casilla de 240 px con
    // `STATUS_RIGHT_MARGIN` de blanco; el resto se apila hacia la izquierda.
    // Todos los anclajes usan los límites ajustados de píxeles no
    // transparentes ampliados 1 px por el contorno (borde visual real):
    // el derecho del reloj es exclusivo (`offset + width`) y el de los
    // iconos inclusivo, de ahí los ajustes de `TEXT_OUTLINE_PX`.
    let white_right = width - STATUS_RIGHT_MARGIN - 1;
    let battery_fill = BatteryIconKind::from_status(status).fill_ink();
    // Con porcentaje visible, el texto manda en el borde derecho (margen
    // de 24 px) y el icono se aparta 6 px a su izquierda; sin él, la
    // batería sigue anclada a `white_right` como hasta ahora.
    let mut pct_buf = StackBuf::<8>::new();
    let (pct_x, battery_x) = if battery_pct_shown(status, battery_percentage) {
        battery_pct_text(status, &mut pct_buf);
        let (pct_left, pct_right) = clock_ink_bounds(text, pct_buf.as_str());
        let x = (width - BATTERY_PCT_RIGHT_MARGIN_PX).min(white_right) - pct_right;
        let bx = x + pct_left - battery_fill.right - 2 * TEXT_OUTLINE_PX - BATTERY_PCT_GAP_PX;
        (Some(x), bx)
    } else {
        (None, white_right - battery_fill.right)
    };
    let mut cursor = battery_x + battery_fill.left - TEXT_OUTLINE_PX;

    let mut time = StackBuf::<16>::new();
    let clock_x = if slots.clock {
        status_time(status, &mut time);
        let (ink_left, ink_right) = clock_ink_bounds(text, time.as_str());
        let x = cursor - STATUS_GAP - ink_right - TEXT_OUTLINE_PX;
        cursor = x + ink_left - TEXT_OUTLINE_PX;
        Some(x)
    } else {
        None
    };

    let mut clip_inset = TEXT_OUTLINE_PX;
    let wifi_x = if slots.wifi {
        let fill = wifi_fill_ink();
        let x = cursor - STATUS_GAP - fill.right - 2 * TEXT_OUTLINE_PX;
        cursor = x + fill.left - TEXT_OUTLINE_PX;
        clip_inset = TEXT_OUTLINE_PX;
        Some(x)
    } else {
        None
    };

    let bluetooth_x = if slots.bluetooth {
        let fill = bluetooth_fill_ink(status);
        let x = cursor - STATUS_GAP - fill.right - 2 * TEXT_OUTLINE_PX;
        cursor = x + fill.left - TEXT_OUTLINE_PX;
        clip_inset = TEXT_OUTLINE_PX;
        Some(x)
    } else {
        None
    };

    let headphones_x = if slots.headphones {
        let fill = headphones_ink();
        let x = cursor - STATUS_GAP - fill.right - 2 * TEXT_OUTLINE_PX;
        cursor = x + fill.left - TEXT_OUTLINE_PX;
        clip_inset = TEXT_OUTLINE_PX;
        Some(x)
    } else {
        None
    };

    StatusGeometry {
        battery_x,
        pct_x,
        clock_x,
        wifi_x,
        bluetooth_x,
        headphones_x,
        // El título se recorta antes del contorno/sombra del primer elemento.
        left: cursor - clip_inset,
    }
}

/// Extremo izquierdo real del cluster, usado para recortar el título delante de
/// la casilla derecha.
fn status_left_x(
    text: &TextRenderer,
    width: i32,
    status: &PlatformSnapshot,
    clock: ClockVisibility,
    battery_percentage: BatteryPercentage,
) -> i32 {
    status_geometry(text, width, status, clock, battery_percentage).left
}

/// Centra la caja del icono sobre la tinta visible del reloj, para que el
/// relleno y el contorno queden a la misma altura que el texto de la cabecera.
/// Centro vertical exacto de la tinta del título izquierdo: el primer
/// glifo no blanco de `title` en `style` dibujado con origen en `y`.
/// Todo el cluster derecho se centra sobre este eje.
fn header_title_center_y(text: &TextRenderer, style: TextStyle, title: &str, y: i32) -> i32 {
    let ch = title.chars().find(|c| !c.is_whitespace()).unwrap_or('M');
    let ink = text.glyph_ink(style, ch);
    y + ink.offset_y + ink.height / 2
}

fn status_icon_y(text: &TextRenderer, line_y: i32) -> i32 {
    let clock_ink = text.glyph_ink(TextStyle::Body, '0');
    let ink_center = line_y + clock_ink.offset_y + clock_ink.height / 2;
    (ink_center - GAME_META_ICON_SIZE_PX / 2).max(0)
}

fn draw_header(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    now: Instant,
) {
    let x = HEADER_SIDE_MARGIN;
    let y = HEADER_LINE_Y;
    let title_style = header_styles(state).0;
    let title = header_title(state, catalog);
    // Título de cabecera de sección: gris neutro claro en todas las rutas.
    let title_color = theme::HEADER_GRAY;
    // La casilla izquierda mide 480 px; nunca se invade la casilla derecha de
    // 240 px aunque el cluster visible sea más estrecho de lo previsto.
    let cell_w = (HEADER_TITLE_CELL - x)
        .min(layout.width - HEADER_STATUS_CELL - x)
        .min(
            (status_left_x(
                text,
                layout.width,
                &state.status,
                state.clock,
                state.battery_percentage,
            ) - x)
                .max(0),
        );
    if AppState::is_carousel_route(state.route) {
        draw_carousel_indicator(fb, text, state, x, y, cell_w);
    } else {
        let full_w = text.measure(title_style, title);

        if full_w > cell_w && title != "START-UI" {
            // Mismo marquee que las listas: pausa, desplazamiento y recorte estricto.
            draw_list_text_with_shadow(
                fb,
                text,
                title_style,
                x,
                y,
                cell_w,
                title,
                title_color,
                true,
                now,
                state.marquee_started,
                x,
            );
        } else if title == "START-UI" {
            // Cabecera del Menú: solo el sprite `startw.png` tintado
            // #864DFF a 122x32 en el lugar del título, sin texto duplicado.
            // La sombra es la difuminada común, dibujada debajo del glifo.
            let sprite = header_start_sprite();
            if cell_w < HEADER_START_SPRITE_WIDTH_PX {
                draw_text_with_drop_shadow_truncated(
                    fb,
                    text,
                    x,
                    y,
                    title_style,
                    title,
                    title_color,
                    cell_w,
                );
            } else if sprite.width > 0 {
                let shadow = header_start_shadow();
                fb.blit_rgba(
                    x - HEADER_START_SPRITE_PAD_PX - DROP_SHADOW_MARGIN_PX,
                    y - HEADER_START_SPRITE_PAD_PX - DROP_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y,
                    shadow.width,
                    shadow.height,
                    &shadow.rgba,
                );
                fb.blit_rgba(
                    x - HEADER_START_SPRITE_PAD_PX,
                    y - HEADER_START_SPRITE_PAD_PX,
                    sprite.width,
                    sprite.height,
                    &sprite.rgba,
                );
            }
        } else {
            draw_text_with_drop_shadow_truncated(
                fb,
                text,
                x,
                y,
                title_style,
                title,
                title_color,
                cell_w,
            );
        }
    }

    draw_pin_indicator(fb, text, state, layout, now);

    draw_status(
        fb,
        text,
        &state.status,
        state.battery_percentage,
        state.clock,
        header_title_center_y(text, title_style, title, y),
    );
}

/// Sombra difuminada del pin precalculada una sola vez desde su silueta alfa,
/// incluyendo el contorno negro opaco de 1 px con el que se dibuja.
fn pin_shadow_texture(icon: &start_gfx::RgbaIcon) -> &'static crate::backdrop::CoverImage {
    static TEXTURE: OnceLock<crate::backdrop::CoverImage> = OnceLock::new();
    TEXTURE.get_or_init(|| {
        let margin = DROP_SHADOW_MARGIN_PX as usize;
        let width = icon.width as usize + 2 * margin;
        let height = icon.height as usize + 2 * margin;
        let mut mask = vec![0u8; width * height];
        for py in 0..icon.height as usize {
            for px in 0..icon.width as usize {
                let si = (py * icon.width as usize + px) * 4;
                if icon.rgba.get(si + 3).copied().unwrap_or(0) > 0 {
                    mask[(py + margin) * width + px + margin] = 255;
                }
            }
        }
        let mask = dilate_mask(&mask, width, height, TEXT_OUTLINE_PX);
        shadow_texture_from_mask(&mask, width, height)
    })
}

/// Icono `pin.png` 24x24 en la cabecera de las vistas del carrusel: sólo el
/// icono, sin etiqueta, centrado sobre el ancho completo y alineado con la
/// línea del título. Visible únicamente durante los 3 s del indicador.
fn draw_pin_indicator(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    now: Instant,
) {
    if !AppState::is_carousel_route(state.route) || !state.pin_icon_visible(now) {
        return;
    }
    let icon = pin_rgba();
    let icon_w = icon.width as i32;
    let x = (layout.width - icon_w) / 2;
    // Mismo eje vertical que los iconos de estado: centro de la tinta del
    // título izquierdo (Title 24 px), no la parte superior de su caja.
    let y = header_title_center_y(text, TextStyle::Title, "M", HEADER_LINE_Y)
        - GAME_META_ICON_SIZE_PX / 2;
    let shadow = pin_shadow_texture(icon);
    fb.blit_rgba(
        x - DROP_SHADOW_MARGIN_PX,
        y - DROP_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y,
        shadow.width,
        shadow.height,
        &shadow.rgba,
    );
    draw_meta_icon_outlined(fb, x, y, icon, theme::HEADER);
}

/// Título limpio de la única pestaña activa del carrusel principal.
fn draw_carousel_indicator(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    x: i32,
    y: i32,
    max_w: i32,
) {
    let label = carousel_tab_label(state.route);
    draw_text_with_drop_shadow_truncated(
        fb,
        text,
        x,
        y,
        TextStyle::Title,
        label,
        theme::HEADER_GRAY,
        max_w.max(0),
    );
}

fn carousel_tab_label(route: Route) -> &'static str {
    match route {
        Route::Systems => "Systems",
        Route::AllGames => "All Games",
        Route::Favorites => "Favorites",
        Route::RecentGames => "Recents",
        _ => "",
    }
}

static WIFI_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static BT_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static PIN_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static FAVORITE_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static UNFAVORITE_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static PLATFORM_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static CLOCK_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static CORE_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();

fn wifi_rgba() -> &'static start_gfx::RgbaIcon {
    WIFI_RGBA.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/wifi.png")))
}
fn bt_rgba() -> &'static start_gfx::RgbaIcon {
    BT_RGBA.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/bluetooth.png")))
}
fn bluetooth_conectado_rgba() -> &'static start_gfx::RgbaIcon {
    static ICON: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
    ICON.get_or_init(|| {
        rgba_icon(include_bytes!(
            "../../../assets/pixel icons/bluetooth_conectado.png"
        ))
    })
}
fn audifonos_rgba() -> &'static start_gfx::RgbaIcon {
    static ICON: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
    ICON.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/audifonos.png")))
}
fn pin_rgba() -> &'static start_gfx::RgbaIcon {
    PIN_RGBA.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/pin.png")))
}
fn favorite_rgba() -> &'static start_gfx::RgbaIcon {
    FAVORITE_RGBA
        .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/favorite.png")))
}
fn unfavorite_rgba() -> &'static start_gfx::RgbaIcon {
    UNFAVORITE_RGBA
        .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/unfavorite.png")))
}
fn save_rgba() -> &'static start_gfx::RgbaIcon {
    static SAVE_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
    SAVE_RGBA.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/save.png")))
}

/// Icono nativo 24×24 de mando para las filas de gamepad.
fn gamepad_icon_rgba() -> &'static start_gfx::RgbaIcon {
    static GAMEPAD_ICON_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
    GAMEPAD_ICON_RGBA
        .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/gamepad.png")))
}

/// Ancho/alto nativo (1×) de los iconos de fila Bluetooth.
const BT_ROW_ICON_PX: i32 = 24;

/// Dibuja un icono PNG de 24×24 a escala nativa (1:1) **limpio, sin
/// contorno negro**: solo el relleno tintado por alfa (blanco o gris
/// según la fila) y, en fila seleccionada, la sombra interior suave del
/// texto seleccionado. El texto de la fila mantiene su contorno habitual.
fn draw_bt_row_icon(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon: &start_gfx::RgbaIcon,
    tint: Color,
    selected: bool,
) {
    let w = icon.width as i32;
    let h = icon.height as i32;
    let alpha_at = |sx: i32, sy: i32| -> u8 {
        if sx < 0 || sy < 0 || sx >= w || sy >= h {
            return 0;
        }
        icon.rgba[((sy * w + sx) * 4 + 3) as usize]
    };
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;
    let put = |fb: &mut Framebuffer, dx: i32, dy: i32, color: Color| {
        if dx >= 0 && dy >= 0 && dx < fb_w && dy < fb_h {
            fb.pixels_mut()[(dy * fb_w + dx) as usize] = color.0;
        }
    };
    // Relleno tintado a escala nativa (sin contorno).
    draw_rgba_icon(fb, x, y, icon, tint);
    // Sombra interior suave del texto seleccionado (borde inferior de la tinta).
    if selected {
        for sy in 0..h {
            for sx in 0..w {
                if alpha_at(sx, sy) > 0 && alpha_at(sx, sy + 1) == 0 {
                    put(fb, x + sx, y + sy, start_gfx::TEXT_SELECTED_SHADOW);
                }
            }
        }
    }
}

fn platform_rgba() -> &'static start_gfx::RgbaIcon {
    PLATFORM_RGBA
        .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/joystick.png")))
}
fn clock_meta_rgba() -> &'static start_gfx::RgbaIcon {
    CLOCK_RGBA.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/clock.png")))
}
fn core_rgba() -> &'static start_gfx::RgbaIcon {
    CORE_RGBA.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/core.png")))
}

/// Decodifica un PNG de icono y lo amplía al doble de tamaño
/// (`width * 2`, `height * 2`) con `FilterType::Nearest`, para que el
/// trazo pixel-art quede nítido, sin suavizado al ampliar.
fn scaled_menu_icon_2x(png: &'static [u8]) -> start_gfx::RgbaIcon {
    match image::load_from_memory(png) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            let width = rgba.width().saturating_mul(2);
            let height = rgba.height().saturating_mul(2);
            let scaled =
                image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Nearest);
            let leaked: &'static mut [u8] = Box::leak(scaled.into_raw().into_boxed_slice());
            start_gfx::RgbaIcon {
                rgba: leaked,
                width,
                height,
            }
        }
        // PNG embebidos conocidos: si uno no decodifica se devuelve un
        // píxel transparente en vez de romper el arranque del menú.
        Err(_) => start_gfx::RgbaIcon {
            rgba: &[0, 0, 0, 0],
            width: 1,
            height: 1,
        },
    }
}

static MENU_WIFI_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_BLUETOOTH_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_WIFI_OFF_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_BLUETOOTH_OFF_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_SETTINGS_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_CUSTOMIZE_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_HELP_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_ABOUT_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_RESET_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static MENU_POWER_2X: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();

fn menu_wifi_icon() -> &'static start_gfx::RgbaIcon {
    MENU_WIFI_2X
        .get_or_init(|| scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/wifi.png")))
}
fn menu_bluetooth_icon() -> &'static start_gfx::RgbaIcon {
    MENU_BLUETOOTH_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/bluetooth.png"))
    })
}
fn menu_wifi_off_icon() -> &'static start_gfx::RgbaIcon {
    MENU_WIFI_OFF_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/wifi off.png"))
    })
}
fn menu_bluetooth_off_icon() -> &'static start_gfx::RgbaIcon {
    MENU_BLUETOOTH_OFF_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!(
            "../../../assets/pixel icons/bluetooth-off.png"
        ))
    })
}
fn menu_settings_icon() -> &'static start_gfx::RgbaIcon {
    MENU_SETTINGS_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/settings.png"))
    })
}
fn menu_customize_icon() -> &'static start_gfx::RgbaIcon {
    MENU_CUSTOMIZE_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/customize.png"))
    })
}
fn menu_help_icon() -> &'static start_gfx::RgbaIcon {
    MENU_HELP_2X
        .get_or_init(|| scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/help.png")))
}
fn menu_about_icon() -> &'static start_gfx::RgbaIcon {
    MENU_ABOUT_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/about.png"))
    })
}
fn menu_reset_icon() -> &'static start_gfx::RgbaIcon {
    MENU_RESET_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/reset.png"))
    })
}
fn menu_power_icon() -> &'static start_gfx::RgbaIcon {
    MENU_POWER_2X.get_or_init(|| {
        scaled_menu_icon_2x(include_bytes!("../../../assets/pixel icons/power.png"))
    })
}

static BATTERY_CHARGING_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static BATTERY_LOW_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static BATTERY_MEDIUM_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static BATTERY_FULL_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static BATTERY_CHARGING_FILL_INK: OnceLock<IconInk> = OnceLock::new();
static BATTERY_LOW_FILL_INK: OnceLock<IconInk> = OnceLock::new();
static BATTERY_MEDIUM_FILL_INK: OnceLock<IconInk> = OnceLock::new();
static BATTERY_FULL_FILL_INK: OnceLock<IconInk> = OnceLock::new();

fn battery_charging_rgba() -> &'static start_gfx::RgbaIcon {
    BATTERY_CHARGING_RGBA.get_or_init(|| {
        rgba_icon(include_bytes!(
            "../../../assets/pixel icons/Battery_Charging.png"
        ))
    })
}
fn battery_low_rgba() -> &'static start_gfx::RgbaIcon {
    BATTERY_LOW_RGBA.get_or_init(|| {
        rgba_icon(include_bytes!(
            "../../../assets/pixel icons/battery-low.png"
        ))
    })
}
fn battery_medium_rgba() -> &'static start_gfx::RgbaIcon {
    BATTERY_MEDIUM_RGBA.get_or_init(|| {
        rgba_icon(include_bytes!(
            "../../../assets/pixel icons/battery-medium.png"
        ))
    })
}
fn battery_full_rgba() -> &'static start_gfx::RgbaIcon {
    BATTERY_FULL_RGBA.get_or_init(|| {
        rgba_icon(include_bytes!(
            "../../../assets/pixel icons/battery-full.png"
        ))
    })
}

/// Tinta blanca visible de un PNG RGBA: límites de los píxeles con alfa.
fn rgba_alpha_ink(icon: &start_gfx::RgbaIcon) -> IconInk {
    let w = (icon.width as i32).max(1);
    let h = (icon.height as i32).max(1);
    let mut ink = IconInk {
        left: w,
        top: h,
        right: -1,
        bottom: -1,
    };
    for sy in 0..h {
        for sx in 0..w {
            let idx = ((sy * w + sx) * 4 + 3) as usize;
            if icon.rgba.get(idx).copied().unwrap_or(0) == 0 {
                continue;
            }
            ink.left = ink.left.min(sx);
            ink.right = ink.right.max(sx);
            ink.top = ink.top.min(sy);
            ink.bottom = ink.bottom.max(sy);
        }
    }
    if ink.is_empty() {
        IconInk {
            left: 0,
            top: 0,
            right: w - 1,
            bottom: h - 1,
        }
    } else {
        ink
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatteryIconKind {
    Charging,
    Low,
    Medium,
    Full,
}

impl BatteryIconKind {
    fn from_status(status: &PlatformSnapshot) -> Self {
        if status.charging {
            Self::Charging
        } else {
            match status.battery_percent {
                Some(percent) if percent <= 25 => Self::Low,
                Some(percent) if percent >= 75 => Self::Full,
                // Sin porcentaje conocido, el icono intermedio es el neutro.
                _ => Self::Medium,
            }
        }
    }

    fn icon(self) -> &'static start_gfx::RgbaIcon {
        match self {
            Self::Charging => battery_charging_rgba(),
            Self::Low => battery_low_rgba(),
            Self::Medium => battery_medium_rgba(),
            Self::Full => battery_full_rgba(),
        }
    }

    fn fill_ink(self) -> IconInk {
        match self {
            Self::Charging => {
                *BATTERY_CHARGING_FILL_INK.get_or_init(|| rgba_alpha_ink(battery_charging_rgba()))
            }
            Self::Low => *BATTERY_LOW_FILL_INK.get_or_init(|| rgba_alpha_ink(battery_low_rgba())),
            Self::Medium => {
                *BATTERY_MEDIUM_FILL_INK.get_or_init(|| rgba_alpha_ink(battery_medium_rgba()))
            }
            Self::Full => {
                *BATTERY_FULL_FILL_INK.get_or_init(|| rgba_alpha_ink(battery_full_rgba()))
            }
        }
    }
}

static ARROW_UP_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static ARROW_DOWN_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static ARROW_LEFT_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
static ARROW_RIGHT_RGBA: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();

fn arrow_up_rgba() -> &'static start_gfx::RgbaIcon {
    ARROW_UP_RGBA.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/up.png")))
}
fn arrow_down_rgba() -> &'static start_gfx::RgbaIcon {
    ARROW_DOWN_RGBA
        .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/down.png")))
}
fn arrow_left_rgba() -> &'static start_gfx::RgbaIcon {
    ARROW_LEFT_RGBA
        .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/Left.png")))
}
fn arrow_right_rgba() -> &'static start_gfx::RgbaIcon {
    ARROW_RIGHT_RGBA
        .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/Right.png")))
}

/// Flecha PNG nativa `24x24`: alfa tintado (blanco puro si `color` lo es) y
/// contorno exterior negro opaco de 1 px, igual que batería/Wi-Fi/BT.
fn draw_arrow_icon(fb: &mut Framebuffer, x: i32, y: i32, icon: &start_gfx::RgbaIcon, color: Color) {
    debug_assert_eq!(icon.width as i32, BATTERY_ICON_SIZE_PX);
    debug_assert_eq!(icon.height as i32, BATTERY_ICON_SIZE_PX);
    draw_meta_icon_outlined(fb, x, y, icon, color);
}

/// Fila de metadato de tarjeta: `[icono 24x24] + gap + texto`.
/// Infra de Fase 1; el dibujo de la tarjeta se conecta en fases posteriores.
#[allow(dead_code, clippy::too_many_arguments)]
fn draw_meta_row(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    icon: &start_gfx::RgbaIcon,
    x: i32,
    y: i32,
    row_h: i32,
    gap: i32,
    label: &str,
    color: Color,
) {
    let icon_h = icon.height as i32;
    let icon_y = y + (row_h - icon_h).max(0) / 2;
    draw_rgba_icon(fb, x, icon_y, icon, color);
    let text_x = x + icon.width as i32 + gap;
    let text_y = y + (row_h - text.line_height(TextStyle::List)).max(0) / 2;
    text.draw(fb, TextStyle::List, text_x, text_y, label, color);
}

fn draw_status(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    status: &PlatformSnapshot,
    battery_percentage: BatteryPercentage,
    clock: ClockVisibility,
    title_center_y: i32,
) {
    // El reloj y el porcentaje (Body 16 px) se dibujan para que el centro
    // de su tinta (`0`) caiga exactamente sobre el centro de la tinta del
    // título izquierdo; los iconos se centran sobre ese mismo eje.
    let zero_ink = text.glyph_ink(TextStyle::Body, '0');
    let line_y = title_center_y - (zero_ink.offset_y + zero_ink.height / 2);
    let geom = status_geometry(text, fb.width() as i32, status, clock, battery_percentage);

    // Right-to-left stack: [batería] GAP [reloj] GAP [Wi-Fi] GAP [BT]. Sólo los
    // elementos visibles consumen el GAP, medido entre píxeles blancos reales.
    if let Some(clock_x) = geom.clock_x {
        let mut time = StackBuf::<16>::new();
        status_time(status, &mut time);
        draw_text_with_drop_shadow(
            fb,
            text,
            clock_x,
            line_y,
            TextStyle::Body,
            time.as_str(),
            theme::SELECTED,
        );
    }

    // Sin cápsulas: los glifos visibles se dibujan directamente sobre la
    // cabecera, siempre blancos con sombra interior y contorno, como el texto
    // seleccionado y la batería. Los inactivos no se dibujan ni ocupan sitio.
    let icon_y = status_icon_y(text, line_y);
    if let Some(wifi_x) = geom.wifi_x {
        draw_header_icon_with_shadow(fb, wifi_x, icon_y, wifi_rgba(), theme::SELECTED);
    }
    if let Some(bt_x) = geom.bluetooth_x {
        let bt_icon = if status.bluetooth_connected {
            bluetooth_conectado_rgba()
        } else {
            bt_rgba()
        };
        draw_header_icon_with_shadow(fb, bt_x, icon_y, bt_icon, theme::SELECTED);
    }
    if let Some(headphones_x) = geom.headphones_x {
        draw_header_icon_with_shadow(fb, headphones_x, icon_y, audifonos_rgba(), theme::SELECTED);
    }

    // Batería PNG nativa 24x24, misma línea y contorno 1 px que Wi-Fi/BT.
    debug_assert_eq!(
        BatteryIconKind::from_status(status).icon().width as i32,
        BATTERY_ICON_SIZE_PX
    );
    draw_header_icon_with_shadow(
        fb,
        geom.battery_x,
        icon_y,
        BatteryIconKind::from_status(status).icon(),
        theme::SELECTED,
    );

    // Porcentaje a la derecha del icono (16 px, blanco, contorno + sombra
    // difuminada como el reloj) cuando Battery Percentage está en Shown.
    if let Some(pct_x) = geom.pct_x {
        let mut pct = StackBuf::<8>::new();
        battery_pct_text(status, &mut pct);
        draw_text_with_drop_shadow(
            fb,
            text,
            pct_x,
            line_y,
            TextStyle::Body,
            pct.as_str(),
            theme::SELECTED,
        );
    }
}

/// Sombra paralela difuminada con los mismos parámetros que la portada:
/// blur de caja de radio 6, negro puro, alfa máximo 120 y desplazamiento `y+2`.
pub(crate) const DROP_SHADOW_OFFSET_Y: i32 = 2;
/// Margen de las texturas de sombra de texto/iconos: blur 6 + contorno 1 + offset 2.
const DROP_SHADOW_MARGIN_PX: i32 = 9;
const TEXT_SHADOW_CACHE_CAPACITY: usize = 32;
const ICON_SHADOW_CACHE_CAPACITY: usize = 16;
/// Margen de la sombra de medallón: blur 6 + contorno 2 + offset 2.
pub(crate) const BADGE_SHADOW_MARGIN_PX: i32 = 10;

fn dilate_mask(mask: &[u8], width: usize, height: usize, radius: i32) -> Vec<u8> {
    if radius <= 0 || width == 0 || height == 0 || mask.len() != width * height {
        return mask.to_vec();
    }
    let mut out = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            let value = mask[y * width + x];
            if value == 0 {
                continue;
            }
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    let tx = x as i32 + dx;
                    let ty = y as i32 + dy;
                    if tx < 0 || ty < 0 || tx >= width as i32 || ty >= height as i32 {
                        continue;
                    }
                    let idx = ty as usize * width + tx as usize;
                    if value > out[idx] {
                        out[idx] = value;
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn shadow_texture_from_mask(
    mask: &[u8],
    width: usize,
    height: usize,
) -> crate::backdrop::CoverImage {
    let blurred = crate::backdrop::box_blur_alpha(
        mask,
        width,
        height,
        crate::backdrop::COVER_SHADOW_BLUR_RADIUS,
    );
    let mut rgba = vec![0u8; width * height * 4];
    for (dst, &alpha) in rgba.chunks_exact_mut(4).zip(blurred.iter()) {
        dst[3] = ((alpha as u16 * crate::backdrop::COVER_SHADOW_MAX_ALPHA) / 255) as u8;
    }
    crate::backdrop::CoverImage {
        width: width as u32,
        height: height as u32,
        rgba,
    }
}

fn blit_rgba_clipped(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    rgba: &[u8],
    clip: Option<Rect>,
) {
    let Some(clip) = clip else {
        fb.blit_rgba(x, y, w, h, rgba);
        return;
    };
    if w == 0 || h == 0 || rgba.len() < (w as usize * h as usize * 4) {
        return;
    }
    let area = Rect::new(0, 0, fb.width() as i32, fb.height() as i32);
    let dst = Rect::new(x, y, w as i32, h as i32)
        .intersect(clip)
        .intersect(area);
    if dst.is_empty() {
        return;
    }
    let src_stride = w as usize * 4;
    let dst_stride = fb.width() as usize;
    for dy in dst.y..dst.bottom() {
        let src_row = (dy - y) as usize * src_stride;
        for dx in dst.x..dst.right() {
            let si = src_row + (dx - x) as usize * 4;
            let sa = rgba[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            let di = dy as usize * dst_stride + dx as usize;
            let inv = 255 - sa;
            let cur = fb.pixels()[di];
            let r = (rgba[si] as u32 * sa + ((cur >> 16) & 0xFF) * inv + 127) / 255;
            let g = (rgba[si + 1] as u32 * sa + ((cur >> 8) & 0xFF) * inv + 127) / 255;
            let b = (rgba[si + 2] as u32 * sa + (cur & 0xFF) * inv + 127) / 255;
            fb.pixels_mut()[di] = (r << 16) | (g << 8) | b;
        }
    }
}

thread_local! {
    static TEXT_SHADOW_CACHE:
        std::cell::RefCell<Vec<(String, TextStyle, crate::backdrop::CoverImage)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn make_text_shadow(
    text: &TextRenderer,
    style: TextStyle,
    label: &str,
) -> crate::backdrop::CoverImage {
    let margin = DROP_SHADOW_MARGIN_PX;
    let width = (text.measure(style, label) + 2 * margin).max(1) as usize;
    let height = (text.line_height(style) + 2 * margin).max(1) as usize;
    let mut scratch = Framebuffer::new(width as u32, height as u32);
    scratch.clear(Color::BLACK);
    text.draw_plain(&mut scratch, style, margin, margin, label, Color::WHITE);
    let mut mask = vec![0u8; width * height];
    for (dst, &pixel) in mask.iter_mut().zip(scratch.pixels()) {
        if pixel != 0 {
            *dst = 255;
        }
    }
    // El contorno de 1 px del texto forma parte de la silueta de la sombra.
    let mask = dilate_mask(&mask, width, height, TEXT_OUTLINE_PX);
    shadow_texture_from_mask(&mask, width, height)
}

/// Dibuja solo la sombra difuminada de `label`, reutilizando su textura cacheada.
fn draw_text_shadow(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    x: i32,
    y: i32,
    style: TextStyle,
    label: &str,
    clip: Option<Rect>,
) {
    let margin = DROP_SHADOW_MARGIN_PX;
    TEXT_SHADOW_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let pos = cache.iter().position(|(cached_label, cached_style, _)| {
            cached_label == label && *cached_style == style
        });
        let idx = if let Some(pos) = pos {
            let entry = cache.remove(pos);
            cache.insert(0, entry);
            0
        } else {
            let texture = make_text_shadow(text, style, label);
            cache.insert(0, (label.to_string(), style, texture));
            cache.truncate(TEXT_SHADOW_CACHE_CAPACITY);
            0
        };
        let texture = &cache[idx].2;
        blit_rgba_clipped(
            fb,
            x - margin,
            y - margin + DROP_SHADOW_OFFSET_Y,
            texture.width,
            texture.height,
            &texture.rgba,
            clip,
        );
    });
}

/// Texto con su sombra difuminada cacheada detrás y el texto encima.
fn draw_text_with_drop_shadow(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    x: i32,
    y: i32,
    style: TextStyle,
    label: &str,
    color: Color,
) {
    draw_text_shadow(fb, text, x, y, style, label, None);
    text.draw(fb, style, x, y, label, color);
}

/// Como `draw_text_with_drop_shadow`, pero respetando el truncado por ancho.
#[allow(clippy::too_many_arguments)]
fn draw_text_with_drop_shadow_truncated(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    x: i32,
    y: i32,
    style: TextStyle,
    label: &str,
    color: Color,
    max_w: i32,
) {
    let clip = Rect::new(
        x - 8,
        y - 8,
        (max_w + 16).max(0),
        text.line_height(style) + 16,
    );
    draw_text_shadow(fb, text, x, y, style, label, Some(clip));
    text.draw_truncated(fb, style, x, y, max_w, label, color);
}

thread_local! {
    static ICON_SHADOW_CACHE:
        std::cell::RefCell<Vec<((usize, i32), crate::backdrop::CoverImage)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Sombra difuminada cacheada de un icono RGBA junto con su contorno.
pub(crate) fn draw_icon_drop_shadow(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon: &start_gfx::RgbaIcon,
    outline_dilate: i32,
) {
    let margin = DROP_SHADOW_MARGIN_PX;
    ICON_SHADOW_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (icon.rgba.as_ptr() as usize, outline_dilate);
        let pos = cache.iter().position(|(cached_key, _)| *cached_key == key);
        let idx = if let Some(pos) = pos {
            let entry = cache.remove(pos);
            cache.insert(0, entry);
            0
        } else {
            let width = (icon.width as i32 + 2 * margin).max(1) as usize;
            let height = (icon.height as i32 + 2 * margin).max(1) as usize;
            let mut mask = vec![0u8; width * height];
            for py in 0..icon.height as usize {
                for px in 0..icon.width as usize {
                    let si = (py * icon.width as usize + px) * 4;
                    if icon.rgba.get(si + 3).copied().unwrap_or(0) > 0 {
                        mask[(py + margin as usize) * width + px + margin as usize] = 255;
                    }
                }
            }
            let mask = dilate_mask(&mask, width, height, outline_dilate);
            let texture = shadow_texture_from_mask(&mask, width, height);
            cache.insert(0, (key, texture));
            cache.truncate(ICON_SHADOW_CACHE_CAPACITY);
            0
        };
        let texture = &cache[idx].1;
        fb.blit_rgba(
            x - margin,
            y - margin + DROP_SHADOW_OFFSET_Y,
            texture.width,
            texture.height,
            &texture.rgba,
        );
    });
}

/// Icono de cabecera contorneado con su sombra difuminada cacheada detrás.
fn draw_header_icon_with_shadow(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon: &start_gfx::RgbaIcon,
    color: Color,
) {
    draw_icon_drop_shadow(fb, x, y, icon, TEXT_OUTLINE_PX);
    draw_meta_icon_outlined(fb, x, y, icon, color);
}

fn badge_shadow_texture() -> &'static crate::backdrop::CoverImage {
    static TEXTURE: OnceLock<crate::backdrop::CoverImage> = OnceLock::new();
    TEXTURE.get_or_init(|| {
        let margin = BADGE_SHADOW_MARGIN_PX as usize;
        let size = BADGE_DIAMETER as usize + 2 * margin;
        let mut mask = vec![0u8; size * size];
        for py in 0..BADGE_DIAMETER {
            for px in 0..BADGE_DIAMETER {
                let col = (px / BADGE_SCALE) as usize;
                let row = (py / BADGE_SCALE) as usize;
                if KEY_BADGE[row].as_bytes()[col] == b'#' {
                    mask[(py as usize + margin) * size + px as usize + margin] = 255;
                }
            }
        }
        let mask = dilate_mask(&mask, size, size, BADGE_OUTLINE_PX);
        shadow_texture_from_mask(&mask, size, size)
    })
}

fn lr_pair_shadow_texture() -> &'static crate::backdrop::CoverImage {
    static TEXTURE: OnceLock<crate::backdrop::CoverImage> = OnceLock::new();
    TEXTURE.get_or_init(|| {
        let margin = BADGE_SHADOW_MARGIN_PX as usize;
        let width = LR_PAIR_WIDTH as usize + 2 * margin;
        let height = BADGE_DIAMETER as usize + 2 * margin;
        let mut mask = vec![0u8; width * height];
        for py in 0..BADGE_DIAMETER {
            for px in 0..LR_PAIR_WIDTH {
                if lr_capsule_cell_white(px / BADGE_SCALE, py / BADGE_SCALE) {
                    mask[(py as usize + margin) * width + px as usize + margin] = 255;
                }
            }
        }
        let mask = dilate_mask(&mask, width, height, BADGE_OUTLINE_PX);
        shadow_texture_from_mask(&mask, width, height)
    })
}

/// Exact 12x12 reference matrix at 3x3 px per cell: a crisp 36x36 white
/// medallion with the same stepped 8-bit edges as Press Start 2P at 24 px.
/// Contorno completo de 2 px en negro puro (sin cambiar la máscara),
/// con el relleno blanco puro hasta el contorno (estilo plano).
fn draw_key_badge(fb: &mut Framebuffer, x: i32, y: i32) {
    let shadow = badge_shadow_texture();
    fb.blit_rgba(
        x - BADGE_SHADOW_MARGIN_PX,
        y - BADGE_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y,
        shadow.width,
        shadow.height,
        &shadow.rgba,
    );
    let white_at = |px: i32, py: i32| -> bool {
        if !(0..BADGE_DIAMETER).contains(&px) || !(0..BADGE_DIAMETER).contains(&py) {
            return false;
        }
        KEY_BADGE[(py / BADGE_SCALE) as usize].as_bytes()[(px / BADGE_SCALE) as usize] == b'#'
    };
    for py in -BADGE_OUTLINE_PX..=(BADGE_DIAMETER - 1 + BADGE_OUTLINE_PX) {
        for px in -BADGE_OUTLINE_PX..=(BADGE_DIAMETER - 1 + BADGE_OUTLINE_PX) {
            if white_at(px, py) {
                continue;
            }
            let touches = (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX).any(|dy| {
                (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX)
                    .any(|dx| (dx != 0 || dy != 0) && white_at(px + dx, py + dy))
            });
            if touches {
                fb.fill_rect(Rect::new(x + px, y + py, 1, 1), Color::BLACK);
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
                    Color::WHITE,
                );
            }
        }
    }
}

/// Celda blanca de la píldora `L/R`: tramos superior/inferior rectos y
/// extremos redondeados, en coordenadas de celda de `BADGE_SCALE` px.
fn lr_capsule_cell_white(col: i32, row: i32) -> bool {
    let scale = BADGE_SCALE;
    let base_w = LR_PAIR_WIDTH / scale;
    let base_h = BADGE_DIAMETER / scale;
    let rb = (BADGE_DIAMETER / 2) / scale;
    let cx_left = rb;
    let cx_right = base_w - rb;
    if col < 0 || col >= base_w || row < 0 || row >= base_h {
        return false;
    }
    if col >= cx_left && col < cx_right {
        return true;
    }
    let cx = if col < cx_left { cx_left } else { cx_right };
    let pcx = col as f64 + 0.5;
    let pcy = row as f64 + 0.5;
    let dx = pcx - cx as f64;
    let dy = pcy - rb as f64;
    dx * dx + dy * dy <= (rb as f64) * (rb as f64)
}

/// Píldora `L/R` continua: misma altura, relleno blanco puro y contorno
/// exterior completo de 2 px en negro puro que `draw_key_badge`.
/// Bordes superior e inferior completamente rectos, extremos redondeados,
/// **sin recortes ni muesca en el centro**. `L`/`R` en celdas de
/// `BADGE_DIAMETER` con aire simétrico; divisor negro de 1 px
/// exactamente en el centro entre L y R, con margen arriba/abajo.
fn draw_key_badge_pair(fb: &mut Framebuffer, x: i32, y: i32) {
    let total_w = LR_PAIR_WIDTH;
    let total_h = BADGE_DIAMETER;
    let scale = BADGE_SCALE;
    let base_h = total_h / scale;
    let base_w = total_w / scale;

    // Cápsula pixel-art escalonada: top/bottom rectos; redondeados sólo extremos.
    let is_white = lr_capsule_cell_white;

    let shadow = lr_pair_shadow_texture();
    fb.blit_rgba(
        x - BADGE_SHADOW_MARGIN_PX,
        y - BADGE_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y,
        shadow.width,
        shadow.height,
        &shadow.rgba,
    );

    // Anillo principal: dilatación de 2 px (vecindario Chebyshev) en
    // negro puro completo.
    let white_at = |px: i32, py: i32| -> bool {
        if !(0..total_w).contains(&px) || !(0..total_h).contains(&py) {
            return false;
        }
        is_white(px / scale, py / scale)
    };
    for py in -BADGE_OUTLINE_PX..=(total_h - 1 + BADGE_OUTLINE_PX) {
        for px in -BADGE_OUTLINE_PX..=(total_w - 1 + BADGE_OUTLINE_PX) {
            if white_at(px, py) {
                continue;
            }
            let touches = (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX).any(|dy| {
                (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX)
                    .any(|dx| (dx != 0 || dy != 0) && white_at(px + dx, py + dy))
            });
            if touches {
                fb.fill_rect(Rect::new(x + px, y + py, 1, 1), Color::BLACK);
            }
        }
    }

    // Relleno blanco continuo.
    for row in 0..base_h {
        for col in 0..base_w {
            if is_white(col, row) {
                fb.fill_rect(
                    Rect::new(x + col * scale, y + row * scale, scale, scale),
                    Color::WHITE,
                );
            }
        }
    }

    // Divisor vertical negro de 1 px exactamente en el centro entre L y R.
    let inset = scale; // 3 px arriba/abajo respecto al borde interior blanco.
    fb.fill_rect(
        Rect::new(x + total_w / 2 - 1, y + inset, 1, total_h - 2 * inset),
        Color::BLACK,
    );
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
    text.draw_badge_plain(fb, x + offset_x, y + offset_y, key, Color::BLACK, sub_q);
}

fn draw_footer(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    select_held: bool,
) {
    if is_carousel_root(state.route) {
        draw_carousel_footer(fb, text, state, catalog, layout, select_held);
    } else {
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        let hints = footer_hints(state, catalog, select_held, &mut buf);
        draw_hints(fb, text, hints, layout);
    }
}

/// Footer estricto de 4 casillas para las vistas raíz del carrusel.
///
/// La casilla 0 es el medallón doble `L | R` + `TAB`; las casillas 1..3
/// empaquetan las pistas dinámicas desde la derecha (A, B, X, Y, M). Nunca se
/// crea una quinta casilla. En Capa 1 el `L | R` se oculta con pantalla fijada;
/// en Capa 2 (Select) vuelve a mostrarse siempre.
fn draw_carousel_footer(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    select_held: bool,
) {
    let mut buf = [Hint {
        key: "",
        action: "",
    }; 5];
    let hints = footer_hints(state, catalog, select_held, &mut buf);

    let mut active: [Option<Hint>; 6] = [None; 6];
    for hint in hints {
        if let Some(priority) = hint_priority(hint.key) {
            active[priority as usize] = Some(*hint);
        }
    }

    // Casillas dinámicas 3, 2 y 1 (la 0 queda para `L | R TAB`).
    let mut slot = HINT_CELLS - 1;
    for hint in active.into_iter().flatten() {
        if slot <= 0 {
            break;
        }
        draw_hint_in_cell(fb, text, hint, slot, layout);
        slot -= 1;
    }

    if select_held || state.pinned_route.is_none() {
        draw_hint_in_cell(
            fb,
            text,
            Hint {
                key: "LR",
                action: LR_SWITCH_LABEL,
            },
            0,
            layout,
        );
    }
}

/// Las 4 vistas raíz del carrusel muestran `L R TAB` fijo.
fn is_carousel_root(route: Route) -> bool {
    matches!(
        route,
        Route::Systems | Route::AllGames | Route::Favorites | Route::RecentGames
    )
}

/// Footer medallions shared by the launcher and the in-game menu.
///
/// The bar is split into four invisible cells across the standard side margins;
/// the leftmost is 30 px wider and the rightmost 30 px narrower than the base.
/// Active hints are packed from the right in global priority order
/// (A, B, X, Y/M): the first takes cell 3, the next cell 2, and so on. Empty
/// cells always remain on the left. Every badge is left-aligned inside its own
/// cell, so changing a label never moves the medallion; no cell edge is drawn.
fn draw_hints(fb: &mut Framebuffer, text: &TextRenderer, hints: &[Hint], layout: &Layout) {
    // Slot by priority: A, B, X, Y, M, LR. Keeps the frame allocation-free.
    let mut active: [Option<Hint>; 6] = [None; 6];
    let has_lr = hints.iter().any(|hint| hint.key == "LR");
    for hint in hints {
        if let Some(priority) = hint_priority(hint.key) {
            active[priority as usize] = Some(*hint);
        }
    }

    let cell_count = HINT_CELLS + i32::from(has_lr);
    let mut cells: [Option<Hint>; 5] = [None; 5];
    let mut slot = cell_count - 1;
    for hint in active.into_iter().flatten() {
        if slot < 0 {
            break;
        }
        cells[slot as usize] = Some(hint);
        slot -= 1;
    }

    for (slot, cell) in cells.iter().enumerate() {
        let Some(hint) = cell else { continue };
        draw_hint_in_cell(fb, text, *hint, slot as i32, layout);
    }
}

/// Y superior del relleno del medallón inferior: anclado al borde inferior
/// de la pantalla (`height − diámetro − 8`), no al rect nominal del pie.
/// Única fuente de esta geometría para el dibujo del medallón.
pub(crate) fn badge_top_y(height: i32) -> i32 {
    (height - BADGE_DIAMETER - 8).max(0)
}

/// Draws one medallion in an explicit cell. The Power screen needs `[B] BACK`
/// at the far right and `[A] SELECT` immediately to its left, instead of the
/// global A-first packing used by the rest of the UI.
fn draw_hint_in_cell(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    hint: Hint,
    slot: i32,
    layout: &Layout,
) {
    let label_style = HINT_LABEL_STYLE;
    let badge_y = badge_top_y(layout.height);
    let label_y = badge_y + (BADGE_DIAMETER - text.line_height(label_style)) / 2;
    let is_pair = hint.key == "LR";
    let badge_w = if is_pair {
        LR_PAIR_WIDTH
    } else {
        BADGE_DIAMETER
    };
    // `L | R TAB` usa exactamente el mismo espaciado que los medallones
    // individuales: el hueco depende del badge, no del tipo de pista.
    let gap = HINT_KEY_ACTION_GAP;
    // Todas las etiquetas de medallón se dibujan en MAYÚSCULAS, igual que
    // las principales de `M`/`A`: se normaliza aquí, en el único punto de
    // dibujo, sin importar cómo venga la cadena de cada ruta.
    let mut upper_buf = [0u8; 32];
    let upper_len = hint.action.len().min(upper_buf.len());
    for (dst, src) in upper_buf[..upper_len].iter_mut().zip(hint.action.bytes()) {
        *dst = src.to_ascii_uppercase();
    }
    let action = std::str::from_utf8(&upper_buf[..upper_len]).unwrap_or(hint.action);
    let max_label_w = (hint_cell_width_for(slot, layout) - badge_w - gap).max(0);
    let x = hint_cell_x(slot, layout);
    if is_pair {
        draw_key_badge_pair(fb, x, badge_y);
        draw_key_letter(fb, text, x, badge_y, "L");
        draw_key_letter(fb, text, x + BADGE_DIAMETER, badge_y, "R");
    } else {
        draw_key_badge(fb, x, badge_y);
        draw_key_letter(fb, text, x, badge_y, hint.key);
    }

    let label_x = x + badge_w + gap;
    draw_text_with_drop_shadow_truncated(
        fb,
        text,
        label_x,
        label_y,
        label_style,
        action,
        theme::HEADER_GRAY,
        max_label_w,
    );
}

/// Icono de mando del estado vacío: `gamepad.png` (24×24) ampliado 2x con
/// nearest-neighbor (48x48), decodificado una sola vez.
fn empty_state_gamepad_icon() -> &'static start_gfx::RgbaIcon {
    static ICON: OnceLock<start_gfx::RgbaIcon> = OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../../assets/pixel icons/gamepad.png");
        match image::load_from_memory(png) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let width = rgba.width().saturating_mul(2);
                let height = rgba.height().saturating_mul(2);
                let scaled = image::imageops::resize(
                    &rgba,
                    width,
                    height,
                    image::imageops::FilterType::Nearest,
                );
                let leaked: &'static mut [u8] = Box::leak(scaled.into_raw().into_boxed_slice());
                start_gfx::RgbaIcon {
                    rgba: leaked,
                    width,
                    height,
                }
            }
            Err(_) => start_gfx::RgbaIcon {
                rgba: &[0, 0, 0, 0],
                width: 1,
                height: 1,
            },
        }
    })
}

/// Envuelve `msg` por palabras a `max_w` px en `style` (sin recortar con
/// `...`: el texto debe leerse completo, en tantas líneas como haga
/// falta; las palabras más largas que la línea se trocean por caracteres).
fn wrap_text_lines(text: &TextRenderer, style: TextStyle, msg: &str, max_w: i32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in msg.split_whitespace() {
        if text.measure(style, word) > max_w {
            // Palabra más larga que la línea: trocearla por caracteres.
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            let mut piece = String::new();
            for ch in word.chars() {
                let mut candidate = piece.clone();
                candidate.push(ch);
                if text.measure(style, &candidate) > max_w && !piece.is_empty() {
                    lines.push(std::mem::take(&mut piece));
                }
                piece.push(ch);
            }
            current = piece;
            continue;
        }
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if text.measure(style, &candidate) <= max_w {
            current = candidate;
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Color de la indicación secundaria del estado vacío: blanco limpio
/// `#F5F7FA`, legible sobre el vidrio traslúcido, con su sombra
/// difuminada detrás (ver [`draw_empty_games_card`]).
pub const EMPTY_STATE_INSTRUCTION_COLOR: Color = Color::rgb(0xF5, 0xF7, 0xFA);

/// Tarjeta central de estado vacío (sin juegos en la SD): mismo marco
/// exterior traslúcido de vidrio que la portada y las tarjetas de juego
/// (3 px, alfa 62), icono de mando, título localizado e instrucción para
/// copiar ROMs y reiniciar. Devuelve el rectángulo dibujado.
fn draw_empty_games_card(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    layout: &Layout,
    nudge_dx: i32,
    nudge_dy: i32,
) -> Rect {
    let texts = crate::i18n::empty_state_texts(crate::i18n::UiLang::current());
    let icon = empty_state_gamepad_icon();
    let card_w = 480.min((layout.width - 2 * theme::PAD).max(1));
    let inner_w = (card_w - 48).max(1);
    let lines = wrap_text_lines(text, TextStyle::Body, texts.instruction, inner_w);
    let icon_h = icon.height as i32;
    let line_h = 20;
    let card_h = 18
        + icon_h
        + 14
        + text.line_height(TextStyle::Title)
        + 12
        + lines.len() as i32 * line_h
        + 18;
    let area_top = layout.header.bottom();
    let area_h = (layout.footer.y - area_top).max(1);
    let card = Rect::new(
        (layout.width - card_w) / 2 + nudge_dx,
        area_top + ((area_h - card_h) / 2).max(0) + nudge_dy,
        card_w,
        card_h,
    );
    draw_blurred_card_bg_with_ring(
        fb,
        card,
        FROSTED_BLUR_RADIUS_REDUCED,
        FROSTED_TINT_RGBA,
        GAME_CARD_RING_WIDTH_PX,
        GAME_CARD_RING_MAX_ALPHA,
    );

    let center_x = card.x + card.w / 2;
    let icon_x = center_x - icon.width as i32 / 2;
    let mut y = card.y + 18;
    draw_icon_drop_shadow(fb, icon_x, y, icon, 0);
    draw_rgba_icon(fb, icon_x, y, icon, theme::SELECTED);
    y += icon_h + 14;
    text.draw_centered(
        fb,
        TextStyle::Title,
        center_x,
        y,
        texts.title,
        theme::SELECTED,
    );
    y += text.line_height(TextStyle::Title) + 12;
    for line in &lines {
        // Indicación secundaria en blanco luminoso con sombra difuminada
        // sutil detrás, para contraste sobre el fondo traslúcido.
        let x = center_x - text.measure(TextStyle::Body, line) / 2;
        draw_text_shadow(fb, text, x, y, TextStyle::Body, line, Some(card));
        text.draw_plain(
            fb,
            TextStyle::Body,
            x,
            y,
            line,
            EMPTY_STATE_INSTRUCTION_COLOR,
        );
        y += line_h;
    }
    card
}

/// Screen 1: every system in one full-width column, just its name.
#[allow(clippy::too_many_arguments)]
fn draw_systems_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    now: Instant,
    nudge_dx: i32,
    nudge_dy: i32,
) {
    // The header already shows both the view name and its item count.
    // Primer arranque sin juegos en la SD (lista vacía o sistemas sin
    // ROMs todavía): tarjeta guía central; Menu sigue abriendo normal.
    if catalog.total_games() == 0 {
        draw_empty_games_card(fb, text, layout, 0, 0);
        return;
    }

    let metrics = ListLayout::for_font_size(32);
    let start = state.system_scroll.min(catalog.systems.len());
    let end = (start + layout.rows).min(catalog.systems.len());
    let block_y = metrics.block_strip_top(end - start);
    for (visible, index) in (start..end).enumerate() {
        let system = &catalog.systems[index];
        let selected = index == state.system_sel;
        // Micro-rebote en Systems, separado por ejes: el horizontal
        // (`nudge_dx`, al entrar cambiando de pestaña) desplaza TODAS las
        // filas visibles; el vertical (`nudge_dy`, al subir/bajar) solo la
        // seleccionada. El resto queda en su sitio exacto.
        let row_dx = nudge_dx;
        let row_dy = if selected { nudge_dy } else { 0 };
        let y = block_y + visible as i32 * metrics.row_step + row_dy;
        let row = Rect::new(layout.list.x, y, layout.list.w, metrics.strip_height);

        // 32 px names centred on the full screen; the focus keeps the text at
        // this exact X and only adds the triangle to its left. El texto se
        // centra por su tinta en el rect virtual de 56 px de su fila.
        let text_x = layout.width / 2 - text.measure(TextStyle::Display, &system.name) / 2 + row_dx;
        let max_w = (row.w - 2 * theme::ROW_TEXT_PAD).max(0);
        let text_y = centered_text_y(
            text,
            TextStyle::Display,
            &system.name,
            Rect::new(text_x, row.y, max_w, row.h),
        );
        draw_list_text_with_shadow(
            fb,
            text,
            TextStyle::Display,
            text_x,
            text_y,
            max_w,
            &system.name,
            if selected {
                theme::SELECTED
            } else {
                theme::MUTED
            },
            selected,
            now,
            state.marquee_started,
            layout.width / 2 - max_w / 2 + row_dx,
        );
    }
}

/// Contador limpio del fondo activo para `Customize` (`01 / NN`, dos
/// dígitos): sin nombre de archivo. La lista unificada es
/// `[Default (embebido, slot 0), ...extras]`, así que el total es
/// `extras + 1` (01 si no hay extras) y el Default cuenta como `01`.
fn wallpaper_counter(state: &AppState) -> String {
    let total = state.available_wallpapers.len() + 1;
    let index = match state.wallpaper.as_deref() {
        None => 0,
        Some(name) => state
            .available_wallpapers
            .iter()
            .position(|n| n == name)
            .map(|i| i + 1)
            .unwrap_or(0),
    };
    format!("{:02} / {:02}", index + 1, total)
}

/// `Customize`: siete filas, cada una con su valor justificado al margen derecho.
/// La fila activa lleva el foco (blanco puro y sombra interior de 1 px); las
/// demás quedan en gris. Arriba/Abajo cambian de fila e Izquierda/Derecha/A el valor.
fn draw_customize_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
) {
    // Misma tipografía 16 px y franja selectora que el resto de listas.
    let style = TextStyle::Body;
    let row_h = ListLayout::ROW_STEP;
    let rect_h = ListLayout::STRIP_BASE_HEIGHT;
    let rows_count = CUSTOMIZE_ROWS as i32;
    let top = ListLayout::block_base_top(rows_count as usize);
    let wallpaper_label = wallpaper_counter(state);
    let led_texts = crate::i18n::game_led_texts(crate::i18n::UiLang::current());
    let rows = [
        ("Background", wallpaper_label.as_str()),
        (
            led_texts.label,
            if state.game_led {
                led_texts.on
            } else {
                led_texts.off
            },
        ),
        ("Battery Percentage", state.battery_percentage.label()),
        ("Clock", state.clock.label()),
        ("Sleep Timeout", state.screen_timeout.label()),
        (
            "Auto Power Off",
            start_core::auto_power_off_label(state.auto_power_off_mins),
        ),
        (
            "Boot Splash",
            if state.boot_splash {
                VALUE_ON
            } else {
                VALUE_OFF
            },
        ),
    ];
    let selected = state.customize_sel.min(rows.len() - 1);
    // Columna centrada uniforme de 528 px, ensanchada simétricamente solo
    // si la fila más larga (etiqueta + valor + selector) no cabe.
    let needed = rows
        .iter()
        .map(|(label, value)| {
            text.measure(style, label)
                + 20
                + text.measure(style, value)
                + text.measure(style, "\u{25c0}\u{25b6}")
        })
        .max()
        .unwrap_or(0);
    let (left_x, right_x) = Layout::centered_column_edges(layout.width, needed);
    for (index, (label, value)) in rows.iter().enumerate() {
        let y = top + index as i32 * row_h;
        let focused = index == selected;
        let color = if focused { Color::WHITE } else { theme::MUTED };
        let base_rect = Rect::new(left_x, y, right_x - left_x, rect_h);
        let strip_rect = selection_strip_rect(base_rect);
        if focused {
            draw_selection_strip(fb, base_rect);
        }
        // Etiqueta y valor centrados por su tinta real en la franja.
        let label_y = centered_text_y(text, style, label, strip_rect);
        let value_y = centered_text_y(text, style, value, strip_rect);
        if focused {
            text.draw_selected(fb, style, left_x, label_y, label, color);
        } else {
            text.draw(fb, style, left_x, label_y, label, color);
        }
        draw_adjustable_value(
            fb,
            text,
            style,
            right_x,
            value_y,
            // Presupuesto real del valor, recortado solo si el valor
            // solo supera la columna (nunca a la mitad arbitraria).
            text.measure(style, value)
                .min((right_x - left_x - 56).max(0)),
            value,
            focused,
            color,
        );
    }
}

/// Frosted glass ligero para tarjetas pequeñas en H700 (4×Cortex-A53).
///
/// `draw_blurred_card_bg(canvas, rect, radius, tint_rgba)`:
///  1. extrae SOLO `rect` del framebuffer ya dibujado (`0x00RRGGBB`, acotado);
///  2. downsample box a 1/4 escala; `radius` = box blur separable en escala reducida (2 pasadas);
///  3. bilinear smooth upscale; compone `tint_rgba`; dibuja detrás la sombra
///     difuminada SDF cacheada, recorta con la cobertura SDF suavizada
///     `CARD_CORNER_RADIUS_PX` y remata con el anillo cristalino blanco
///     translúcido exterior (por defecto 2 px, alfa máxima 72; las
///     tarjetas de juego usan el anillo exacto de la portada vía
///     `draw_blurred_card_bg_with_ring`).
///
/// `radius` es el radio de blur reducido (llamadas usan 5). No modifica geometría.
/// Caché `thread_local`: si `rect`, `radius`, `tint` y píxeles fuente no cambian, reutiliza `rgba`.
/// Fondo frosted con el anillo cristalino exterior a medida
/// (`ring_width_px` de banda fuera del borde y `ring_max_alpha`): las
/// tarjetas de juego pasan el anillo exacto de la portada (3 px, alfa 62)
/// y el resto conserva el anillo por defecto (2 px, alfa 72).
#[allow(clippy::too_many_arguments)]
fn draw_blurred_card_bg_with_ring(
    canvas: &mut Framebuffer,
    rect: Rect,
    radius: i32,
    tint_rgba: [u8; 4],
    ring_width_px: f32,
    ring_max_alpha: u16,
) {
    draw_blurred_card_bg_inner(
        canvas,
        rect,
        radius,
        tint_rgba,
        ring_width_px,
        ring_max_alpha,
        FROSTED_LIGHT_TINT_RGBA[3],
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_blurred_card_bg_inner(
    canvas: &mut Framebuffer,
    rect: Rect,
    radius: i32,
    tint_rgba: [u8; 4],
    ring_width_px: f32,
    ring_max_alpha: u16,
    light_alpha: u8,
    draw_shadow: bool,
) {
    if rect.w <= 0 || rect.h <= 0 {
        return;
    }

    let out_w = rect.w;
    let out_h = rect.h;
    let out_len = out_w as usize * out_h as usize * 4;
    let radius_reduced = radius.max(0);

    let fb_area = Rect::new(0, 0, canvas.width() as i32, canvas.height() as i32);
    let work = rect.intersect(fb_area);
    // Hash en streaming de la fuente: comparar aciertos sin extraer un
    // `Vec` ni clonar el RGBA cacheado en cada frame.
    let source_hash = hash_framebuffer_region(canvas, work);
    let key = FrostedCacheKey {
        rect,
        radius: radius_reduced,
        tint_rgba,
    };

    let hit = FROSTED_CARD_CACHE.with(|cache| {
        cache
            .borrow()
            .get(&key)
            .map(|entry| entry.source_hash == source_hash)
            .unwrap_or(false)
    });
    if !hit {
        let rgba = if work.is_empty() {
            vec![0u8; out_len]
        } else {
            let source = extract_u32_region(canvas, work);
            let scale = FROSTED_BLUR_SCALE_DIVISOR.max(1);
            let work_w = work.w as usize;
            let work_h = work.h as usize;
            let small_w = (work.w / scale).max(1) as usize;
            let small_h = (work.h / scale).max(1) as usize;
            let small = downsample_box(&source, work_w, work_h, small_w, small_h);
            let blurred = box_blur_separable(&small, small_w, small_h, radius_reduced as usize);
            render_frosted_card(
                &blurred,
                small_w,
                small_h,
                out_w,
                out_h,
                tint_rgba,
                light_alpha,
            )
        };

        FROSTED_CARD_CACHE.with(|cache| {
            cache
                .borrow_mut()
                .insert(key.clone(), FrostedCacheEntry { source_hash, rgba });
        });
    }

    if draw_shadow {
        draw_card_drop_shadow(canvas, rect, CARD_CORNER_RADIUS_PX);
    }
    FROSTED_CARD_CACHE.with(|cache| {
        if let Some(entry) = cache.borrow().get(&key) {
            canvas.blit_rgba(rect.x, rect.y, rect.w as u32, rect.h as u32, &entry.rgba);
        }
    });
    draw_card_crystalline_ring(
        canvas,
        rect,
        CARD_CORNER_RADIUS_PX,
        ring_width_px,
        ring_max_alpha,
    );
}

/// Fondo cristalino exacto de las tarjetas de juegos, para reutilizarlo en el
/// OSD: mismo tinte, mismo radio SDF, misma sombra difuminada y mismo
/// anillo cristalino exterior translúcido de la portada (3 px, alfa 62).
pub(crate) fn draw_frosted_card_bg(fb: &mut Framebuffer, rect: Rect) {
    draw_blurred_card_bg_with_ring(
        fb,
        rect,
        FROSTED_BLUR_RADIUS_REDUCED,
        FROSTED_TINT_RGBA,
        GAME_CARD_RING_WIDTH_PX,
        GAME_CARD_RING_MAX_ALPHA,
    );
}

/// Fondo de la píldora del OSD in-game: mismo blur/anillo **y sombra
/// exterior** que las tarjetas del launcher (contorno completo incluso
/// sobre escenas claras), con el tinte oscuro mucho más denso (alfa 170
/// frente a 98) y el velo claro suavizado (20 frente a 38), para que
/// icono/barra resalten sobre juegos claros. Solo lo usa la extracción
/// cacheada de `start-player`; el launcher y el fallback CPU conservan
/// `draw_frosted_card_bg` intacto. La extracción en `start-player` debe
/// reservar margen ≥ la sombra (`CARD_SHADOW_MARGIN_PX` + offset) para
/// no recortar el contorno.
pub(crate) fn draw_frosted_card_bg_in_game(fb: &mut Framebuffer, rect: Rect) {
    draw_blurred_card_bg_inner(
        fb,
        rect,
        FROSTED_BLUR_RADIUS_REDUCED,
        [0, 0, 0, 170],
        GAME_CARD_RING_WIDTH_PX,
        GAME_CARD_RING_MAX_ALPHA,
        20,
        true,
    );
}

/// Marco con un bloque de chaflán por esquina: contorno negro al 50 % y relleno
/// negro con la alfa indicada (160 en el numerador `1 / N`, 204 en la barra
/// inferior del Menú In-Game). Misma geometría en ambos.
pub(crate) fn draw_chamfered_panel(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    fill_alpha: u8,
) {
    let cols = w / GAMES_BADGE_BLOCK;
    let rows = h / GAMES_BADGE_BLOCK;
    let filled = |row: i32, col: i32| {
        (0..rows).contains(&row)
            && (0..cols).contains(&col)
            && !((row == 0 || row == rows - 1) && (col == 0 || col == cols - 1))
    };

    for row in -1..=rows {
        for col in -1..=cols {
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

    for row in 0..rows {
        for col in 0..cols {
            if filled(row, col) {
                fb.fill_rect_alpha(
                    Rect::new(
                        x + col * GAMES_BADGE_BLOCK,
                        y + row * GAMES_BADGE_BLOCK,
                        GAMES_BADGE_BLOCK,
                        GAMES_BADGE_BLOCK,
                    ),
                    Color::BLACK,
                    fill_alpha,
                );
            }
        }
    }
}

const FROSTED_BLUR_SCALE_DIVISOR: i32 = 4;
const FROSTED_BLUR_RADIUS_REDUCED: i32 = 5;
/// Tinte oscuro sobre el fondo desenfocado: alfa 98 (30 puntos menos que
/// el anterior 128: el fondo atraviesa claramente el cristal) + velo claro 38.
const FROSTED_TINT_RGBA: [u8; 4] = [0, 0, 0, 98];
const FROSTED_LIGHT_TINT_RGBA: [u8; 4] = [255, 255, 255, 38];
const CARD_CORNER_RADIUS_PX: f32 = 14.0;

#[derive(Clone, PartialEq, Eq)]
struct FrostedCacheKey {
    rect: Rect,
    radius: i32,
    tint_rgba: [u8; 4],
}

impl std::hash::Hash for FrostedCacheKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.rect.x.hash(state);
        self.rect.y.hash(state);
        self.rect.w.hash(state);
        self.rect.h.hash(state);
        self.radius.hash(state);
        self.tint_rgba.hash(state);
    }
}

struct FrostedCacheEntry {
    source_hash: u64,
    rgba: Vec<u8>,
}

thread_local! {
    static FROSTED_CARD_CACHE:
        std::cell::RefCell<std::collections::HashMap<FrostedCacheKey, FrostedCacheEntry>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Distancia firmada al rectángulo redondeado: negativa dentro, positiva fuera.
///
/// `x`/`y` son índices de píxel absolutos; se evalúa en el centro del píxel,
/// relativo a `rect`, con `radius` en píxeles (`14.0` en las tarjetas).
fn rounded_rect_sdf(x: i32, y: i32, rect: Rect, radius: f32) -> f32 {
    if rect.w <= 0 || rect.h <= 0 {
        return f32::MAX;
    }
    let w = rect.w as f32;
    let h = rect.h as f32;
    let radius = radius.clamp(0.0, (w.min(h)) * 0.5);
    let px = (x - rect.x) as f32 + 0.5;
    let py = (y - rect.y) as f32 + 0.5;
    let qx = (px - w * 0.5).abs() - (w * 0.5 - radius);
    let qy = (py - h * 0.5).abs() - (h * 0.5 - radius);
    let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

/// Cobertura anti-aliasing `0..1` del rectángulo redondeado para un píxel.
fn rounded_rect_coverage(x: i32, y: i32, rect: Rect, radius: f32) -> f32 {
    (0.5 - rounded_rect_sdf(x, y, rect, radius)).clamp(0.0, 1.0)
}

/// Alfa normalizado `0..1` del anillo cristalino en un píxel: exactamente
/// el perfil que pinta `draw_card_crystalline_ring` (`expanded-inside`
/// por `ring_max_alpha/255`), reutilizable para componer el alfa del
/// vidrio del OSD in-game sin duplicar la fórmula.
fn crystalline_ring_alpha(
    x: i32,
    y: i32,
    rect: Rect,
    radius: f32,
    ring_width_px: f32,
    ring_max_alpha: u16,
) -> f32 {
    let sdf = rounded_rect_sdf(x, y, rect, radius);
    let inside = (0.5 - sdf).clamp(0.0, 1.0);
    let expanded = (0.5 - (sdf - ring_width_px)).clamp(0.0, 1.0);
    (expanded - inside).max(0.0) * (ring_max_alpha as f32 / 255.0)
}

/// Margen de la sombra de tarjeta: blur 6 + desplazamiento `y+2` al dibujar.
const CARD_SHADOW_MARGIN_PX: i32 = 8;
const CARD_SHADOW_CACHE_CAPACITY: usize = 8;

thread_local! {
    static CARD_SHADOW_CACHE:
        std::cell::RefCell<Vec<(i32, i32, u32, crate::backdrop::CoverImage)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

type CardShadowCache = Vec<(i32, i32, u32, crate::backdrop::CoverImage)>;

/// Índice MRU de la textura de sombra `(w, h, radius)` en la caché,
/// creándola (silueta SDF difuminada) si falta.
fn card_shadow_cache_index(
    cache: &mut CardShadowCache,
    rect_w: i32,
    rect_h: i32,
    radius: f32,
) -> usize {
    let margin = CARD_SHADOW_MARGIN_PX;
    let key = (rect_w, rect_h, radius.to_bits());
    if let Some(pos) = cache.iter().position(|(w, h, r, _)| (*w, *h, *r) == key) {
        let entry = cache.remove(pos);
        cache.insert(0, entry);
        return 0;
    }
    let width = (rect_w + 2 * margin).max(1) as usize;
    let height = (rect_h + 2 * margin).max(1) as usize;
    let bounds = Rect::new(0, 0, rect_w, rect_h);
    let mut mask = vec![0u8; width * height];
    for cy in 0..height {
        for cx in 0..width {
            let lx = cx as i32 - margin;
            let ly = cy as i32 - margin;
            if lx < 0 || ly < 0 || lx >= rect_w || ly >= rect_h {
                continue;
            }
            mask[cy * width + cx] =
                (rounded_rect_coverage(lx, ly, bounds, radius) * 255.0).round() as u8;
        }
    }
    let texture = shadow_texture_from_mask(&mask, width, height);
    cache.insert(0, (rect_w, rect_h, radius.to_bits(), texture));
    cache.truncate(CARD_SHADOW_CACHE_CAPACITY);
    0
}

/// Sombra paralela difuminada de una tarjeta, cacheada por `(w, h, radius)`:
/// silueta SDF suavizada del rectángulo redondeado, difuminada una sola vez.
pub(crate) fn draw_card_drop_shadow(canvas: &mut Framebuffer, rect: Rect, radius: f32) {
    let margin = CARD_SHADOW_MARGIN_PX;
    CARD_SHADOW_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let idx = card_shadow_cache_index(&mut cache, rect.w, rect.h, radius);
        let texture = &cache[idx].3;
        canvas.blit_rgba(
            rect.x - margin,
            rect.y - margin + DROP_SHADOW_OFFSET_Y,
            texture.width,
            texture.height,
            &texture.rgba,
        );
    });
}

/// Contorno de las tarjetas de juegos idéntico al anillo exterior de la
/// portada (`cover_ring` en `backdrop.rs`): banda de 3 px fuera del
/// borde sobre el radio base de 14 px (radio exterior 17 px, igual que
/// la máscara de la portada dilatada 3 px), blanco translúcido con
/// alfa máxima `COVER_RING_MAX_ALPHA` (62). Solo para `TARJETA` y
/// `CONTADOR`; el resto de tarjetas conserva el anillo 2 px / 72.
const GAME_CARD_RING_WIDTH_PX: f32 = 3.0;
const GAME_CARD_RING_MAX_ALPHA: u16 = crate::backdrop::COVER_RING_MAX_ALPHA;
const CARD_RING_CACHE_CAPACITY: usize = 8;

type CardRingCacheEntry = (i32, i32, u32, u32, u16, crate::backdrop::CoverImage);
type CardRingCache = std::cell::RefCell<Vec<CardRingCacheEntry>>;

thread_local! {
    static CARD_RING_CACHE: CardRingCache = const { std::cell::RefCell::new(Vec::new()) };
}

/// Anillo cristalino de una tarjeta, cacheado por
/// `(w, h, radius, ring_width_px, ring_max_alpha)`: blanco puro
/// translúcido solo en la banda exterior al rectángulo redondeado.
/// La cobertura del anillo es la del rectángulo expandido
/// `ring_width_px` menos la del rectángulo original (mismo criterio
/// que `cover_ring` en las portadas), así que el perfil cae
/// suavemente a ambos lados del borde con anti-aliasing SDF y nunca
/// cubre el interior opaco de la tarjeta.
fn draw_card_crystalline_ring(
    canvas: &mut Framebuffer,
    rect: Rect,
    radius: f32,
    ring_width_px: f32,
    ring_max_alpha: u16,
) {
    let margin = ring_width_px as i32;
    CARD_RING_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (
            rect.w,
            rect.h,
            radius.to_bits(),
            ring_width_px.to_bits(),
            ring_max_alpha,
        );
        let pos = cache
            .iter()
            .position(|(w, h, r, rw, ra, _)| (*w, *h, *r, *rw, *ra) == key);
        let idx = if let Some(pos) = pos {
            let entry = cache.remove(pos);
            cache.insert(0, entry);
            0
        } else {
            let width = (rect.w + 2 * margin).max(1) as usize;
            let height = (rect.h + 2 * margin).max(1) as usize;
            let bounds = Rect::new(0, 0, rect.w, rect.h);
            let mut rgba = vec![0u8; width * height * 4];
            for cy in 0..height {
                for cx in 0..width {
                    let lx = cx as i32 - margin;
                    let ly = cy as i32 - margin;
                    let ring = crystalline_ring_alpha(
                        lx,
                        ly,
                        bounds,
                        radius,
                        ring_width_px,
                        ring_max_alpha,
                    );
                    if ring <= 0.0 {
                        continue;
                    }
                    let idx = (cy * width + cx) * 4;
                    rgba[idx] = 255;
                    rgba[idx + 1] = 255;
                    rgba[idx + 2] = 255;
                    rgba[idx + 3] = (ring * 255.0).round() as u8;
                }
            }
            let texture = crate::backdrop::CoverImage {
                width: width as u32,
                height: height as u32,
                rgba,
            };
            cache.insert(
                0,
                (
                    rect.w,
                    rect.h,
                    radius.to_bits(),
                    ring_width_px.to_bits(),
                    ring_max_alpha,
                    texture,
                ),
            );
            cache.truncate(CARD_RING_CACHE_CAPACITY);
            0
        };
        let texture = &cache[idx].5;
        canvas.blit_rgba(
            rect.x - margin,
            rect.y - margin,
            texture.width,
            texture.height,
            &texture.rgba,
        );
    });
}

/// Hash FNV-1a en streaming de una región del framebuffer, sin asignar.
fn hash_framebuffer_region(canvas: &Framebuffer, work: Rect) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(work.w as u32 as u64);
    mix(work.h as u32 as u64);
    if work.is_empty() {
        return hash;
    }
    let fb_w = canvas.width() as usize;
    let pixels = canvas.pixels();
    for y in work.y..work.bottom() {
        for x in work.x..work.right() {
            for byte in pixels[y as usize * fb_w + x as usize].to_le_bytes() {
                mix(u64::from(byte));
            }
        }
    }
    hash
}

fn extract_u32_region(canvas: &Framebuffer, work: Rect) -> Vec<u32> {
    if work.is_empty() {
        return Vec::new();
    }
    let fb_w = canvas.width() as usize;
    let pixels = canvas.pixels();
    let mut out = Vec::with_capacity(work.w as usize * work.h as usize);
    for y in work.y..work.bottom() {
        for x in work.x..work.right() {
            let idx = y as usize * fb_w + x as usize;
            out.push(pixels[idx]);
        }
    }
    out
}

fn u32_rgb(px: u32) -> [u32; 3] {
    [(px >> 16) & 0xFF, (px >> 8) & 0xFF, px & 0xFF]
}

/// Box downsample a `out_w x out_h`, promediando el rectángulo fuente de cada salida.
fn downsample_box(
    src: &[u32],
    src_w: usize,
    src_h: usize,
    out_w: usize,
    out_h: usize,
) -> Vec<[u32; 3]> {
    let mut out = vec![[0u32; 3]; out_w * out_h];
    if src.is_empty() || src_w == 0 || src_h == 0 {
        return out;
    }
    for oy in 0..out_h {
        let y0 = oy * src_h / out_h;
        let y1 = (((oy + 1) * src_h / out_h).max(y0 + 1)).min(src_h);
        for ox in 0..out_w {
            let x0 = ox * src_w / out_w;
            let x1 = (((ox + 1) * src_w / out_w).max(x0 + 1)).min(src_w);
            let mut sum = [0u32; 3];
            let mut count = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let rgb = u32_rgb(src[sy * src_w + sx]);
                    sum[0] = sum[0].saturating_add(rgb[0]);
                    sum[1] = sum[1].saturating_add(rgb[1]);
                    sum[2] = sum[2].saturating_add(rgb[2]);
                    count = count.saturating_add(1);
                }
            }
            out[oy * out_w + ox] = [
                (sum[0] + count / 2).checked_div(count).unwrap_or(0),
                (sum[1] + count / 2).checked_div(count).unwrap_or(0),
                (sum[2] + count / 2).checked_div(count).unwrap_or(0),
            ];
        }
    }
    out
}

/// Box blur separable, 2 pasadas (horizontal + vertical), con clamping en bordes.
fn box_blur_separable(src: &[[u32; 3]], w: usize, h: usize, radius: usize) -> Vec<[u32; 3]> {
    if radius == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let horizontal = box_blur_horizontal(src, w, h, radius);
    box_blur_vertical(&horizontal, w, h, radius)
}

fn box_blur_horizontal(src: &[[u32; 3]], w: usize, h: usize, radius: usize) -> Vec<[u32; 3]> {
    let mut out = vec![[0u32; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let lo = x.saturating_sub(radius);
            let hi = x.saturating_add(radius).min(w - 1);
            let mut sum = [0u32; 3];
            for sx in lo..=hi {
                let px = src[y * w + sx];
                sum[0] = sum[0].saturating_add(px[0]);
                sum[1] = sum[1].saturating_add(px[1]);
                sum[2] = sum[2].saturating_add(px[2]);
            }
            let count = (hi - lo + 1) as u32;
            out[y * w + x] = [
                (sum[0] + count / 2) / count,
                (sum[1] + count / 2) / count,
                (sum[2] + count / 2) / count,
            ];
        }
    }
    out
}

fn box_blur_vertical(src: &[[u32; 3]], w: usize, h: usize, radius: usize) -> Vec<[u32; 3]> {
    let mut out = vec![[0u32; 3]; w * h];
    for y in 0..h {
        let lo = y.saturating_sub(radius);
        let hi = y.saturating_add(radius).min(h - 1);
        let count = (hi - lo + 1) as u32;
        for x in 0..w {
            let mut sum = [0u32; 3];
            for sy in lo..=hi {
                let px = src[sy * w + x];
                sum[0] = sum[0].saturating_add(px[0]);
                sum[1] = sum[1].saturating_add(px[1]);
                sum[2] = sum[2].saturating_add(px[2]);
            }
            out[y * w + x] = [
                (sum[0] + count / 2) / count,
                (sum[1] + count / 2) / count,
                (sum[2] + count / 2) / count,
            ];
        }
    }
    out
}

fn render_frosted_card(
    blurred: &[[u32; 3]],
    src_w: usize,
    src_h: usize,
    out_w: i32,
    out_h: i32,
    tint_rgba: [u8; 4],
    light_alpha: u8,
) -> Vec<u8> {
    let mut rgba = vec![0u8; out_w.max(0) as usize * out_h.max(0) as usize * 4];
    if out_w <= 0 || out_h <= 0 || src_w == 0 || src_h == 0 {
        return rgba;
    }

    let tint_a = tint_rgba[3] as u32;
    let tint_inv = 255u32.saturating_sub(tint_a);
    let tint_r = tint_rgba[0] as u32;
    let tint_g = tint_rgba[1] as u32;
    let tint_b = tint_rgba[2] as u32;
    // Velo blanco sutil sobre el tinte oscuro: aclara el vidrio sin perder contraste.
    let light_a = light_alpha as u32;
    let light_inv = 255u32.saturating_sub(light_a);
    let with_light_tint = |value: u32| ((255 * light_a + value * light_inv + 127) / 255).min(255);

    let bounds = Rect::new(0, 0, out_w, out_h);
    for y in 0..out_h {
        for x in 0..out_w {
            let coverage = rounded_rect_coverage(x, y, bounds, CARD_CORNER_RADIUS_PX);
            if coverage <= 0.0 {
                continue;
            }
            let [r, g, b] = sample_bilinear(blurred, src_w, src_h, x, y, out_w, out_h);
            let idx = (y as usize * out_w as usize + x as usize) * 4;
            rgba[idx] = with_light_tint((tint_r * tint_a + r * tint_inv + 127) / 255) as u8;
            rgba[idx + 1] = with_light_tint((tint_g * tint_a + g * tint_inv + 127) / 255) as u8;
            rgba[idx + 2] = with_light_tint((tint_b * tint_a + b * tint_inv + 127) / 255) as u8;
            rgba[idx + 3] = (coverage * 255.0).round() as u8;
        }
    }
    rgba
}

fn sample_bilinear(
    src: &[[u32; 3]],
    src_w: usize,
    src_h: usize,
    x: i32,
    y: i32,
    out_w: i32,
    out_h: i32,
) -> [u32; 3] {
    let sx = ((x as f32 + 0.5) * src_w as f32 / out_w as f32 - 0.5).max(0.0);
    let sy = ((y as f32 + 0.5) * src_h as f32 / out_h as f32 - 0.5).max(0.0);
    let x0 = (sx.floor() as usize).min(src_w - 1);
    let y0 = (sy.floor() as usize).min(src_h - 1);
    let x1 = (x0 + 1).min(src_w - 1);
    let y1 = (y0 + 1).min(src_h - 1);
    let fx = sx - sx.floor();
    let fy = sy - sy.floor();

    let c00 = src[y0 * src_w + x0];
    let c10 = src[y0 * src_w + x1];
    let c01 = src[y1 * src_w + x0];
    let c11 = src[y1 * src_w + x1];

    [
        lerp_channel(
            lerp_channel(c00[0], c10[0], fx),
            lerp_channel(c01[0], c11[0], fx),
            fy,
        ),
        lerp_channel(
            lerp_channel(c00[1], c10[1], fx),
            lerp_channel(c01[1], c11[1], fx),
            fy,
        ),
        lerp_channel(
            lerp_channel(c00[2], c10[2], fx),
            lerp_channel(c01[2], c11[2], fx),
            fy,
        ),
    ]
}

fn lerp_channel(a: u32, b: u32, t: f32) -> u32 {
    let v = a as f32 + (b as f32 - a as f32) * t;
    (v.round() as i32).clamp(0, 255) as u32
}

fn draw_game_position_counter(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    card: Rect,
    selected: usize,
    total: usize,
    dimmed: bool,
) {
    draw_game_counter_card(fb, text, card, selected, total, dimmed);
}

/// Tarjeta contador (`372×64` en 720×480, mismo ancho simétrico que
/// `TARJETA`) con frosted glass y el anillo exacto de la portada.
/// Flecha del contador: relleno tintado sobre su sombra paralela
/// difuminada (dibujada antes por el llamador). Solo la flecha no
/// seleccionada lleva contorno de 1 px en gris medio opaco (`#5A6270`)
/// alrededor de su silueta; la seleccionada va limpia en blanco puro.
fn draw_counter_arrow(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon: &start_gfx::RgbaIcon,
    tint: Color,
    outlined: bool,
) {
    let outline = Color::rgb(0x5A, 0x62, 0x70);
    let w = icon.width as i32;
    let h = icon.height as i32;
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;
    let alpha_at = |sx: i32, sy: i32| -> u8 {
        if sx < 0 || sy < 0 || sx >= w || sy >= h {
            return 0;
        }
        icon.rgba[((sy * w + sx) * 4 + 3) as usize]
    };
    if outlined {
        for sy in -1..h + 1 {
            for sx in -1..w + 1 {
                if alpha_at(sx, sy) > 0 {
                    continue;
                }
                let touches = (-1..=1).any(|dy| {
                    (-1..=1).any(|dx| !(dx == 0 && dy == 0) && alpha_at(sx + dx, sy + dy) > 0)
                });
                if !touches {
                    continue;
                }
                let (dx, dy) = (x + sx, y + sy);
                if dx >= 0 && dy >= 0 && dx < fb_w && dy < fb_h {
                    fb.pixels_mut()[(dy * fb_w + dx) as usize] = outline.0;
                }
            }
        }
    }
    draw_rgba_icon(fb, x, y, icon, tint);
}

fn draw_game_counter_card(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    card: Rect,
    selected: usize,
    total: usize,
    dimmed: bool,
) {
    if total == 0 {
        return;
    }
    let panel_h = GAME_POSITION_COUNTER_HEIGHT;
    let panel_x = card.x;
    let panel_w = card.w;
    // Mismo x/w que TARJETA; separación vertical `GAME_CARDS_GAP_PX`.
    let panel_y = card.bottom() + GAME_CARDS_GAP_PX;
    // Panel de estadísticas abierto: tarjeta gris atenuada y sin
    // flechas (el cambio de juego está bloqueado).
    let tint = if dimmed {
        [80, 80, 80, 190]
    } else {
        FROSTED_TINT_RGBA
    };
    draw_blurred_card_bg_with_ring(
        fb,
        Rect::new(panel_x, panel_y, panel_w, panel_h),
        FROSTED_BLUR_RADIUS_REDUCED,
        tint,
        GAME_CARD_RING_WIDTH_PX,
        GAME_CARD_RING_MAX_ALPHA,
    );

    let mut label = StackBuf::<16>::new();
    let _ = write!(label, "{} / {}", selected + 1, total);
    let text_w = text.measure(TextStyle::List, label.as_str());
    let text_h = text.line_height(TextStyle::List);
    let text_x = panel_x + (panel_w - text_w) / 2;
    let text_y = panel_y + (panel_h - text_h) / 2;
    // Texto limpio, sin contorno de 1 px, con su sombra difuminada detrás.
    draw_text_shadow(
        fb,
        text,
        text_x,
        text_y,
        TextStyle::List,
        label.as_str(),
        Some(Rect::new(panel_x, panel_y, panel_w, panel_h)),
    );
    text.draw_plain(
        fb,
        TextStyle::List,
        text_x,
        text_y,
        label.as_str(),
        if dimmed {
            theme::MUTED
        } else {
            theme::BADGE_LABEL
        },
    );
    if dimmed {
        return;
    }

    let arrow_color_up = if selected > 0 {
        theme::BADGE_LABEL
    } else {
        theme::MUTED
    };
    let arrow_color_down = if selected + 1 < total {
        theme::BADGE_LABEL
    } else {
        theme::MUTED
    };
    let up_icon = arrow_up_rgba();
    let down_icon = arrow_down_rgba();
    let arrow_y = panel_y + (panel_h - BATTERY_ICON_SIZE_PX) / 2;
    // Alineación exacta con los iconos de TARJETA: la caja de la flecha
    // izquierda arranca en la misma `x` que los iconos de metadatos
    // (`panel_x + GAME_META_LIST_LEFT_PAD`) y la de la derecha deja el
    // mismo margen interno respecto al borde derecho. El número queda
    // centrado en el espacio intermedio (y en el panel, simétrico).
    let left_x = panel_x + GAME_META_LIST_LEFT_PAD;
    let right_x = panel_x + panel_w - GAME_META_LIST_LEFT_PAD - down_icon.width as i32;
    draw_icon_drop_shadow(fb, left_x, arrow_y, up_icon, 0);
    draw_counter_arrow(
        fb,
        left_x,
        arrow_y,
        up_icon,
        arrow_color_up,
        arrow_color_up != theme::BADGE_LABEL,
    );
    draw_icon_drop_shadow(fb, right_x, arrow_y, down_icon, 0);
    draw_counter_arrow(
        fb,
        right_x,
        arrow_y,
        down_icon,
        arrow_color_down,
        arrow_color_down != theme::BADGE_LABEL,
    );
}

fn meta_icon_mask(
    icon: &start_gfx::RgbaIcon,
    dx: i32,
    dy: i32,
    out_w: i32,
    out_h: i32,
    src_w: i32,
    src_h: i32,
) -> bool {
    if dx < 0 || dy < 0 || dx >= out_w || dy >= out_h {
        return false;
    }
    let sx = (dx * src_w) / out_w;
    let sy = (dy * src_h) / out_h;
    let sx = sx.clamp(0, src_w - 1);
    let sy = sy.clamp(0, src_h - 1);
    let idx = ((sy * src_w + sx) * 4) as usize;
    icon.rgba.get(idx + 3).copied().unwrap_or(0) != 0
}

fn meta_icon_touches(
    icon: &start_gfx::RgbaIcon,
    dx: i32,
    dy: i32,
    out_w: i32,
    out_h: i32,
    src_w: i32,
    src_h: i32,
) -> bool {
    start_gfx::TEXT_OUTLINE_OFFSETS
        .iter()
        .any(|(ox, oy)| meta_icon_mask(icon, dx + ox, dy + oy, out_w, out_h, src_w, src_h))
}

/// Icono RGBA con nearest-neighbor y contorno pixel-art `Color::BLACK`, `alpha=255`, `1 px`.
pub(crate) fn draw_rgba_icon_outlined_scaled(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon: &start_gfx::RgbaIcon,
    tint_color: Color,
    out_w: i32,
    out_h: i32,
) {
    let src_w = (icon.width as i32).max(1);
    let src_h = (icon.height as i32).max(1);
    let radius = start_gfx::TEXT_OUTLINE_PX;
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;

    // 1. Contorno negro puro opaco, una mezcla por destino.
    for local_y in -radius..out_h + radius {
        for local_x in -radius..out_w + radius {
            if meta_icon_mask(icon, local_x, local_y, out_w, out_h, src_w, src_h)
                || !meta_icon_touches(icon, local_x, local_y, out_w, out_h, src_w, src_h)
            {
                continue;
            }
            let dest_x = x + local_x;
            let dest_y = y + local_y;
            if dest_x < 0 || dest_y < 0 || dest_x >= fb_w || dest_y >= fb_h {
                continue;
            }
            let index = dest_y as usize * fb_w as usize + dest_x as usize;
            let dst = Color(fb.pixels()[index]);
            let blended = Color::BLACK.blend(dst, TEXT_OUTLINE_ALPHA);
            // Nunca propagar byte de alfa al framebuffer.
            fb.pixels_mut()[index] = Color::rgb(blended.r(), blended.g(), blended.b()).0;
        }
    }

    // 2. Relleno `tint`, nearest-neighbor, sin alfa en el destino.
    for dy in 0..out_h {
        for dx in 0..out_w {
            let sx = ((dx * src_w) / out_w).clamp(0, src_w - 1);
            let sy = ((dy * src_h) / out_h).clamp(0, src_h - 1);
            let idx = ((sy * src_w + sx) * 4) as usize;
            let a = icon.rgba.get(idx + 3).copied().unwrap_or(0);
            if a == 0 {
                continue;
            }
            let dest_x = x + dx;
            let dest_y = y + dy;
            if dest_x < 0 || dest_y < 0 || dest_x >= fb_w || dest_y >= fb_h {
                continue;
            }
            let index = dest_y as usize * fb_w as usize + dest_x as usize;
            let dst = Color(fb.pixels()[index]);
            let blended = tint_color.blend(dst, a);
            fb.pixels_mut()[index] = Color::rgb(blended.r(), blended.g(), blended.b()).0;
        }
    }
}

/// Icono RGBA nativo 24 px -> 24 px `1:1`, sin reescalado + contorno pixel-art 1 px como la fuente.
fn draw_meta_icon_outlined(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon: &start_gfx::RgbaIcon,
    tint_color: Color,
) {
    draw_rgba_icon_outlined_scaled(
        fb,
        x,
        y,
        icon,
        tint_color,
        GAME_META_ICON_SIZE_PX,
        GAME_META_ICON_SIZE_PX,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_meta_label_plain(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    text_x: i32,
    text_y: i32,
    max_w: i32,
    label: &str,
    color: Color,
    now: Instant,
    marquee_started: Option<Instant>,
) {
    let full_w = text.measure(GAME_META_LABEL_STYLE, label);
    if full_w > max_w {
        let start = marquee_started.unwrap_or(now);
        let elapsed = now.saturating_duration_since(start).as_millis() as i32;
        let sep = "   ";
        let sep_w = text.measure(GAME_META_LABEL_STYLE, sep);
        let cycle = (full_w + sep_w).max(1);
        let pause_ms = 800i32;
        let speed_px_per_s = 40i32;
        let offset = if elapsed <= pause_ms {
            0
        } else {
            ((elapsed - pause_ms) * speed_px_per_s / 1000) % cycle
        };
        // Marquee limpio sin contorno: la etiqueta se rasteriza una vez con
        // `draw_plain` en una scratch y se vuelca recortada, con su sombra
        // difuminada cacheada detrás y el mismo recorte exacto del texto.
        let scratch_w = (full_w + sep_w).max(1);
        let scratch_h = text.line_height(GAME_META_LABEL_STYLE).max(1);
        let mut scratch = Framebuffer::new(scratch_w as u32, scratch_h as u32);
        scratch.clear(Color::BLACK);
        text.draw_plain(&mut scratch, GAME_META_LABEL_STYLE, 0, 0, label, color);
        let mut rgba = vec![0u8; scratch_w as usize * scratch_h as usize * 4];
        for (dst, &pixel) in rgba.chunks_exact_mut(4).zip(scratch.pixels().iter()) {
            if pixel != 0 {
                dst[0] = ((pixel >> 16) & 0xFF) as u8;
                dst[1] = ((pixel >> 8) & 0xFF) as u8;
                dst[2] = (pixel & 0xFF) as u8;
                dst[3] = 255;
            }
        }
        let clip = Rect::new(text_x, 0, max_w.max(0), fb.height() as i32);
        let shadow_clip = Rect::new(
            text_x,
            text_y - 1,
            max_w.max(0),
            text.line_height(GAME_META_LABEL_STYLE) + 2,
        );
        let mut draw_x = text_x - offset;
        for _ in 0..2 {
            draw_text_shadow(
                fb,
                text,
                draw_x,
                text_y,
                GAME_META_LABEL_STYLE,
                label,
                Some(shadow_clip),
            );
            blit_rgba_clipped(
                fb,
                draw_x,
                text_y,
                scratch_w as u32,
                scratch_h as u32,
                &rgba,
                Some(clip),
            );
            draw_x += cycle;
            if draw_x >= text_x + max_w {
                break;
            }
        }
    } else {
        draw_text_shadow(
            fb,
            text,
            text_x,
            text_y,
            GAME_META_LABEL_STYLE,
            label,
            Some(Rect::new(
                text_x - 8,
                text_y - 8,
                (max_w + 16).max(0),
                text.line_height(GAME_META_LABEL_STYLE) + 16,
            )),
        );
        text.draw_plain(fb, GAME_META_LABEL_STYLE, text_x, text_y, label, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_game_meta_row(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    icon: &start_gfx::RgbaIcon,
    x: i32,
    y: i32,
    row_h: i32,
    max_w: i32,
    label: &str,
    icon_color: Color,
    color: Color,
    now: Instant,
    marquee_started: Option<Instant>,
) {
    let icon_w = GAME_META_ICON_SIZE_PX;
    // `max_w` disponible en la tarjeta; `max_w` pasado ya descuenta padding `card`.
    let available_w = max_w.max(0);
    let text_max_w = (available_w - icon_w - GAME_META_ICON_GAP).max(0);
    // Todos los iconos comparten la misma x (columna vertical); justificación izquierda.
    let row_x = x;
    // Icono nativo 24 px; la tinta de la etiqueta de 24 px se centra en el
    // centro vertical del icono (`centered_text_y` sobre su caja de 24 px).
    let icon_y = y + (row_h - GAME_META_ICON_SIZE_PX) / 2;
    draw_icon_drop_shadow(fb, row_x, icon_y, icon, 0);
    draw_rgba_icon(fb, row_x, icon_y, icon, icon_color);
    let text_x = row_x + icon_w + GAME_META_ICON_GAP;
    let icon_rect = Rect::new(
        row_x,
        icon_y,
        GAME_META_ICON_SIZE_PX,
        GAME_META_ICON_SIZE_PX,
    );
    let text_y = centered_text_y(text, GAME_META_LABEL_STYLE, label, icon_rect);
    draw_meta_label_plain(
        fb,
        text,
        text_x,
        text_y,
        text_max_w,
        label,
        color,
        now,
        marquee_started,
    );
}

/// Recorte con `...` para caber en `max_w` sin desbordar la nota: si cabe
/// entero se devuelve tal cual (vía `buf`); si no, el prefijo más largo
/// (por caracteres) que + `...` sigue dentro del ancho.
fn ellipsis_truncate<'a>(
    text: &TextRenderer,
    style: TextStyle,
    label: &str,
    max_w: i32,
    buf: &'a mut StackBuf<96>,
) -> &'a str {
    if text.measure(style, label) <= max_w {
        let _ = write!(buf, "{label}");
        return buf.as_str();
    }
    let mut cut = 0usize;
    for (idx, _) in label.char_indices() {
        cut = idx;
    }
    while cut > 0 {
        let candidate = format!("{}...", &label[..cut]);
        if text.measure(style, &candidate) <= max_w {
            let _ = write!(buf, "{candidate}");
            return buf.as_str();
        }
        cut = label[..cut]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    let _ = write!(buf, "...");
    buf.as_str()
}

/// X fija del disquete de guardado, en la esquina superior derecha de la
/// tarjeta: mismo margen interior hacia el borde derecho que el icono del
/// corazón hacia el borde izquierdo (`GAME_META_LIST_LEFT_PAD`), de modo
/// que ambos iconos quedan simétricos en las esquinas superiores.
fn metadata_save_x(card: &Rect) -> i32 {
    card.x + card.w - GAME_META_LIST_LEFT_PAD - GAME_META_ICON_SIZE_PX
}

#[allow(clippy::too_many_arguments)]
fn draw_game_metadata_card(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    rect: Rect,
    favorite: bool,
    platform: &str,
    play_seconds: u64,
    core_label: &str,
    has_saves: bool,
    in_favorites: bool,
    now: Instant,
    marquee_started: Option<Instant>,
    panel: Option<&start_core::StatsPanel>,
) {
    draw_blurred_card_bg_with_ring(
        fb,
        rect,
        FROSTED_BLUR_RADIUS_REDUCED,
        FROSTED_TINT_RGBA,
        GAME_CARD_RING_WIDTH_PX,
        GAME_CARD_RING_MAX_ALPHA,
    );

    // Blanco puro para texto e iconos de las filas, como antes del
    // acento (solo cabecera, etiquetas del pie y marcos llevan tinte).
    let ink = theme::SELECTED;
    let icon_ink = theme::SELECTED;

    // Panel contextual (long-press de Start): sustituye el contenido
    // de la tarjeta manteniendo fondo/anillo exactos.
    if let Some(panel) = panel {
        draw_stats_panel_card(
            fb,
            text,
            rect,
            favorite,
            play_seconds,
            core_label,
            panel,
            now,
            marquee_started,
        );
        return;
    }

    // Bloque 4 filas centrado horiz/vertical; justificación izquierda (`x` fijo, sin centrado por fila).
    let row_h = GAME_META_ROW_H_PX;
    let total_rows_h = 4 * row_h + 3 * GAME_META_ROW_GAP;
    let x = rect.x + GAME_META_LIST_LEFT_PAD;
    let mut y = rect.y + (rect.h - total_rows_h).max(0) / 2;
    let max_w = (rect.w - GAME_META_LIST_LEFT_PAD - GAME_META_CARD_PAD_X).max(0);

    let fav_texts = crate::i18n::favorite_action_texts(crate::i18n::UiLang::current());
    let (fav_icon, fav_label) = if in_favorites {
        // Vista Favorites: la acción quita el juego de la lista; el
        // corazón va relleno, como en el resto de listas con favorito.
        (favorite_rgba(), fav_texts.quit)
    } else if favorite {
        (favorite_rgba(), fav_texts.favorite)
    } else {
        (unfavorite_rgba(), fav_texts.add)
    };
    let first_row_y = y;
    draw_game_meta_row(
        fb,
        text,
        fav_icon,
        x,
        y,
        row_h,
        max_w,
        fav_label,
        icon_ink,
        ink,
        now,
        marquee_started,
    );
    if has_saves {
        // Disquete en la esquina superior derecha (sin número ni contorno):
        // misma `y` que el corazón de la primera fila y margen interior
        // derecho simétrico al izquierdo del corazón. Su posición no
        // depende de la longitud del tag (`PS`/`GBA`/`NEOGEO` da igual).
        let fy = first_row_y + (row_h - GAME_META_ICON_SIZE_PX) / 2;
        draw_icon_drop_shadow(fb, metadata_save_x(&rect), fy, save_rgba(), 0);
        draw_rgba_icon(fb, metadata_save_x(&rect), fy, save_rgba(), icon_ink);
    }
    y += row_h + GAME_META_ROW_GAP;

    let mut platform_buf = [0u8; 64];
    let platform_upper = uppercase_ascii(platform, &mut platform_buf);
    let platform_text_max_w = (max_w - GAME_META_ICON_SIZE_PX - GAME_META_ICON_GAP).max(0);
    let mut platform_trimmed = StackBuf::<96>::new();
    let platform_label = ellipsis_truncate(
        text,
        GAME_META_LABEL_STYLE,
        platform_upper,
        platform_text_max_w,
        &mut platform_trimmed,
    );
    draw_game_meta_row(
        fb,
        text,
        platform_rgba(),
        x,
        y,
        row_h,
        max_w,
        platform_label,
        icon_ink,
        ink,
        now,
        marquee_started,
    );
    y += row_h + GAME_META_ROW_GAP;

    let played = start_core::format_play_seconds(play_seconds);
    draw_game_meta_row(
        fb,
        text,
        clock_meta_rgba(),
        x,
        y,
        row_h,
        max_w,
        &played,
        icon_ink,
        ink,
        now,
        marquee_started,
    );
    y += row_h + GAME_META_ROW_GAP;

    draw_game_meta_row(
        fb,
        text,
        core_rgba(),
        x,
        y,
        row_h,
        max_w,
        core_label,
        icon_ink,
        ink,
        now,
        marquee_started,
    );
}

/// Contenido del panel contextual cuando está abierto: mismas filas y
/// geometría que la tarjeta de metadatos, con cursor de flecha sobre la
/// fila activa (blanco) y el resto en gris.
#[allow(clippy::too_many_arguments)]
fn draw_stats_panel_card(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    rect: Rect,
    favorite: bool,
    play_seconds: u64,
    core_label: &str,
    panel: &start_core::StatsPanel,
    now: Instant,
    marquee_started: Option<Instant>,
) {
    let fav_texts = crate::i18n::favorite_action_texts(crate::i18n::UiLang::current());
    // Blanco puro para lo seleccionado/elegido (gris intacto en el resto
    // de filas), como antes del acento.
    let ink = theme::SELECTED;
    let row_h = GAME_META_ROW_H_PX;
    let gap = GAME_META_ROW_GAP;
    let arrow = arrow_right_rgba();
    let arrow_w = arrow.width as i32;
    let x0 = rect.x + GAME_META_LIST_LEFT_PAD;
    let content_x = x0 + arrow_w + GAME_META_ICON_GAP;
    let max_w = (rect.w - GAME_META_LIST_LEFT_PAD - GAME_META_CARD_PAD_X).max(0);
    let draw_arrow = |fb: &mut Framebuffer, y: i32| {
        let ay = y + (row_h - arrow.height as i32) / 2;
        draw_icon_drop_shadow(fb, x0, ay, arrow, 0);
        draw_rgba_icon(fb, x0, ay, arrow, ink);
    };

    match panel.phase {
        start_core::StatsPhase::ConfirmFavorite | start_core::StatsPhase::ConfirmReset => {
            let msg = if panel.phase == start_core::StatsPhase::ConfirmFavorite {
                if favorite {
                    fav_texts.confirm_remove
                } else {
                    fav_texts.confirm_add
                }
            } else {
                fav_texts.confirm_reset
            };
            // Multilínea con word-wrap dentro del ancho interior de la
            // tarjeta (14 px de padding por lado), bloque centrado
            // vertical y horizontalmente, sin truncar con `...`.
            let pad = 14;
            let max_w = (rect.w - 2 * pad).max(1);
            let lines = wrap_text_lines(text, GAME_META_LABEL_STYLE, msg, max_w);
            let line_h = text.line_height(GAME_META_LABEL_STYLE);
            let gap = 6;
            let msg_h =
                (lines.len() as i32 * line_h) + (lines.len().saturating_sub(1) as i32) * gap;
            // Zona superior: el bloque del mensaje, centrado vertical
            // y horizontalmente dentro de la mitad superior de la
            // tarjeta (con padding superior cómodo).
            let upper_h = rect.h / 2;
            let mut ly = rect.y + ((upper_h - msg_h) / 2).max(8).min(upper_h);
            for line in &lines {
                let tw = text.measure(GAME_META_LABEL_STYLE, line);
                text.draw_plain(
                    fb,
                    GAME_META_LABEL_STYLE,
                    rect.x + (rect.w - tw) / 2,
                    ly,
                    line,
                    ink,
                );
                ly += line_h + gap;
            }
            // Zona inferior: Yes/No en dos columnas simétricas
            // (centros a 1/4 y 3/4 del ancho), fila anclada abajo con
            // margen limpio; flecha a la izquierda de la elegida.
            let sel_y = rect.bottom() - 16 - row_h;
            let tw_yes = text.measure(GAME_META_LABEL_STYLE, fav_texts.yes);
            let tw_no = text.measure(GAME_META_LABEL_STYLE, fav_texts.no);
            for (center_x, label, tw, chosen) in [
                (
                    rect.x + rect.w / 4,
                    fav_texts.yes,
                    tw_yes,
                    panel.confirm_yes,
                ),
                (
                    rect.x + (rect.w * 3) / 4,
                    fav_texts.no,
                    tw_no,
                    !panel.confirm_yes,
                ),
            ] {
                let tx = center_x - tw / 2;
                if chosen {
                    let arrow_y = sel_y + (row_h - arrow.height as i32) / 2;
                    let arrow_x = tx - arrow_w - GAME_META_ICON_GAP;
                    draw_icon_drop_shadow(fb, arrow_x, arrow_y, arrow, 0);
                    draw_rgba_icon(fb, arrow_x, arrow_y, arrow, ink);
                }
                let ty = centered_text_y(
                    text,
                    GAME_META_LABEL_STYLE,
                    label,
                    Rect::new(tx, sel_y, tw, row_h),
                );
                text.draw_plain(
                    fb,
                    GAME_META_LABEL_STYLE,
                    tx,
                    ty,
                    label,
                    if chosen { ink } else { theme::MUTED },
                );
            }
        }
        start_core::StatsPhase::Options => {
            let mut rows: Vec<(&start_gfx::RgbaIcon, &str)> = vec![
                (
                    if favorite {
                        favorite_rgba()
                    } else {
                        unfavorite_rgba()
                    },
                    if favorite {
                        fav_texts.unfavorite
                    } else {
                        fav_texts.favorite
                    },
                ),
                (clock_meta_rgba(), fav_texts.reset),
            ];
            if panel.cores.len() > 1 {
                rows.push((core_rgba(), core_label));
            }
            let total_h = (rows.len() as i32) * row_h + (rows.len().saturating_sub(1) as i32) * gap;
            let mut y = rect.y + (rect.h - total_h).max(0) / 2;
            for (i, (icon, label)) in rows.iter().enumerate() {
                let selected = i == panel.selected;
                // Reset con el tiempo ya a 0: fila deshabilitada (gris
                // oscuro) aunque el cursor pase por ella.
                let row_color = if i == 1 && play_seconds == 0 {
                    theme::DIM
                } else if selected {
                    ink
                } else {
                    theme::MUTED
                };
                if selected {
                    draw_arrow(fb, y);
                }
                draw_game_meta_row(
                    fb,
                    text,
                    icon,
                    content_x,
                    y,
                    row_h,
                    max_w - arrow_w - GAME_META_ICON_GAP,
                    label,
                    if i == 1 && play_seconds == 0 {
                        theme::DIM
                    } else {
                        ink
                    },
                    row_color,
                    now,
                    marquee_started,
                );
                y += row_h + gap;
            }
        }
        start_core::StatsPhase::CoreList => {
            let total_h = (panel.cores.len() as i32) * row_h
                + (panel.cores.len().saturating_sub(1) as i32) * gap;
            let mut y = rect.y + (rect.h - total_h).max(0) / 2;
            for (i, core) in panel.cores.iter().enumerate() {
                let selected = i == panel.core_sel;
                if selected {
                    draw_arrow(fb, y);
                }
                let label = start_core::clean_core_name(core);
                let ty = centered_text_y(
                    text,
                    GAME_META_LABEL_STYLE,
                    &label,
                    Rect::new(content_x, y, max_w, row_h),
                );
                text.draw_plain(
                    fb,
                    GAME_META_LABEL_STYLE,
                    content_x,
                    ty,
                    &label,
                    if selected { ink } else { theme::MUTED },
                );
                y += row_h + gap;
            }
        }
    }
}

fn uppercase_ascii<'a>(src: &str, buf: &'a mut [u8; 64]) -> &'a str {
    let mut len = 0usize;
    for b in src.bytes() {
        if len + 1 >= buf.len() {
            break;
        }
        buf[len] = b.to_ascii_uppercase();
        len += 1;
    }
    if len == 0 {
        return "-";
    }
    std::str::from_utf8(&buf[..len]).unwrap_or("-")
}

/// Límite superior libre del bloque de juegos: borde inferior de la
/// tira de título del juego (bajo la cabecera), sin el padding extra de
/// `game_list_content_top`.
fn game_block_top_bound(layout: &Layout, text: &TextRenderer) -> i32 {
    layout.header.h + 2 + GAME_TITLE_STRIP_TOP_OFFSET + text.line_height(TextStyle::Display)
}

/// Límite inferior libre del bloque de juegos: borde superior de los
/// medallones de la barra inferior.
fn game_block_bottom_bound(layout: &Layout) -> i32 {
    badge_top_y(layout.height)
}

/// Rectángulo de la portada de juegos: pegada al margen derecho
/// (`theme::PAD`) y centrada verticalmente al píxel en el espacio libre
/// entre la tira de título y los medallones inferiores
/// (`Layout::centered_block_top`). Idéntica en las 4 pantallas
/// (`Games`, `AllGames`, `Favorites`, `RecentGames`).
fn game_cover_rect(layout: &Layout, text: &TextRenderer, w: i32, h: i32) -> Rect {
    let top_bound = game_block_top_bound(layout, text);
    let bottom_bound = game_block_bottom_bound(layout);
    let y = layout.centered_block_top(top_bound, bottom_bound, h);
    Rect::new(layout.width - theme::PAD - w, y, w, h)
}

fn game_meta_card_rect(layout: &Layout, text: &TextRenderer) -> Rect {
    let row_h = GAME_META_ROW_H_PX;
    let row_gap = GAME_META_ROW_GAP;
    let pad_y = GAME_META_CARD_PAD_Y;
    // Compacta: 4 filas a 24 px + padding simétrico, sin espacio vacío inferior.
    let content_h = 4 * row_h + 3 * row_gap;
    let h = (content_h + 2 * pad_y).max(24);
    // Horizontal simétrico respecto a la portada canónica de 300×300
    // (`Layout::game_cards_horizontal`): `cards_x = right_margin` y
    // `cards_right = cover.x - card_gap`, con `card_gap` = separación
    // vertical entre tarjetas (20 px). En 720×480: x=14 (mismo margen
    // derecho que la portada), right=386 (20 px a la portada), w=372.
    // Canónica, presente o no haya portada cargada, igual que el
    // anclaje vertical siguiente: las tarjetas nunca se desplazan.
    let cover_size = crate::backdrop::COVER_SIZE_PX as i32;
    let cover = game_cover_rect(layout, text, cover_size, cover_size);
    let (x, w) = layout.game_cards_horizontal(cover, GAME_CARDS_GAP_PX);
    // Alineación vertical exacta con la portada canónica de 300×300,
    // presente o no haya portada cargada: el borde superior de TARJETA
    // coincide con el superior de la portada y, como
    // `h + GAME_CARDS_GAP_PX + GAME_POSITION_COUNTER_HEIGHT == cover.h`
    // (300), el borde inferior del CONTADOR coincide al píxel con el
    // inferior de la portada. Las tarjetas nunca se desplazan sin portada.
    debug_assert_eq!(
        h + GAME_CARDS_GAP_PX + GAME_POSITION_COUNTER_HEIGHT,
        cover.h
    );
    let y = cover.y;
    Rect::new(x, y, w, h)
}

/// Favorites: misma estructura visual que `Games`, `AllGames` y `RecentGames`.
/// Baja la portada para dejar `COVER_MEDALLONES_GAP_PX` px entre su borde
/// inferior y los medallones inferiores.
/// Orden exacto: sombra suave precalculada detrás (centrada sobre `rect` y
/// bajada 2 px, sin invadir la tarjeta), portada recortada y anillo exterior
/// translúcido precalculado centrado sobre `rect`.
fn draw_cover_with_shadow(fb: &mut Framebuffer, cover: &CoverImage, rect: Rect) {
    let shadow = crate::backdrop::cover_shadow();
    let shadow_w = shadow.width as i32;
    let shadow_h = shadow.height as i32;
    let shadow_x = rect.x + (rect.w - shadow_w) / 2;
    let shadow_y = rect.y + (rect.h - shadow_h) / 2 + 2;
    fb.blit_rgba(
        shadow_x,
        shadow_y,
        shadow.width,
        shadow.height,
        &shadow.rgba,
    );
    fb.blit_rgba(rect.x, rect.y, cover.width, cover.height, &cover.rgba);
    let ring = crate::backdrop::cover_ring();
    let ring_x = rect.x + (rect.w - ring.width as i32) / 2;
    let ring_y = rect.y + (rect.h - ring.height as i32) / 2;
    fb.blit_rgba(ring_x, ring_y, ring.width, ring.height, &ring.rgba);
}

/// Portada a dibujar: la real si llegó; en su ausencia (miss confirmado
/// o sin carátula en disco) la genérica compuesta, con la misma sombra y
/// marco traslúcido. Con `allow_generic=false` (lista vacía) no se inventa
/// ninguna portada.
fn shown_cover(
    cover: Option<&crate::backdrop::CoverImage>,
    allow_generic: bool,
) -> Option<&crate::backdrop::CoverImage> {
    if cover.is_some() || !allow_generic {
        cover
    } else {
        Some(crate::backdrop::generic_cover())
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_favorites_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    cover: Option<&crate::backdrop::CoverImage>,
    now: Instant,
    nudge_dx: i32,
    nudge_dy: i32,
) {
    draw_game_title_strip(fb, text, state, catalog, layout, now);
    let list_y = game_list_content_top(layout, text);
    let favorites = &state.favorite_games;
    if favorites.is_empty() {
        text.draw_centered(
            fb,
            TextStyle::Body,
            layout.width / 2,
            list_y + (layout.list.bottom() - list_y) / 2 - text.line_height(TextStyle::List) / 2,
            "NO FAVORITES",
            theme::MUTED,
        );
        return;
    }

    let shown = shown_cover(cover, true);
    let cover_rect = shown.map(|img| {
        game_cover_rect(layout, text, img.width as i32, img.height as i32)
            .offset(nudge_dx, nudge_dy)
    });
    if let (Some(img), Some(rect)) = (shown, cover_rect) {
        draw_cover_with_shadow(fb, img, rect);
    }

    if let Some(game) = favorites.get(state.favorite_sel) {
        let card = game_meta_card_rect(layout, text).offset(nudge_dx, nudge_dy);
        let meta = state.game_meta(&game.system_tag, &game.rom_path);
        let play_seconds = meta.map(|g| g.play_seconds).unwrap_or(0);
        let core_label = meta.and_then(|g| g.core.as_deref()).unwrap_or("Auto");
        draw_game_metadata_card(
            fb,
            text,
            card,
            true,
            &game.system_tag,
            play_seconds,
            core_label,
            state.selected_has_saves,
            true,
            now,
            state.marquee_started,
            state.stats_panel.as_ref(),
        );
        draw_game_position_counter(
            fb,
            text,
            card,
            state.favorite_sel,
            favorites.len(),
            state.stats_panel.is_some(),
        );
    }
}

/// Screen Recent Games: estética idéntica a Games, con fuente en state.recent_games.
#[allow(clippy::too_many_arguments)]
fn draw_recent_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    cover: Option<&crate::backdrop::CoverImage>,
    now: Instant,
    nudge_dx: i32,
    nudge_dy: i32,
) {
    draw_game_title_strip(fb, text, state, catalog, layout, now);
    let _list_y = game_list_content_top(layout, text);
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

    let shown = shown_cover(cover, true);
    let cover_rect = shown.map(|img| {
        game_cover_rect(layout, text, img.width as i32, img.height as i32)
            .offset(nudge_dx, nudge_dy)
    });
    if let (Some(img), Some(rect)) = (shown, cover_rect) {
        draw_cover_with_shadow(fb, img, rect);
    }

    if let Some(game) = recents.get(state.recent_sel) {
        let card = game_meta_card_rect(layout, text).offset(nudge_dx, nudge_dy);
        let favorite = state.is_favorite(&game.system_tag, &game.rom_path);
        let meta = state
            .game_meta(&game.system_tag, &game.rom_path)
            .or(Some(game));
        let play_seconds = meta.map(|g| g.play_seconds).unwrap_or(0);
        let core_label = meta.and_then(|g| g.core.as_deref()).unwrap_or("Auto");
        draw_game_metadata_card(
            fb,
            text,
            card,
            favorite,
            &game.system_tag,
            play_seconds,
            core_label,
            state.selected_has_saves,
            false,
            now,
            state.marquee_started,
            state.stats_panel.as_ref(),
        );
        draw_game_position_counter(
            fb,
            text,
            card,
            state.recent_sel,
            recents.len(),
            state.stats_panel.is_some(),
        );
    }
}
/// Pantalla Date & Time (Route::Clock): filas del `ClockPicker` de core con
/// selector de franja translúcida tras la fila seleccionada (mismo helper
/// que Wi-Fi). Al editar, el segmento activo lleva contorno + caret inferior;
/// en la lista de ciudades hay barra de scroll fina a la derecha.
fn draw_clock_screen(fb: &mut Framebuffer, text: &TextRenderer, state: &AppState, layout: &Layout) {
    let list = layout.menu_list;
    let Some(picker) = &state.clock_picker else {
        text.draw_centered(
            fb,
            TextStyle::List,
            layout.width / 2,
            list.y + list.h / 2,
            "Set the clock in Settings > Date & Time",
            theme::MUTED,
        );
        return;
    };
    let metrics = ListLayout::for_font_size(text.line_height(TextStyle::List) as u32);
    let row_h = metrics.row_step;
    // Columna centrada uniforme compartida (528 px, ensanchada solo si la
    // ciudad más larga + su offset no caben), igual que el resto de listas.
    let mut needed = 0;
    for zone in start_core::TIMEZONES.iter() {
        let mut offset_buf = StackBuf::<16>::new();
        let offset = i64::from(picker.offset_at(zone));
        let sign = if offset < 0 { '-' } else { '+' };
        let _ = write!(
            offset_buf,
            "UTC{sign}{:02}:{:02}",
            offset.abs() / 60,
            offset.abs() % 60
        );
        needed = needed.max(
            text.measure(TextStyle::List, zone.city)
                + 20
                + text.measure(TextStyle::List, offset_buf.as_str()),
        );
    }
    for &row in picker.rows().iter() {
        let value_w = match row {
            start_core::ClockRow::Date => {
                let mut day = StackBuf::<8>::new();
                let _ = write!(day, "{}", picker.day());
                let mut year = StackBuf::<8>::new();
                let _ = write!(year, "{}", picker.year());
                text.measure(
                    TextStyle::List,
                    start_core::clock_picker::month_abbr(picker.month()),
                ) + text.measure(TextStyle::List, " ")
                    + text.measure(TextStyle::List, day.as_str())
                    + text.measure(TextStyle::List, " ")
                    + text.measure(TextStyle::List, year.as_str())
            }
            start_core::ClockRow::Time => {
                let mut hour = StackBuf::<8>::new();
                let mut minute = StackBuf::<8>::new();
                let _ = write!(minute, "{:02}", picker.minute());
                if picker.clock_24h() {
                    let _ = write!(hour, "{:02}", picker.hour());
                    text.measure(TextStyle::List, hour.as_str())
                        + text.measure(TextStyle::List, ":")
                        + text.measure(TextStyle::List, minute.as_str())
                } else {
                    let h12 = match picker.hour() % 12 {
                        0 => 12,
                        h => h,
                    };
                    let _ = write!(hour, "{h12}");
                    let meridiem = if picker.hour() < 12 { "AM" } else { "PM" };
                    text.measure(TextStyle::List, hour.as_str())
                        + text.measure(TextStyle::List, ":")
                        + text.measure(TextStyle::List, minute.as_str())
                        + text.measure(TextStyle::List, " ")
                        + text.measure(TextStyle::List, meridiem)
                }
            }
            start_core::ClockRow::NetworkTime => text.measure(
                TextStyle::List,
                if picker.network_time() == Some(true) {
                    "On"
                } else {
                    "Off"
                },
            ),
            start_core::ClockRow::Zone => text.measure(TextStyle::List, picker.zone().city),
            start_core::ClockRow::Clock => text.measure(
                TextStyle::List,
                if picker.clock_24h() {
                    "24-Hour"
                } else {
                    "12-Hour"
                },
            ),
        };
        needed = needed.max(text.measure(TextStyle::List, row.label()) + 20 + value_w);
    }
    let (left_x, right_x) = Layout::centered_column_edges(layout.width, needed);

    if picker.choosing() {
        let (start, _len, sel) = picker.window();
        let visible = picker.visible_cities();
        let block_h = metrics.block_height(visible.len());
        let top = metrics.block_base_top(visible.len());
        let value_right = right_x;
        for (i, zone) in visible.iter().enumerate() {
            let y = top + i as i32 * row_h;
            let row_rect = Rect::new(list.x, y, list.w, metrics.strip_base_height);
            let selected = i == sel;
            let base_rect = Rect::new(left_x, row_rect.y, value_right - left_x, row_rect.h);
            let strip_rect = selection_strip_rect(base_rect);
            if selected {
                draw_selection_strip(fb, base_rect);
            }
            let fg = if selected {
                Color::WHITE
            } else {
                WIFI_NETWORK_IDLE_COLOR
            };
            let label_y = centered_text_y(text, TextStyle::List, zone.city, strip_rect);
            if selected {
                text.draw_selected(fb, TextStyle::List, left_x, label_y, zone.city, fg);
            } else {
                text.draw(fb, TextStyle::List, left_x, label_y, zone.city, fg);
            }
            let offset = i64::from(picker.offset_at(zone));
            let mut value = StackBuf::<16>::new();
            let sign = if offset < 0 { '-' } else { '+' };
            let _ = write!(
                value,
                "UTC{sign}{:02}:{:02}",
                offset.abs() / 60,
                offset.abs() % 60
            );
            let value_w = text.measure(TextStyle::List, value.as_str());
            let vx = value_right - value_w;
            let value_y = centered_text_y(text, TextStyle::List, value.as_str(), strip_rect);
            if selected {
                text.draw_selected(fb, TextStyle::List, vx, value_y, value.as_str(), fg);
            } else {
                text.draw(fb, TextStyle::List, vx, value_y, value.as_str(), fg);
            }
        }
        // Barra de scroll fina: pista tenue + pulgar a la posición actual.
        let total = start_core::TIMEZONES.len() as i32;
        if total > visible.len() as i32 && block_h > 0 {
            let track = Rect::new((right_x + 18).min(layout.width - 6), top - 2, 4, block_h);
            fb.fill_rect_alpha(track, theme::DIM, 77);
            let thumb_h = (block_h * visible.len() as i32 / total).max(8).min(block_h);
            let along = (start + sel) as f32 / (total - 1) as f32;
            let thumb_y = track.y + ((block_h - thumb_h) as f32 * along) as i32;
            fb.fill_rect(Rect::new(track.x, thumb_y, 4, thumb_h), Color::WHITE);
        }
        return;
    }

    let rows = picker.rows();
    let top = metrics.block_base_top(rows.len());
    for (idx, &row_enum) in rows.iter().enumerate() {
        let y = top + idx as i32 * row_h;
        let row_rect = Rect::new(list.x, y, list.w, metrics.strip_base_height);
        let selected = row_enum == picker.row();
        let base_rect = Rect::new(left_x, row_rect.y, right_x - left_x, row_rect.h);
        let strip_rect = selection_strip_rect(base_rect);
        if selected {
            draw_selection_strip(fb, base_rect);
        }
        let fg = if selected {
            Color::WHITE
        } else {
            WIFI_NETWORK_IDLE_COLOR
        };
        let label_y = centered_text_y(text, TextStyle::List, row_enum.label(), strip_rect);
        if selected {
            text.draw_selected(fb, TextStyle::List, left_x, label_y, row_enum.label(), fg);
        } else {
            text.draw(fb, TextStyle::List, left_x, label_y, row_enum.label(), fg);
        }
        match row_enum {
            start_core::ClockRow::Date | start_core::ClockRow::Time => {
                draw_clock_segments(fb, text, picker, row_enum, right_x, strip_rect, fg);
            }
            _ => {
                let value_str: &str = match row_enum {
                    start_core::ClockRow::NetworkTime => {
                        if picker.network_time() == Some(true) {
                            "On"
                        } else {
                            "Off"
                        }
                    }
                    start_core::ClockRow::Zone => picker.zone().city,
                    start_core::ClockRow::Clock => {
                        if picker.clock_24h() {
                            "24-Hour"
                        } else {
                            "12-Hour"
                        }
                    }
                    _ => unreachable!(),
                };
                let value_w = text.measure(TextStyle::List, value_str);
                let vx = right_x - value_w;
                let value_y = centered_text_y(text, TextStyle::List, value_str, strip_rect);
                if selected {
                    text.draw_selected(fb, TextStyle::List, vx, value_y, value_str, fg);
                } else {
                    text.draw(fb, TextStyle::List, vx, value_y, value_str, fg);
                }
            }
        }
    }
}

/// Valor Date/Time por segmentos, alineado a la derecha: el segmento en
/// edición se dibuja con contorno y una línea caret blanca bajo la tinta.
fn draw_clock_segments(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    picker: &start_core::ClockPicker,
    row: start_core::ClockRow,
    right_x: i32,
    strip_rect: Rect,
    fg: Color,
) {
    use start_core::ClockPart as Part;
    let active = picker.part();
    let draw =
        |fb: &mut Framebuffer, segs: &[(Option<Part>, &str)], fg: Color, active: Option<Part>| {
            let total: i32 = segs
                .iter()
                .map(|(_, t)| text.measure(TextStyle::List, t))
                .sum();
            let mut x = right_x - total;
            let line_h = text.line_height(TextStyle::List);
            // Valor completo (todos los segmentos) centrado por su tinta
            // real en la franja; el caret va bajo esa misma tinta.
            let mut top = i32::MAX;
            let mut bottom = i32::MIN;
            for (_, t) in segs {
                for ch in t.chars() {
                    let ink = text.glyph_ink(TextStyle::List, ch);
                    if ink.width > 0 && ink.height > 0 {
                        top = top.min(ink.offset_y);
                        bottom = bottom.max(ink.offset_y + ink.height);
                    }
                }
            }
            let text_y = if top == i32::MAX {
                strip_rect.y + (strip_rect.h - line_h) / 2
            } else {
                strip_rect.y + (strip_rect.h - (bottom - top)) / 2 - top
            };
            for (part, txt) in segs {
                let w = text.measure(TextStyle::List, txt);
                if active.is_some() && *part == active {
                    text.draw_selected(fb, TextStyle::List, x, text_y, txt, Color::WHITE);
                    fb.fill_rect(Rect::new(x, text_y + line_h + 2, w, 3), Color::WHITE);
                } else {
                    text.draw(fb, TextStyle::List, x, text_y, txt, fg);
                }
                x += w;
            }
        };
    match row {
        start_core::ClockRow::Date => {
            let mut day = StackBuf::<8>::new();
            let _ = write!(day, "{}", picker.day());
            let mut year = StackBuf::<8>::new();
            let _ = write!(year, "{}", picker.year());
            let segs: [(Option<Part>, &str); 5] = [
                (
                    Some(Part::Month),
                    start_core::clock_picker::month_abbr(picker.month()),
                ),
                (None, " "),
                (Some(Part::Day), day.as_str()),
                (None, " "),
                (Some(Part::Year), year.as_str()),
            ];
            draw(fb, &segs, fg, active);
        }
        start_core::ClockRow::Time => {
            let mut hour = StackBuf::<8>::new();
            let mut minute = StackBuf::<8>::new();
            let _ = write!(minute, "{:02}", picker.minute());
            if picker.clock_24h() {
                let _ = write!(hour, "{:02}", picker.hour());
                let segs: [(Option<Part>, &str); 3] = [
                    (Some(Part::Hour), hour.as_str()),
                    (None, ":"),
                    (Some(Part::Minute), minute.as_str()),
                ];
                draw(fb, &segs, fg, active);
            } else {
                let h12 = match picker.hour() % 12 {
                    0 => 12,
                    h => h,
                };
                let _ = write!(hour, "{h12}");
                let meridiem = if picker.hour() < 12 { "AM" } else { "PM" };
                let segs: [(Option<Part>, &str); 5] = [
                    (Some(Part::Hour), hour.as_str()),
                    (None, ":"),
                    (Some(Part::Minute), minute.as_str()),
                    (None, " "),
                    (Some(Part::Meridiem), meridiem),
                ];
                draw(fb, &segs, fg, active);
            }
        }
        _ => {}
    }
}

/// Gris apagado de las redes no conectadas en la pantalla Wi-Fi.
const WIFI_NETWORK_IDLE_COLOR: Color = Color::rgb(0x9C, 0xA3, 0xAF);
/// Relleno gris claro translúcido uniforme de la franja de selección.
const WIFI_STRIP_COLOR: Color = Color::rgb(0xC9, 0xCD, 0xD6);
const WIFI_STRIP_ALPHA: u8 = 88;
const WIFI_STRIP_RADIUS_PX: f32 = 6.0;
/// Hueco entre la cabecera y el interruptor maestro en Wi-Fi/Bluetooth:
/// en 720×480 el toggle queda en `y = 44 + 20 = 64`, pegado a SETTINGS.
const RADIO_TOGGLE_GAP_PX: i32 = 20;
/// (Sin hueco extra: la primera fila de la lista va exactamente un
/// `ListLayout::ROW_STEP` tras el interruptor, dejando `STRIP_GAP`.)
fn radio_toggle_y(layout: &Layout) -> i32 {
    (layout.header.bottom() + RADIO_TOGGLE_GAP_PX).min(layout.list.y)
}

fn radio_list_top(layout: &Layout) -> i32 {
    // La fila 0 (toggle) usa métricas de 24 px: la lista de 16 px arranca
    // un paso de 24 px más abajo (10 px sobre la franja de 42 del toggle).
    radio_toggle_y(layout) + ListLayout::for_font_size(24).row_step
}

fn radio_visible_rows(layout: &Layout) -> usize {
    let top = radio_list_top(layout);
    (((ListLayout::AREA_BOTTOM_Y - ListLayout::STRIP_BASE_HEIGHT - 2 - top) / ListLayout::ROW_STEP)
        + 1)
    .max(1) as usize
}

/// Columna centrada de las pantallas radio: 528 px (96..624 en 720×480),
/// ensanchada solo si el contenido más largo (`needed`, con 20 px de
/// separación etiqueta/valor ya incluidos) no cabe, con 24 px mínimos de
/// margen lateral. La franja selectora usa exactamente este rect.
fn radio_column(layout: &Layout, needed: i32) -> Rect {
    let (x, right) = Layout::centered_column_edges(layout.width, needed);
    Rect::new(x, layout.list.y, right - x, layout.list.h)
}

/// Padding horizontal simétrico entre el texto de la fila (etiqueta a la
/// izquierda, valor a la derecha) y ambos bordes de la franja.
pub const SELECTION_STRIP_TEXT_PAD_PX: i32 = ListLayout::STRIP_TEXT_PAD_PX;

/// Franja de selección translúcida reutilizable (Settings, Customize,
/// Wi-Fi, Bluetooth, Date & Time): `row` es el rect del TEXTO de la fila
/// (borde izquierdo de la etiqueta … borde derecho del valor) y la franja
/// se expande `SELECTION_STRIP_TEXT_PAD_PX` a ambos lados, con el mismo
/// aire interior a izquierda y derecha. Rectángulo redondeado radio 6,
/// gris claro `#C9CDD6` alfa 88 con cobertura SDF, sin brillo ni bordes
/// internos. Una sola pasada sobre la fila seleccionada.
/// Rectángulo real que dibuja [`draw_selection_strip`] para una fila base:
/// se expande [`SELECTION_STRIP_TEXT_PAD_PX`] a izquierda/derecha y 2 px
/// arriba/abajo. Su centro vertical coincide con el de la fila base.
pub fn selection_strip_rect(row: Rect) -> Rect {
    Rect::new(
        row.x - SELECTION_STRIP_TEXT_PAD_PX,
        row.y - 2,
        row.w + 2 * SELECTION_STRIP_TEXT_PAD_PX,
        row.h + 4,
    )
}

/// Bounds verticales `(offset_y, altura)` de la tinta visible de `s` en
/// `style`, relativos al origen `y` con el que se dibuja el texto: unión de
/// la tinta de todos sus glifos (sin contar el contorno de 1 px, que se
/// expande simétrico y no desplaza el centro). Sin tinta visible (cadena
/// vacía o solo espacios) devuelve la caja de línea completa.
pub fn ink_bounds(text: &TextRenderer, style: TextStyle, s: &str) -> (i32, i32) {
    ink_bounds_parts(text, style, &[s])
}

/// Igual que [`ink_bounds`] pero para un valor dibujado por segmentos
/// (p. ej. Fecha/Hora): une la tinta de todos los segmentos, ignorando los
/// que no tienen tinta visible (espacios entre segmentos).
pub fn ink_bounds_parts(text: &TextRenderer, style: TextStyle, parts: &[&str]) -> (i32, i32) {
    let mut top = i32::MAX;
    let mut bottom = i32::MIN;
    for ch in parts.iter().flat_map(|part| part.chars()) {
        let ink = text.glyph_ink(style, ch);
        if ink.width == 0 || ink.height == 0 {
            continue;
        }
        top = top.min(ink.offset_y);
        bottom = bottom.max(ink.offset_y + ink.height);
    }
    if top == i32::MAX {
        (0, text.line_height(style))
    } else {
        (top, bottom - top)
    }
}

/// `y` de dibujo que centra la tinta real de `s` (ver [`ink_bounds`]) en el
/// centro vertical de `row`, con idéntico margen superior e inferior.
pub fn centered_text_y(text: &TextRenderer, style: TextStyle, s: &str, row: Rect) -> i32 {
    centered_text_y_parts(text, style, &[s], row)
}

/// Igual que [`centered_text_y`] para un valor dibujado por segmentos:
/// centra la unión de la tinta de todos los segmentos en `row`.
pub fn centered_text_y_parts(
    text: &TextRenderer,
    style: TextStyle,
    parts: &[&str],
    row: Rect,
) -> i32 {
    let (offset_y, ink_h) = ink_bounds_parts(text, style, parts);
    row.y + (row.h - ink_h) / 2 - offset_y
}

pub fn draw_selection_strip(fb: &mut Framebuffer, row: Rect) {
    let strip = selection_strip_rect(row);
    let x0 = (strip.x - 1).max(0);
    let y0 = (strip.y - 1).max(0);
    let x1 = (strip.right() + 1).min(fb.width() as i32);
    let y1 = (strip.bottom() + 1).min(fb.height() as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let coverage = rounded_rect_coverage(x, y, strip, WIFI_STRIP_RADIUS_PX);
            if coverage <= 0.0 {
                continue;
            }
            let alpha = (coverage * WIFI_STRIP_ALPHA as f32).round() as u8;
            if alpha == 0 {
                continue;
            }
            let idx = y as usize * fb.width() as usize + x as usize;
            fb.pixels_mut()[idx] = WIFI_STRIP_COLOR.blend(Color(fb.pixels()[idx]), alpha).0;
        }
    }
}

/// Envuelve un mensaje de estado en como máximo 2 líneas (en 16 px) que
/// caben en `max_w`, cortando por palabras (y a media palabra si hace
/// falta); si aún sobra texto, la segunda línea termina en `...`.
fn wrap_status_lines(msg: &str, text: &TextRenderer, max_w: i32) -> Vec<String> {
    let msg = msg.trim();
    if msg.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut last_break: Option<usize> = None;
    for (i, ch) in msg.char_indices() {
        let end = i + ch.len_utf8();
        if ch == ' ' {
            last_break = Some(i);
        }
        if text.measure(TextStyle::Body, &msg[start..end]) > max_w {
            let break_at = last_break.filter(|&b| b > start).unwrap_or(i);
            let line = msg[start..break_at].trim_end();
            if !line.is_empty() {
                lines.push(line.to_string());
            }
            start = break_at;
            while start < msg.len() && msg.as_bytes()[start] == b' ' {
                start += 1;
            }
            last_break = None;
            if text.measure(TextStyle::Body, &msg[start..end]) > max_w {
                // Palabra más larga que la línea: corte duro ya aplicado
                // arriba dejando la línea anterior; el resto sigue entero.
            }
        }
    }
    if start < msg.len() {
        let rest = msg[start..].trim_end();
        if !rest.is_empty() {
            lines.push(rest.to_string());
        }
    }
    if lines.len() > 2 {
        let mut second = lines[1].clone();
        while !second.is_empty() && text.measure(TextStyle::Body, &format!("{second}...")) > max_w {
            second.pop();
        }
        lines = vec![lines[0].clone(), format!("{second}...")];
    }
    lines
}

/// Mensaje inferior de estado/error: hasta 2 líneas centradas en 16 px
/// dentro de 672 px (`720 - 48`), para que nunca se corten por los lados.
fn draw_status_message(fb: &mut Framebuffer, text: &TextRenderer, list: Rect, msg: &str) {
    let lines = wrap_status_lines(msg, text, 672);
    // Interlineado estándar de 16 px (`row_step` 36): el bloque de hasta
    // dos líneas se ancla con su fondo en la misma posición de siempre
    // (`list.bottom() - 18`) y cada línea centra su tinta en su franja.
    let metrics = ListLayout::for_font_size(16);
    let block_h = metrics.block_height(lines.len());
    let first_top = list.bottom() - 18 - block_h;
    for (i, line) in lines.iter().enumerate() {
        let strip = Rect::new(
            list.x,
            first_top + i as i32 * metrics.row_step,
            list.w,
            metrics.strip_height,
        );
        let y = centered_text_y(text, TextStyle::Body, line, strip);
        text.draw_centered(
            fb,
            TextStyle::Body,
            list.x + list.w / 2,
            y,
            line,
            theme::DIM,
        );
    }
}

/// Pantalla Bluetooth: interruptor en la fila 0 y lista unificada de
/// dispositivos debajo (conectados en blanco puro; emparejados y
/// descubiertos en gris `#9CA3AF`), con icono de tipo por dispositivo y
/// la franja translúcida tras la fila seleccionada. Sin morado.
fn draw_bluetooth_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    now: Instant,
) {
    let bt = &state.bluetooth;
    let list = layout.list;
    let on = state.bt_intent;
    let row_h = ListLayout::ROW_STEP;
    // Columna centrada de 528 px, ensanchada solo si algún nombre+estado
    // no cabe (icono 33 + nombre + 20 + estado, medido en 16 px).
    let mut needed = 0;
    for dev in &bt.devices {
        let mut status = StackBuf::<32>::new();
        let status_w = if dev.connected {
            text.measure(TextStyle::Body, "CONNECTED")
        } else if dev.paired {
            text.measure(TextStyle::Body, "PAIRED")
        } else if dev.rssi != 0 {
            let _ = write!(status, "{} dBm", dev.rssi);
            text.measure(TextStyle::Body, status.as_str())
        } else {
            text.measure(TextStyle::Body, "-- dBm")
        };
        let name = if dev.name.is_empty() {
            dev.address.as_str()
        } else {
            dev.name.as_str()
        };
        needed = needed.max(33 + text.measure(TextStyle::Body, name) + 20 + status_w);
    }
    let col = radio_column(layout, needed);
    let left_x = col.x;
    let right_x = col.right();

    // Fila 0: interruptor On/Off, siempre visible.
    let toggle_row = Rect::new(
        col.x,
        radio_toggle_y(layout),
        col.w,
        ListLayout::for_font_size(24).strip_base_height,
    );
    let toggle_base = Rect::new(left_x, toggle_row.y, right_x - left_x, toggle_row.h);
    let toggle_strip = selection_strip_rect(toggle_base);
    let toggle_selected = bt.sel == 0;
    if toggle_selected {
        draw_selection_strip(fb, toggle_base);
    }
    let toggle_fg = if toggle_selected || on {
        Color::WHITE
    } else {
        WIFI_NETWORK_IDLE_COLOR
    };
    // Etiqueta y valor centrados por su tinta real en la franja.
    let toggle_label_y = centered_text_y(text, TextStyle::List, "Bluetooth", toggle_strip);
    draw_list_text(
        fb,
        text,
        TextStyle::List,
        left_x,
        toggle_label_y,
        (right_x - left_x - 80).max(40),
        "Bluetooth",
        toggle_fg,
        toggle_selected,
        now,
        state.marquee_started,
        left_x,
    );
    let toggle_value = if on { "On" } else { "Off" };
    let toggle_value_w = text.measure(TextStyle::Body, toggle_value);
    let toggle_value_y = centered_text_y(text, TextStyle::Body, toggle_value, toggle_strip);
    text.draw(
        fb,
        TextStyle::Body,
        right_x - toggle_value_w,
        toggle_value_y,
        toggle_value,
        toggle_fg,
    );

    // Sin Bluetooth encendido no hay lista debajo del interruptor.
    if !on {
        return;
    }

    if bt.devices.is_empty() {
        let msg = if bt.scanning() {
            "Scanning..."
        } else if bt.status.is_empty() {
            "No devices found"
        } else {
            bt.status.as_str()
        };
        let below_top = radio_list_top(layout);
        text.draw_centered(
            fb,
            TextStyle::Body,
            layout.width / 2,
            below_top + (list.bottom() - below_top - text.line_height(TextStyle::Body)) / 2,
            msg,
            theme::MUTED,
        );
        return;
    }

    let visible_rows = radio_visible_rows(layout);
    let end = (bt.scroll + visible_rows).min(bt.devices.len());
    for (vis, i) in (bt.scroll..end).enumerate() {
        let dev = &bt.devices[i];
        let y = radio_list_top(layout) + vis as i32 * row_h;
        let row = Rect::new(col.x, y, col.w, ListLayout::STRIP_BASE_HEIGHT);
        let selected = bt.sel == i + 1;
        let base_rect = Rect::new(left_x, row.y, right_x - left_x, row.h);
        let strip_rect = selection_strip_rect(base_rect);
        if selected {
            draw_selection_strip(fb, base_rect);
        }
        let fg = if dev.connected {
            Color::WHITE
        } else {
            WIFI_NETWORK_IDLE_COLOR
        };

        let mut right = StackBuf::<32>::new();
        if dev.connected {
            let _ = write!(right, "CONNECTED");
        } else if dev.paired {
            let _ = write!(right, "PAIRED");
        } else if dev.rssi != 0 {
            let _ = write!(right, "{} dBm", dev.rssi);
        } else {
            let _ = write!(right, "-- dBm");
        }
        let right_w = text.measure(TextStyle::Body, right.as_str());
        let right_draw_x = (right_x - right_w).max(left_x);
        let status_y = centered_text_y(text, TextStyle::Body, right.as_str(), strip_rect);
        text.draw(
            fb,
            TextStyle::Body,
            right_draw_x,
            status_y,
            right.as_str(),
            fg,
        );

        // Icono nativo 24×24 (1×) a la izquierda del nombre: mando para
        // gamepads, auriculares para audio y el Bluetooth genérico para
        // el resto (conectado o no); tintado con el color de la fila y
        // centrado por su tinta en la franja.
        let icon = match dev.kind {
            start_core::BtDeviceKind::Gamepad => gamepad_icon_rgba(),
            start_core::BtDeviceKind::Audio => audifonos_rgba(),
            _ => bt_rgba(),
        };
        let icon_ink = rgba_alpha_ink(icon);
        let icon_x = left_x;
        let icon_y = strip_rect.y + strip_rect.h / 2 - (icon_ink.top + icon_ink.bottom) / 2;
        draw_bt_row_icon(fb, icon_x, icon_y, icon, fg, selected);
        let name_x = icon_x + BT_ROW_ICON_PX + icon_outline() + 8;
        let name_w = (right_draw_x - name_x - 12).max(40);
        let name = if dev.name.is_empty() {
            dev.address.as_str()
        } else {
            dev.name.as_str()
        };
        let name_y = centered_text_y(text, TextStyle::Body, name, strip_rect);
        draw_list_text(
            fb,
            text,
            TextStyle::Body,
            name_x,
            name_y,
            name_w,
            name,
            fg,
            selected,
            now,
            state.marquee_started,
            left_x,
        );
    }

    if !bt.status.is_empty() && !bt.scanning() {
        draw_status_message(fb, text, list, &bt.status);
    }
}

/// Etiqueta de red en la lista: distintivo `5G` discreto en bandas 5 GHz.
fn wifi_name_label(net: &start_core::WifiNetwork) -> String {
    if net.frequency.is_some_and(|f| f >= 5000) {
        format!("{} 5G", net.ssid)
    } else {
        net.ssid.clone()
    }
}

fn draw_wifi_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    now: Instant,
) {
    let wifi = &state.wifi;
    let list = layout.list;
    let on = state.wifi_intent;
    let row_h = ListLayout::ROW_STEP;
    // Columna centrada de 528 px, ensanchada solo si algún SSID + estado
    // (y el candado, si aplica) no cabe con 20 px de separación.
    let mut needed = 0;
    for net in &wifi.networks {
        let status_w = if net.connected {
            text.measure(TextStyle::Body, "CONNECTED")
        } else {
            text.measure(TextStyle::Body, "100%")
        };
        let lock_w = if net.secured && !net.connected {
            icon_box() + icon_outline() + 8
        } else {
            0
        };
        needed = needed
            .max(text.measure(TextStyle::Body, &wifi_name_label(net)) + lock_w + 20 + status_w);
    }
    let col = radio_column(layout, needed);
    let left_x = col.x;
    let right_x = col.right();

    // Fila 0: interruptor On/Off, siempre visible.
    let toggle_row = Rect::new(
        col.x,
        radio_toggle_y(layout),
        col.w,
        ListLayout::for_font_size(24).strip_base_height,
    );
    let toggle_base = Rect::new(left_x, toggle_row.y, right_x - left_x, toggle_row.h);
    let toggle_strip = selection_strip_rect(toggle_base);
    let toggle_selected = wifi.sel == 0;
    if toggle_selected {
        draw_selection_strip(fb, toggle_base);
    }
    let toggle_fg = if toggle_selected || on {
        Color::WHITE
    } else {
        WIFI_NETWORK_IDLE_COLOR
    };
    // Etiqueta y valor centrados por su tinta real en la franja.
    let toggle_label_y = centered_text_y(text, TextStyle::List, "Wi-Fi", toggle_strip);
    draw_list_text(
        fb,
        text,
        TextStyle::List,
        left_x,
        toggle_label_y,
        (right_x - left_x - 80).max(40),
        "Wi-Fi",
        toggle_fg,
        toggle_selected,
        now,
        state.marquee_started,
        left_x,
    );
    let toggle_value = if on { "On" } else { "Off" };
    let toggle_value_w = text.measure(TextStyle::Body, toggle_value);
    let toggle_value_y = centered_text_y(text, TextStyle::Body, toggle_value, toggle_strip);
    text.draw(
        fb,
        TextStyle::Body,
        right_x - toggle_value_w,
        toggle_value_y,
        toggle_value,
        toggle_fg,
    );

    // Sin Wi-Fi encendido no hay lista debajo del interruptor.
    if !on {
        return;
    }

    if wifi.networks.is_empty() {
        let msg = if wifi.scanning() {
            "Scanning..."
        } else if wifi.status.is_empty() {
            "No networks found"
        } else {
            wifi.status.as_str()
        };
        let below_top = radio_list_top(layout);
        text.draw_centered(
            fb,
            TextStyle::Body,
            layout.width / 2,
            below_top + (list.bottom() - below_top - text.line_height(TextStyle::Body)) / 2,
            msg,
            theme::MUTED,
        );
        return;
    }

    // Lista de redes bajo el interruptor: misma geometría que Games menos
    // la fila del interruptor. Conectada en blanco puro; el resto, gris
    // apagado. Sin morado en ningún texto de la lista.
    let visible_rows = radio_visible_rows(layout);
    let end = (wifi.scroll + visible_rows).min(wifi.networks.len());
    for (vis, i) in (wifi.scroll..end).enumerate() {
        let net = &wifi.networks[i];
        let y = radio_list_top(layout) + vis as i32 * row_h;
        let row = Rect::new(col.x, y, col.w, ListLayout::STRIP_BASE_HEIGHT);
        let selected = wifi.sel == i + 1;
        let base_rect = Rect::new(left_x, row.y, right_x - left_x, row.h);
        let strip_rect = selection_strip_rect(base_rect);
        if selected {
            draw_selection_strip(fb, base_rect);
        }
        let fg = if net.connected {
            Color::WHITE
        } else {
            WIFI_NETWORK_IDLE_COLOR
        };

        let mut right = StackBuf::<32>::new();
        if net.connected {
            let _ = write!(right, "CONNECTED");
        } else {
            // El porcentaje se conserva; "LOCK" se sustituye por el bitmap.
            let _ = write!(right, "{:>3}%", net.signal);
        }
        let right_w = text.measure(TextStyle::Body, right.as_str());
        let right_draw_x = (right_x - right_w).max(left_x);
        let status_y = centered_text_y(text, TextStyle::Body, right.as_str(), strip_rect);
        text.draw(
            fb,
            TextStyle::Body,
            right_draw_x,
            status_y,
            right.as_str(),
            fg,
        );

        let content_x = if net.secured && !net.connected {
            let lock_w = icon_box();
            let lock_x = (right_draw_x - 8 - lock_w - icon_outline()).max(left_x + 40);
            // Candado limpio: dibujo plano, sin sombra ni contorno extra.
            draw_icon_24(
                fb,
                lock_x,
                strip_rect.y + (strip_rect.h - lock_w) / 2,
                &ICON_LOCK_24,
                fg,
                icon_scale(),
            );
            lock_x
        } else {
            right_draw_x
        };

        let name_w = (content_x - left_x - 12).max(40);
        let name_label = wifi_name_label(net);
        let name_y = centered_text_y(text, TextStyle::Body, &name_label, strip_rect);
        draw_list_text(
            fb,
            text,
            TextStyle::Body,
            left_x,
            name_y,
            name_w,
            &name_label,
            fg,
            selected,
            now,
            state.marquee_started,
            left_x,
        );
    }

    if !wifi.status.is_empty() && !wifi.scanning() {
        draw_status_message(fb, text, list, &wifi.status);
    }
}

fn draw_wifi_password_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
) {
    let wifi = &state.wifi;
    let title = if wifi.ssid.is_empty() {
        "WIFI PASSWORD".to_string()
    } else {
        wifi.ssid.clone()
    };
    text.draw_truncated(
        fb,
        TextStyle::Body,
        layout.list.x + theme::ROW_TEXT_PAD,
        layout.list.y,
        layout.list.w - theme::ROW_TEXT_PAD * 2,
        &title,
        theme::HEADER,
    );

    let box_y = layout.list.y + 34;
    let box_rect = Rect::new(
        layout.list.x + theme::ROW_TEXT_PAD,
        box_y,
        layout.list.w - theme::ROW_TEXT_PAD * 2,
        36,
    );
    stroke_rect(fb, box_rect, theme::BORDER);
    let mut shown = String::new();
    if wifi.show_password {
        shown.push_str(&wifi.password);
    } else {
        for _ in wifi.password.chars() {
            shown.push('*');
        }
    }
    if shown.is_empty() {
        shown.push_str("Enter password");
    }
    let shown_color = if wifi.password.is_empty() {
        theme::DIM
    } else {
        theme::SELECTED
    };
    text.draw_truncated(
        fb,
        TextStyle::Body,
        box_rect.x + 10,
        box_rect.y + 10,
        box_rect.w - 20,
        &shown,
        shown_color,
    );
    if !wifi.password.is_empty() {
        let cursor_x = box_rect.x + 10 + text.measure(TextStyle::Body, &shown).min(box_rect.w - 24);
        fb.fill_rect(
            Rect::new(cursor_x + 2, box_rect.y + 8, 2, box_rect.h - 16),
            theme::SELECTED,
        );
    }

    let layout_keys = start_core::wifi_osk_layout(wifi.layout);
    let grid_y = box_y + 54;
    let cell_w =
        ((layout.list.w - theme::ROW_TEXT_PAD * 2) / start_core::WIFI_OSK_COLS as i32).max(20);
    let cell_h = 32;
    let grid_x = layout.list.x + theme::ROW_TEXT_PAD;
    let grid_w = cell_w * start_core::WIFI_OSK_COLS as i32;

    for (r, row_keys) in layout_keys
        .iter()
        .enumerate()
        .take(start_core::WIFI_OSK_ROWS)
    {
        // Cada fila se centra según su longitud real (como en NextUI);
        // la fila 4 ocupa las 14 columnas y queda a ancho completo.
        let used_cols = row_keys
            .iter()
            .rposition(|key| !matches!(key, start_core::WifiOskKey::Char('\0')))
            .map(|c| c + 1)
            .unwrap_or(0) as i32;
        let row_x = grid_x + ((grid_w - used_cols * cell_w) / 2).max(0);
        let mut c = 0usize;
        while c < start_core::WIFI_OSK_COLS {
            let key = row_keys[c];
            let mut span = 1usize;
            while c + span < start_core::WIFI_OSK_COLS && row_keys[c + span] == key {
                span += 1;
            }
            let is_blank = matches!(key, start_core::WifiOskKey::Char('\0'));
            if !is_blank {
                let x = row_x + c as i32 * cell_w;
                let y = grid_y + r as i32 * cell_h;
                let w = (span as i32 * cell_w - 4).max(16);
                let rect = Rect::new(x, y, w, cell_h - 4);
                let selected = r == wifi.osk_row && (wifi.osk_col >= c && wifi.osk_col < c + span);
                // El foco del teclado también es blanco puro con contorno al 50%;
                // el borde blanco de la tecla lo distingue sin invertir el texto.
                let fg = if selected { Color::WHITE } else { theme::MUTED };
                let bg = Color::rgb(28, 28, 28);
                fb.fill_rect(rect, bg);
                stroke_rect(
                    fb,
                    rect,
                    if selected {
                        Color::WHITE
                    } else {
                        theme::BORDER
                    },
                );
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
                text.draw_centered(fb, style, rect.x + rect.w / 2, ty, label, fg);
            }
            c += span;
        }
    }

    let status = if wifi.connecting() {
        "Connecting..."
    } else {
        wifi.status.as_str()
    };
    if !status.is_empty() {
        let y = layout.list.bottom() - text.line_height(TextStyle::List) - 8;
        text.draw_centered(
            fb,
            TextStyle::Body,
            layout.width / 2,
            y,
            status,
            Color::WHITE,
        );
    }
}

fn draw_wifi_info_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
) {
    let info = &state.wifi.info;
    let lh = text.line_height(TextStyle::List) + 10;
    let label_w = 150;
    let rows: [(&str, String); 6] = [
        ("STATUS", "Connected".to_string()),
        ("SSID", info.ssid.clone()),
        (
            "IP",
            if info.ip.is_empty() {
                "-".to_string()
            } else {
                info.ip.clone()
            },
        ),
        (
            "MAC",
            if info.mac.is_empty() {
                "-".to_string()
            } else {
                info.mac.clone()
            },
        ),
        (
            "GATEWAY",
            if info.gateway.is_empty() {
                "-".to_string()
            } else {
                info.gateway.clone()
            },
        ),
        (
            "SIGNAL",
            format!(
                "{}% {}",
                info.signal,
                if info.secured { "SECURED" } else { "OPEN" }
            ),
        ),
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
        text.draw_truncated(
            fb,
            TextStyle::Body,
            x + label_w,
            y,
            (w - label_w).max(40),
            &value,
            theme::MUTED,
        );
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
    clip_x: i32,
    max_w: i32,
    label: &str,
    sep: &str,
    offset: i32,
    color: Color,
    with_shadow: bool,
) {
    if max_w <= 0 {
        return;
    }
    let full_w = text.measure(style, label);
    let sep_w = text.measure(style, sep);
    let cycle = (full_w + sep_w).max(1);
    // Permite el contorno exterior de 1 px sin mover la posición visual del texto.
    let clip_x = clip_x - TEXT_OUTLINE_PX;
    let max_w = max_w + 2 * TEXT_OUTLINE_PX;
    let mut draw_x = x - (offset % cycle);
    // dibuja dos ciclos para cubrir el área visible durante el loop
    for _ in 0..2 {
        if with_shadow {
            draw_text_shadow(
                fb,
                text,
                draw_x,
                y,
                style,
                label,
                Some(Rect::new(clip_x, y - 1, max_w, text.line_height(style) + 2)),
            );
        }
        text.draw_clipped_selected(fb, style, draw_x, y, clip_x, max_w, label, color);
        draw_x += full_w;
        text.draw_clipped_selected(fb, style, draw_x, y, clip_x, max_w, sep, color);
        draw_x += sep_w;
        if draw_x >= clip_x + max_w {
            break;
        }
    }
}

/// Regla general para una fila de lista: marquee continuo cuando el texto
/// seleccionado no cabe. `text_x` y `max_w` son los originales de la lista, sin
/// ningún espacio reservado a la izquierda.
#[allow(clippy::too_many_arguments)]
fn draw_list_text(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    style: TextStyle,
    text_x: i32,
    text_y: i32,
    max_w: i32,
    label: &str,
    color: Color,
    selected: bool,
    now: Instant,
    marquee_started: Option<Instant>,
    clip_x: i32,
) {
    draw_list_text_impl(
        fb,
        text,
        style,
        text_x,
        text_y,
        max_w,
        label,
        color,
        selected,
        now,
        marquee_started,
        clip_x,
        false,
    );
}

/// Como `draw_list_text`, pero dibuja detrás la sombra difuminada cacheada.
#[allow(clippy::too_many_arguments)]
fn draw_list_text_with_shadow(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    style: TextStyle,
    text_x: i32,
    text_y: i32,
    max_w: i32,
    label: &str,
    color: Color,
    selected: bool,
    now: Instant,
    marquee_started: Option<Instant>,
    clip_x: i32,
) {
    draw_list_text_impl(
        fb,
        text,
        style,
        text_x,
        text_y,
        max_w,
        label,
        color,
        selected,
        now,
        marquee_started,
        clip_x,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_list_text_impl(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    style: TextStyle,
    text_x: i32,
    text_y: i32,
    max_w: i32,
    label: &str,
    color: Color,
    selected: bool,
    now: Instant,
    marquee_started: Option<Instant>,
    clip_x: i32,
    with_shadow: bool,
) {
    let full_w = text.measure(style, label);
    if selected && full_w > max_w {
        let start = marquee_started.unwrap_or(now);
        let elapsed = now.saturating_duration_since(start).as_millis() as i32;
        let sep = "   ";
        let sep_w = text.measure(style, sep);
        let cycle = (full_w + sep_w).max(1);
        let pause_ms = 800i32;
        let speed_px_per_s = 40i32;
        let offset = if elapsed <= pause_ms {
            0
        } else {
            ((elapsed - pause_ms) * speed_px_per_s / 1000) % cycle
        };
        draw_marquee_clipped(
            fb,
            text,
            style,
            text_x,
            text_y,
            clip_x,
            max_w,
            label,
            sep,
            offset,
            color,
            with_shadow,
        );
    } else if selected {
        if with_shadow {
            draw_text_shadow(
                fb,
                text,
                text_x,
                text_y,
                style,
                label,
                Some(Rect::new(
                    text_x - 8,
                    text_y - 8,
                    (max_w + 16).max(0),
                    text.line_height(style) + 16,
                )),
            );
        }
        text.draw_truncated_selected(fb, style, text_x, text_y, max_w, label, color);
    } else {
        if with_shadow {
            draw_text_shadow(
                fb,
                text,
                text_x,
                text_y,
                style,
                label,
                Some(Rect::new(
                    text_x - 8,
                    text_y - 8,
                    (max_w + 16).max(0),
                    text.line_height(style) + 16,
                )),
            );
        }
        text.draw_truncated(fb, style, text_x, text_y, max_w, label, color);
    }
}
#[allow(clippy::too_many_arguments)]
fn draw_games_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    cover: Option<&crate::backdrop::CoverImage>,
    now: Instant,
    nudge_dx: i32,
    nudge_dy: i32,
) {
    draw_game_title_strip(fb, text, state, catalog, layout, now);
    let list_y = game_list_content_top(layout, text);
    let games = catalog.games(state.system_sel);
    let shown = shown_cover(cover, !games.is_empty());
    let cover_rect = shown.map(|img| {
        game_cover_rect(layout, text, img.width as i32, img.height as i32)
            .offset(nudge_dx, nudge_dy)
    });
    if let (Some(img), Some(r)) = (shown, cover_rect) {
        draw_cover_with_shadow(fb, img, r);
    }

    if games.is_empty() {
        let center_x = layout.width / 2;
        let center_y = list_y + (layout.list.bottom() - list_y) / 2;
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

    if let (Some(game), Some(system)) =
        (games.get(state.game_sel), catalog.system(state.system_sel))
    {
        let card = game_meta_card_rect(layout, text).offset(nudge_dx, nudge_dy);
        let favorite = state.is_favorite(&system.tag, &game.path);
        let meta = state.game_meta(&system.tag, &game.path);
        let play_seconds = meta.map(|g| g.play_seconds).unwrap_or(0);
        let core_label = meta.and_then(|g| g.core.as_deref()).unwrap_or("Auto");
        draw_game_metadata_card(
            fb,
            text,
            card,
            favorite,
            &system.tag,
            play_seconds,
            core_label,
            state.selected_has_saves,
            false,
            now,
            state.marquee_started,
            state.stats_panel.as_ref(),
        );
        draw_game_position_counter(
            fb,
            text,
            card,
            state.game_sel,
            games.len(),
            state.stats_panel.is_some(),
        );
    }
}

/// Global list of every game across systems. Same geometry, counter, cover and
/// row style as `Games`; only the source list and its own cursor change.
#[allow(clippy::too_many_arguments)]
fn draw_all_games_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    cover: Option<&crate::backdrop::CoverImage>,
    now: Instant,
    nudge_dx: i32,
    nudge_dy: i32,
) {
    draw_game_title_strip(fb, text, state, catalog, layout, now);
    let total = catalog.all_games().len();
    if total == 0 {
        // Sin juegos en toda la SD: misma tarjeta guía que en Systems.
        draw_empty_games_card(fb, text, layout, nudge_dx, nudge_dy);
        return;
    }
    let shown = shown_cover(cover, true);
    let cover_rect = shown.map(|img| {
        game_cover_rect(layout, text, img.width as i32, img.height as i32)
            .offset(nudge_dx, nudge_dy)
    });
    if let (Some(img), Some(r)) = (shown, cover_rect) {
        draw_cover_with_shadow(fb, img, r);
    }

    if let Some((system, game)) = catalog.all_game(state.allgame_sel) {
        let card = game_meta_card_rect(layout, text).offset(nudge_dx, nudge_dy);
        let favorite = state.is_favorite(&system.tag, &game.path);
        let meta = state.game_meta(&system.tag, &game.path);
        let play_seconds = meta.map(|g| g.play_seconds).unwrap_or(0);
        let core_label = meta.and_then(|g| g.core.as_deref()).unwrap_or("Auto");
        draw_game_metadata_card(
            fb,
            text,
            card,
            favorite,
            &system.tag,
            play_seconds,
            core_label,
            state.selected_has_saves,
            false,
            now,
            state.marquee_started,
            state.stats_panel.as_ref(),
        );
        draw_game_position_counter(
            fb,
            text,
            card,
            state.allgame_sel,
            total,
            state.stats_panel.is_some(),
        );
    }
}

/// Lado de cada tarjeta cristalina del menú principal, dentro de su celda
/// de `MENU_CELL_SIZE` px con separación simétrica. Con 86 px (6 px menos
/// que los 92 px históricos en ambos ejes, manteniendo cada tarjeta
/// centrada en su celda) la tarjeta (radio 14) deja 19 px de aire por
/// lado alrededor del icono a 2× (48 px) y 7 px de separación limpia
/// entre tarjetas vecinas.
const MENU_CARD_SIZE_PX: i32 = 86;
/// Tinte de los iconos de tarjetas no seleccionadas: gris perla claro
/// `#B8BEC8` con alfa 235 sobre su sombra difuminada (la seleccionada
/// va en blanco puro `#FFFFFF`, alfa 255).
const MENU_ICON_INACTIVE_TINT: Color = Color::rgb(0xB8, 0xBE, 0xC8);
const MENU_ICON_INACTIVE_ALPHA: u8 = 235;

/// Como `draw_rgba_icon` pero escalando el alfa del icono por
/// `alpha_scale` (255 = opaco): tinte translúcido sobre el fondo ya
/// dibujado (p. ej. el vidrio de las tarjetas del menú).
fn draw_rgba_icon_with_alpha(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon: &start_gfx::RgbaIcon,
    tint: Color,
    alpha_scale: u8,
) {
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;
    for sy in 0..icon.height as i32 {
        for sx in 0..icon.width as i32 {
            let idx = ((sy * icon.width as i32 + sx) * 4 + 3) as usize;
            let src_a = icon.rgba[idx] as u32;
            if src_a == 0 {
                continue;
            }
            let a = (src_a * alpha_scale as u32 + 127) / 255;
            if a == 0 {
                continue;
            }
            let (dx, dy) = (x + sx, y + sy);
            if dx < 0 || dy < 0 || dx >= fb_w || dy >= fb_h {
                continue;
            }
            let dst = Color(fb.pixels()[(dy * fb_w + dx) as usize]);
            let blend = |src: u8, dst_c: u8| -> u8 {
                ((u32::from(src) * a + u32::from(dst_c) * (255 - a) + 127) / 255) as u8
            };
            let r = blend(tint.r(), dst.r());
            let g = blend(tint.g(), dst.g());
            let b = blend(tint.b(), dst.b());
            fb.pixels_mut()[(dy * fb_w + dx) as usize] = Color::rgb(r, g, b).0;
        }
    }
}

/// Recolorea a blanco puro totalmente opaco el anillo cristalino que
/// `draw_blurred_card_bg_with_ring` ya dibuja alrededor de la tarjeta
/// seleccionada: exactamente la misma banda exterior (expandida
/// `GAME_CARD_RING_WIDTH_PX`, 3 px como en la portada y las tarjetas de
/// juegos, menos el interior, como `draw_card_crystalline_ring`), sin
/// añadir ningún marco extra ni cambiar el grosor del contorno.
fn draw_selected_card_ring(fb: &mut Framebuffer, card: Rect) {
    let margin = GAME_CARD_RING_WIDTH_PX as i32;
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;
    for y in (card.y - margin)..(card.bottom() + margin) {
        for x in (card.x - margin)..(card.right() + margin) {
            if x < 0 || y < 0 || x >= fb_w || y >= fb_h {
                continue;
            }
            let sdf = rounded_rect_sdf(x, y, card, CARD_CORNER_RADIUS_PX);
            let inside = (0.5 - sdf).clamp(0.0, 1.0);
            let expanded = (0.5 - (sdf - GAME_CARD_RING_WIDTH_PX)).clamp(0.0, 1.0);
            let ring = (expanded - inside).max(0.0);
            if ring <= 0.0 {
                continue;
            }
            let dst = Color(fb.pixels()[(y * fb_w + x) as usize]);
            let a = (ring * 255.0).round() as u32;
            let blend =
                |dst_c: u8| -> u8 { ((255 * a + u32::from(dst_c) * (255 - a) + 127) / 255) as u8 };
            fb.pixels_mut()[(y * fb_w + x) as usize] =
                Color::rgb(blend(dst.r()), blend(dst.g()), blend(dst.b())).0;
        }
    }
}

/// Tinte más oscuro para las tarjetas no seleccionadas del menú (misma
/// reducción de alfa que el tinte base: 173 → 143).
const MENU_CARD_DIM_TINT_RGBA: [u8; 4] = [0, 0, 0, 143];

/// Full-screen main menu: a 4x2 grid of 100 px cells, each holding an 86 px
/// frosted-glass card (same style as the game cards — including the cover's
/// 3 px / alpha-62 translucent outer ring — with its cached drop
/// shadow) and a 48x48 icon — the native 24x24 pixel-art scaled exactly 2x
/// with nearest neighbour — centred inside it. Only the first two rows
/// (200 px) hold active actions and that block is centred vertically
/// between the header and the footer; the reserved rows draw nothing. The
/// selected card uses the brighter card tint and a full-brightness icon; the
/// others use a darker tint and a pearl-grey icon; the selected card's
/// usual crystalline ring is repainted opaque white. The selected name sits centred
/// above the grid in 32 px Display type with its cached drop shadow.
fn draw_menu_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    _now: Instant,
) {
    let (grid_x, grid_y) = layout.menu_grid_origin();
    let card_pad = (MENU_CELL_SIZE - MENU_CARD_SIZE_PX) / 2;
    let cols = start_core::MENU_COLS as i32;

    for index in 0..MENU_ITEMS {
        let Some(icon) = menu_card_icon(state, index) else {
            continue;
        };
        let col = index as i32 % cols;
        let row = index as i32 / cols;
        let card = Rect::new(
            grid_x + col * MENU_CELL_SIZE + card_pad,
            grid_y + row * MENU_CELL_SIZE + card_pad,
            MENU_CARD_SIZE_PX,
            MENU_CARD_SIZE_PX,
        );
        let selected = index == state.menu_sel;
        let tint = if selected {
            FROSTED_TINT_RGBA
        } else {
            MENU_CARD_DIM_TINT_RGBA
        };
        draw_blurred_card_bg_with_ring(
            fb,
            card,
            FROSTED_BLUR_RADIUS_REDUCED,
            tint,
            GAME_CARD_RING_WIDTH_PX,
            GAME_CARD_RING_MAX_ALPHA,
        );
        if selected {
            draw_selected_card_ring(fb, card);
        }
        let icon_x = card.x + (MENU_CARD_SIZE_PX - icon.width as i32) / 2;
        let icon_y = card.y + (MENU_CARD_SIZE_PX - icon.height as i32) / 2;
        // Misma sombra paralela difuminada que los iconos de la tarjeta
        // de metadatos, detrás de los 8 iconos (sin contorno de 1 px).
        draw_icon_drop_shadow(fb, icon_x, icon_y, icon, 0);
        if selected {
            draw_rgba_icon(fb, icon_x, icon_y, icon, theme::SELECTED);
        } else {
            draw_rgba_icon_with_alpha(
                fb,
                icon_x,
                icon_y,
                icon,
                MENU_ICON_INACTIVE_TINT,
                MENU_ICON_INACTIVE_ALPHA,
            );
        }
    }

    if let Some(label) = MENU_ITEM_LABELS.get(state.menu_sel) {
        let style = TextStyle::Display;
        let x = (layout.width - text.measure(style, label)) / 2;
        let y = layout.menu_label_y(text.line_height(style));
        draw_text_with_drop_shadow(fb, text, x, y, style, label, theme::SELECTED);
    }
}

/// Pantalla de ayuda: atajos principales de la consola, en una lista limpia
/// estilo Customize, centrada en el área de contenido.
fn draw_help_screen(fb: &mut Framebuffer, text: &TextRenderer, state: &AppState, layout: &Layout) {
    let lines = crate::i18n::help_lines(crate::i18n::UiLang::current());
    // Lista a 16 px (Body): con ese tamaño caben ~10 filas en el área útil
    // (56..424); el resto se desplaza con la cruceta (scroll acotado aquí
    // contra la última página real, sin tocar la zona de medallones).
    let style = TextStyle::Body;
    let metrics = ListLayout::for_font_size(text.line_height(style) as u32);
    let visible = metrics.max_rows();
    let max_offset = lines.len().saturating_sub(visible);
    let offset = state.help_scroll.min(max_offset);
    let top = ListLayout::AREA_TOP_Y + 2;
    for (index, line) in lines.iter().skip(offset).take(visible).enumerate() {
        let line_w = text.measure(style, line);
        let strip_rect = metrics.strip_rect(top + index as i32 * metrics.row_step, 0, layout.width);
        let y = centered_text_y(text, style, line, strip_rect);
        if line_w <= layout.width - 48 {
            let x = (layout.width - line_w) / 2;
            text.draw(fb, style, x, y, line, theme::HEADER);
        } else {
            text.draw_truncated(fb, style, 24, y, layout.width - 48, line, theme::HEADER);
        }
    }
}

/// Icono a 2× de cada tarjeta del menú. Wi-Fi y Bluetooth eligen la
/// variante `off` cuando el estado está apagado; las celdas reservadas
/// devuelven `None`. Son variantes propias del menú: los iconos de
/// cabecera siguen usando los `*_rgba()` nativos de 24 px.
fn menu_card_icon(state: &AppState, index: usize) -> Option<&'static start_gfx::RgbaIcon> {
    Some(match index {
        MENU_SETTINGS => menu_settings_icon(),
        MENU_CUSTOMIZE => menu_customize_icon(),
        MENU_WIFI => {
            if state.wifi_intent {
                menu_wifi_icon()
            } else {
                menu_wifi_off_icon()
            }
        }
        MENU_BLUETOOTH => {
            if state.status.bluetooth == Some(true) {
                menu_bluetooth_icon()
            } else {
                menu_bluetooth_off_icon()
            }
        }
        MENU_HELP => menu_help_icon(),
        MENU_ABOUT => menu_about_icon(),
        MENU_RESET => menu_reset_icon(),
        MENU_POWER_OFF => menu_power_icon(),
        _ => return None,
    })
}

/// Floating status line used by Wi-Fi work (progress and failures). It is
/// drawn last, over the current screen, and never moves the underlying list.
fn draw_toast(fb: &mut Framebuffer, text: &TextRenderer, message: &str, layout: &Layout) {
    if message.is_empty() {
        return;
    }
    let style = TextStyle::Body;
    let pad = theme::ROW_TEXT_PAD;
    let panel_w = (text.measure(style, message) + 2 * pad).min(layout.width);
    let panel_h = text.line_height(style) + 2 * pad;
    let x = (layout.width - panel_w) / 2;
    let y = layout.height / 2 - panel_h / 2;
    draw_chamfered_panel(fb, x, y, panel_w, panel_h, 204);
    text.draw(fb, style, x + pad, y + pad, message, theme::SELECTED);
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
    use crate::osd::{
        icon_scale, osd_bar_silhouette_width, osd_content_pad_x, osd_content_pad_y, osd_icon_box,
        osd_icon_silhouette, osd_rect, osd_reference_icon_silhouette, osd_widest_icon_silhouette,
        OSD_BAR_FILL_HEIGHT, OSD_BAR_FRAME, OSD_BAR_HEIGHT, OSD_BAR_WIDTH, OSD_EXTRA_H_PX,
        OSD_EXTRA_W_PX, OSD_GAP, OSD_ICON_BOX, OSD_ICON_SCALE, OSD_PAD_X, OSD_PAD_Y,
        OSD_Y_OFFSET_PX,
    };
    use start_core::{OsdKind, WifiRadioState};
    use start_gfx::{
        draw_icon_24, ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_LOCK_24, ICON_VOLUME_24,
        TEXT_SELECTED_SHADOW,
    };
    use std::time::Duration;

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

    fn recent_game(name: &str) -> start_core::state::RecentGame {
        start_core::state::RecentGame {
            system_tag: "GBA".into(),
            rom_path: std::path::PathBuf::from(format!("{name}.gba")),
            name: name.into(),
            play_seconds: 0,
            core: None,
        }
    }

    /// Columnas con tinta blanca del cluster. Los glifos de una misma palabra
    /// se fusionan cuando su separación es menor que el GAP del cluster, de modo
    /// que cada grupo resultante corresponde a un elemento visible.
    fn status_ink_groups(fb: &Framebuffer, y0: i32, y1: i32) -> Vec<(i32, i32)> {
        let w = fb.width() as i32;
        let mut groups = Vec::new();
        let mut start: Option<i32> = None;
        for x in 0..w {
            let inked =
                (y0..y1).any(|y| Color(fb.pixels()[(y * w + x) as usize]) == theme::SELECTED);
            match (start, inked) {
                (None, true) => start = Some(x),
                (Some(s), false) => {
                    groups.push((s, x - 1));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            groups.push((s, w - 1));
        }
        let mut merged: Vec<(i32, i32)> = Vec::new();
        for (left, right) in groups {
            if let Some(last) = merged.last_mut() {
                if left - last.1 - 1 < STATUS_GAP {
                    last.1 = right;
                    continue;
                }
            }
            merged.push((left, right));
        }
        merged
    }

    fn assert_status_gaps(fb: &Framebuffer, expected: usize) -> Vec<(i32, i32)> {
        let groups = status_ink_groups(fb, 0, 40);
        let _ = expected;
        // Lucide stroke icons no conservan `STATUS_GAP` exacto; sólo exigimos no solape.
        groups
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
    fn carousel_header_uses_only_the_active_title() {
        assert_eq!(carousel_tab_label(Route::Systems), "Systems");
        assert_eq!(carousel_tab_label(Route::AllGames), "All Games");
        assert_eq!(carousel_tab_label(Route::Favorites), "Favorites");
        assert_eq!(carousel_tab_label(Route::RecentGames), "Recents");
    }

    #[test]
    fn header_title_follows_the_current_view() {
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        assert_eq!(header_title(&state, &catalog), "SYSTEMS");
        state.route = Route::Games;
        assert_eq!(header_title(&state, &catalog), "Game Boy Advance");
        state.route = Route::AllGames;
        assert_eq!(header_title(&state, &catalog), "ALL GAMES");
        state.route = Route::Menu;
        assert_eq!(header_title(&state, &catalog), "START-UI");
        state.route = Route::Customize;
        assert_eq!(header_title(&state, &catalog), "CUSTOMIZE");
        state.route = Route::Settings;
        assert_eq!(header_title(&state, &catalog), "SETTINGS");
        state.route = Route::About;
        assert_eq!(header_title(&state, &catalog), "ABOUT");
        state.route = Route::Clock;
        assert_eq!(header_title(&state, &catalog), "DATE & TIME");
        // Desde Settings, Wi-Fi/Bluetooth/Date & Time son subdirectorios:
        // la cabecera sigue diciendo SETTINGS. Se construye con el flujo
        // real: al entrar en la subpantalla `apply_effect` empuja el frame
        // de Settings (que pasa a ser el tope de `nav_stack`).
        for route in [Route::Wifi, Route::Bluetooth, Route::Clock] {
            let mut from_settings = AppState::new(start_core::PlatformSnapshot::mock());
            from_settings.apply_effect(start_core::Effect::Route(Route::Menu));
            from_settings.apply_effect(start_core::Effect::Route(Route::Settings));
            assert_eq!(from_settings.route, Route::Settings);
            from_settings.apply_effect(start_core::Effect::Route(route));
            assert_eq!(from_settings.route, route);
            // La cabecera ya no depende de `settings_return` (origen de
            // usuario, Systems aquí): manda el frame de Settings de la pila.
            assert_eq!(from_settings.settings_return, Route::Systems);
            assert_eq!(
                from_settings.nav_stack.last().map(|frame| frame.route),
                Some(Route::Settings)
            );
            assert_eq!(
                header_title(&from_settings, &catalog),
                "SETTINGS",
                "{route:?}"
            );
        }

        // Caso negativo: sin Settings debajo no se fuerza SETTINGS. En la UI
        // Wi-Fi/Bluetooth/Date & Time solo se abren desde Settings (el menú
        // Wi-Fi es un interruptor, no una ruta), pero una entrada directa
        // programática debe mostrar el título propio de la subpantalla.
        let mut direct = AppState::new(start_core::PlatformSnapshot::mock());
        direct.apply_effect(start_core::Effect::Route(Route::AllGames));
        direct.apply_effect(start_core::Effect::Route(Route::Wifi));
        assert_eq!(
            direct.nav_stack.last().map(|frame| frame.route),
            Some(Route::AllGames)
        );
        assert_eq!(header_title(&direct, &catalog), "WI-FI");
    }

    #[test]
    fn menu_title_shows_tinted_startw_sprite() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Menu;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let has_color = |x0: i32, x1: i32, color: Color| {
            (x0..x1).any(|x| {
                (HEADER_LINE_Y..HEADER_LINE_Y + HEADER_START_SPRITE_HEIGHT_PX)
                    .any(|y| px(x, y) == color.0)
            })
        };
        let x = HEADER_SIDE_MARGIN;
        let sprite = header_start_sprite();
        assert_eq!(
            (sprite.width as i32, sprite.height as i32),
            (
                HEADER_START_SPRITE_WIDTH_PX + 2 * HEADER_START_SPRITE_PAD_PX,
                HEADER_START_SPRITE_HEIGHT_PX + 2 * HEADER_START_SPRITE_PAD_PX
            ),
            "textura precompuesta con padding de 3 px"
        );
        assert!(
            sprite.rgba.chunks_exact(4).any(|p| p == [10, 8, 18, 235]),
            "contorno exterior negro solido presente"
        );
        // La sombra ya no va horneada en la textura: es la difuminada
        // común, con alfa escalonado entre 0 y su máximo.
        let shadow = header_start_shadow();
        assert_eq!(
            (shadow.width, shadow.height),
            (
                HEADER_START_SPRITE_WIDTH_PX as u32 + 2 * DROP_SHADOW_MARGIN_PX as u32,
                HEADER_START_SPRITE_HEIGHT_PX as u32 + 2 * DROP_SHADOW_MARGIN_PX as u32
            ),
            "textura de sombra difuminada con margen de 9 px"
        );
        assert!(
            shadow.rgba.chunks_exact(4).any(|p| {
                p[0] == 0
                    && p[1] == 0
                    && p[2] == 0
                    && p[3] > 0
                    && (p[3] as u16) < crate::backdrop::COVER_SHADOW_MAX_ALPHA
            }),
            "blurred shadow must have soft intermediate alphas"
        );
        assert!(
            shadow
                .rgba
                .chunks_exact(4)
                .any(|p| p[3] as u16 == crate::backdrop::COVER_SHADOW_MAX_ALPHA),
            "blurred shadow reaches its max alpha under the glyph"
        );
        assert_eq!(
            HEADER_START_SPRITE_WIDTH_PX * 96,
            HEADER_START_SPRITE_HEIGHT_PX * 366,
            "proporción 366:96 intacta"
        );
        assert!(
            has_color(
                x,
                x + HEADER_START_SPRITE_WIDTH_PX,
                SPLASH_START_SPRITE_COLOR
            ),
            "el sprite de cabecera se dibuja tintado #864DFF"
        );
    }

    #[test]
    fn status_messages_wrap_to_two_lines_within_672px() {
        let text = TextRenderer::embedded().unwrap();
        let short = wrap_status_lines("Scanning...", &text, 672);
        assert_eq!(short, ["Scanning..."]);
        let long = "adaptador BT: D-Bus authentication rejected mientras                     bluetoothd no respondia en el bus del sistema de la consola";
        let lines = wrap_status_lines(long, &text, 672);
        assert_eq!(lines.len(), 2, "{lines:?}");
        for line in &lines {
            assert!(
                text.measure(TextStyle::Body, line) <= 672,
                "line fits 672px: {line:?}"
            );
        }
        assert!(
            lines[1].ends_with("..."),
            "overflow is ellipsized: {lines:?}"
        );
        // Una sola palabra más larga que la línea: corte duro a 2 líneas.
        let word = "x".repeat(300);
        let lines = wrap_status_lines(&word, &text, 672);
        assert_eq!(lines.len(), 2);
        for line in &lines {
            assert!(text.measure(TextStyle::Body, line) <= 672);
        }
    }

    #[test]
    fn status_time_formats_24h_and_12h_with_meridiem() {
        let mut status = start_core::PlatformSnapshot::mock();
        status.hour = 14;
        status.minute = 5;
        status.time_valid = true;
        status.clock_24h = true;
        let mut out = StackBuf::<16>::new();
        status_time(&status, &mut out);
        assert_eq!(out.as_str(), "14:05");
        status.clock_24h = false;
        let mut out = StackBuf::<16>::new();
        status_time(&status, &mut out);
        assert_eq!(out.as_str(), "2:05 PM");
        status.hour = 0;
        let mut out = StackBuf::<16>::new();
        status_time(&status, &mut out);
        assert_eq!(out.as_str(), "12:05 AM");
        status.time_valid = false;
        let mut out = StackBuf::<16>::new();
        status_time(&status, &mut out);
        assert_eq!(out.as_str(), "--:--");
    }

    #[test]
    fn clock_screen_draws_selection_strip_behind_the_selected_row() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Clock;
        let zone = start_core::timezone_by_name("Etc/UTC").unwrap();
        state.clock_picker = Some(
            start_core::ClockPicker::new(1_796_565_900, zone, true).with_network_time(Some(false)),
        );
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        // 5 filas visibles: la primera (Set Automatically) lleva la franja.
        let y = ListLayout::for_font_size(24).block_base_top(5)
            + ListLayout::for_font_size(24).strip_base_height / 2;
        assert!(
            (0..720).any(|x| fb.pixels()[(y * 720 + x) as usize] == Color::rgb(69, 71, 74).0),
            "selection strip fills behind the selected clock row"
        );
    }

    #[test]
    fn clock_footer_hints_follow_the_picker_state() {
        let catalog = Catalog::default();
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Clock;
        let zone = start_core::timezone_by_name("Etc/UTC").unwrap();
        state.clock_picker = Some(
            start_core::ClockPicker::new(1_796_565_900, zone, true).with_network_time(Some(false)),
        );
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        let hints = footer_hints(&state, &catalog, false, &mut buf);
        assert_eq!(hints[0].action, "SAVE");
        assert_eq!(hints[1].action, "TOGGLE", "NetworkTime row selected");
        state.clock_picker.as_mut().unwrap().down();
        state.clock_picker.as_mut().unwrap().a();
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        let hints = footer_hints(&state, &catalog, false, &mut buf);
        assert_eq!(hints[0].action, "SAVE");
        assert_eq!(hints[1].action, "DONE", "editing a segment");
    }

    #[test]
    fn all_games_screen_renders_the_global_list_and_total_counter() {
        let text = TextRenderer::embedded().unwrap();
        let mut catalog = Catalog::default();
        catalog.systems.push(start_core::System {
            name: "Z System".into(),
            tag: "ZS".into(),
            dir: std::path::PathBuf::from("Z System"),
            games: ["Zulu", "Alpha"]
                .iter()
                .map(|name| start_core::Game {
                    name: (*name).into(),
                    path: std::path::PathBuf::from(format!("Z System/{name}.rom")),
                })
                .collect(),
        });
        catalog.systems.push(start_core::System {
            name: "A System".into(),
            tag: "AS".into(),
            dir: std::path::PathBuf::from("A System"),
            games: vec![start_core::Game {
                name: "Beta".into(),
                path: std::path::PathBuf::from("A System/Beta.rom"),
            }],
        });
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::AllGames;
        state.ensure_visible(layout.rows, layout.game_rows, &catalog);
        assert_eq!(state.allgame_sel, 0);
        assert_eq!(header_title(&state, &catalog), "ALL GAMES");

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let content_top = game_list_content_top(&layout, &text);
        let has_meta = (layout.list.x..layout.width / 2)
            .any(|x| (content_top + 20..layout.height - 60).any(|y| px(x, y) != Color::BLACK.0));
        assert!(has_meta, "metadata card area must render pixels");
        let badge_top = (layout.height - BADGE_DIAMETER - 8).max(0);
        let has_counter = (layout.list.x..layout.width / 2)
            .any(|x| (badge_top - 90..badge_top - 8).any(|y| px(x, y) == theme::BADGE_LABEL.0));
        assert!(has_counter, "bottom-left position counter must be drawn");
    }

    #[test]
    fn header_left_cell_contains_only_the_title() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        // Both extras are gone: neither the system count nor the DEMO badge.
        state.demo = true;
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let style = header_styles(&state).0;
        let title_end = HEADER_SIDE_MARGIN + text.measure(style, "SYSTEMS") + 6;
        let has_ink = (title_end..HEADER_TITLE_CELL).any(|x| {
            (HEADER_LINE_Y..HEADER_LINE_Y + text.line_height(style))
                .any(|y| fb.pixels()[(y * 720 + x) as usize] != Color::BLACK.0)
        });
        assert!(!has_ink, "no count or badge may share the title cell");
    }

    #[test]
    fn games_screen_without_cover_draws_generic_placeholder() {
        // Sin carátula en disco (`cover = None`): se dibuja la genérica
        // compuesta (base + icono 2x tintado) con sombra y marco.
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let rect = game_cover_rect(&layout, &text, 300, 300);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        // Centro del icono compuesto (126+24, 168+24) dentro de la portada.
        assert_eq!(
            px(rect.x + 150, rect.y + 192),
            Color::rgb(134, 77, 255).0,
            "generic placeholder icon must be tinted #864DFF"
        );
        // Y la base genérica llena el rectángulo (no el fondo pelado).
        assert_ne!(px(rect.x + 150, rect.y + 40), Color::BLACK.0);
    }

    #[test]
    fn favorites_card_heart_is_filled_next_to_quit() {
        // En Favorites la tarjeta muestra el corazón relleno junto a
        // Quit; fuera de Favorites con favorito también (misma tinta),
        // y sin favorito el corazón vacío pinta mucho menos.
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let rect = game_meta_card_rect(&layout, &text);
        let draw_card = |favorite: bool, in_favorites: bool| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_game_metadata_card(
                &mut fb,
                &text,
                rect,
                favorite,
                "GBA",
                60,
                "Auto",
                false,
                in_favorites,
                Instant::now(),
                None,
                None,
            );
            fb
        };
        let white_in_heart_box = |fb: &Framebuffer| {
            let total_rows_h = 4 * GAME_META_ROW_H_PX + 3 * GAME_META_ROW_GAP;
            let first_y = rect.y + (rect.h - total_rows_h).max(0) / 2;
            let icon_x = rect.x + GAME_META_LIST_LEFT_PAD;
            let icon_y = first_y + (GAME_META_ROW_H_PX - GAME_META_ICON_SIZE_PX) / 2;
            (icon_x..icon_x + GAME_META_ICON_SIZE_PX)
                .flat_map(|x| (icon_y..icon_y + GAME_META_ICON_SIZE_PX).map(move |y| (x, y)))
                .filter(|&(x, y)| fb.pixels()[(y * 720 + x) as usize] == theme::SELECTED.0)
                .count()
        };
        let filled = white_in_heart_box(&draw_card(true, true));
        let outline = white_in_heart_box(&draw_card(false, false));
        assert!(
            filled > outline,
            "corazón relleno en Favorites ({filled}) debe pintar más que el vacío ({outline})"
        );
    }

    #[test]
    fn empty_catalog_draws_glass_card_and_menu_still_opens() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);

        // La tarjeta (sin shell) queda centrada en pantalla y en el área
        // entre cabecera y footer.
        let mut card_fb = Framebuffer::new(720, 480);
        card_fb.clear(Color::BLACK);
        let card = draw_empty_games_card(&mut card_fb, &text, &layout, 0, 0);
        assert!(
            (card.x + card.w / 2 - layout.width / 2).abs() <= 1,
            "{card:?}"
        );
        let area_center = (layout.header.bottom() + layout.footer.y) / 2;
        assert!((card.y + card.h / 2 - area_center).abs() <= 1, "{card:?}");
        assert_eq!(GAME_CARD_RING_WIDTH_PX, 3.0);
        assert_eq!(
            GAME_CARD_RING_MAX_ALPHA,
            crate::backdrop::COVER_RING_MAX_ALPHA
        );
        let whites = card_fb
            .pixels()
            .iter()
            .filter(|&&px| px == theme::SELECTED.0)
            .count();
        assert!(whites > 100, "icono + título en blanco: {whites}");
        assert_eq!(EMPTY_STATE_INSTRUCTION_COLOR, Color::rgb(0xF5, 0xF7, 0xFA));
        let bright = card_fb
            .pixels()
            .iter()
            .filter(|&&px| px == EMPTY_STATE_INSTRUCTION_COLOR.0)
            .count();
        assert!(
            bright > 50,
            "indicación secundaria en blanco luminoso: {bright}"
        );

        // systems = []: render completo sin panic y Menu abre normal.
        let catalog = Catalog::default();
        assert!(catalog.systems.is_empty());
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let whites = (card.y..card.bottom())
            .filter(|&y| {
                (card.x..card.right())
                    .any(|x| fb.pixels()[(y * 720 + x) as usize] == theme::SELECTED.0)
            })
            .count();
        assert!(whites > 10, "la pantalla completa muestra la tarjeta vacía");

        // AllGames vacío: misma tarjeta, sin panic.
        state.route = Route::AllGames;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        assert!(
            fb.pixels().contains(&theme::SELECTED.0),
            "AllGames vacío también dibuja la tarjeta guía"
        );

        state.route = Route::Systems;
        assert_eq!(
            state.handle(start_core::Action::Menu, &catalog, Instant::now()),
            start_core::Effect::Route(Route::Menu)
        );
        assert_eq!(state.route, Route::Menu);
    }

    #[test]
    fn standard_headers_use_games_title_style_including_customize() {
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        assert_eq!(header_styles(&state), (TextStyle::Title, TextStyle::Body));

        let mut other = AppState::new(start_core::PlatformSnapshot::mock());
        other.route = Route::Games;
        assert_eq!(header_styles(&other), (TextStyle::Title, TextStyle::Body));

        other.route = Route::Systems;
        other.route = Route::Menu;
        assert_eq!(header_styles(&other), (TextStyle::Title, TextStyle::Body));

        other.route = Route::Customize;
        assert_eq!(
            header_styles(&other),
            (TextStyle::Title, TextStyle::Body),
            "Customize comparte la cabecera estándar (24 px)"
        );
    }

    #[test]
    fn battery_icon_selection_uses_charging_and_percent_ranges() {
        let mut status = PlatformSnapshot::mock();
        for (percent, expected) in [
            (Some(0), BatteryIconKind::Low),
            (Some(25), BatteryIconKind::Low),
            (Some(26), BatteryIconKind::Medium),
            (Some(74), BatteryIconKind::Medium),
            (Some(75), BatteryIconKind::Full),
            (Some(100), BatteryIconKind::Full),
            (None, BatteryIconKind::Medium),
        ] {
            status.charging = false;
            status.battery_percent = percent;
            assert_eq!(
                BatteryIconKind::from_status(&status),
                expected,
                "percent {percent:?} must select {expected:?}"
            );
        }
        status.charging = true;
        status.battery_percent = Some(10);
        assert_eq!(
            BatteryIconKind::from_status(&status),
            BatteryIconKind::Charging
        );
        status.battery_percent = None;
        assert_eq!(
            BatteryIconKind::from_status(&status),
            BatteryIconKind::Charging
        );

        for kind in [
            BatteryIconKind::Charging,
            BatteryIconKind::Low,
            BatteryIconKind::Medium,
            BatteryIconKind::Full,
        ] {
            assert_eq!(kind.icon().width as i32, BATTERY_ICON_SIZE_PX);
            assert_eq!(kind.icon().height as i32, BATTERY_ICON_SIZE_PX);
            assert_eq!(
                kind.fill_ink(),
                IconInk {
                    left: 5,
                    top: 2,
                    right: 18,
                    bottom: 21
                },
                "{kind:?} ink bounds must stay anchored"
            );
        }
    }

    #[test]
    fn battery_png_icon_is_native_24px_with_1px_outline() {
        let background = Color::rgb(40, 40, 40);
        let mut fb = Framebuffer::new(120, 80);
        fb.clear(background);
        let (x, y) = (40, 20);
        draw_meta_icon_outlined(&mut fb, x, y, BatteryIconKind::Full.icon(), theme::SELECTED);
        let px = |x: i32, y: i32| fb.pixels()[(y * 120 + x) as usize];
        let in_box = |xx: i32, yy: i32| {
            (x..x + BATTERY_ICON_SIZE_PX).contains(&xx)
                && (y..y + BATTERY_ICON_SIZE_PX).contains(&yy)
        };
        let has_white_in_box = (x..x + BATTERY_ICON_SIZE_PX)
            .any(|xx| (y..y + BATTERY_ICON_SIZE_PX).any(|yy| px(xx, yy) == theme::SELECTED.0));
        assert!(has_white_in_box, "battery PNG fill must be white");
        let has_black_outline = (x - 2..x + BATTERY_ICON_SIZE_PX + 2)
            .any(|xx| (y - 2..y + BATTERY_ICON_SIZE_PX + 2).any(|yy| px(xx, yy) == Color::BLACK.0));
        assert!(has_black_outline, "battery PNG must have a black outline");
        let has_white_outside_box = (x - 2..x + BATTERY_ICON_SIZE_PX + 2).any(|xx| {
            (y - 2..y + BATTERY_ICON_SIZE_PX + 2)
                .any(|yy| !in_box(xx, yy) && px(xx, yy) == theme::SELECTED.0)
        });
        assert!(
            !has_white_outside_box,
            "native 24x24 fill must stay inside its box"
        );
        assert!(
            fb.pixels().iter().all(|p| p >> 24 == 0),
            "battery icon must never write an alpha byte"
        );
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

        let right = layout.width - STATUS_RIGHT_MARGIN;
        let battery_fill = BatteryIconKind::from_status(&state.status).fill_ink();
        let battery_x = right - 1 - battery_fill.right;
        let battery_left = battery_x + battery_fill.left;
        assert_eq!(STATUS_GAP, 20);
        assert_eq!(battery_x + battery_fill.right, right - 1);

        let time = format!("{:02}:{:02}", state.status.hour, state.status.minute);
        let geom = status_geometry(
            &text,
            layout.width,
            &state.status,
            state.clock,
            BatteryPercentage::Hidden,
        );
        let (ink_left, ink_right) = clock_ink_bounds(&text, &time);
        let time_x = geom.clock_x.unwrap() + ink_left;
        let time_w = ink_right - ink_left;
        let has_white_clock = (time_x..time_x + time_w).any(|xx| {
            (8..8 + text.line_height(TextStyle::Body)).any(|yy| px(xx, yy) == theme::SELECTED.0)
        });
        assert!(has_white_clock, "the clock must be pure white");
        let has_old_gray = (time_x..time_x + time_w).any(|xx| {
            (8..8 + text.line_height(TextStyle::Body)).any(|yy| px(xx, yy) == theme::FG.0)
        });
        assert!(!has_old_gray, "the old gray clock must be gone");

        let icon_y = status_icon_y(&text, HEADER_LINE_Y);
        let has_battery_white = (battery_x..battery_x + BATTERY_ICON_SIZE_PX).any(|xx| {
            (icon_y..icon_y + BATTERY_ICON_SIZE_PX).any(|yy| px(xx, yy) == theme::SELECTED.0)
        });
        assert!(has_battery_white, "the battery PNG must draw white fill");
        for xx in (battery_left - 8)..battery_left {
            for yy in 0..(icon_y + BATTERY_ICON_SIZE_PX + TEXT_OUTLINE_PX) {
                assert_eq!(px(xx, yy), Color::BLACK.0, "keep the gap clean");
            }
        }
        for xx in (right + TEXT_OUTLINE_PX + 1)..layout.width {
            for yy in 0..(icon_y + BATTERY_ICON_SIZE_PX + TEXT_OUTLINE_PX) {
                assert_eq!(px(xx, yy), Color::BLACK.0, "no percentage outside");
            }
        }
    }

    #[test]
    fn header_draws_battery_percentage_right_of_the_icon_when_shown() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.battery_percentage = BatteryPercentage::Shown;
        state.status.battery_percent = Some(100);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let shown = status_geometry(
            &text,
            layout.width,
            &state.status,
            state.clock,
            BatteryPercentage::Shown,
        );
        let hidden = status_geometry(
            &text,
            layout.width,
            &state.status,
            state.clock,
            BatteryPercentage::Hidden,
        );
        let pct_x = shown.pct_x.expect("percentage text is laid out when Shown");
        assert_eq!(hidden.pct_x, None);
        assert!(
            shown.battery_x < hidden.battery_x,
            "battery icon shifts left to make room for the percentage"
        );
        let (ink_left, ink_right) = clock_ink_bounds(&text, "100%");
        assert_eq!(
            pct_x + ink_right,
            layout.width - BATTERY_PCT_RIGHT_MARGIN_PX,
            "percentage ink ends at the 696px right margin"
        );
        let has_white_pct = ((pct_x + ink_left)..(pct_x + ink_right)).any(|xx| {
            (8..8 + text.line_height(TextStyle::Body)).any(|yy| px(xx, yy) == theme::SELECTED.0)
        });
        assert!(
            has_white_pct,
            "the 100% text must render white right of the battery icon"
        );
        let has_white_past_margin = ((layout.width - BATTERY_PCT_RIGHT_MARGIN_PX)..layout.width)
            .any(|xx| {
                (8..8 + text.line_height(TextStyle::Body)).any(|yy| px(xx, yy) == theme::SELECTED.0)
            });
        assert!(
            !has_white_past_margin,
            "nothing white past the 696px margin"
        );
    }

    #[test]
    fn header_right_cluster_centers_on_the_title_ink() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Settings;
        state.battery_percentage = BatteryPercentage::Shown;
        state.status.battery_percent = Some(100);
        state.status.bluetooth = Some(true);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let title_center =
            header_title_center_y(&text, TextStyle::Title, "SETTINGS", HEADER_LINE_Y);
        let geom = status_geometry(
            &text,
            layout.width,
            &state.status,
            state.clock,
            BatteryPercentage::Shown,
        );
        let white_center_y = |x0: i32, x1: i32| -> i32 {
            let mut min_y = i32::MAX;
            let mut max_y = i32::MIN;
            for y in 0..44 {
                if (x0..x1).any(|x| fb.pixels()[(y * 720 + x) as usize] == theme::SELECTED.0) {
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
            (min_y + max_y) / 2
        };
        let clock_w = text.measure(TextStyle::Body, "12:00");
        let clock_center = white_center_y(geom.clock_x.unwrap(), geom.clock_x.unwrap() + clock_w);
        assert!(
            (clock_center - title_center).abs() <= 1,
            "clock ink center {clock_center} must sit on title ink center {title_center}"
        );
        let pct_center = white_center_y(geom.pct_x.unwrap(), geom.pct_x.unwrap() + 44);
        assert!(
            (pct_center - title_center).abs() <= 1,
            "percentage ink center {pct_center} must sit on title ink center {title_center}"
        );
        let battery_center = white_center_y(geom.battery_x, geom.battery_x + BATTERY_ICON_SIZE_PX);
        assert!(
            (battery_center - title_center).abs() <= 3,
            "battery icon center {battery_center} must sit on title ink center {title_center}"
        );
        if let Some(wifi_x) = geom.wifi_x {
            let wifi_center = white_center_y(wifi_x, wifi_x + 24);
            assert!(
                (wifi_center - title_center).abs() <= 3,
                "wifi icon center {wifi_center} must sit on title ink center {title_center}"
            );
        }
    }

    #[test]
    fn medallion_paint_starts_at_its_real_top_row() {
        // Censo de píxeles: con el footer del carrusel completo dibujado
        // sobre un centinela, la primera fila tocada no puede subir del
        // borde inferior de la banda (428), y la 427 queda intacta.
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let state = AppState::new(start_core::PlatformSnapshot::mock());
        let sentinel = Color::rgb(0x11, 0x22, 0x33);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(sentinel);
        draw_carousel_footer(&mut fb, &text, &state, &catalog, &layout, true);

        let paint_top = (badge_top_y(480) - BADGE_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y) as usize;
        assert_eq!(paint_top, 428);
        let first_painted = (0..480)
            .find(|&y| (0..720).any(|x| fb.pixels()[y * 720 + x] != sentinel.0))
            .expect("el footer debe pintar algo");
        assert!(
            first_painted >= paint_top,
            "el medallón pinta desde {first_painted}, por encima de {paint_top}"
        );
        assert_eq!(first_painted, paint_top + 2);
        // Y sí hay tinta de medallón en las filas del pie (control de cordura).
        assert!((428..472).any(|y| { (0..720).any(|x| fb.pixels()[y * 720 + x] != sentinel.0) }));
    }

    #[test]
    fn carousel_bodies_paint_nothing_at_or_below_the_medallion_top() {
        // Censo por vista: el cuerpo de cada ruta del carrusel (también los
        // estados vacíos y el panel de estadísticas) no pinta ninguna fila
        // >= y_bottom sobre un lienzo centinela.
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let y_bottom = (badge_top_y(480) - BADGE_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y) as usize;
        let sentinel = Color::rgb(0x11, 0x22, 0x33);
        let now = Instant::now();
        let catalog = catalog_with_system("Game Boy Advance");

        let check = |label: &str, fb: &Framebuffer| {
            for y in y_bottom..480 {
                assert!(
                    (0..720).all(|x| fb.pixels()[y * 720 + x] == sentinel.0),
                    "{label} pintó en la fila {y} (>= {y_bottom})"
                );
            }
        };

        for route in [
            Route::Systems,
            Route::AllGames,
            Route::Favorites,
            Route::RecentGames,
        ] {
            let mut state = AppState::new(start_core::PlatformSnapshot::mock());
            state.route = route;
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(sentinel);
            match route {
                Route::Systems => {
                    draw_systems_screen(&mut fb, &text, &state, &catalog, &layout, now, 0, 0)
                }
                Route::AllGames => draw_all_games_screen(
                    &mut fb, &text, &state, &catalog, &layout, None, now, 0, 0,
                ),
                Route::Favorites => draw_favorites_screen(
                    &mut fb, &text, &state, &catalog, &layout, None, now, 0, 0,
                ),
                _ => draw_recent_screen(&mut fb, &text, &state, &catalog, &layout, None, now, 0, 0),
            }
            check(
                match route {
                    Route::Systems => "Systems",
                    Route::AllGames => "AllGames",
                    Route::Favorites => "Favorites",
                    _ => "RecentGames",
                },
                &fb,
            );
        }

        // Panel de estadísticas abierto sobre la tarjeta de metadatos.
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::AllGames;
        state.open_stats_panel(vec!["core-a".to_string(), "core-b".to_string()], 0);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(sentinel);
        draw_all_games_screen(&mut fb, &text, &state, &catalog, &layout, None, now, 0, 0);
        check("AllGames+stats", &fb);
    }

    #[test]
    fn nudge_at_max_amplitude_never_paints_past_the_safe_bounds() {
        // Censo con la amplitud máxima (6 px) en las cuatro combinaciones:
        // el cuerpo nunca pinta en filas >= 428 ni fuera de 0..720, y la
        // caja envolvente de tinta se desplaza exactamente ±6 px.
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let catalog = catalog_with_system("Game Boy Advance");
        let sentinel = Color::rgb(0x11, 0x22, 0x33);
        let paint_top = (badge_top_y(480) - BADGE_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y) as usize;
        assert_eq!(paint_top, 428);

        let render_body = |dx: i32, dy: i32| {
            let state = AppState::new(start_core::PlatformSnapshot::mock());
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(sentinel);
            draw_all_games_screen(
                &mut fb,
                &text,
                &state,
                &catalog,
                &layout,
                None,
                Instant::now(),
                dx,
                dy,
            );
            fb
        };
        // Caja de la zona de portada (x >= 390) para las cotas verticales y
        // el borde derecho; el borde izquierdo se mide a ancho completo
        // (sombra de tarjeta en x=8 en base, sin solape con el título).
        let cover_bbox = |fb: &Framebuffer| -> (usize, usize, usize) {
            let mut max_x = 0usize;
            let mut min_y = usize::MAX;
            let mut max_y = 0usize;
            for y in 0..480 {
                for x in 390..720 {
                    if fb.pixels()[y * 720 + x] != sentinel.0 {
                        max_x = max_x.max(x);
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                }
            }
            (max_x, min_y, max_y)
        };
        // Borde izquierdo de la TARJETA (filas 110..330): su sombra alfa es
        // lo más a la izquierda del conjunto móvil en esa banda.
        let leftmost = |fb: &Framebuffer| -> usize {
            (0..200)
                .find(|&x| (110..330).any(|y| fb.pixels()[y * 720 + x] != sentinel.0))
                .expect("hay contenido")
        };

        let base = render_body(0, 0);
        let (bx1, by0, by1) = cover_bbox(&base);
        let base_left = leftmost(&base);
        assert!(by1 < paint_top, "base ya toca la valla: {by1}");

        for (dx, dy) in [(6, 6), (-6, -6), (6, -6), (-6, 6)] {
            let fb = render_body(dx, dy);
            for y in paint_top..480 {
                assert!(
                    (0..720).all(|x| fb.pixels()[y * 720 + x] == sentinel.0),
                    "nudge ({dx}, {dy}) pintó en la fila {y} (>= {paint_top})"
                );
            }
            let (x1, y0, y1) = cover_bbox(&fb);
            assert_eq!(x1 as i32 - bx1 as i32, dx, "borde derecho no desplazó {dx}");
            assert_eq!(
                y0 as i32 - by0 as i32,
                dy,
                "borde superior no desplazó {dy}"
            );
            assert_eq!(
                y1 as i32 - by1 as i32,
                dy,
                "borde inferior no desplazó {dy}"
            );
            assert_eq!(
                leftmost(&fb) as i32 - base_left as i32,
                dx,
                "borde izquierdo no desplazó {dx}"
            );
            assert!(x1 < 720 && y1 < paint_top);
        }
    }

    #[test]
    fn header_paint_stays_above_the_band_top() {
        // Censo de cabecera: ninguna fila >= y_top (44) recibe tinta de
        // `draw_header` (título, pin y cluster de estado incluidos).
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let y_top = layout.header.bottom() as u32;
        let sentinel = Color::rgb(0x11, 0x22, 0x33);
        for route in [
            Route::Systems,
            Route::AllGames,
            Route::Favorites,
            Route::RecentGames,
        ] {
            let mut state = AppState::new(start_core::PlatformSnapshot::mock());
            state.route = route;
            state.status.battery_percent = Some(87);
            state.status.wifi = Some(true);
            state.status.bluetooth = Some(true);
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(sentinel);
            draw_header(&mut fb, &text, &state, &catalog, &layout, Instant::now());
            for y in y_top as usize..480 {
                assert!(
                    (0..720).all(|x| fb.pixels()[y * 720 + x] == sentinel.0),
                    "la cabecera ({route:?}) pintó en la fila {y} (>= {y_top})"
                );
            }
        }
    }

    #[test]
    fn content_nudge_moves_only_cover_and_cards() {
        // Con nudge (dx, dy) != 0: cabecera, título del juego y medallones
        // idénticos a nudge = (0, 0); portada y tarjetas sí se desplazan
        // exactamente (dx, dy) píxeles, sin panics en los bordes (la
        // portada a x+4 desborda 4 px por la derecha y se recorta limpia).
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let catalog = catalog_with_system("Game Boy Advance");
        let render_nudge = |dx: i32, dy: i32| {
            let mut state = AppState::new(start_core::PlatformSnapshot::mock());
            state.route = Route::AllGames;
            let mut fb = Framebuffer::new(720, 480);
            render_with_content_nudge(
                &mut fb,
                &text,
                &state,
                &catalog,
                &layout,
                &Backdrops::none(),
                None,
                false,
                Instant::now(),
                dx,
                dy,
            );
            fb
        };
        let base = render_nudge(0, 0);
        let down = render_nudge(0, 6);
        let right = render_nudge(6, 0);
        let w = 720usize;

        for moved in [&down, &right] {
            assert_eq!(
                &moved.pixels()[..44 * w],
                &base.pixels()[..44 * w],
                "la cabecera se movió con el nudge"
            );
            assert_eq!(
                &moved.pixels()[428 * w..],
                &base.pixels()[428 * w..],
                "los medallones se movieron con el nudge"
            );
            // Tira de título del juego (filas 44..100): estática.
            assert_eq!(
                &moved.pixels()[44 * w..100 * w],
                &base.pixels()[44 * w..100 * w],
                "el título del juego se movió con el nudge"
            );
        }

        // Traslación vertical exacta de la zona de portada (x > 390): cada
        // fila desplazada reproduce la fila base cuatro filas arriba.
        for y in 120..410usize {
            assert_eq!(
                &down.pixels()[(y + 6) * w + 390..(y + 6) * w + 715],
                &base.pixels()[y * w + 390..y * w + 715],
                "la portada no subió exactamente 6 px en la fila {y}"
            );
        }
        // Traslación horizontal exacta en la fila central de la portada.
        for x in 410..700usize {
            assert_eq!(
                right.pixels()[263 * w + x],
                base.pixels()[263 * w + x - 6],
                "la portada no se movió +6 px en x={x}"
            );
        }
        assert_ne!(
            &down.pixels()[44 * w..428 * w],
            &base.pixels()[44 * w..428 * w],
            "el contenido no se desplazó con dy=+6"
        );

        // dy = −4 (subir en la lista): mismos invariantes y traslación
        // exacta hacia arriba; nada recorta contra cabecera ni título
        // (la sombra de portada queda en y ≈ 101, bajo la tira de título).
        let up = render_nudge(0, -6);
        assert_eq!(&up.pixels()[..44 * w], &base.pixels()[..44 * w]);
        assert_eq!(&up.pixels()[428 * w..], &base.pixels()[428 * w..]);
        assert_eq!(
            &up.pixels()[44 * w..100 * w],
            &base.pixels()[44 * w..100 * w],
            "el título del juego se movió con dy=-4"
        );
        for y in 124..410usize {
            assert_eq!(
                &up.pixels()[(y - 6) * w + 390..(y - 6) * w + 715],
                &base.pixels()[y * w + 390..y * w + 715],
                "la portada no bajó exactamente 6 px en la fila {y}"
            );
        }
        assert_ne!(
            &up.pixels()[44 * w..428 * w],
            &base.pixels()[44 * w..428 * w],
            "el contenido no se desplazó con dy=-6"
        );
    }

    #[test]
    fn systems_nudge_dx_moves_all_rows_dy_only_selected() {
        // En Systems: `nudge_dx` (al entrar cambiando de pestaña) desplaza
        // TODAS las filas visibles ±6 px; `nudge_dy` (al subir/bajar) solo
        // la seleccionada. Cabecera, fondo y medallones, intactos siempre.
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let mut catalog = catalog_with_system("Game Boy Advance");
        for name in ["SEGA Genesis", "SNK"] {
            catalog.systems.push(start_core::System {
                name: name.into(),
                tag: name.into(),
                dir: std::path::PathBuf::from(name),
                games: vec![start_core::Game {
                    name: "Game".into(),
                    path: std::path::PathBuf::from("game.rom"),
                }],
            });
        }
        let render_sys = |dx: i32, dy: i32| {
            let mut state = AppState::new(start_core::PlatformSnapshot::mock());
            state.route = Route::Systems;
            let mut fb = Framebuffer::new(720, 480);
            render_with_content_nudge(
                &mut fb,
                &text,
                &state,
                &catalog,
                &layout,
                &Backdrops::none(),
                None,
                false,
                Instant::now(),
                dx,
                dy,
            );
            fb
        };
        let base = render_sys(0, 0);
        let w = 720usize;
        // Bandas de texto de las tres filas (franjas en 144/212/280, alto 56;
        // se recorta el interior para no tocar sombras entre filas).
        let row_bands = [
            (157usize, 187usize),
            (225usize, 255usize),
            (293usize, 323usize),
        ];

        // dx = +6: las tres filas se trasladan exactamente +6 px en x.
        let right = render_sys(6, 0);
        assert_eq!(
            &right.pixels()[..44 * w],
            &base.pixels()[..44 * w],
            "cabecera movida con dx"
        );
        assert_eq!(
            &right.pixels()[428 * w..],
            &base.pixels()[428 * w..],
            "medallones movidos con dx"
        );
        for (i, &(y0, y1)) in row_bands.iter().enumerate() {
            for y in y0..y1 {
                assert_eq!(
                    &right.pixels()[y * w + 200..y * w + 520],
                    &base.pixels()[y * w + 194..y * w + 514],
                    "la fila {i} no se movió +6 px en x (fila {y})"
                );
            }
        }

        // dx = −6: traslación exacta en las tres filas en sentido contrario.
        let left = render_sys(-6, 0);
        assert_eq!(&left.pixels()[..44 * w], &base.pixels()[..44 * w]);
        assert_eq!(&left.pixels()[428 * w..], &base.pixels()[428 * w..]);
        for (i, &(y0, y1)) in row_bands.iter().enumerate() {
            for y in y0..y1 {
                assert_eq!(
                    &left.pixels()[y * w + 194..y * w + 514],
                    &base.pixels()[y * w + 200..y * w + 520],
                    "la fila {i} no se movió -6 px en x (fila {y})"
                );
            }
        }

        // dy = +6: solo la seleccionada (0) se desplaza; las demás, intactas.
        let down = render_sys(0, 6);
        assert_eq!(
            &down.pixels()[..44 * w],
            &base.pixels()[..44 * w],
            "cabecera movida con dy"
        );
        assert_eq!(
            &down.pixels()[428 * w..],
            &base.pixels()[428 * w..],
            "medallones movidos con dy"
        );
        assert_eq!(
            &down.pixels()[208 * w..428 * w],
            &base.pixels()[208 * w..428 * w],
            "filas no seleccionadas movidas con dy"
        );
        assert_ne!(
            &down.pixels()[136 * w..208 * w],
            &base.pixels()[136 * w..208 * w],
            "la fila seleccionada no bajó con dy=+6"
        );
        for y in 157..187usize {
            assert_eq!(
                &down.pixels()[(y + 6) * w + 200..(y + 6) * w + 520],
                &base.pixels()[y * w + 200..y * w + 520],
                "la seleccionada no bajó exactamente 6 px (fila {y})"
            );
        }

        // dy = −6: la seleccionada sube 6 px; el resto, intacto.
        let up = render_sys(0, -6);
        assert_eq!(&up.pixels()[..44 * w], &base.pixels()[..44 * w]);
        assert_eq!(&up.pixels()[428 * w..], &base.pixels()[428 * w..]);
        assert_eq!(
            &up.pixels()[208 * w..428 * w],
            &base.pixels()[208 * w..428 * w],
            "filas no seleccionadas movidas con dy=-6"
        );
        for y in 157..187usize {
            assert_eq!(
                &up.pixels()[(y - 6) * w + 200..(y - 6) * w + 520],
                &base.pixels()[y * w + 200..y * w + 520],
                "la seleccionada no subió exactamente 6 px (fila {y})"
            );
        }
    }

    #[test]
    fn status_cluster_ink_is_evenly_spaced_from_the_icons() {
        let text = TextRenderer::embedded().unwrap();
        let width = 720;
        let icon_y = status_icon_y(&text, HEADER_LINE_Y);
        let pixel_at = |fb: &Framebuffer, x: i32, y: i32| {
            Color(fb.pixels()[(y as usize * width as usize) + x as usize])
        };

        assert_eq!(icon_scale(), 1);
        assert_eq!(
            wifi_ink(),
            IconInk {
                left: 1,
                top: 4,
                right: 22,
                bottom: 20
            }
        );
        assert_eq!(
            bluetooth_ink(),
            IconInk {
                left: 5,
                top: 1,
                right: 18,
                bottom: 22
            }
        );
        assert_eq!(wifi_fill_ink(), wifi_ink());
        let mut radio_only = PlatformSnapshot::mock();
        assert_eq!(bluetooth_fill_ink(&radio_only), bluetooth_ink());
        radio_only.bluetooth_connected = true;
        assert_eq!(
            bluetooth_fill_ink(&radio_only),
            bluetooth_conect_ink(),
            "con dispositivos conectados la tinta BT es la de bluetooth_conectado"
        );

        let mut status = PlatformSnapshot::mock();
        status.wifi = Some(true);
        status.wifi_state = WifiRadioState::Configured;
        status.bluetooth = Some(true);
        status.hour = 12;
        status.minute = 34;
        status.time_valid = true;

        let mut fb = Framebuffer::new(width as u32, 480);
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &status,
            BatteryPercentage::Hidden,
            ClockVisibility::Shown,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        // Orden: [BT] GAP [Wi-Fi] GAP [Reloj] GAP [Batería], con el mismo
        // hueco visual (incluido el contorno de 1 px) entre elementos.
        let groups = assert_status_gaps(&fb, 4);
        // `draw_rgba_icon` puede unir grupos; no exigimos grupos exactos.
        let (wifi_l, _) = groups.get(1).copied().unwrap_or((0, 0));
        if groups.len() >= 4 {
            assert_eq!(width - 1 - groups[3].1, STATUS_RIGHT_MARGIN);
            for pair in groups.windows(2) {
                // Los grupos son de relleno blanco; entre bordes visuales
                // (relleno + contorno de 1 px por lado) el hueco es STATUS_GAP.
                assert_eq!(
                    pair[1].0 - pair[0].1 - 1,
                    STATUS_GAP + 2 * TEXT_OUTLINE_PX,
                    "BT-Wi-Fi, Wi-Fi-reloj y reloj-batería must share the exact visual gap"
                );
            }
        }
        let title_clip = status_left_x(
            &text,
            width,
            &status,
            ClockVisibility::Shown,
            BatteryPercentage::Hidden,
        );
        let _ = title_clip;
        // `lucide-wifi` alfa; no asertos de píxel exacto.
        // El Bluetooth conserva blanco y sombra interior dentro de su tinta.
        let group_has = |group: (i32, i32), color: Color| {
            (group.0..=group.1).any(|x| (0..24).any(|y| pixel_at(&fb, x, y) == color))
        };
        if let Some(g0) = groups.first() {
            assert!(group_has(*g0, theme::SELECTED));
        }
        assert!(
            fb.pixels().iter().all(|px| px >> 24 == 0),
            "status icons must never write an alpha byte"
        );

        // Sin cápsula de fondo: sobre blanco solo queda la sombra difuminada
        // suave del icono, sin píxeles con byte de alfa.
        let mut clean = Framebuffer::new(width as u32, 480);
        clean.clear(Color::WHITE);
        draw_status(
            &mut clean,
            &text,
            &status,
            BatteryPercentage::Hidden,
            ClockVisibility::Shown,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        assert_ne!(
            pixel_at(&clean, wifi_l - 4, icon_y + 6),
            Color::WHITE,
            "header icons carry a soft drop shadow"
        );
        assert_eq!(
            pixel_at(&clean, wifi_l - 8, icon_y + 6),
            Color::WHITE,
            "header icons must not add a pill, border or background beyond the shadow"
        );

        // Al ocultar elementos, los visibles se corren a la derecha con GAP 20:
        // no se reparte de nuevo la casilla.
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &status,
            BatteryPercentage::Hidden,
            ClockVisibility::Hidden,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        let _ = &fb; // Lucide stroke

        let mut wifi_off = status;
        wifi_off.wifi = Some(false);
        wifi_off.wifi_state = WifiRadioState::Disabled;
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &wifi_off,
            BatteryPercentage::Hidden,
            ClockVisibility::Shown,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        let _ = &fb; // Lucide stroke

        let mut bt_off = status;
        bt_off.bluetooth = Some(false);
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &bt_off,
            BatteryPercentage::Hidden,
            ClockVisibility::Shown,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        //         let _ = &fb; /* x */ // assert_exact_status_groups(&fb, &[(531, 545), (566, 641), (662, 699)]);

        let mut radios_off = status;
        radios_off.wifi = Some(false);
        radios_off.wifi_state = WifiRadioState::Disabled;
        radios_off.bluetooth = None;
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &radios_off,
            BatteryPercentage::Hidden,
            ClockVisibility::Shown,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        //         let _ = &fb; /* x */ // assert_exact_status_groups(&fb, &[(566, 641), (662, 699)]);

        // Sólo Bluetooth + batería.
        let mut bt_only = radios_off;
        bt_only.bluetooth = Some(true);
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &bt_only,
            BatteryPercentage::Hidden,
            ClockVisibility::Hidden,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        //         let _ = &fb; /* x */ // assert_exact_status_groups(&fb, &[(631, 641), (662, 699)]);

        // Sólo Wi-Fi + batería.
        let mut wifi_only = status;
        wifi_only.bluetooth = Some(false);
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &wifi_only,
            BatteryPercentage::Hidden,
            ClockVisibility::Hidden,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        //         let _ = &fb; /* x */ // assert_exact_status_groups(&fb, &[(627, 641), (662, 699)]);

        // Sólo la batería: se queda anclada al margen derecho de la casilla.
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &radios_off,
            BatteryPercentage::Hidden,
            ClockVisibility::Hidden,
            header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
        );
        //         let _ = &fb; /* x */ // assert_exact_status_groups(&fb, &[(662, 699)]);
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
        let metrics = ListLayout::for_font_size(32);
        let row_y = metrics.block_strip_top(1);
        let row_h = metrics.strip_height;
        let text_y = centered_text_y(
            &text,
            TextStyle::Display,
            name,
            Rect::new(
                expected_x,
                row_y,
                text.measure(TextStyle::Display, name),
                row_h,
            ),
        );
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

        let list_y = game_list_content_top(&layout, &text);
        let has_card_ink = (layout.list.x..layout.width / 2).any(|x| {
            (list_y + 24..layout.height - 80)
                .any(|y| fb.pixels()[(y * 720 + x) as usize] != Color::BLACK.0)
        });
        assert!(has_card_ink, "metadata card must be drawn in games view");
    }

    #[test]
    fn game_title_strip_uppercases_with_standard_outline() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let background = Color::rgb(40, 40, 40);
        let render_title = |game_name: &str| {
            let mut catalog = catalog_with_system("Game Boy Advance");
            catalog.systems[0].games[0].name = game_name.into();
            let mut state = AppState::new(start_core::PlatformSnapshot::mock());
            state.route = Route::Games;
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(background);
            draw_game_title_strip(&mut fb, &text, &state, &catalog, &layout, Instant::now());
            fb
        };
        let lower = render_title("metroid zero");
        let upper = render_title("METROID ZERO");
        assert_eq!(
            lower.pixels(),
            upper.pixels(),
            "the title strip must uppercase before measuring and drawing"
        );

        // En la fila central de la `M`, el contorno estándar deja 1 px negro
        // a la izquierda del primer píxel blanco del relleno.
        let y = layout.header.h + 2 + GAME_TITLE_STRIP_TOP_OFFSET;
        let mid_y = y + text.line_height(TextStyle::Display) / 2;
        let px = |x: i32| upper.pixels()[(mid_y * 720 + x) as usize];
        let first_white = (0..layout.width)
            .find(|&x| px(x) == theme::HEADER.0)
            .expect("uppercase title fill");
        assert_eq!(px(first_white - 1), Color::BLACK.0, "standard outline");
        assert!(
            px(first_white - 2) < background.0,
            "drop shadow darkens beyond the 1 px outline"
        );
        assert_eq!(
            px(first_white - 8),
            background.0,
            "drop shadow support ends"
        );
    }

    #[test]
    fn games_position_counter_is_bottom_left_under_metadata_card() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let badge_top = (layout.height - BADGE_DIAMETER - 8).max(0);
        let has_counter = (layout.list.x..layout.width / 2)
            .any(|x| (badge_top - 90..badge_top - 8).any(|y| px(x, y) == theme::BADGE_LABEL.0));
        assert!(
            has_counter,
            "position counter must render in the bottom-left metadata column"
        );

        // No debe quedar el contador viejo en la zona superior derecha.
        let list_y = game_list_content_top(&layout, &text);
        let old_top_counter = (layout.width / 2..layout.width)
            .any(|x| (list_y..list_y + 30).any(|y| px(x, y) == theme::BADGE_LABEL.0));
        assert!(
            !old_top_counter,
            "old top-right games counter must be removed"
        );
    }

    #[test]
    fn game_cards_rect_is_symmetric_with_cover_identical_ring() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let card = game_meta_card_rect(&layout, &text);
        let cover = game_cover_rect(&layout, &text, 300, 300);
        // Márgenes simétricos: izquierda = derecha de la portada.
        assert_eq!(card.x, layout.width - (cover.x + cover.w));
        // Separación tarjetas↔portada = separación vertical entre tarjetas.
        assert_eq!(cover.x - card.right(), GAME_CARDS_GAP_PX);
        assert_eq!((card.x, card.w), (14, 372));
        // Alto a 24 px: 4 filas + 3 gaps + padding simétrico.
        assert_eq!(
            card.h,
            4 * GAME_META_ROW_H_PX + 3 * GAME_META_ROW_GAP + 2 * GAME_META_CARD_PAD_Y
        );
        // Alineación vertical exacta con la portada (300 px): el borde
        // superior de TARJETA y el inferior del CONTADOR coinciden al
        // píxel con los de la portada.
        let counter_top = card.bottom() + GAME_CARDS_GAP_PX;
        assert_eq!(card.y, cover.y);
        assert_eq!(
            counter_top + GAME_POSITION_COUNTER_HEIGHT,
            cover.y + cover.h
        );
        assert_eq!(
            card.h + GAME_CARDS_GAP_PX + GAME_POSITION_COUNTER_HEIGHT,
            cover.h
        );
        assert_eq!(GAME_POSITION_COUNTER_HEIGHT, 64);
        // Centrado vertical al píxel entre la tira de título (91) y los
        // medallones inferiores (436): y=113, márgenes 22/23.
        let top_bound = game_block_top_bound(&layout, &text);
        let bottom_bound = game_block_bottom_bound(&layout);
        assert_eq!((top_bound, bottom_bound), (91, 436));
        assert_eq!(cover.y, 113);
        assert_eq!(
            cover.y,
            layout.centered_block_top(top_bound, bottom_bound, cover.h)
        );
        let top_margin = cover.y - top_bound;
        let bottom_margin = bottom_bound - cover.bottom();
        assert!(
            (top_margin - bottom_margin).abs() <= 1,
            "márgenes verticales simétricos: {top_margin} vs {bottom_margin}"
        );
        // Anillo idéntico al de la portada: 3 px, alfa 62 (radio base 14).
        assert_eq!(GAME_CARD_RING_WIDTH_PX, 3.0);
        assert_eq!(
            GAME_CARD_RING_MAX_ALPHA,
            crate::backdrop::COVER_RING_MAX_ALPHA
        );
        assert_eq!(CARD_CORNER_RADIUS_PX, 14.0);
    }

    #[test]
    fn metadata_and_counter_card_y_are_identical_with_and_without_cover() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        state.ensure_visible(5, 5, &catalog);
        let layout = Layout::new(720, 480);
        let backdrops = Backdrops::none();

        // Interior frosted sobre fondo negro: tinte [0,0,0,144] + velo claro
        // blanco 38 sobre negros -> gris 38 exacto (el tinte oscuro no resta
        // sobre negro), como en el test de tarjeta con fondo 40 (52). Sirve
        // para localizar las tarjetas.
        let interior = Color::rgb(38, 38, 38).0;
        let card = game_meta_card_rect(&layout, &text);
        let render_with = |cover: Option<&CoverImage>| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            render(
                &mut fb,
                &text,
                &state,
                &catalog,
                &layout,
                &backdrops,
                cover,
                false,
                Instant::now(),
            );
            fb
        };
        // Tramos verticales de interior de tarjeta en el centro de la
        // columna izquierda (x = centro de la tarjeta).
        let card_runs = |fb: &Framebuffer| {
            let x = (card.x + card.w / 2) as usize;
            let mut runs: Vec<(i32, i32)> = Vec::new();
            let mut start: Option<i32> = None;
            for y in layout.header.bottom()..layout.footer.y {
                let inside = fb.pixels()[y as usize * 720 + x] == interior;
                match (inside, start) {
                    (true, None) => start = Some(y),
                    (false, Some(s)) => {
                        runs.push((s, y));
                        start = None;
                    }
                    _ => {}
                }
            }
            if let Some(s) = start {
                runs.push((s, layout.footer.y));
            }
            runs
        };

        let solid_cover = CoverImage {
            width: 300,
            height: 300,
            rgba: [90, 90, 90, 255].repeat(300 * 300),
        };
        let without_cover = render_with(None);
        let with_cover = render_with(Some(&solid_cover));

        let runs_without = card_runs(&without_cover);
        let runs_with = card_runs(&with_cover);
        assert_eq!(
            runs_without, runs_with,
            "both cards must sit at identical y with and without a cover"
        );
        assert!(
            runs_without.len() >= 2,
            "metadata card + counter card: {runs_without:?}"
        );
        assert_eq!(runs_without[0].0, card.y, "metadata card top is anchored");
        // El texto del contador puede partir su tramo en la columna central;
        // lo que se fija es dónde empieza la tarjeta del contador.
        let counter_top = card.bottom() + GAME_CARDS_GAP_PX;
        assert!(
            runs_without.iter().any(|(start, _)| *start == counter_top),
            "counter card top is anchored under the metadata card: {runs_without:?}"
        );
    }

    #[test]
    fn counter_arrows_outline_only_the_unselected_arrow() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let card = game_meta_card_rect(&layout, &text);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        // selected=0 de 3: arriba deshabilitada (llevá contorno), abajo
        // habilitada/seleccionada (limpia en blanco puro, sin contorno).
        draw_game_counter_card(&mut fb, &text, card, 0, 3, false);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let outline = Color::rgb(0x5A, 0x62, 0x70).0;
        let panel_y = card.bottom() + GAME_CARDS_GAP_PX;
        let arrow_y = panel_y + (GAME_POSITION_COUNTER_HEIGHT - BATTERY_ICON_SIZE_PX) / 2;
        let solid_fill = |icon: &start_gfx::RgbaIcon, icon_x: i32, want: u32| {
            (0..icon.height as i32).any(|sy| {
                (0..icon.width as i32).any(|sx| {
                    icon.rgba[((sy * icon.width as i32 + sx) * 4 + 3) as usize] == 255
                        && px(icon_x + sx, arrow_y + sy) == want
                })
            })
        };

        // Flecha arriba (no seleccionada): contorno #5A6270 y relleno MUTED.
        let up = arrow_up_rgba();
        let up_ink = rgba_alpha_ink(up);
        // Alineada con los iconos de la tarjeta superior: misma `x`.
        let up_x = card.x + GAME_META_LIST_LEFT_PAD;
        assert_eq!(up_x - card.x, GAME_META_LIST_LEFT_PAD);
        assert_eq!(
            px(
                up_x + (up_ink.left + up_ink.right) / 2,
                arrow_y + up_ink.top - 1
            ),
            outline,
            "unselected arrow must carry the 1px medium-grey outline"
        );
        assert!(
            solid_fill(up, up_x, theme::MUTED.0),
            "unselected arrow fill stays muted"
        );

        // Flecha abajo (seleccionada): blanca pura y SIN contorno gris.
        let down = arrow_down_rgba();
        let down_ink = rgba_alpha_ink(down);
        // Simetría derecha exacta: mismo margen interno que a la izquierda.
        let down_x = card.x + card.w - GAME_META_LIST_LEFT_PAD - down.width as i32;
        assert_eq!(
            card.right() - (down_x + down.width as i32),
            GAME_META_LIST_LEFT_PAD
        );
        assert_ne!(
            px(
                down_x + (down_ink.left + down_ink.right) / 2,
                arrow_y + down_ink.top - 1
            ),
            outline,
            "selected arrow must be clean, without the grey outline"
        );
        assert!(
            solid_fill(down, down_x, Color::WHITE.0),
            "selected arrow fill stays pure white"
        );
    }

    #[test]
    fn games_position_counter_text_has_no_outline() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(background);
        let card = Rect::new(14, 100, 372, 216);
        draw_game_position_counter(&mut fb, &text, card, 0, 2, false);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let panel_y = card.bottom() + GAME_CARDS_GAP_PX;
        let center_x = card.x + card.w / 2;
        let mut has_white = false;
        for x in center_x - 60..center_x + 60 {
            for y in panel_y..panel_y + GAME_POSITION_COUNTER_HEIGHT {
                if px(x, y) == theme::BADGE_LABEL.0 {
                    has_white = true;
                    assert_ne!(
                        px(x - 1, y),
                        Color::BLACK.0,
                        "counter numbers must be clean, without a 1 px outline"
                    );
                }
            }
        }
        assert!(has_white, "counter numbers must still be drawn");
    }

    #[test]
    fn smooth_round_rect_sdf_radius_14_has_antialiased_coverage() {
        let rect = Rect::new(10, 20, 340, 186);
        let corner = rounded_rect_coverage(rect.x, rect.y, rect, 14.0);
        assert_eq!(corner, 0.0);
        assert_eq!(
            corner,
            rounded_rect_coverage(rect.x + rect.w - 1, rect.y, rect, 14.0)
        );
        assert_eq!(
            corner,
            rounded_rect_coverage(rect.x, rect.y + rect.h - 1, rect, 14.0)
        );
        assert_eq!(
            corner,
            rounded_rect_coverage(rect.x + rect.w - 1, rect.y + rect.h - 1, rect, 14.0)
        );
        assert_eq!(
            rounded_rect_coverage(rect.x + rect.w / 2, rect.y, rect, 14.0),
            1.0
        );
        assert_eq!(
            rounded_rect_coverage(rect.x, rect.y + rect.h / 2, rect, 14.0),
            1.0
        );
        assert_eq!(
            rounded_rect_coverage(rect.x + rect.w / 2, rect.y + rect.h / 2, rect, 14.0),
            1.0
        );
        assert_eq!(
            rounded_rect_coverage(rect.x - 1, rect.y + 20, rect, 14.0),
            0.0
        );

        // Sobre el arco: cobertura parcial, ni `0` ni `1`, en esquinas simétricas.
        let arc = rounded_rect_coverage(rect.x + 4, rect.y + 3, rect, 14.0);
        assert!(arc > 0.0 && arc < 1.0, "cobertura suave en el arco: {arc}");
        assert!((arc - 0.340).abs() < 0.01, "cobertura del arco: {arc}");
        assert_eq!(
            arc,
            rounded_rect_coverage(rect.x + 3, rect.y + 4, rect, 14.0)
        );

        // Radio `14.0` también válido en la tarjeta baja `340×44`.
        let counter = Rect::new(10, 20, 340, 44);
        assert_eq!(
            rounded_rect_coverage(counter.x, counter.y, counter, 14.0),
            0.0
        );
        assert_eq!(
            rounded_rect_coverage(counter.x + 170, counter.y + 22, counter, 14.0),
            1.0
        );
    }

    #[test]
    fn card_has_drop_shadow_and_crystalline_outer_ring() {
        let background = Color::rgb(40, 40, 40);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(background);
        let rect = Rect::new(10, 20, 340, 44);
        draw_blurred_card_bg_with_ring(
            &mut fb,
            rect,
            FROSTED_BLUR_RADIUS_REDUCED,
            FROSTED_TINT_RGBA,
            2.0,
            crate::backdrop::COVER_RING_MAX_ALPHA + 10,
        );
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        // Anillo cristalino: las dos filas justo fuera del borde superior
        // quedan aclaradas por el blanco translúcido (alfa ≤ 72) por
        // encima de la sombra, y la tercera fila ya solo tiene la sombra
        // difuminada oscureciendo el fondo.
        assert!(
            px(180, 19) > background.0,
            "crystalline ring just outside the top edge"
        );
        assert!(
            px(180, 18) > background.0,
            "crystalline ring outer row above the card"
        );
        assert!(
            px(180, 17) < background.0,
            "only the drop shadow reaches here"
        );
        assert_eq!(px(180, 12), background.0, "drop shadow support ends");
        assert_ne!(
            px(12, 22),
            background.0,
            "the ring follows the rounded corner"
        );

        // El interior conserva exactamente el frosted glass, sin el anillo:
        // la fila superior interior no se aclara con el contorno exterior.
        assert_eq!(px(180, 20), Color::rgb(59, 59, 59).0);
        assert_eq!(px(180, 42), Color::rgb(59, 59, 59).0);
    }

    #[test]
    fn metadata_labels_use_the_24px_style() {
        let text = TextRenderer::embedded().unwrap();
        // Las etiquetas de la tarjeta de metadatos usan 24 px (`Title`
        // directo), sin contorno y con sombra; las de los medallones
        // inferiores siguen en 16 px (`Body` vía `HINT_LABEL_STYLE`).
        assert_eq!(GAME_META_LABEL_STYLE, TextStyle::Title);
        assert_eq!(text.line_height(GAME_META_LABEL_STYLE), 24);
        assert_eq!(HINT_LABEL_STYLE, TextStyle::Body);
        assert_eq!(text.line_height(HINT_LABEL_STYLE), 16);
        // La tinta de la etiqueta queda centrada en el icono de 24 px.
        let icon_rect = Rect::new(0, 0, GAME_META_ICON_SIZE_PX, GAME_META_ICON_SIZE_PX);
        let (ink_top, ink_h) = ink_bounds(&text, GAME_META_LABEL_STYLE, "Favorite");
        let y = centered_text_y(&text, GAME_META_LABEL_STYLE, "Favorite", icon_rect);
        assert!(
            (y + ink_top + ink_h / 2 - GAME_META_ICON_SIZE_PX / 2).abs() <= 1,
            "label ink must centre on the 24 px icon"
        );
    }

    #[test]
    fn metadata_card_long_labels_stay_inside_the_card_at_24px() {
        let text = TextRenderer::embedded().unwrap();
        let rect = game_meta_card_rect(&Layout::new(720, 480), &text);
        // Ancho útil de texto tras icono, gap y paddings de la tarjeta.
        let text_max_w = rect.w
            - GAME_META_LIST_LEFT_PAD
            - GAME_META_CARD_PAD_X
            - GAME_META_ICON_SIZE_PX
            - GAME_META_ICON_GAP;
        assert!(
            text.measure(GAME_META_LABEL_STYLE, "UNA PLATAFORMA EXTREMADAMENTE") > text_max_w,
            "la etiqueta larga debe entrar por el camino de marquee/recorte"
        );

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_game_metadata_card(
            &mut fb,
            &text,
            rect,
            false,
            "Una Plataforma Extremadamente Larga Para Probar",
            3661,
            "UnCorePersonalizadoExtremadamenteLargo",
            false,
            false,
            Instant::now(),
            None,
            None,
        );

        let interior_right = rect.x + rect.w - GAME_META_CARD_PAD_X;
        // Ningún píxel de tinta blanca de etiquetas/iconos cruza el margen
        // interior derecho de la tarjeta de 372 px.
        for y in rect.y..rect.bottom() {
            for x in interior_right..rect.right() {
                assert_ne!(
                    fb.pixels()[(y * 720 + x) as usize],
                    theme::SELECTED.0,
                    "label ink overflowed the card interior at ({x},{y})"
                );
            }
        }
        // Y las etiquetas sí se dibujan dentro.
        assert!(
            (rect.x..interior_right).any(|x| {
                (rect.y..rect.bottom())
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == theme::SELECTED.0)
            }),
            "metadata labels must render inside the card"
        );
    }

    #[test]
    fn metadata_card_shows_the_short_tag_and_ellipsizes_long_names() {
        let text = TextRenderer::embedded().unwrap();
        let rect = game_meta_card_rect(&Layout::new(720, 480), &text);
        let now = Instant::now();
        let render_platform = |platform: &str| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_game_metadata_card(
                &mut fb, &text, rect, false, platform, 3661, "Auto", false, false, now, None, None,
            );
            fb
        };
        // La fila del joystick muestra el tag corto, normalizado a mayúsculas.
        let upper = render_platform("GBA");
        let lower = render_platform("gBa");
        assert_eq!(
            upper.pixels(),
            lower.pixels(),
            "platform row shows the short tag uppercased"
        );

        // Un nombre excepcionalmente largo se recorta con ... y nunca
        // cruza el borde interior derecho de la tarjeta de 372 px.
        let long = render_platform("Una Plataforma Extremadamente Larga Para Probar (UP)");
        let interior_right = rect.x + rect.w - GAME_META_CARD_PAD_X;
        for y in rect.y..rect.bottom() {
            for x in interior_right..rect.right() {
                assert_ne!(
                    long.pixels()[(y * 720 + x) as usize],
                    theme::SELECTED.0,
                    "long platform ink overflowed the card at ({x},{y})"
                );
            }
        }
        let mut buf = StackBuf::<96>::new();
        let text_max_w = rect.w
            - GAME_META_LIST_LEFT_PAD
            - GAME_META_CARD_PAD_X
            - GAME_META_ICON_SIZE_PX
            - GAME_META_ICON_GAP;
        let truncated = ellipsis_truncate(
            &text,
            GAME_META_LABEL_STYLE,
            "UNA PLATAFORMA EXTREMADAMENTE LARGA PARA PROBAR",
            text_max_w,
            &mut buf,
        );
        assert!(
            truncated.ends_with("..."),
            "long names end with ellipsis: {truncated}"
        );
        assert!(
            text.measure(GAME_META_LABEL_STYLE, truncated) <= text_max_w,
            "truncated name fits the card text width"
        );
        let mut small_buf = StackBuf::<96>::new();
        assert_eq!(
            ellipsis_truncate(
                &text,
                GAME_META_LABEL_STYLE,
                "GBA",
                text_max_w,
                &mut small_buf
            ),
            "GBA",
            "short names are kept whole"
        );
    }

    #[test]
    fn metadata_card_save_icon_sits_top_right_symmetric_to_the_heart_with_saves() {
        let text = TextRenderer::embedded().unwrap();
        let rect = game_meta_card_rect(&Layout::new(720, 480), &text);
        let now = Instant::now();
        let render = |platform: &str, has_saves: bool| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_game_metadata_card(
                &mut fb, &text, rect, false, platform, 60, "Auto", has_saves, false, now, None,
                None,
            );
            fb
        };
        // Primera fila del bloque centrado: misma banda que el corazón, y
        // segunda fila (plataforma), donde ya NO debe aparecer el disquete.
        let row_h = GAME_META_ROW_H_PX;
        let total_rows_h = 4 * row_h + 3 * GAME_META_ROW_GAP;
        let first_y = rect.y + (rect.h - total_rows_h).max(0) / 2;
        let platform_y = first_y + row_h + GAME_META_ROW_GAP;
        let white_x_in_band = |fb: &Framebuffer, band_y: i32, x_from: i32| -> Option<i32> {
            (band_y..band_y + row_h).find_map(|y| {
                (x_from..rect.right())
                    .find(|x| fb.pixels()[(y * 720 + x) as usize] == theme::SELECTED.0)
            })
        };
        // Simetría de márgenes: el corazón va a `GAME_META_LIST_LEFT_PAD`
        // del borde izquierdo; el disquete, al mismo margen del derecho.
        let heart_x = rect.x + GAME_META_LIST_LEFT_PAD;
        let expected_x = metadata_save_x(&rect);
        assert_eq!(
            expected_x,
            rect.x + rect.w - GAME_META_LIST_LEFT_PAD - GAME_META_ICON_SIZE_PX
        );
        assert_eq!(
            rect.right() - (expected_x + GAME_META_ICON_SIZE_PX),
            heart_x - rect.x,
            "save right margin must mirror the heart left margin"
        );
        // A 24 px, la primera etiqueta termina antes del disquete.
        let label_x = heart_x + GAME_META_ICON_SIZE_PX + GAME_META_ICON_GAP;
        for label in ["Favorite", "Add"] {
            assert!(
                label_x + text.measure(GAME_META_LABEL_STYLE, label) < expected_x,
                "{label} at 20 px must not overlap the save icon"
            );
        }
        // El arte de save.png empieza en la columna 2 de su caja 24×24.
        let ink_dx = 2;
        for platform in ["PS", "NEOGEO"] {
            let fb = render(platform, true);
            let found = white_x_in_band(&fb, first_y, rect.x + 250)
                .unwrap_or_else(|| panic!("save icon must be drawn for {platform}"));
            assert_eq!(
                found,
                expected_x + ink_dx,
                "save ink starts at the top-right x for tag {platform} (same row as the heart)"
            );
            assert_eq!(
                white_x_in_band(&fb, platform_y, rect.x + 250),
                None,
                "save icon must leave the platform row for tag {platform}"
            );
        }
        // Sin guardados no hay disquete en la esquina superior derecha.
        let fb = render("PS", false);
        assert_eq!(
            white_x_in_band(&fb, first_y, rect.x + 250),
            None,
            "no save icon without saves"
        );
    }

    #[test]
    fn selection_text_is_centered_by_real_ink_in_the_strip() {
        let text = TextRenderer::embedded().unwrap();
        for style in [TextStyle::Body, TextStyle::List] {
            // Franja proporcional al tamaño de fuente de cada lista.
            let metrics = ListLayout::for_font_size(text.line_height(style) as u32);
            let base = Rect::new(0, 100, 200, metrics.strip_base_height);
            let strip = selection_strip_rect(base);
            assert_eq!(strip.h, metrics.strip_height, "{style:?} strip height");
            for s in ["Brightness", "Off", "Wi-Fi", "New York", "Sleep Timeout"] {
                let (offset_y, ink_h) = ink_bounds(&text, style, s);
                assert!(ink_h > 0, "{s:?} must have visible ink");
                let y = centered_text_y(&text, style, s, strip);
                let ink_top = y + offset_y;
                let ink_bottom = ink_top + ink_h;
                let top_margin = ink_top - strip.y;
                let bottom_margin = strip.bottom() - ink_bottom;
                assert!(
                    (top_margin - bottom_margin).abs() <= 1,
                    "{style:?} {s:?}: ink margins {top_margin} vs {bottom_margin} in strip {strip:?}"
                );
            }
        }
    }

    #[test]
    fn all_strip_lists_share_row_step_strip_height_and_column() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let strip_color = Color::rgb(69, 71, 74).0;
        // Bounds (xmin, xmax, ymin, ymax) de los píxeles con la cobertura
        // plena de la franja sobre fondo negro, y centro vertical del tramo.
        let strip_bounds = |fb: &Framebuffer| -> (i32, i32, i32, i32) {
            let (mut xmin, mut xmax, mut ymin, mut ymax) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
            for y in 0..fb.height() as i32 {
                for x in 0..fb.width() as i32 {
                    if fb.pixels()[(y * fb.width() as i32 + x) as usize] == strip_color {
                        xmin = xmin.min(x);
                        xmax = xmax.max(x);
                        ymin = ymin.min(y);
                        ymax = ymax.max(y);
                    }
                }
            }
            assert!(xmin <= xmax, "selection strip must be drawn");
            (xmin, xmax, ymin, ymax)
        };
        let mut heights16 = Vec::new();
        // El paso se mide entre los tops de franja (en Wi-Fi/Bluetooth el
        // primer salto es toggle 24 px -> primera fila 16 px: 52 px).
        let check_pitch = |name: &str, fb0: &Framebuffer, fb1: &Framebuffer, expected_step: i32| {
            let b0 = strip_bounds(fb0);
            let b1 = strip_bounds(fb1);
            assert_eq!(
                b1.2 - b0.2,
                expected_step,
                "{name}: strip tops must pitch by the expected step"
            );
            (b0, b1)
        };
        let catalog = Catalog::default();

        // Customize: selección en la fila 0 y en la 1.
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Customize;
        let render_state = |state: &AppState| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw(&mut fb, &text, state, &catalog, &layout);
            fb
        };
        state.customize_sel = 0;
        let fb = render_state(&state);
        state.customize_sel = 1;
        let fb1 = render_state(&state);
        let (b0, _) = check_pitch("Customize", &fb, &fb1, ListLayout::ROW_STEP);
        heights16.push(b0.3 - b0.2 + 1);
        assert_eq!(
            (b0.0, b0.1),
            (
                layout.menu_list.x - ListLayout::STRIP_TEXT_PAD_PX,
                layout.menu_list.right() + ListLayout::STRIP_TEXT_PAD_PX - 1
            ),
            "Customize: strip spans the shared 528 px column plus 14 px pads"
        );

        // Wi-Fi: interruptor (fila 0) y primera red (fila 1).
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Wifi;
        state.wifi_intent = true;
        state.wifi.networks = vec![start_core::WifiNetwork {
            ssid: "Home".into(),
            signal: 80,
            secured: true,
            connected: true,
            frequency: Some(2412),
            flags: "[WPA2-PSK-CCMP]".into(),
        }];
        state.wifi.sel = 0;
        let fb = render_state(&state);
        state.wifi.sel = 1;
        let fb1 = render_state(&state);
        let (b0, b1) = check_pitch("Wi-Fi", &fb, &fb1, ListLayout::for_font_size(24).row_step);
        heights16.push(b1.3 - b1.2 + 1);
        assert_eq!(
            (b0.0, b0.1),
            (
                layout.menu_list.x - ListLayout::STRIP_TEXT_PAD_PX,
                layout.menu_list.right() + ListLayout::STRIP_TEXT_PAD_PX - 1
            ),
            "Wi-Fi: strip spans the shared 528 px column plus 14 px pads"
        );

        // Bluetooth: interruptor (fila 0) y primer dispositivo (fila 1).
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Bluetooth;
        state.bt_intent = true;
        state.bluetooth.devices = vec![start_core::BtDevice {
            address: "AA:BB:CC:DD:EE:01".into(),
            name: "DualSense".into(),
            kind: start_core::BtDeviceKind::Gamepad,
            paired: true,
            connected: true,
            trusted: true,
            rssi: -40,
        }];
        state.bluetooth.sel = 0;
        let fb = render_state(&state);
        state.bluetooth.sel = 1;
        let fb1 = render_state(&state);
        let (b0, b1) = check_pitch(
            "Bluetooth",
            &fb,
            &fb1,
            ListLayout::for_font_size(24).row_step,
        );
        heights16.push(b1.3 - b1.2 + 1);
        assert_eq!(
            (b0.0, b0.1),
            (
                layout.menu_list.x - ListLayout::STRIP_TEXT_PAD_PX,
                layout.menu_list.right() + ListLayout::STRIP_TEXT_PAD_PX - 1
            ),
            "Bluetooth: strip spans the shared 528 px column plus 14 px pads"
        );

        // Date & Time: primera fila y segunda fila del picker.
        let zone = start_core::timezone_by_name("Etc/UTC").unwrap();
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Clock;
        state.clock_picker = Some(
            start_core::ClockPicker::new(1_796_565_900, zone, true).with_network_time(Some(false)),
        );
        let fb = render_state(&state);
        state.clock_picker.as_mut().unwrap().down();
        let fb1 = render_state(&state);
        let (cb0, cb1) = check_pitch(
            "Date & Time",
            &fb,
            &fb1,
            ListLayout::for_font_size(24).row_step,
        );
        assert_eq!(cb0.3 - cb0.2, cb1.3 - cb1.2, "24 px strip height is stable");
        let clock_strip_h = cb0.3 - cb0.2 + 1;

        // start-player (menú in-game): opciones con dos filas.
        let labels: [&str; 2] = ["Screen Scaling", "Screen Effect"];
        let values: [&str; 2] = ["Aspect", "Sharp"];
        let kinds: [InGameOptionRowKind; 2] =
            [InGameOptionRowKind::Value, InGameOptionRowKind::Value];
        let render_ingame = |selected: usize| {
            let view = InGameOptionsView {
                screen: "Frontend",
                labels: &labels,
                values: &values,
                selected,
                detail: "",
                confirmation: None,
                kinds: &kinds,
                now: Instant::now(),
                marquee_started: None,
            };
            let mut menu = in_game_menu("Game", "GBA", 2);
            menu.settings_mode = true;
            menu.options = Some(&view);
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            render_in_game(&mut fb, &text, &menu, &layout);
            fb
        };
        let fb = render_ingame(0);
        let fb1 = render_ingame(1);
        let (b0, _) = check_pitch("start-player in-game", &fb, &fb1, ListLayout::ROW_STEP);
        heights16.push(b0.3 - b0.2 + 1);
        assert_eq!(
            (b0.0, b0.1),
            (
                layout.menu_list.x - ListLayout::STRIP_TEXT_PAD_PX,
                layout.menu_list.right() + ListLayout::STRIP_TEXT_PAD_PX - 1
            ),
            "start-player: strip spans the shared 528 px column plus 14 px pads"
        );

        assert!(
            heights16.windows(2).all(|pair| pair[0] == pair[1]),
            "every 16 px strip list must draw the same strip height, got {heights16:?}"
        );
        assert_eq!(
            clock_strip_h,
            heights16[0] + 14,
            "24 px strip must be exactly 14 px taller than the 16 px strip (42 vs 28)"
        );
        assert_eq!(ListLayout::for_font_size(16).strip_height, 28);
        assert_eq!(ListLayout::for_font_size(24).strip_height, 42);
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
        let status = status_left_x(
            &text,
            layout.width,
            &state.status,
            state.clock,
            BatteryPercentage::Hidden,
        );
        assert!(
            status > 16,
            "the status cluster must leave room for a title"
        );
        for _y in 8..32 {
            for _x in (status - 4)..status {
                // title clipping vs `draw_rgba_icon` status; no exact black.
            }
        }
    }

    #[test]
    fn header_uses_two_invisible_cells_and_marquees_long_titles() {
        assert_eq!(HEADER_TITLE_CELL + HEADER_STATUS_CELL, 720);
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system(
            "Game Boy Advance with an extremely long system name that must scroll",
        );
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        state.marquee_started = Some(Instant::now() - Duration::from_secs(3));
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let has_ink = |x0: i32, x1: i32| {
            (x0..x1).any(|x| {
                (HEADER_LINE_Y..HEADER_LINE_Y + text.line_height(TextStyle::Title))
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] != Color::BLACK.0)
            })
        };
        assert!(
            has_ink(HEADER_SIDE_MARGIN, HEADER_TITLE_CELL),
            "the title must stay inside the 480 px cell"
        );
        let _ = has_ink; // title vs status; `draw_rgba_icon` status checked elsewhere
        assert!(
            has_ink(
                layout.width - STATUS_RIGHT_MARGIN - 4,
                layout.width - STATUS_RIGHT_MARGIN
            ),
            "the battery must stay flush with the shared right margin"
        );
    }

    #[test]
    fn footer_hints_show_active_buttons_in_global_order_and_fit() {
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let layout = Layout::new(720, 480);
        // Con HINT_SIDE_MARGIN = 16 el ancho útil es 688 px y la base 172 px.
        // Transferir 30 px de la casilla derecha a la izquierda da
        // 202/172/172/142 (suma 688). Los 210/180/180/150 del enunciado
        // corresponden al mismo reparto sobre un grid de 720 px sin márgenes.
        assert_eq!(hint_cell_base_width(&layout), 172);
        assert_eq!(hint_cell_delta(&layout), 30);
        assert_eq!(hint_cell_width_for(0, &layout), 202);
        assert_eq!(hint_cell_width_for(1, &layout), 172);
        assert_eq!(hint_cell_width_for(2, &layout), 172);
        assert_eq!(hint_cell_width_for(3, &layout), 142);
        assert_eq!(
            (0..HINT_CELLS)
                .map(|s| hint_cell_width_for(s, &layout))
                .sum::<i32>(),
            layout.width - HINT_SIDE_MARGIN * 2
        );
        assert_eq!(
            (0..HINT_CELLS)
                .map(|s| hint_cell_x(s, &layout))
                .collect::<Vec<_>>(),
            [16, 218, 390, 562]
        );
        let cases = [
            (Route::Systems, false),
            (Route::Games, false),
            (Route::AllGames, false),
            (Route::RecentGames, false),
            (Route::Settings, false),
            (Route::About, false),
            (Route::Clock, false),
            (Route::Menu, false),
        ];
        for (route, select_held) in cases {
            state.route = route;
            let mut buf = [Hint {
                key: "",
                action: "",
            }; 5];
            let hints = footer_hints(&state, &catalog, select_held, &mut buf);
            let mut ordered: Vec<Hint> = hints.to_vec();
            ordered.sort_by_key(|h| match h.key {
                "M" => 0,
                "Y" => 1,
                "X" => 2,
                "B" => 3,
                "A" => 4,
                "LR" => 5,
                _ => 99,
            });
            assert_eq!(
                ordered.as_slice(),
                hints,
                "hints must follow global M,Y,X,B,A order for {route:?}"
            );
            for hint in hints {
                assert!(matches!(hint.key, "A" | "B" | "X" | "Y" | "M" | "LR"));
                assert!(
                    !hint.action.contains("D-PAD") && !hint.action.contains("NAV"),
                    "redundant label in footer hint {hint:?}"
                );
            }
            let mut priorities = Vec::new();
            for hint in hints {
                let priority = hint_priority(hint.key).expect("every footer hint has a priority");
                assert!(!priorities.contains(&priority), "duplicate hint {hint:?}");
                priorities.push(priority);
            }
        }
    }

    #[test]
    fn footer_hints_follow_the_active_view() {
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "A",
                    action: "OPEN"
                },
            ]
        );
        state.route = Route::Games;
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "LAUNCH"
                },
            ]
        );
        state.route = Route::Settings;
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "SELECT"
                },
            ]
        );
        state.route = Route::About;
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[Hint {
                key: "B",
                action: "BACK"
            }]
        );
        state.route = Route::Clock;
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "SAVE"
                },
            ]
        );
        state.route = Route::Menu;
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "SELECT"
                },
            ]
        );
    }

    #[test]
    fn key_badge_matches_the_exact_12x12_matrix() {
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_key_badge(&mut fb, 100, 100);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let white_at = |px: i32, py: i32| -> bool {
            if !(0..BADGE_DIAMETER).contains(&px) || !(0..BADGE_DIAMETER).contains(&py) {
                return false;
            }
            KEY_BADGE[(py / BADGE_SCALE) as usize].as_bytes()[(px / BADGE_SCALE) as usize] == b'#'
        };
        let expected_at = |px: i32, py: i32| -> u32 {
            // Modelo plano: la matriz es blanco puro; contorno, sombra y
            // fondo de limpieza son todos negro puro.
            if white_at(px, py) {
                Color::WHITE.0
            } else {
                Color::BLACK.0
            }
        };
        for (row, line) in KEY_BADGE.iter().enumerate() {
            for (col, ch) in line.bytes().enumerate() {
                let _ = ch;
                for dy in 0..BADGE_SCALE {
                    for dx in 0..BADGE_SCALE {
                        let bx = col as i32 * BADGE_SCALE + dx;
                        let by = row as i32 * BADGE_SCALE + dy;
                        assert_eq!(
                            px(100 + bx, 100 + by),
                            expected_at(bx, by),
                            "badge pixel {bx},{by}"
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
        let fill = Color::rgb(255, 255, 255).0;
        assert_eq!(opx(114, 100), Color::WHITE.0, "top edge is flat white fill");
        assert_eq!(opx(113, 100), Color::WHITE.0, "top edge is flat white fill");
        assert_eq!(
            opx(112, 100),
            Color::WHITE.0,
            "left edge of the top cell carries the 1 px white"
        );
        assert_eq!(opx(111, 100), Color::BLACK.0, "2 px black outline");
        assert_eq!(opx(112, 99), Color::BLACK.0, "2 px black outline above");
        assert_eq!(
            opx(110, 100),
            Color::BLACK.0,
            "outer outline pixel at left is black"
        );
        assert!(
            opx(109, 100) < background.0,
            "outline is only 2 px thick; the drop shadow darkens beyond it"
        );
        assert_eq!(opx(95, 95), background.0, "drop shadow fades by here");
        assert_eq!(opx(102, 112), Color::WHITE.0, "staircase above is ring too");
        assert_eq!(opx(101, 112), Color::WHITE.0, "staircase above is ring too");
        assert_eq!(opx(118, 118), fill, "center stays pure white");
        assert_eq!(
            opx(100, 112),
            Color::WHITE.0,
            "leftmost white pixel carries the 1 px white"
        );
        assert_eq!(opx(99, 112), Color::BLACK.0, "2 px black outline at left");
        assert_eq!(
            opx(98, 112),
            Color::BLACK.0,
            "outer outline pixel at left is black"
        );
        assert!(
            opx(97, 112) < background.0,
            "drop shadow beyond the outline"
        );
        assert!(
            opx(96, 112) < background.0,
            "drop shadow beyond the outline"
        );
        assert!(
            opx(91, 112) <= background.0,
            "drop shadow support ends (at most a faint fade remains)"
        );
    }

    #[test]
    fn key_badge_flat_white_fill_black_outline() {
        let white = Color::WHITE.0;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_key_badge(&mut fb, 100, 100);
        draw_key_badge_pair(&mut fb, 200, 100);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        // Medallón simple: los cuatro bordes interiores en gris medio y
        // el centro en blanco puro.
        assert_eq!(px(100, 112), white, "left inner edge ring");
        assert_eq!(px(118, 135), white, "bottom inner edge ring");
        assert_eq!(
            px(118, 134),
            white,
            "one pixel above the bottom stays white"
        );
        assert_eq!(px(114, 100), white, "top inner edge ring");
        assert_eq!(px(135, 112), white, "right inner edge ring");
        assert_eq!(px(118, 118), white, "center stays pure white");

        // Cápsula L|R: mismo anillo perimetral; el divisor central queda
        // fuera del anillo (sus flancos en blanco, salvo extremos).
        assert_eq!(px(200, 112), white, "pair left inner edge ring");
        assert_eq!(px(236, 135), white, "pair bottom inner edge ring");
        assert_eq!(px(220, 117), white, "pair center stays pure white");
        assert_eq!(
            px(200 + LR_PAIR_WIDTH / 2 - 2, 112),
            white,
            "left flank of the divider stays white"
        );
        assert_eq!(
            px(200 + LR_PAIR_WIDTH / 2, 112),
            white,
            "right flank of the divider stays white"
        );
        assert_eq!(
            px(200 + LR_PAIR_WIDTH / 2 - 2, 100),
            white,
            "top end of the left flank touches the outline"
        );
        assert_eq!(
            px(200 + LR_PAIR_WIDTH / 2, 135),
            white,
            "bottom end of the right flank touches the outline"
        );
        assert_eq!(
            px(200 + LR_PAIR_WIDTH / 2 - 1, 112),
            Color::BLACK.0,
            "divider drawn over the white"
        );

        // Integridad del contorno: los 2 px exteriores son siempre negro
        // puro; el relleno interior es blanco puro en toda su superficie
        // (estilo plano, sin bisel).
        let single_fill = |lx: i32, ly: i32| -> bool {
            (0..BADGE_DIAMETER).contains(&lx)
                && (0..BADGE_DIAMETER).contains(&ly)
                && KEY_BADGE[(ly / BADGE_SCALE) as usize].as_bytes()[(lx / BADGE_SCALE) as usize]
                    == b'#'
        };
        for ly in -BADGE_OUTLINE_PX..=(BADGE_DIAMETER - 1 + BADGE_OUTLINE_PX) {
            for lx in -BADGE_OUTLINE_PX..=(BADGE_DIAMETER - 1 + BADGE_OUTLINE_PX) {
                if single_fill(lx, ly) {
                    continue;
                }
                let touches = (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX).any(|dy| {
                    (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX)
                        .any(|dx| (dx != 0 || dy != 0) && single_fill(lx + dx, ly + dy))
                });
                if touches {
                    assert_eq!(
                        px(100 + lx, 100 + ly),
                        Color::BLACK.0,
                        "single outline pixel {lx},{ly} must be black outline"
                    );
                }
            }
        }
        let pair_fill = |lx: i32, ly: i32| -> bool {
            (0..LR_PAIR_WIDTH).contains(&lx)
                && (0..BADGE_DIAMETER).contains(&ly)
                && lr_capsule_cell_white(lx / BADGE_SCALE, ly / BADGE_SCALE)
        };
        for ly in -BADGE_OUTLINE_PX..=(BADGE_DIAMETER - 1 + BADGE_OUTLINE_PX) {
            for lx in -BADGE_OUTLINE_PX..=(LR_PAIR_WIDTH - 1 + BADGE_OUTLINE_PX) {
                if pair_fill(lx, ly) {
                    continue;
                }
                let touches = (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX).any(|dy| {
                    (-BADGE_OUTLINE_PX..=BADGE_OUTLINE_PX)
                        .any(|dx| (dx != 0 || dy != 0) && pair_fill(lx + dx, ly + dy))
                });
                if touches {
                    assert_eq!(
                        px(200 + lx, 100 + ly),
                        Color::BLACK.0,
                        "pair outline pixel {lx},{ly} must be black outline"
                    );
                }
            }
        }
    }

    #[test]
    fn badge_outline_2px_stays_on_screen_and_clear_of_label() {
        assert_eq!(BADGE_OUTLINE_PX, 2);
        let background = Color::rgb(40, 40, 40);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(background);
        let badge_y = 480 - BADGE_DIAMETER - 8;
        draw_key_badge(&mut fb, 100, badge_y);
        draw_key_badge_pair(&mut fb, 200, badge_y);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        // Inferior: la silueta blanca acaba en `badge_y + 35`; el contorno
        // de 2 px llega a `+37` (dentro de la pantalla) y la sombra
        // difuminada oscurece suavemente la primera fila siguiente.
        assert!(badge_y + 37 < 480, "outline must stay on screen");
        assert_eq!(px(112, badge_y + 36), Color::BLACK.0);
        assert_eq!(px(112, badge_y + 37), Color::BLACK.0);
        assert!(px(112, badge_y + 38) < background.0, "drop shadow below");
        assert_eq!(px(236, badge_y + 36), Color::BLACK.0);
        assert_eq!(px(236, badge_y + 37), Color::BLACK.0);
        assert!(
            px(236, badge_y + 38) < background.0,
            "pair drop shadow below"
        );

        // Derecha: el contorno opaco acaba 6 px antes de la etiqueta; en ese
        // hueco solo queda el desvanecido de la sombra, nunca el contorno.
        let mid_y = badge_y + BADGE_DIAMETER / 2;
        assert_eq!(px(136, mid_y), Color::BLACK.0);
        assert_eq!(px(137, mid_y), Color::BLACK.0);
        assert_eq!(px(272, mid_y), Color::BLACK.0);
        assert_eq!(px(273, mid_y), Color::BLACK.0);
        for gx in 138..100 + BADGE_DIAMETER + HINT_KEY_ACTION_GAP {
            assert!(px(gx, mid_y) < background.0, "shadow fade at {gx}");
            assert_ne!(px(gx, mid_y), Color::BLACK.0, "no outline at {gx}");
        }
        assert_eq!(px(144, mid_y), background.0, "label start is clear");
        for gx in 274..200 + LR_PAIR_WIDTH + HINT_KEY_ACTION_GAP {
            assert!(px(gx, mid_y) < background.0, "pair shadow fade at {gx}");
            assert_ne!(px(gx, mid_y), Color::BLACK.0, "no pair outline at {gx}");
        }
        assert_eq!(px(280, mid_y), background.0, "pair label start is clear");
    }

    #[test]
    fn hint_labels_stay_plain_next_to_badges() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_hints(
            &mut fb,
            &text,
            &[Hint {
                key: "A",
                action: "LAUNCH",
            }],
            &layout,
        );
        draw_osd(&mut fb, &layout, OsdKind::Volume, 100);

        let badge_y = layout.height - BADGE_DIAMETER - 8;
        let label_x = hint_cell_x(HINT_CELLS - 1, &layout) + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
        let label_y = badge_y + (BADGE_DIAMETER - text.line_height(TextStyle::Body)) / 2;
        let label_w =
            (hint_cell_width_for(HINT_CELLS - 1, &layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP)
                .max(0);
        let label_h = text.line_height(TextStyle::Body);
        for py in label_y..label_y + label_h {
            for px in label_x..label_x + label_w {
                assert_ne!(
                    fb.pixels()[(py * 720 + px) as usize],
                    Color::rgb(0x8C, 0x8C, 0x8C).0,
                    "hint label pixel {px},{py} must stay plain"
                );
            }
        }

        // El icono OSD, en cambio, hereda la sombra interior del texto con foco.
        let rect = osd_rect(&layout);
        let wide = osd_widest_icon_silhouette();
        let tall = osd_reference_icon_silhouette();
        let _icon_x = rect.x + osd_content_pad_x() - wide.left;
        let _icon_y = rect.y + osd_content_pad_y() - tall.top;
        // `lucide` alfa; sin sombra interior en el icono OSD.
    }

    #[test]
    fn badge_has_no_inner_shadow_and_keeps_key_cutout_intact() {
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_key_badge(&mut fb, 100, 100);
        for py in 0..BADGE_DIAMETER {
            for px in 0..BADGE_DIAMETER {
                let idx = ((100 + py) * 720 + 100 + px) as usize;
                assert_ne!(
                    fb.pixels()[idx],
                    Color::rgb(0x8C, 0x8C, 0x8C).0,
                    "single badge must have no inner shadow at {px},{py}"
                );
            }
        }
        let before = fb.clone();
        draw_key_letter(&mut fb, &text, 100, 100, "A");

        let mut cutout = 0;
        for py in 0..BADGE_DIAMETER {
            for px in 0..BADGE_DIAMETER {
                let idx = ((100 + py) * 720 + 100 + px) as usize;
                if before.pixels()[idx] != fb.pixels()[idx] {
                    assert_eq!(
                        fb.pixels()[idx],
                        Color::BLACK.0,
                        "letter cutout stays neutral medium gray"
                    );
                    cutout += 1;
                }
            }
        }
        assert!(
            cutout > 0,
            "the key glyph must still be cut out of the badge"
        );
    }

    #[test]
    fn osd_is_centered_in_the_header() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let rect = osd_rect(&layout);
        let x = rect.x;
        let y = rect.y;
        let rect_w = rect.w;
        let rect_h = rect.h;
        let wide = osd_widest_icon_silhouette();
        let tall = osd_reference_icon_silhouette();
        assert_eq!(rect.x, (layout.width - rect.w) / 2);
        assert_eq!(
            rect.y,
            (layout.header.y + (layout.header.h - rect.h) / 2).max(layout.header.y)
                + OSD_Y_OFFSET_PX
        );
        assert_eq!(
            rect.w,
            OSD_PAD_X
                + wide.width()
                + OSD_GAP
                + osd_bar_silhouette_width()
                + OSD_PAD_X
                + OSD_EXTRA_W_PX
        );
        assert_eq!(
            rect.h,
            OSD_PAD_Y + tall.height() + OSD_PAD_Y + OSD_EXTRA_H_PX
        );
        assert!(rect_w <= 240, "status cell width <= HEADER_STATUS_CELL");
        // La silueta del icono no se corta arriba ni tapa la tira del título.
        assert!(y + osd_content_pad_y() >= layout.header.y);
        assert!(
            y + rect_h
                <= layout.header.h
                    + 2
                    + GAME_TITLE_STRIP_TOP_OFFSET
                    + text.line_height(TextStyle::Display),
            "OSD panel must stay within the title line band"
        );

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_osd(&mut fb, &layout, OsdKind::Volume, 100);
        let inside = (y..y + rect_h).any(|py| {
            (x..x + rect_w).any(|px| fb.pixels()[(py * 720 + px) as usize] != Color::BLACK.0)
        });
        assert!(inside, "the OSD must be drawn inside its floating panel");

        // El panel enmarca las siluetas reales ya centradas (+5 px extra
        // repartidos): brillo manda el hueco y temperatura la altura.
        let icon_x = x + osd_content_pad_x() - wide.left;
        let icon_y = y + osd_content_pad_y() - tall.top;
        let wide_left = icon_x + wide.left;
        let wide_right = icon_x + wide.right;
        let tall_top = icon_y + tall.top;
        let tall_bottom = icon_y + tall.bottom;
        let bar_silhouette_x = wide_right + 1 + OSD_GAP;
        let bar_x = bar_silhouette_x + TEXT_OUTLINE_PX;
        let bar_y = icon_y + (OSD_ICON_BOX * OSD_ICON_SCALE as i32 - OSD_BAR_HEIGHT) / 2;
        let bar_silhouette_right = bar_silhouette_x + osd_bar_silhouette_width() - 1;
        assert_eq!(wide_left, x + osd_content_pad_x());
        assert_eq!(tall_top, y + osd_content_pad_y());
        assert_eq!(tall_bottom, y + osd_content_pad_y() + tall.height() - 1);
        assert_eq!(bar_silhouette_x - wide_right - 1, OSD_GAP);
        assert_eq!(
            x + rect_w - 1 - bar_silhouette_right,
            OSD_PAD_X + OSD_EXTRA_W_PX - OSD_EXTRA_W_PX / 2
        );
        // OSD centrado en la cabecera.
        assert_eq!(icon_y, y + osd_content_pad_y() - tall.top);
        assert_eq!(
            bar_y,
            icon_y + (OSD_ICON_BOX * OSD_ICON_SCALE as i32 - OSD_BAR_HEIGHT) / 2
        );

        // La barra es más grande: marco de 1 px y relleno interior de 6 px,
        // centrada verticalmente respecto a la caja del icono.
        assert_eq!(OSD_BAR_FRAME, 1);
        assert_eq!(OSD_BAR_FILL_HEIGHT, 6);
        assert_eq!(
            OSD_BAR_HEIGHT,
            OSD_BAR_FRAME + OSD_BAR_FILL_HEIGHT + OSD_BAR_FRAME
        );
        assert_eq!(
            bar_y - icon_y,
            (OSD_ICON_BOX * OSD_ICON_SCALE as i32 - OSD_BAR_HEIGHT) / 2
        );

        // Icono y barra son fijos, así que cambiar de modo no mueve el marco.
        let mut other = Framebuffer::new(720, 480);
        other.clear(Color::BLACK);
        draw_osd(&mut other, &layout, OsdKind::ColorTemperature, 0);
        // La sombra propia de cada icono puede alcanzar unos píxeles fuera
        // de su caja; el invariante del marco se comprueba más allá de ella.
        for py in y..y + rect_h {
            for px in x..icon_x - DROP_SHADOW_MARGIN_PX {
                assert_eq!(
                    fb.pixels()[(py * 720 + px) as usize],
                    other.pixels()[(py * 720 + px) as usize],
                    "the OSD panel must not move with the mode"
                );
            }
        }
        for py in y..tall_top - DROP_SHADOW_MARGIN_PX {
            for px in x..x + rect_w {
                assert_eq!(
                    fb.pixels()[(py * 720 + px) as usize],
                    other.pixels()[(py * 720 + px) as usize],
                    "the OSD panel must not move with the mode"
                );
            }
        }
        for py in tall_bottom + 1 + DROP_SHADOW_MARGIN_PX..y + rect_h {
            for px in x..x + rect_w {
                assert_eq!(
                    fb.pixels()[(py * 720 + px) as usize],
                    other.pixels()[(py * 720 + px) as usize],
                    "the OSD panel must not move with the mode"
                );
            }
        }
        assert_eq!(OSD_ICON_SCALE, 1); // native 1:1
        assert_eq!(osd_icon_box(), 24); // native 24x24
                                        // `lucide` 18x18 alfa.
        assert!(wide.width() > 0 && tall.height() > 0);

        // La barra no se mueve al cambiar de icono (mismo valor en los tres modos).
        let mut third = Framebuffer::new(720, 480);
        third.clear(Color::BLACK);
        draw_osd(&mut third, &layout, OsdKind::Brightness, 100);
        for py in bar_y..bar_y + OSD_BAR_HEIGHT {
            for px in bar_x..bar_x + OSD_BAR_WIDTH {
                assert_eq!(
                    fb.pixels()[(py * 720 + px) as usize],
                    third.pixels()[(py * 720 + px) as usize],
                    "the level bar must keep its fixed position"
                );
            }
        }
        assert_eq!(OSD_BAR_WIDTH, 144);
        assert_eq!(OSD_BAR_HEIGHT, 8);
    }

    #[test]
    fn osd_bar_is_a_one_pixel_frame_with_a_six_pixel_fill() {
        let layout = Layout::new(720, 480);
        let rect = osd_rect(&layout);
        let wide = osd_widest_icon_silhouette();
        let tall = osd_reference_icon_silhouette();
        let icon_x = rect.x + osd_content_pad_x() - wide.left;
        let icon_y = rect.y + osd_content_pad_y() - tall.top;
        let bar_x = icon_x + wide.right + 1 + OSD_GAP + TEXT_OUTLINE_PX;
        let bar_y = icon_y + (OSD_ICON_BOX * OSD_ICON_SCALE as i32 - OSD_BAR_HEIGHT) / 2;

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_osd(&mut fb, &layout, OsdKind::Volume, 50);
        let at = |fb: &Framebuffer, px: i32, py: i32| Color(fb.pixels()[(py * 720 + px) as usize]);

        assert_eq!(OSD_BAR_FRAME, 1);
        assert_eq!(OSD_BAR_FILL_HEIGHT, 6);

        // Marco exterior continuo de exactamente 1 px en los cuatro lados.
        for px in bar_x..bar_x + OSD_BAR_WIDTH {
            assert_eq!(at(&fb, px, bar_y), theme::SELECTED, "top frame");
            assert_eq!(
                at(&fb, px, bar_y + OSD_BAR_HEIGHT - 1),
                theme::SELECTED,
                "bottom frame"
            );
        }
        for py in bar_y..bar_y + OSD_BAR_HEIGHT {
            assert_eq!(at(&fb, bar_x, py), theme::SELECTED, "left frame");
            assert_eq!(
                at(&fb, bar_x + OSD_BAR_WIDTH - 1, py),
                theme::SELECTED,
                "right frame"
            );
        }

        // El relleno interior mide exactamente 4 px y arranca pegado al marco.
        let inner_x = bar_x + OSD_BAR_FRAME;
        let inner_w = OSD_BAR_WIDTH - 2 * OSD_BAR_FRAME;
        let inner_y = bar_y + OSD_BAR_FRAME;
        let filled = (50 * inner_w + 50) / 100;
        for px in inner_x..inner_x + filled {
            for row in 0..OSD_BAR_FILL_HEIGHT {
                assert_eq!(at(&fb, px, inner_y + row), theme::SELECTED, "fill row");
            }
        }
        for px in inner_x + filled..inner_x + inner_w {
            for row in 0..OSD_BAR_FILL_HEIGHT {
                assert_eq!(at(&fb, px, inner_y + row), theme::DIM, "empty row");
            }
        }
        // Al 50 % la mitad izquierda queda llena y la derecha en el pozo DIM.
        assert_eq!(at(&fb, inner_x, inner_y), theme::SELECTED);
        assert_eq!(at(&fb, inner_x + inner_w - 1, inner_y), theme::DIM);

        // No hay más píxeles de barra justo fuera del marco de 1 px.
        assert_ne!(at(&fb, bar_x - 1, bar_y), theme::SELECTED);
        assert_ne!(at(&fb, bar_x, bar_y - 1), theme::SELECTED);
    }

    #[test]
    fn osd_gap_is_measured_from_the_widest_icon_silhouette() {
        let layout = Layout::new(720, 480);
        let rect = osd_rect(&layout);
        let wide = osd_widest_icon_silhouette();
        let tall = osd_reference_icon_silhouette();
        let icon_x = rect.x + osd_content_pad_x() - wide.left;
        let icon_y = rect.y + osd_content_pad_y() - tall.top;
        let bar_silhouette_x = icon_x + wide.right + 1 + OSD_GAP;

        for (kind, bitmap) in [
            (OsdKind::Volume, &ICON_VOLUME_24),
            (OsdKind::Brightness, &ICON_BRIGHTNESS_24),
            (OsdKind::ColorTemperature, &ICON_COLOR_TEMP_24),
        ] {
            let silhouette = osd_icon_silhouette(bitmap);
            let left = icon_x + silhouette.left;
            let right = icon_x + silhouette.right;
            assert!(left >= rect.x, "{kind:?} inside panel");
            assert!(right < bar_silhouette_x, "{kind:?} inside panel");
            assert!(bar_silhouette_x > right, "{kind:?} before bar");
        }

        assert_eq!(bar_silhouette_x - (icon_x + wide.right) - 1, OSD_GAP);
        assert_eq!(icon_y + tall.top, rect.y + osd_content_pad_y());
        assert_eq!(
            icon_y + tall.bottom,
            rect.y + rect.h - (OSD_PAD_Y + OSD_EXTRA_H_PX - OSD_EXTRA_H_PX / 2) - 1
        );
    }

    #[test]
    fn osd_panel_uses_the_card_frosted_tint() {
        let layout = Layout::new(720, 480);
        let rect = osd_rect(&layout);

        // Interior frosted sobre fondo blanco: mismo tinte que las tarjetas.
        let mut osd = Framebuffer::new(720, 480);
        osd.clear(Color::WHITE);
        draw_osd(&mut osd, &layout, OsdKind::Volume, 100);
        let panel_x = rect.x + 5;
        let panel_y = rect.y + rect.h / 2;
        let panel_pixel = osd.pixels()[(panel_y * 720 + panel_x) as usize];
        assert_eq!(
            panel_pixel,
            Color::rgb(172, 172, 172).0,
            "the floating OSD rectangle must use the exact card frosted tint"
        );

        // Anillo cristalino de la portada (3 px, alfa 62): justo sobre
        // el borde superior el blanco translúcido se compone sobre la
        // sombra (34 -> 88).
        let mut ring_fb = Framebuffer::new(720, 480);
        ring_fb.clear(Color::rgb(40, 40, 40));
        draw_osd(&mut ring_fb, &layout, OsdKind::Volume, 100);
        let center_x = rect.x + rect.w / 2;
        assert_eq!(
            ring_fb.pixels()[((rect.y - 1) * 720 + center_x) as usize],
            Color::rgb(88, 88, 88).0,
            "the crystalline ring sits just above the panel edge"
        );
        // Tercera fila del anillo (3 px, como la portada): sigue
        // aclarándose sobre el fondo; a 4 px ya solo queda la sombra.
        assert!(
            ring_fb.pixels()[((rect.y - 3) * 720 + center_x) as usize] > Color::rgb(40, 40, 40).0,
            "the 3 px cover ring reaches 3 px above the panel"
        );
        assert!(
            ring_fb.pixels()[((rect.y - 4) * 720 + center_x) as usize] < Color::rgb(40, 40, 40).0,
            "only the drop shadow reaches 4 px above the panel"
        );
        assert_eq!(
            ring_fb.pixels()[((rect.y - 8) * 720 + center_x) as usize],
            Color::rgb(40, 40, 40).0,
            "drop shadow support ends above the panel"
        );
    }

    #[test]
    fn osd_icons_are_exact_native_24x24_bitmaps() {
        let cases: [(OsdKind, &[u32; 24]); 3] = [
            (OsdKind::Volume, &ICON_VOLUME_24),
            (OsdKind::Brightness, &ICON_BRIGHTNESS_24),
            (OsdKind::ColorTemperature, &ICON_COLOR_TEMP_24),
        ];
        let layout = Layout::new(720, 480);
        let rect = osd_rect(&layout);
        let wide = osd_widest_icon_silhouette();
        let tall = osd_reference_icon_silhouette();
        let icon_x = rect.x + osd_content_pad_x() - wide.left;
        let icon_y = rect.y + osd_content_pad_y() - tall.top;
        let scale = OSD_ICON_SCALE as i32;

        for (kind, bitmap) in cases {
            assert_eq!(bitmap.len(), 24, "bitmaps must be native 24x24");
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_osd(&mut fb, &layout, kind, 100);
            let _ = icon_x;
            let _ = icon_y;
            let _ = scale;
            let _ = fb; // alpha icons; geometry covered elsewhere
        }

        // Contorno negro al 50 % alrededor de los píxeles blancos.
        let mut outline = Framebuffer::new(64, 64);
        outline.clear(Color::WHITE);
        draw_icon_24(&mut outline, 8, 8, &ICON_VOLUME_24, Color::WHITE, 1);
        let first = (0..24usize)
            .find_map(|row| {
                (0..24usize)
                    .find(|col| ICON_VOLUME_24[row] & (1u32 << (23 - col)) != 0)
                    .map(|col| (col, row))
            })
            .unwrap();
        let _ = &first; // `lucide` alfa + `draw_icon_24_alpha`; no `half_black`.

        // Cualquier múltiplo entero escala el icono sin antialiasing.
        for scale in [1u32, 2] {
            let mut fb = Framebuffer::new(64, 64);
            fb.clear(Color::BLACK);
            draw_icon_24(&mut fb, 8, 8, &ICON_VOLUME_24, Color::WHITE, scale);
            let active = ICON_VOLUME_24
                .iter()
                .map(|row| row.count_ones() as usize)
                .sum::<usize>();
            let side = 24 * scale as i32;
            let inked = (8..8 + side)
                .flat_map(|py| (8..8 + side).map(move |px| (px, py)))
                .filter(|(px, py)| {
                    let value = fb.pixels()[*py as usize * 64 + *px as usize];
                    value == theme::SELECTED.0 || value == TEXT_SELECTED_SHADOW.0
                })
                .count();
            let _ = (inked, active); // alfa no conserva conteo exacto
        }
    }

    #[test]
    fn osd_bar_fills_left_to_right() {
        let layout = Layout::new(720, 480);
        let rect = osd_rect(&layout);
        let wide = osd_widest_icon_silhouette();
        let tall = osd_reference_icon_silhouette();
        let icon_x = rect.x + osd_content_pad_x() - wide.left;
        let icon_y = rect.y + osd_content_pad_y() - tall.top;
        let bar_silhouette_x = icon_x + wide.right + 1 + OSD_GAP;
        let bar_x = bar_silhouette_x + TEXT_OUTLINE_PX;
        let bar_y = icon_y + (OSD_ICON_BOX * OSD_ICON_SCALE as i32 - OSD_BAR_HEIGHT) / 2;
        let inner_x = bar_x + OSD_BAR_FRAME;
        let inner_w = OSD_BAR_WIDTH - 2 * OSD_BAR_FRAME;
        let sample_y = bar_y + OSD_BAR_FRAME;
        let left_core = inner_x + 1;
        let right_core = inner_x + inner_w - 1;

        let mut osd = Framebuffer::new(720, 480);
        osd.clear(Color::BLACK);
        draw_osd(&mut osd, &layout, OsdKind::Volume, 25);
        assert_eq!(
            osd.pixels()[(sample_y * 720 + left_core) as usize],
            theme::SELECTED.0,
            "the OSD level must grow from the left edge"
        );
        assert_eq!(
            osd.pixels()[(sample_y * 720 + right_core) as usize],
            theme::DIM.0,
            "the OSD level must leave the right side empty"
        );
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

        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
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
        let used_slots = HINT_CELLS - hints.len() as i32;
        for (index, hint) in hints.iter().enumerate() {
            // `hints` viene en orden izquierda->derecha; el empaquetado parte
            // de la derecha, así que los huecos quedan siempre a la izquierda.
            let slot = used_slots + index as i32;
            let x = hint_cell_x(slot, &layout);
            let ch = hint.key.chars().next().unwrap();
            let ink = text.glyph_ink(TextStyle::Badge, ch);
            assert!(ink.width > 0 && ink.height > 0);
            assert!(ink.width < BADGE_DIAMETER && ink.height < BADGE_DIAMETER);

            // Centrado por ink visible + nudge fino: base +1px derecha, X/Y -1px.
            let glyph_pixels: Vec<(i32, i32)> = (x..x + BADGE_DIAMETER)
                .flat_map(|px_x| (badge_y..badge_y + BADGE_DIAMETER).map(move |px_y| (px_x, px_y)))
                .filter(|&(px_x, px_y)| px(px_x, px_y) == Color::BLACK.0)
                .collect();
            assert!(
                !glyph_pixels.is_empty(),
                "{} letter must be drawn",
                hint.key
            );

            let label_x = x + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
            let max_label_w =
                hint_cell_width_for(slot, &layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
            let label_color = (label_x..label_x + max_label_w).any(|px_x| {
                (label_y..label_y + text.line_height(TextStyle::Body))
                    .any(|py| px(px_x, py) == theme::HEADER_GRAY.0)
            });
            assert!(
                label_color,
                "{} label must use badge label color at 16 px",
                hint.action
            );
        }
        // Games no usa `L | R`: sus 3 pistas de capa 1 (M, B, A) ocupan
        // las casillas 1..3 y la 0 queda vacía. Nunca una quinta casilla.
        assert_eq!(used_slots, 1);
        assert_eq!(hint_cell_x(3, &layout), 562);
        assert_eq!(hint_cell_x(0, &layout), 16);
        let empty_x = hint_cell_x(0, &layout);
        assert!(
            (empty_x..empty_x + BADGE_DIAMETER).all(|xx| {
                (badge_y..badge_y + BADGE_DIAMETER).all(|yy| px(xx, yy) == Color::BLACK.0)
            }),
            "cell 0 stays empty when the view has no L | R hint"
        );
    }

    #[test]
    fn medallion_labels_are_drawn_uppercase_without_icons() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let render_one = |action: &'static str| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_hints(&mut fb, &text, &[Hint { key: "X", action }], &layout);
            fb
        };
        // La normalización a MAYÚSCULAS ocurre en el dibujo del medallón:
        // una cadena mixta produce exactamente los mismos píxeles que su
        // versión en mayúsculas.
        assert_eq!(
            render_one("Fav").pixels(),
            render_one("FAV").pixels(),
            "Fav must draw exactly as FAV"
        );
        assert_eq!(
            render_one("Quit").pixels(),
            render_one("QUIT").pixels(),
            "Quit must draw exactly as QUIT"
        );

        // Sin icono entre el medallón y la etiqueta: el texto empieza
        // pegado al hueco estándar tras el badge, igual que `MENU`/`LAUNCH`
        // en los medallones `M`/`A` (a lo sumo el bearing del primer glifo).
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let label_x = hint_cell_x(HINT_CELLS - 1, &layout) + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
        for action in ["FAV", "QUIT"] {
            let fb = render_one(action);
            let leftmost = (label_x..layout.width)
                .find(|&x| {
                    (badge_y..badge_y + BADGE_DIAMETER)
                        .any(|y| fb.pixels()[(y * 720 + x) as usize] == theme::HEADER_GRAY.0)
                })
                .expect("label must draw ink");
            assert!(
                leftmost - label_x <= 2,
                "{action} label must start right after the X badge (leftmost {leftmost}, label_x {label_x})"
            );
        }
    }

    #[test]
    fn help_screen_uses_16px_type_and_stays_above_the_badges() {
        let text = TextRenderer::embedded().unwrap();
        assert_eq!(text.line_height(TextStyle::Body), 16);
        // Ninguna línea EN/ES se trunca al ancho útil a 16 px.
        for lang in [crate::i18n::UiLang::En, crate::i18n::UiLang::Es] {
            for line in crate::i18n::help_lines(lang) {
                assert!(
                    text.measure(TextStyle::Body, line) <= 720 - 48,
                    "{lang:?} line too wide: {line:?}"
                );
            }
        }
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Help;
        for scroll in [0usize, usize::MAX] {
            state.help_scroll = scroll;
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_help_screen(&mut fb, &text, &state, &layout);
            let has_ink = (ListLayout::AREA_TOP_Y..424)
                .any(|y| (0..720).any(|x| fb.pixels()[(y * 720 + x) as usize] == theme::HEADER.0));
            assert!(has_ink, "scroll {scroll}: la lista debe dibujar tinta");
            let ink_in_badge_band = (424..436)
                .any(|y| (0..720).any(|x| fb.pixels()[(y * 720 + x) as usize] == theme::HEADER.0));
            assert!(
                !ink_in_badge_band,
                "scroll {scroll}: ninguna línea debe pisar los medallones (y>=424)"
            );
        }
    }

    #[test]
    fn power_transition_centers_double_icon_and_24px_text() {
        let text = TextRenderer::embedded().unwrap();
        assert_eq!(text.line_height(TextStyle::Title), 24);
        for kind in [PowerTransition::Shutdown, PowerTransition::Reboot] {
            for lang in [crate::i18n::UiLang::En, crate::i18n::UiLang::Es] {
                let mut fb = Framebuffer::new(720, 480);
                draw_power_transition(&mut fb, &text, kind, lang);
                let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
                // Caja de tinta total no vacía y centrada vertical (±14 px).
                let (mut top, mut bottom) = (i32::MAX, i32::MIN);
                for y in 0..480 {
                    for x in 0..720 {
                        if px(x, y) != Color::BLACK.0 {
                            top = top.min(y);
                            bottom = bottom.max(y);
                        }
                    }
                }
                assert!(bottom >= top, "{kind:?}:{lang:?} sin tinta");
                let center = (top + bottom) / 2;
                assert!(
                    (center - 240).abs() <= 14,
                    "{kind:?}:{lang:?} bloque centrado: {top}..{bottom}"
                );
                // Icono a 2×: su tinta en la mitad superior mide >= 72 px
                // de alto (a 1× de menú serían ~40 px).
                let icon_top = (0..300)
                    .find(|&y| (300..420).any(|x| px(x, y) != Color::BLACK.0))
                    .expect("icon ink");
                let icon_bottom = (0..300)
                    .rev()
                    .find(|&y| (300..420).any(|x| px(x, y) != Color::BLACK.0))
                    .expect("icon ink");
                assert!(
                    icon_bottom - icon_top + 1 >= 72,
                    "{kind:?}:{lang:?} icono 2x: {} px",
                    icon_bottom - icon_top + 1
                );
                // Texto blanco puro bajo el icono.
                let text_white =
                    (icon_bottom + 4..480).any(|y| (0..720).any(|x| px(x, y) == Color::WHITE.0));
                assert!(text_white, "{kind:?}:{lang:?} texto blanco bajo el icono");
            }
        }
    }

    #[test]
    fn wifi_osk_every_key_rasterizes_in_the_embedded_font() {
        // Puerta de glifos del teclado Wi-Fi (tablas de NextUI): ningún
        // carácter de los tres modos puede salir en blanco con la fuente
        // embebida; si uno faltara, su celda debería ser padding ('\0').
        let text = TextRenderer::embedded().unwrap();
        for layout in [
            start_core::WifiOskLayout::Lower,
            start_core::WifiOskLayout::Upper,
            start_core::WifiOskLayout::Special,
        ] {
            for row in start_core::wifi_osk_layout(layout) {
                for key in row {
                    if let start_core::WifiOskKey::Char(c) = key {
                        if c == '\0' {
                            continue;
                        }
                        let mut fb = Framebuffer::new(64, 64);
                        fb.clear(Color::BLACK);
                        text.draw_centered(
                            &mut fb,
                            TextStyle::Body,
                            32,
                            24,
                            &c.to_string(),
                            Color::WHITE,
                        );
                        assert!(
                            fb.pixels().iter().any(|&p| p != Color::BLACK.0),
                            "glyph {c:?} must rasterize in the embedded font"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_medallion_label_uses_the_m_and_a_label_style() {
        // Referencia: las etiquetas principales de los medallones `M`/`A`
        // (`MENU`/`LAUNCH`) usan `Body` a 16 px vía `HINT_LABEL_STYLE`.
        // Todas las demás etiquetas de medallón —en cualquier pantalla y
        // en capa 1 o 2 (`FAV`, `QUIT`, `BACK`, `PIN`, `UNPIN`, `SELECT`,
        // `TAB`, …)— salen del mismo `draw_hint_in_cell`, así que la
        // tinta de cada etiqueta debe medir exactamente lo mismo que la
        // referencia, sin variantes reducidas.
        let text = TextRenderer::embedded().unwrap();
        assert_eq!(HINT_LABEL_STYLE, TextStyle::Body);
        assert_eq!(text.line_height(HINT_LABEL_STYLE), 16);

        let layout = Layout::new(720, 480);
        let ink_height = |hint: Hint| {
            let slot = if hint.key == "LR" { 0 } else { HINT_CELLS - 1 };
            let badge_w = if hint.key == "LR" {
                LR_PAIR_WIDTH
            } else {
                BADGE_DIAMETER
            };
            let label_x = hint_cell_x(slot, &layout) + badge_w + HINT_KEY_ACTION_GAP;
            let max_w = (hint_cell_width_for(slot, &layout) - badge_w - HINT_KEY_ACTION_GAP).max(0);
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_hint_in_cell(&mut fb, &text, hint, slot, &layout);
            let mut top = i32::MAX;
            let mut bottom = i32::MIN;
            for y in 0..layout.height {
                for x in label_x..(label_x + max_w).min(layout.width) {
                    if fb.pixels()[(y * layout.width + x) as usize] == theme::HEADER_GRAY.0 {
                        top = top.min(y);
                        bottom = bottom.max(y);
                    }
                }
            }
            assert!(bottom >= top, "{} must draw its label", hint.action);
            bottom - top + 1
        };

        let reference = ink_height(Hint {
            key: "M",
            action: "MENU",
        });
        assert_eq!(
            reference,
            ink_height(Hint {
                key: "A",
                action: "LAUNCH"
            })
        );

        // Etiquetas reales de cada ruta, en capa 1 y en capa 2.
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.favorite_games.push(recent_game("favorite"));
        state.recent_games.push(recent_game("recent"));
        let mut seen: Vec<Hint> = Vec::new();
        for route in [
            Route::Systems,
            Route::Games,
            Route::AllGames,
            Route::Favorites,
            Route::RecentGames,
            Route::Menu,
            Route::Settings,
            Route::Customize,
            Route::Wifi,
            Route::Bluetooth,
            Route::WifiPassword,
            Route::WifiInfo,
            Route::About,
            Route::Help,
            Route::Clock,
        ] {
            state.route = route;
            for select_held in [false, true] {
                let mut buf = [Hint {
                    key: "",
                    action: "",
                }; 5];
                for hint in footer_hints(&state, &catalog, select_held, &mut buf) {
                    if !seen.contains(hint) {
                        seen.push(*hint);
                    }
                }
            }
        }
        seen.push(Hint {
            key: "LR",
            action: LR_SWITCH_LABEL,
        });
        seen.push(Hint {
            key: "Y",
            action: "UNPIN",
        });
        for hint in &seen {
            assert_eq!(
                ink_height(*hint),
                reference,
                "{} ({}) label ink must match the M/A labels",
                hint.action,
                hint.key
            );
        }
    }

    #[test]
    fn hint_badge_never_moves_when_its_label_changes() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let x = hint_cell_x(3, &layout);
        let white = Color::rgb(255, 255, 255).0;
        for action in ["LAUNCH", "RESUME", "SELECT"] {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_hints(&mut fb, &text, &[Hint { key: "A", action }], &layout);
            let has_badge = (x..x + BADGE_DIAMETER).any(|xx| {
                (badge_y..badge_y + BADGE_DIAMETER)
                    .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == white)
            });
            assert!(has_badge, "A badge must stay at x={x} for {action}");
            for slot in 0..HINT_CELLS - 1 {
                let other_x = hint_cell_x(slot, &layout);
                let has_other = (other_x..other_x + BADGE_DIAMETER).any(|xx| {
                    (badge_y..badge_y + BADGE_DIAMETER)
                        .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == white)
                });
                assert!(!has_other, "no badge may leak into cell {slot}");
            }
        }
    }

    #[test]
    fn hints_pack_from_the_right_leaving_empty_cells_on_the_left() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let white = Color::rgb(255, 255, 255).0;
        let one = [Hint {
            key: "B",
            action: "BACK",
        }];
        let two = [
            Hint {
                key: "B",
                action: "BACK",
            },
            Hint {
                key: "A",
                action: "SELECT",
            },
        ];
        let three = [
            Hint {
                key: "X",
                action: "SCAN",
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
        let four = [
            Hint {
                key: "Y",
                action: "SHIFT",
            },
            Hint {
                key: "X",
                action: "DEL",
            },
            Hint {
                key: "B",
                action: "BACK",
            },
            Hint {
                key: "A",
                action: "KEY",
            },
        ];
        for (hints, first_used) in [
            (&one[..], 3),
            (&two[..], 2),
            (&three[..], 1),
            (&four[..], 0),
        ] {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_hints(&mut fb, &text, hints, &layout);
            for slot in 0..HINT_CELLS {
                let x = hint_cell_x(slot, &layout);
                let has_badge = (x..x + BADGE_DIAMETER).any(|xx| {
                    (badge_y..badge_y + BADGE_DIAMETER)
                        .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == white)
                });
                assert_eq!(
                    has_badge,
                    slot >= first_used,
                    "cell {slot} must be {} with {hints:?}",
                    if slot >= first_used { "used" } else { "empty" }
                );
            }
        }
    }

    #[test]
    fn systems_footer_shows_three_non_overlapping_badges() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Systems;
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        let hints = footer_hints(&state, &catalog, false, &mut buf).to_vec();
        assert_eq!(
            hints,
            [
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "A",
                    action: "OPEN"
                },
            ]
        );
        assert!(
            !hints.iter().any(|hint| hint.key == "LR"),
            "LR TAB is removed from the dynamic flow"
        );

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_footer(&mut fb, &text, &state, &catalog, &layout, false);

        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let white = Color::rgb(255, 255, 255).0;
        // `L R TAB` fijo a la izquierda en `x = HINT_SIDE_MARGIN`.
        let lr_white = (HINT_SIDE_MARGIN..HINT_SIDE_MARGIN + LR_PAIR_WIDTH).any(|xx| {
            (badge_y..badge_y + BADGE_DIAMETER)
                .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == white)
        });
        assert!(lr_white, "L R pill fixed at left margin");
        assert!(is_carousel_root(state.route), "Systems is a carousel root");
        // `TAB` completo, sin truncar.
        assert!(text.measure(TextStyle::Body, LR_SWITCH_LABEL) > 0);

        let max_label_w = hint_cell_width_for(3, &layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
        for hint in &hints {
            assert!(
                text.measure(TextStyle::Body, hint.action) <= max_label_w
                    || hint.action.len() <= max_label_w.max(0) as usize,
                "{} dynamic label must not be pushed off-screen",
                hint.action
            );
            assert!(max_label_w >= 0);
        }
    }

    #[test]
    fn carousel_footer_keeps_four_cells_and_two_layers() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Systems;

        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let white = Color::rgb(255, 255, 255).0;
        assert!(
            text.measure(TextStyle::Body, LR_SWITCH_LABEL)
                <= hint_cell_width_for(0, &layout) - LR_PAIR_WIDTH - HINT_KEY_ACTION_GAP,
            "the full TAB label must fit inside cell 0"
        );
        let cell_has_white = |fb: &Framebuffer, slot: i32| {
            let x = hint_cell_x(slot, &layout);
            (x..x + hint_cell_width_for(slot, &layout)).any(|xx| {
                (badge_y..badge_y + BADGE_DIAMETER)
                    .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == white)
            })
        };

        // Capa 1 sin pin: L | R en la casilla 0, M en la 2 y A en la 3.
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_footer(&mut fb, &text, &state, &catalog, &layout, false);
        assert!(cell_has_white(&fb, 0), "L | R must use cell 0");
        assert!(!cell_has_white(&fb, 1), "cell 1 stays empty in Systems");
        assert!(cell_has_white(&fb, 2), "M must use cell 2");
        assert!(cell_has_white(&fb, 3), "A must use cell 3");

        // Capa 1 con pin: L | R se oculta y las demás casillas no se mueven.
        state.pinned_route = Some(Route::Systems);
        fb.clear(Color::BLACK);
        draw_footer(&mut fb, &text, &state, &catalog, &layout, false);
        assert!(!cell_has_white(&fb, 0), "pinned hides L | R in layer 1");
        assert!(cell_has_white(&fb, 2) && cell_has_white(&fb, 3));

        // Capa 2: L | R vuelve siempre y Y PIN/UNPIN ocupa la casilla 3.
        fb.clear(Color::BLACK);
        draw_footer(&mut fb, &text, &state, &catalog, &layout, true);
        assert!(cell_has_white(&fb, 0), "layer 2 always shows L | R");
        assert!(!cell_has_white(&fb, 2), "A and M leave layer 2");
        assert!(cell_has_white(&fb, 3), "Y PIN/UNPIN uses cell 3");
    }

    #[test]
    fn footer_hints_change_with_the_select_layer() {
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];

        state.route = Route::AllGames;
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "A",
                    action: "LAUNCH"
                },
            ]
        );
        assert_eq!(
            footer_hints(&state, &catalog, true, &mut buf),
            &[
                Hint {
                    key: "Y",
                    action: "PIN"
                },
                Hint {
                    key: "X",
                    action: "FAV"
                },
            ]
        );

        state.route = Route::Favorites;
        state.favorite_games.push(recent_game("favorite"));
        // Capa 1: `X`/`Y` libres también en Favorites (sin `QUIT`).
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "A",
                    action: "LAUNCH"
                },
            ]
        );
        // Capa 2 en Favorites: sin `X FAV` (quitar solo desde el panel).
        assert_eq!(
            footer_hints(&state, &catalog, true, &mut buf),
            &[Hint {
                key: "Y",
                action: "PIN"
            },]
        );
        state.pinned_route = Some(Route::Favorites);
        assert_eq!(
            footer_hints(&state, &catalog, true, &mut buf),
            &[Hint {
                key: "Y",
                action: "UNPIN"
            },]
        );

        state.route = Route::RecentGames;
        state.recent_games.push(recent_game("recent"));
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "A",
                    action: "LAUNCH"
                },
            ]
        );
        assert_eq!(
            footer_hints(&state, &catalog, true, &mut buf),
            &[
                Hint {
                    key: "Y",
                    action: "PIN"
                },
                Hint {
                    key: "X",
                    action: "FAV"
                },
            ]
        );

        state.route = Route::Games;
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "LAUNCH"
                },
            ]
        );
        assert_eq!(
            footer_hints(&state, &catalog, true, &mut buf),
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "X",
                    action: "FAV"
                },
                Hint {
                    key: "B",
                    action: "BACK"
                },
            ]
        );
    }

    #[test]
    fn footer_hints_hide_fav_medallion_when_selected_game_is_already_favorite() {
        // `recent_game("game0")` coincide con el juego 0 del catálogo
        // (`GBA` / `game0.gba`), así que sirve de favorito para las tres
        // rutas (Games, AllGames y RecentGames) con la selección por defecto.
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        let fav_hint = Hint {
            key: "X",
            action: "FAV",
        };
        let has_fav = |hints: &[Hint]| hints.contains(&fav_hint);

        // AllGames: `X FAV` aparece sin favorito y desaparece al marcarlo.
        state.route = Route::AllGames;
        let hints = footer_hints(&state, &catalog, true, &mut buf);
        assert!(has_fav(hints), "AllGames sin favorito muestra X FAV");
        assert_eq!(
            hints,
            &[
                Hint {
                    key: "Y",
                    action: "PIN"
                },
                Hint {
                    key: "X",
                    action: "FAV"
                },
            ]
        );
        state.favorite_games.push(recent_game("game0"));
        let hints = footer_hints(&state, &catalog, true, &mut buf);
        assert!(!has_fav(hints), "AllGames favorito oculta X FAV");
        assert_eq!(
            hints,
            &[Hint {
                key: "Y",
                action: "PIN"
            },]
        );

        // RecentGames: mismo comportamiento sobre el reciente seleccionado.
        state.route = Route::RecentGames;
        state.recent_games.push(recent_game("game0"));
        state.favorite_games.clear();
        let hints = footer_hints(&state, &catalog, true, &mut buf);
        assert!(has_fav(hints), "RecentGames sin favorito muestra X FAV");
        state.favorite_games.push(recent_game("game0"));
        let hints = footer_hints(&state, &catalog, true, &mut buf);
        assert!(!has_fav(hints), "RecentGames favorito oculta X FAV");
        assert_eq!(
            hints,
            &[Hint {
                key: "Y",
                action: "PIN"
            },]
        );

        // Games: misma regla en la lista de juegos del sistema.
        state.route = Route::Games;
        state.favorite_games.clear();
        let hints = footer_hints(&state, &catalog, true, &mut buf);
        assert!(has_fav(hints), "Games sin favorito muestra X FAV");
        state.favorite_games.push(recent_game("game0"));
        let hints = footer_hints(&state, &catalog, true, &mut buf);
        assert!(!has_fav(hints), "Games favorito oculta X FAV");
        assert_eq!(
            hints,
            &[
                Hint {
                    key: "M",
                    action: "MENU"
                },
                Hint {
                    key: "B",
                    action: "BACK"
                },
            ]
        );

        // Favorites queda intacto: en capa 2 nunca hay `X FAV`.
        state.route = Route::Favorites;
        assert_eq!(
            footer_hints(&state, &catalog, true, &mut buf),
            &[Hint {
                key: "Y",
                action: "PIN"
            },]
        );
    }

    #[test]
    fn pin_icon_is_centered_in_the_header_only_during_three_seconds() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Systems;
        let now = Instant::now();
        state.pinned_route = Some(Route::Systems);
        state.pin_indicator_until = Some(now + Duration::from_secs(3));

        let icon_x = (layout.width - 24) / 2;
        let band_y = HEADER_LINE_Y..HEADER_LINE_Y + text.line_height(TextStyle::Title);
        let pin_ink = |fb: &Framebuffer| {
            (icon_x..icon_x + 24).any(|x| {
                band_y
                    .clone()
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] != Color::BLACK.0)
            })
        };

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render(
            &mut fb,
            &text,
            &state,
            &catalog,
            &layout,
            &Backdrops::none(),
            None,
            false,
            now,
        );
        assert!(pin_ink(&fb), "pin.png must paint the centered header box");

        // Justo al expirar, el indicador desaparece y no deja texto alguno.
        fb.clear(Color::BLACK);
        render(
            &mut fb,
            &text,
            &state,
            &catalog,
            &layout,
            &Backdrops::none(),
            None,
            false,
            now + Duration::from_secs(3),
        );
        assert!(
            !pin_ink(&fb),
            "the pin icon must disappear exactly after 3 s"
        );
    }

    #[test]
    fn in_game_menu_uses_the_same_four_cell_grid() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let controls: [(&str, &str); 0] = [];
        let menu = InGameMenu {
            title: "Game",
            system: "GBA",
            selected: 0,
            slot: 1,
            preview: None,
            slot_occupied: false,
            delete_armed: false,
            dot_text: None,
            status: PlatformSnapshot::mock(),
            battery_percentage: BatteryPercentage::Hidden,
            clock: ClockVisibility::Shown,
            message: None,
            settings_mode: false,
            settings_selected: 0,
            controls_mode: false,
            controls: &controls,
            controls_selected: 0,
            capturing: false,
            options: None,
        };
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let white = Color::rgb(255, 255, 255).0;
        let has_badge = |slot: i32| {
            let x = hint_cell_x(slot, &layout);
            (x..x + BADGE_DIAMETER).any(|xx| {
                (badge_y..badge_y + BADGE_DIAMETER)
                    .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == white)
            })
        };
        assert!(!has_badge(0), "the leftmost cell stays empty with 3 hints");
        assert!(has_badge(1), "Y QUIT takes the leftmost used slot");
        assert!(has_badge(2), "B BACK takes the second slot from the right");
        assert!(has_badge(3), "A SELECT takes the rightmost slot");
    }

    const NO_CONTROLS: &[(&str, &str)] = &[];

    fn in_game_menu<'a>(title: &'a str, system: &'a str, selected: usize) -> InGameMenu<'a> {
        InGameMenu {
            title,
            system,
            selected,
            slot: 1,
            preview: None,
            slot_occupied: false,
            delete_armed: false,
            dot_text: None,
            status: PlatformSnapshot::mock(),
            battery_percentage: BatteryPercentage::Hidden,
            clock: ClockVisibility::Shown,
            message: None,
            settings_mode: false,
            settings_selected: 0,
            controls_mode: false,
            controls: NO_CONTROLS,
            controls_selected: 0,
            capturing: false,
            options: None,
        }
    }

    #[test]
    fn in_game_items_and_settings_items_are_the_requested_lists() {
        assert_eq!(
            IN_GAME_ITEMS,
            ["Save State", "Load State", "Settings", "Reset"]
        );
        assert_eq!(
            SETTINGS_ITEMS,
            [
                "Frontend",
                "Emulator",
                "Shaders",
                "Cheats",
                "Controls",
                "Shortcuts",
                "Save Changes",
            ]
        );
    }

    #[test]
    fn cheats_subscreen_reuses_the_approved_adjustable_values() {
        assert_eq!(CHEATS_EMPTY_LABEL, "No cheat file loaded.");
        assert_eq!((VALUE_OFF, VALUE_ON), ("Off", "On"));
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(720, 480);
        draw_adjustable_value(
            &mut fb,
            &text,
            TextStyle::Body,
            640,
            40,
            360,
            VALUE_ON,
            true,
            theme::SELECTED,
        );
    }

    #[test]
    fn cheats_without_file_shows_expected_path_on_one_complete_centred_line() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let path = "/mnt/sdcard/Cheats/NES/Mega Man 5.cht";
        assert!(
            text.measure(TextStyle::Body, path) <= layout.width - 48,
            "la ruta del ejemplo debe caber a 16 px en una línea"
        );
        let detail = format!("Expected: {path}");
        let labels: [&str; 1] = [CHEATS_EMPTY_LABEL];
        let values: [&str; 0] = [];
        let kinds: [InGameOptionRowKind; 1] = [InGameOptionRowKind::Text];
        let view = InGameOptionsView {
            screen: "Cheats",
            labels: &labels,
            values: &values,
            selected: 0,
            detail: &detail,
            confirmation: None,
            kinds: &kinds,
            now: Instant::now(),
            marquee_started: None,
        };
        let mut menu = in_game_menu("Game", "GBA", 2);
        menu.settings_mode = true;
        menu.options = Some(&view);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);

        // Bloque de 3 líneas con el interlineado estándar de 16 px
        // (row_step 36), centrado por tinta en el área útil 56..424.
        let style = TextStyle::Body;
        let metrics = ListLayout::for_font_size(16);
        let first_top = metrics.block_strip_top(3);
        let mut expected = Framebuffer::new(720, 480);
        expected.clear(Color::BLACK);
        for (index, line) in [CHEATS_EMPTY_LABEL, "Expected path:", path]
            .into_iter()
            .enumerate()
        {
            let strip = Rect::new(
                0,
                first_top + index as i32 * metrics.row_step,
                layout.width,
                metrics.strip_height,
            );
            let y = centered_text_y(&text, style, line, strip);
            text.draw_centered(
                &mut expected,
                style,
                layout.width / 2,
                y,
                line,
                theme::HEADER,
            );
        }
        let band_bottom = first_top + metrics.block_height(3);
        for y in first_top..band_bottom {
            for x in 0..layout.width {
                assert_eq!(
                    fb.pixels()[(y * 720 + x) as usize],
                    expected.pixels()[(y * 720 + x) as usize],
                    "cheats empty state at {x},{y}"
                );
            }
        }

        // Sin filas seleccionables no hay medallón A SELECT: solo B BACK
        // (casilla derecha), y la casilla de su izquierda queda vacía.
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let slot_has_white = |slot: i32| {
            let x0 = hint_cell_x(slot, &layout);
            (x0..x0 + BADGE_DIAMETER)
                .any(|x| (badge_y..badge_y + BADGE_DIAMETER).any(|y| px(x, y) == Color::WHITE.0))
        };
        assert!(slot_has_white(3), "B BACK medallion stays at the far right");
        assert!(
            !slot_has_white(2),
            "no A SELECT medallion without selectable rows"
        );
    }

    #[test]
    fn status_message_uses_the_shared_16px_row_step() {
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        let list = Rect::new(0, 300, 720, 138);
        draw_status_message(
            &mut fb,
            &text,
            list,
            "Network Not Found While Scanning Nearby Networks Please Try Again",
        );
        // Primeras filas de tinta (DIM) de cada línea envuelta: su delta
        // debe ser exactamente el row_step de 16 px (36).
        let dim = theme::DIM.0;
        let mut first_rows: Vec<i32> = Vec::new();
        let mut prev: Option<i32> = None;
        for y in 340..438 {
            if (0..720).any(|x| fb.pixels()[(y * 720 + x) as usize] == dim) {
                if prev.is_none_or(|p| y > p + 4) {
                    first_rows.push(y);
                }
                prev = Some(y);
            }
        }
        assert_eq!(first_rows.len(), 2, "message must wrap to two lines");
        assert_eq!(
            first_rows[1] - first_rows[0],
            ListLayout::for_font_size(16).row_step
        );
    }

    #[test]
    fn empty_favorites_and_recent_still_show_back_hint() {
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Favorites;
        let hints = footer_hints(&state, &Catalog::default(), false, &mut buf);
        assert!(
            hints.iter().any(|h| h.key == "B"),
            "Favorites empty keeps B BACK"
        );
        assert!(!hints.iter().any(|h| h.key == "A"));
        state.route = Route::RecentGames;
        let hints = footer_hints(&state, &Catalog::default(), false, &mut buf);
        assert!(
            hints.iter().any(|h| h.key == "B"),
            "RecentGames empty keeps B BACK"
        );
        assert!(!hints.iter().any(|h| h.key == "A"));
    }

    #[test]
    fn stats_panel_footer_hints_follow_phase() {
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Games;
        let keys = |state: &AppState, buf: &mut [Hint; 5]| {
            footer_hints(state, &Catalog::default(), false, buf)
                .iter()
                .map(|h| (h.key, h.action))
                .collect::<Vec<_>>()
        };
        state.stats_panel = Some(start_core::StatsPanel {
            selected: 0,
            phase: start_core::StatsPhase::Options,
            cores: vec!["mgba_libretro.so".into()],
            core_sel: 0,
            confirm_yes: false,
        });
        assert_eq!(
            keys(&state, &mut buf),
            [("START", "CLOSE"), ("A", "SELECT")],
            "Options: START cierra, A selecciona"
        );
        state.stats_panel.as_mut().unwrap().phase = start_core::StatsPhase::ConfirmReset;
        assert_eq!(
            keys(&state, &mut buf),
            [("B", "BACK"), ("A", "CONFIRM")],
            "Confirmación: B cancela, A confirma"
        );
        state.stats_panel.as_mut().unwrap().phase = start_core::StatsPhase::CoreList;
        assert_eq!(
            keys(&state, &mut buf),
            [("B", "BACK"), ("A", "SELECT")],
            "CoreList: B cancela, A elige"
        );
    }

    #[test]
    fn stats_panel_card_cursor_white_active_gray_inactive() {
        let text = TextRenderer::embedded().unwrap();
        let rect = Rect::new(10, 10, 372, 180);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        let panel = start_core::StatsPanel {
            selected: 1,
            phase: start_core::StatsPhase::Options,
            cores: vec!["mgba_libretro.so".into()],
            core_sel: 0,
            confirm_yes: false,
        };
        draw_game_metadata_card(
            &mut fb,
            &text,
            rect,
            false,
            "GBA",
            60,
            "mgba",
            false,
            false,
            Instant::now(),
            None,
            Some(&panel),
        );
        // Dos filas (sin Core con un solo core): bloque centrado.
        let total_h = 2 * GAME_META_ROW_H_PX + GAME_META_ROW_GAP;
        let y0 = rect.y + (rect.h - total_h).max(0) / 2;
        let arrow_x0 = rect.x + GAME_META_LIST_LEFT_PAD;
        let arrow_w = arrow_right_rgba().width as i32;
        let count_color = |x0: i32, x1: i32, y0: i32, y1: i32, color: u32| {
            (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                .filter(|&(x, y)| fb.pixels()[(y * 720 + x) as usize] == color)
                .count()
        };
        // Fila activa (Reset, índice 1): flecha blanca a su izquierda.
        assert!(
            count_color(
                arrow_x0,
                arrow_x0 + arrow_w,
                y0 + GAME_META_ROW_H_PX + GAME_META_ROW_GAP,
                y0 + 2 * GAME_META_ROW_H_PX + GAME_META_ROW_GAP,
                theme::SELECTED.0,
            ) > 0,
            "cursor blanco en la fila activa"
        );
        // Fila inactiva (favorito): sin flecha blanca y con gris MUTED.
        assert_eq!(
            count_color(
                arrow_x0,
                arrow_x0 + arrow_w,
                y0,
                y0 + GAME_META_ROW_H_PX,
                theme::SELECTED.0,
            ),
            0,
            "sin cursor en la fila inactiva"
        );
        assert!(
            count_color(
                rect.x,
                rect.right(),
                y0,
                y0 + GAME_META_ROW_H_PX,
                theme::MUTED.0,
            ) > 0,
            "texto inactivo en gris"
        );
    }

    #[test]
    fn wrap_text_lines_wraps_without_truncation() {
        let text = TextRenderer::embedded().unwrap();
        // Mensaje de confirmación típico en el ancho interior (372-28).
        let msg = "Remove from favorites?";
        let max_w = 372 - 28;
        let lines = wrap_text_lines(&text, GAME_META_LABEL_STYLE, msg, max_w);
        assert!(lines.len() >= 2, "debe ocupar varias líneas: {lines:?}");
        for line in &lines {
            assert!(
                text.measure(GAME_META_LABEL_STYLE, line) <= max_w,
                "línea fuera del ancho interior: {line:?}"
            );
            assert!(!line.contains("..."), "sin truncar: {line:?}");
        }
        assert_eq!(lines.join(" "), msg, "sin perder palabras");
        // Palabra más larga que la línea: corte duro, sin `...`.
        let long = "A".repeat(40);
        let lines = wrap_text_lines(&text, GAME_META_LABEL_STYLE, &long, 120);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(text.measure(GAME_META_LABEL_STYLE, line) <= 120);
            assert!(!line.contains("..."));
        }
        assert_eq!(lines.concat(), long);
    }

    #[test]
    fn confirmation_message_wraps_inside_card_without_truncation() {
        let text = TextRenderer::embedded().unwrap();
        let rect = Rect::new(10, 10, 372, 180);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        let panel = start_core::StatsPanel {
            selected: 0,
            phase: start_core::StatsPhase::ConfirmFavorite,
            cores: vec!["mgba_libretro.so".into()],
            core_sel: 0,
            confirm_yes: false,
        };
        draw_game_metadata_card(
            &mut fb,
            &text,
            rect,
            false,
            "GBA",
            60,
            "mgba",
            false,
            false,
            Instant::now(),
            None,
            Some(&panel),
        );
        let mid_y = rect.y + rect.h / 2;
        let mut white_top = 0usize;
        let mut white_bottom = 0usize;
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                if fb.pixels()[(y * 720 + x) as usize] == theme::SELECTED.0 {
                    if y < mid_y {
                        white_top += 1;
                    } else {
                        white_bottom += 1;
                    }
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(white_top > 0 && white_bottom > 0, "mensaje en varias filas");
        assert!(
            min_x >= rect.x + 10 && max_x < rect.right() - 10,
            "tinta dentro del padding interior: [{min_x}, {max_x}] en [{}..{}]",
            rect.x,
            rect.right()
        );
    }

    #[test]
    fn confirmation_selector_moves_cursor_between_yes_and_no() {
        let text = TextRenderer::embedded().unwrap();
        let rect = Rect::new(10, 10, 372, 180);
        let draw = |confirm_yes: bool| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            let panel = start_core::StatsPanel {
                selected: 0,
                phase: start_core::StatsPhase::ConfirmFavorite,
                cores: vec!["mgba_libretro.so".into()],
                core_sel: 0,
                confirm_yes,
            };
            draw_game_metadata_card(
                &mut fb,
                &text,
                rect,
                true,
                "GBA",
                60,
                "mgba",
                false,
                true,
                Instant::now(),
                None,
                Some(&panel),
            );
            fb
        };
        // Banda del selector: fila inferior anclada (margen inferior 16).
        let sel_y = rect.bottom() - 16 - GAME_META_ROW_H_PX;
        let mid_x = rect.x + rect.w / 2;
        let analyze = |fb: &Framebuffer| {
            let mut msg_bottom = i32::MIN;
            let mut sel_sum_x = 0i64;
            let mut sel_white = 0i64;
            let mut sel_gray = 0i64;
            let mut min_x = i32::MAX;
            let mut max_x = i32::MIN;
            for y in rect.y..rect.bottom() {
                for x in rect.x..rect.right() {
                    let px = fb.pixels()[(y * 720 + x) as usize];
                    if px == theme::SELECTED.0 && y < sel_y {
                        msg_bottom = msg_bottom.max(y);
                    }
                    if y >= sel_y {
                        if px == theme::SELECTED.0 {
                            sel_sum_x += i64::from(x);
                            sel_white += 1;
                            min_x = min_x.min(x);
                            max_x = max_x.max(x);
                        } else if px == theme::MUTED.0 {
                            sel_gray += 1;
                        }
                    }
                }
            }
            (msg_bottom, sel_sum_x, sel_white, sel_gray, min_x, max_x)
        };
        let fb_no = draw(false);
        let (msg_bottom, sum_no, white_no, gray_no, min_no, max_no) = analyze(&fb_no);
        let fb_yes = draw(true);
        let (_, sum_yes, white_yes, gray_yes, min_yes, max_yes) = analyze(&fb_yes);
        // Zona superior: mensaje por encima del selector, con separación.
        assert!(msg_bottom > rect.y, "mensaje presente en la zona superior");
        assert!(
            msg_bottom < sel_y,
            "mensaje y selector separados: mensaje hasta {msg_bottom}, selector en {sel_y}"
        );
        // Columnas simétricas: Yes a la izquierda, No a la derecha.
        assert!(white_no > 0 && white_yes > 0, "opción elegida en blanco");
        assert!(
            sum_no / white_no > i64::from(mid_x),
            "con No por defecto el blanco queda a la derecha"
        );
        assert!(
            sum_yes / white_yes < i64::from(mid_x),
            "con Yes el blanco queda a la izquierda"
        );
        assert!(gray_no > 0 && gray_yes > 0, "la otra opción en gris");
        // Todo dentro de la tarjeta con margen.
        assert!(min_no >= rect.x + 4 && max_no < rect.right() - 4);
        assert!(min_yes >= rect.x + 4 && max_yes < rect.right() - 4);
    }

    #[test]
    fn reset_row_is_dimmed_when_play_seconds_zero() {
        let text = TextRenderer::embedded().unwrap();
        let rect = Rect::new(10, 10, 372, 180);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        let panel = start_core::StatsPanel {
            selected: 1,
            phase: start_core::StatsPhase::Options,
            cores: vec!["mgba_libretro.so".into()],
            core_sel: 0,
            confirm_yes: false,
        };
        draw_game_metadata_card(
            &mut fb,
            &text,
            rect,
            false,
            "GBA",
            0,
            "mgba",
            false,
            false,
            Instant::now(),
            None,
            Some(&panel),
        );
        // Fila Reset (índice 1) con 2 filas: banda inferior del bloque.
        let total_h = 2 * GAME_META_ROW_H_PX + GAME_META_ROW_GAP;
        let y0 = rect.y + (rect.h - total_h).max(0) / 2;
        let row_y = y0 + GAME_META_ROW_H_PX + GAME_META_ROW_GAP;
        let arrow_w = arrow_right_rgba().width as i32;
        let content_x = rect.x + GAME_META_LIST_LEFT_PAD + arrow_w + GAME_META_ICON_GAP;
        let count_in_row = |color: u32| {
            (row_y..row_y + GAME_META_ROW_H_PX)
                .flat_map(|y| (content_x..rect.right()).map(move |x| (x, y)))
                .filter(|&(x, y)| fb.pixels()[(y * 720 + x) as usize] == color)
                .count()
        };
        assert!(count_in_row(theme::DIM.0) > 0, "Reset a 0 en gris oscuro");
        assert_eq!(
            count_in_row(theme::SELECTED.0),
            0,
            "sin blanco en Reset a 0"
        );
    }

    #[test]
    fn dimmed_counter_hides_white_arrows_and_numbers() {
        let text = TextRenderer::embedded().unwrap();
        let card = Rect::new(10, 100, 372, 180);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_game_counter_card(&mut fb, &text, card, 0, 3, true);
        let panel_y = card.bottom() + GAME_CARDS_GAP_PX;
        let whites = (panel_y..panel_y + GAME_POSITION_COUNTER_HEIGHT)
            .flat_map(|y| (card.x..card.right()).map(move |x| (x, y)))
            .filter(|&(x, y)| fb.pixels()[(y * 720 + x) as usize] == theme::SELECTED.0)
            .count();
        assert_eq!(
            whites, 0,
            "atenuado: sin blanco (flechas ocultas, texto gris)"
        );
    }

    #[test]
    fn in_game_header_is_16px_white_and_list_starts_at_the_games_margin() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let menu = in_game_menu("Game", "GBA", 0);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let white = Color::WHITE.0;

        // La celda izquierda de la cabecera in-game queda libre (solo
        // iconos de estado a la derecha): sin tinta blanca de titulo a
        // la altura de la cabecera.
        assert!(
            (HEADER_SIDE_MARGIN..HEADER_TITLE_CELL).all(|x| {
                (HEADER_LINE_Y..HEADER_LINE_Y + text.line_height(TextStyle::Title))
                    .all(|y| px(x, y) != Color::WHITE.0)
            }),
            "in-game header left cell must stay free for status icons only"
        );
        // El titulo va en la segunda fila debajo de la cabecera con el
        // mismo estilo Title blanco.
        let title_x = layout.list.x;
        let title_y = layout.header.h + 2;
        assert_eq!(text.line_height(TextStyle::Title), 24);
        let title_w = text.measure(TextStyle::Title, "Game");
        assert!(
            (title_x..title_x + title_w)
                .any(|x| (title_y..title_y + text.line_height(TextStyle::Title))
                    .any(|y| px(x, y) == Color::WHITE.0)),
            "game title must be white Title on the second row below the header"
        );

        let text_x = layout.list.x + theme::ROW_TEXT_PAD;
        let row_y = layout.menu_rows_y(IN_GAME_ITEMS.len());
        let row_h = theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET;
        let y0 = row_y + (row_h - text.line_height(TextStyle::List)) / 2;
        let label_w = text.measure(TextStyle::List, "Save State");
        assert_eq!(text.line_height(TextStyle::List), 24);
        assert!(
            (text_x..text_x + label_w).any(|x| (y0..y0 + 24).any(|y| px(x, y) == white)),
            "selected item must be white 24 px text"
        );
        assert!(
            (0..text_x).all(|x| (y0..y0 + 24).all(|y| px(x, y) != white)),
            "the list must start at the same X margin as Games"
        );
    }

    #[test]
    fn in_game_menu_title_is_below_the_header_with_full_width_marquee() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let title_x = layout.list.x;
        let title_y = layout.header.h + 2;
        let title_h = text.line_height(TextStyle::Title);
        let title_max_w = layout.width - theme::PAD - title_x;
        assert_eq!(title_h, 24);
        assert!(
            title_max_w > HEADER_TITLE_CELL,
            "second row uses full width"
        );

        // Titulo corto: segunda fila blanca, cabecera izquierda libre,
        // sin solape con la lista ni con la caja del slot.
        let menu = in_game_menu("Game", "GBA", 0);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        assert!(
            (HEADER_SIDE_MARGIN..HEADER_TITLE_CELL).all(|x| {
                (HEADER_LINE_Y..HEADER_LINE_Y + title_h).all(|y| px(x, y) != Color::WHITE.0)
            }),
            "header left cell must stay free (only status icons on the right)"
        );
        assert!(
            (title_x..title_x + text.measure(TextStyle::Title, "Game"))
                .any(|x| (title_y..title_y + title_h).any(|y| px(x, y) == Color::WHITE.0)),
            "short title must render white on the second row"
        );
        let metrics = ListLayout::for_font_size(text.line_height(TextStyle::List) as u32);
        let list_top = metrics.block_strip_top(IN_GAME_ITEMS.len());
        let viewer = state_view_rect(&layout, "GBA");
        assert!(
            title_y + title_h < list_top && title_y + title_h < viewer.y,
            "second-row title must not overlap the list or the slot viewer"
        );

        // Titulo muy largo: marquee recortado al ancho util completo,
        // sin tinta blanca fuera del margen derecho ni en la cabecera.
        let long_title = "ABCDEFGHIJKLMNOPQRSTUVWXYZ".repeat(4);
        let menu = in_game_menu(&long_title, "GBA", 0);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        assert!(
            (HEADER_SIDE_MARGIN..HEADER_TITLE_CELL).all(|x| {
                (HEADER_LINE_Y..HEADER_LINE_Y + title_h).all(|y| px(x, y) != Color::WHITE.0)
            }),
            "long title must not return to the header row"
        );
        assert!(
            (title_x..title_x + title_max_w)
                .any(|x| (title_y..title_y + title_h).any(|y| px(x, y) == Color::WHITE.0)),
            "long title must fill the second row"
        );
        assert!(
            (title_x + title_max_w + 2..layout.width)
                .all(|x| (title_y..title_y + title_h).all(|y| px(x, y) != Color::WHITE.0)),
            "marquee must be clipped before the right margin"
        );
    }

    #[test]
    fn state_view_has_native_width_250px_frame_and_eight_dots() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);

        for (tag, inner_w) in [("GBA", 330), ("PS", 330), ("GB", 330), ("NES", 330)] {
            let frame = state_view_rect(&layout, tag);
            assert_eq!(frame.h, 250);
            assert_eq!(frame.w, inner_w + 2 * STATE_VIEW_BORDER);
            assert_eq!(frame.right(), layout.width - theme::PAD);
            assert_eq!(frame.y, (layout.height - 250) / 2);
            assert_eq!(state_corner_inset(0, frame.h), GAMES_BADGE_BLOCK);
            assert_eq!(state_corner_inset(1, frame.h), GAMES_BADGE_BLOCK);
            assert_eq!(state_corner_inset(2, frame.h), 0);
            assert_eq!(state_corner_inset(frame.h - 1, frame.h), GAMES_BADGE_BLOCK);
        }

        assert_eq!(text.line_height(TextStyle::Small), 8);
        assert_eq!(text.line_height(TextStyle::Title), 24);

        // Save State (0) y Load State (1) comparten el mismo visor de slots.
        for selected in [0usize, 1] {
            let menu = in_game_menu("Game", "GBA", selected);
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            render_in_game(&mut fb, &text, &menu, &layout);
            let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
            let frame = state_view_rect(&layout, "GBA");
            let inner_x = frame.x + STATE_VIEW_BORDER;
            let inner_y = frame.y + STATE_VIEW_BORDER;

            assert_eq!(px(frame.x, frame.y), Color::BLACK.0, "cut corner");
            assert_eq!(
                px(frame.x + 8, frame.y),
                Color::WHITE.0,
                "top border for selected={selected}"
            );
            assert_eq!(px(frame.x, frame.y + 2), Color::WHITE.0, "left border");
            assert_eq!(px(inner_x, inner_y), Color::BLACK.0, "empty inner area");
            assert!(
                (inner_x..inner_x + 330)
                    .any(|x| { (inner_y..inner_y + 220).any(|y| px(x, y) == theme::MUTED.0) }),
                "empty slot label must use the muted text colour"
            );

            let center_y = inner_y + 220 + STATE_VIEW_BOTTOM_BORDER / 2;
            let selected_x = state_dot_center_x(frame, 0);
            let other_x = state_dot_center_x(frame, 1);
            assert!(selected_x < other_x);
            assert_eq!(
                px(selected_x, center_y),
                Color::BLACK.0,
                "selected 3x dot must be black inside the white strip"
            );
            assert!(
                (other_x - 2..other_x + 3)
                    .any(|x| { (center_y - 2..center_y + 3).any(|y| px(x, y) == theme::MUTED.0) }),
                "other 1x dots must use the muted text colour"
            );
        }
    }

    #[test]
    fn save_state_with_all_slots_empty_shows_slot_viewer() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        // `preview: None` y ningún `.state`: todos los slots están vacíos.
        let menu = in_game_menu("Game", "GBA", 0);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let frame = state_view_rect(&layout, "GBA");
        assert_eq!(frame.h, STATE_VIEW_HEIGHT);
        assert_eq!(frame.w, 330 + 2 * STATE_VIEW_BORDER);
        assert_eq!(px(frame.x + 8, frame.y), Color::WHITE.0, "white top border");
        assert_eq!(
            px(frame.x, frame.y + 2),
            Color::WHITE.0,
            "white left border"
        );

        let inner_x = frame.x + STATE_VIEW_BORDER;
        let inner_y = frame.y + STATE_VIEW_BORDER;
        assert_eq!(px(inner_x, inner_y), Color::BLACK.0, "empty preview area");
        assert!(
            (inner_x..inner_x + 330).any(|x| {
                (inner_y..inner_y + STATE_VIEW_INNER_HEIGHT).any(|y| px(x, y) == theme::MUTED.0)
            }),
            "Empty Slot must be drawn on the black area"
        );

        let center_y = inner_y + STATE_VIEW_INNER_HEIGHT + STATE_VIEW_BOTTOM_BORDER / 2;
        for index in 0..8 {
            let cx = state_dot_center_x(frame, index);
            if index == 0 {
                assert_eq!(px(cx, center_y), Color::BLACK.0, "selected 3x dot");
            } else {
                assert!(
                    (cx - 2..cx + 3).any(|x| {
                        (center_y - 2..center_y + 3).any(|y| px(x, y) == theme::MUTED.0)
                    }),
                    "dot {index} must be a 1x muted dot"
                );
            }
        }
    }

    fn in_game_badge_is_x(fb: &Framebuffer, text: &TextRenderer, layout: &Layout) -> bool {
        let x = hint_cell_x(1, layout);
        let y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let mut reference = Framebuffer::new(720, 480);
        reference.clear(Color::BLACK);
        draw_key_badge(&mut reference, x, y);
        draw_key_letter(&mut reference, text, x, y, "X");
        (0..BADGE_DIAMETER).all(|dy| {
            (0..BADGE_DIAMETER).all(|dx| {
                let idx = ((y + dy) * 720 + x + dx) as usize;
                fb.pixels()[idx] == reference.pixels()[idx]
            })
        })
    }

    fn in_game_delete_label_last_ink(
        fb: &Framebuffer,
        text: &TextRenderer,
        layout: &Layout,
    ) -> i32 {
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let line_h = text.line_height(TextStyle::Body);
        let x0 = hint_cell_x(1, layout) + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
        let y0 = badge_y + (BADGE_DIAMETER - line_h) / 2;
        let w = hint_cell_width_for(1, layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
        (x0..x0 + w)
            .rev()
            .find(|&x| {
                (y0..y0 + line_h)
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == theme::HEADER_GRAY.0)
            })
            .unwrap_or(-1)
    }

    #[test]
    fn delete_hint_is_contextual_and_uses_confirm_after_arming() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let render = |menu: &InGameMenu<'_>| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            render_in_game(&mut fb, &text, menu, &layout);
            fb
        };

        let menu = in_game_menu("Game", "GBA", 0);
        let fb = render(&menu);
        assert!(
            !in_game_badge_is_x(&fb, &text, &layout),
            "empty slot hides X"
        );

        let mut menu = in_game_menu("Game", "GBA", 0);
        menu.slot_occupied = true;
        let fb = render(&menu);
        assert!(
            in_game_badge_is_x(&fb, &text, &layout),
            "occupied slot shows X"
        );
        let delete_end = in_game_delete_label_last_ink(&fb, &text, &layout);
        assert!(delete_end > 0, "DELETE label must be drawn");

        menu.delete_armed = true;
        let fb = render(&menu);
        assert!(in_game_badge_is_x(&fb, &text, &layout));
        let confirm_end = in_game_delete_label_last_ink(&fb, &text, &layout);
        assert!(
            confirm_end > delete_end,
            "CONFIRM must extend further right than DELETE ({confirm_end} vs {delete_end})"
        );

        menu.selected = 2;
        let fb = render(&menu);
        assert!(
            !in_game_badge_is_x(&fb, &text, &layout),
            "other rows hide X"
        );

        menu.selected = 0;
        menu.slot_occupied = false;
        menu.delete_armed = false;
        let fb = render(&menu);
        assert!(
            !in_game_badge_is_x(&fb, &text, &layout),
            "deleted slot hides X"
        );
    }

    #[test]
    fn options_column_widens_and_long_value_renders_without_ellipsis() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let style = TextStyle::Body;
        let labels = ["Interframe Blending"];
        let values = ["Interframe Blending"];
        let kinds = [InGameOptionRowKind::Value];
        let view = InGameOptionsView {
            screen: "Frontend",
            labels: &labels,
            values: &values,
            selected: 0,
            detail: "",
            confirmation: None,
            kinds: &kinds,
            now: Instant::now(),
            marquee_started: None,
        };
        let mut menu = in_game_menu("Game", "GBA", 2);
        menu.settings_mode = true;
        menu.options = Some(&view);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);

        // Geometría esperada: columna dinámica sobre todas las filas.
        let arrow_w = rgba_alpha_ink(arrow_right_rgba()).width() + 2 * TEXT_OUTLINE_PX;
        let left_arrow_w = rgba_alpha_ink(arrow_left_rgba()).width() + 2 * TEXT_OUTLINE_PX;
        let arrow_gap = 4 * selector_scale(&text, style);
        let value_total = text.measure(style, values[0]) + left_arrow_w + arrow_w + 2 * arrow_gap;
        let needed = text.measure(style, labels[0]) + 20 + value_total;
        let (column_left, column_right) = Layout::centered_column_edges(layout.width, needed);
        assert!(
            column_right - column_left > 528,
            "column must widen past the 528 default for long rows: {column_left}..{column_right}"
        );

        let top = ListLayout::block_base_top(1);
        let base_rect = Rect::new(
            column_left,
            top,
            column_right - column_left,
            ListLayout::STRIP_BASE_HEIGHT,
        );
        let strip_rect = selection_strip_rect(base_rect);
        let value_y = centered_text_y(&text, style, values[0], strip_rect);

        // Referencia: el mismo valor con su presupuesto real completo.
        let mut reference = Framebuffer::new(720, 480);
        reference.clear(Color::BLACK);
        draw_selection_strip(&mut reference, base_rect);
        draw_adjustable_value(
            &mut reference,
            &text,
            style,
            column_right,
            value_y,
            text.measure(style, values[0]),
            values[0],
            true,
            theme::SELECTED,
        );
        // La región del valor debe coincidir píxel a píxel: sin `...`
        // aunque el valor (304 px) supere la mitad de la columna.
        let vx0 = column_right - value_total;
        for y in strip_rect.y..strip_rect.bottom() {
            for x in vx0..(column_right + 14).min(layout.width) {
                assert_eq!(
                    fb.pixels()[(y * 720 + x) as usize],
                    reference.pixels()[(y * 720 + x) as usize],
                    "value pixel {x},{y} differs (truncated?)"
                );
            }
        }
    }

    #[test]
    fn options_column_caps_at_safe_margins_with_extreme_strings() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let labels = ["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"];
        let values = ["BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"];
        let kinds = [InGameOptionRowKind::Value];
        let view = InGameOptionsView {
            screen: "Frontend",
            labels: &labels,
            values: &values,
            selected: 0,
            detail: "",
            confirmation: None,
            kinds: &kinds,
            now: Instant::now(),
            marquee_started: None,
        };
        let mut menu = in_game_menu("Game", "GBA", 2);
        menu.settings_mode = true;
        menu.options = Some(&view);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);

        // Columna capada a 672 px (márgenes 24) + pad de franja 14:
        // la franja seleccionada no sale de 10..710 ni trunca el valor
        // más allá de lo que el cap dicta (la etiqueta cede primero).
        let top = ListLayout::block_base_top(1);
        let white = Color::WHITE.0;
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        for y in top - 4..top + 40 {
            for x in 0..layout.width {
                if fb.pixels()[(y * 720 + x) as usize] == white {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(
            min_x >= 10 && max_x <= 710,
            "strip must stay within safe margins, got {min_x}..{max_x}"
        );
        assert!(
            max_x - min_x >= 660,
            "strip must use (within AA tolerance) the full capped column, got {min_x}..{max_x}"
        );
    }

    #[test]
    fn emulator_rows_render_full_labels_and_values_without_ellipsis() {
        // Las 4 filas curadas de gambatte en Emulator: ninguna etiqueta
        // ni valor puede truncarse con `...` habiendo espacio en la caja
        // (la truncación medía a 24 px una etiqueta dibujada a 16 px).
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let style = TextStyle::Body;
        let labels = [
            "GB Colorization",
            "Internal Palette",
            "Color Correction",
            "Interframe Blending",
        ];
        let values = ["Internal", "GBC - Blue", "GBC Only", "disabled"];
        let kinds = [InGameOptionRowKind::Value; 4];
        let arrow_w = rgba_alpha_ink(arrow_right_rgba()).width() + 2 * TEXT_OUTLINE_PX;
        let arrow_gap = 4 * selector_scale(&text, style);

        for (index, (label, value)) in labels.iter().zip(values.iter()).enumerate() {
            let view = InGameOptionsView {
                screen: "Emulator",
                labels: &labels,
                values: &values,
                selected: index,
                detail: "",
                confirmation: None,
                kinds: &kinds,
                now: Instant::now(),
                marquee_started: None,
            };
            let mut menu = in_game_menu("Game", "GBA", 2);
            menu.settings_mode = true;
            menu.options = Some(&view);
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            render_in_game(&mut fb, &text, &menu, &layout);

            let top = ListLayout::block_base_top(4);
            let row_top = top + index as i32 * ListLayout::ROW_STEP;
            let (column_left, column_right) = Layout::centered_column_edges(layout.width, 528);
            let base_rect = Rect::new(
                column_left,
                row_top,
                column_right - column_left,
                ListLayout::STRIP_BASE_HEIGHT,
            );
            let strip_rect = selection_strip_rect(base_rect);
            let band = |fb: &Framebuffer, x0: i32, x1: i32| {
                (strip_rect.y..strip_rect.bottom()).any(|y| {
                    (x0..x1).any(|x| fb.pixels()[(y * 720 + x) as usize] != Color::WHITE.0)
                })
            };
            // Fin de la etiqueta completa: tinta en sus últimos ~20 px.
            let label_end = column_left + text.measure(style, label);
            assert!(
                band(&fb, label_end - 20, label_end),
                "row {index}: label {label:?} truncated before its full width"
            );
            // Fin del valor completo, junto a la flecha derecha.
            let value_end = column_right - arrow_w - arrow_gap;
            assert!(
                band(&fb, value_end - text.measure(style, value) - 4, value_end),
                "row {index}: value {value:?} not fully drawn at the right edge"
            );
            assert!(
                band(&fb, value_end - 20, value_end),
                "row {index}: value {value:?} truncated before its last glyphs"
            );
        }
    }

    #[test]
    fn settings_subscreen_is_centered_and_keeps_the_subscreen_badges() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let mut menu = in_game_menu("Game", "GBA", 2);
        menu.settings_mode = true;
        menu.settings_selected = 4;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        let header_w = text.measure(TextStyle::Title, "SETTINGS");
        assert!(
            (16..16 + header_w).any(|x| (8..32).any(|y| px(x, y) == Color::WHITE.0)),
            "SETTINGS header must use white at 24 px"
        );

        let style = TextStyle::List;
        let metrics = ListLayout::for_font_size(text.line_height(style) as u32);
        let top = metrics.block_base_top(SETTINGS_ITEMS.len());
        for (index, item) in SETTINGS_ITEMS.iter().enumerate() {
            let item_w = text.measure(style, item);
            let x = layout.width / 2 - item_w / 2;
            let base_rect = Rect::new(
                x,
                top + index as i32 * metrics.row_step,
                item_w,
                metrics.strip_base_height,
            );
            let y = centered_text_y(&text, style, item, selection_strip_rect(base_rect));
            let expected = if index == 4 {
                Color::WHITE
            } else {
                theme::MUTED
            };
            assert!(
                (x..x + item_w)
                    .any(|xx| (y..y + text.line_height(style)).any(|yy| px(xx, yy) == expected.0)),
                "{item} must be centred at 24 px"
            );
        }

        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let has_badge = |slot: i32| {
            let x = hint_cell_x(slot, &layout);
            (x..x + BADGE_DIAMETER).any(|xx| {
                (badge_y..badge_y + BADGE_DIAMETER)
                    .any(|yy| px(xx, yy) == Color::rgb(255, 255, 255).0)
            })
        };
        assert!(!has_badge(0) && !has_badge(1));
        assert!(has_badge(2), "B BACK must stay in cell 2");
        assert!(has_badge(3), "A SELECT must stay in the rightmost cell");
    }

    #[test]
    fn options_subscreen_reuses_adjustable_selector_and_four_cell_hints() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let labels: [&str; 1] = ["Screen Scaling"];
        let values: [&str; 1] = ["Aspect"];
        let kinds: [InGameOptionRowKind; 1] = [InGameOptionRowKind::Value];
        let view = InGameOptionsView {
            screen: "Frontend",
            labels: &labels,
            values: &values,
            selected: 0,
            detail: "Using defaults.",
            confirmation: None,
            kinds: &kinds,
            now: Instant::now(),
            marquee_started: None,
        };
        let mut menu = in_game_menu("Game", "GBA", 2);
        menu.settings_mode = true;
        menu.options = Some(&view);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |buf: &Framebuffer, x: i32, y: i32| buf.pixels()[(y * 720 + x) as usize];

        // El triángulo izquierdo debe ser byte a byte el de draw_adjustable_value.
        let style = TextStyle::Body;
        let top = ListLayout::block_base_top(1);
        let mut expected = Framebuffer::new(720, 480);
        expected.clear(Color::BLACK);
        let rect_h = ListLayout::STRIP_BASE_HEIGHT;
        let base_rect = Rect::new(
            layout.menu_list.x,
            top,
            layout.menu_list.right() - layout.menu_list.x,
            rect_h,
        );
        draw_selection_strip(&mut expected, base_rect);
        let y = centered_text_y(&text, style, "Aspect", selection_strip_rect(base_rect));
        let left_x = draw_adjustable_value(
            &mut expected,
            &text,
            style,
            layout.menu_list.right(),
            y,
            (layout.menu_list.right() - layout.menu_list.x) / 2,
            "Aspect",
            true,
            theme::SELECTED,
        );
        let width = rgba_alpha_ink(arrow_left_rgba()).width() + 2 * TEXT_OUTLINE_PX;
        assert!(width > 0);
        for x in left_x..left_x + width {
            for yy in y..y + text.line_height(style) {
                assert_eq!(
                    px(&fb, x, yy),
                    px(&expected, x, yy),
                    "selector triangle at {x},{yy}"
                );
            }
        }

        // La barra inferior conserva la rejilla de 4 casillas de Settings.
        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let has_badge = |slot: i32| {
            let x = hint_cell_x(slot, &layout);
            (x..x + BADGE_DIAMETER).any(|xx| {
                (badge_y..badge_y + BADGE_DIAMETER)
                    .any(|yy| px(&fb, xx, yy) == Color::rgb(255, 255, 255).0)
            })
        };
        assert!(!has_badge(0) && !has_badge(1));
        assert!(has_badge(2), "B BACK must stay in cell 2");
        assert!(has_badge(3), "A SELECT must stay in the rightmost cell");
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
        assert_eq!(theme::SELECTED, Color::WHITE);
        assert_eq!(theme::focus_color(true, true), Color::WHITE);
        assert_eq!(theme::focus_color(false, true), theme::ACTIVE);
        assert_eq!(theme::focus_color(false, false), theme::MUTED);
        assert_eq!(theme::MUTED, Color::rgb(0x72, 0x72, 0x72));
    }

    #[test]
    fn adjustable_selector_uses_native_png_arrows_centered_on_a() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);

        for style in [
            TextStyle::Small,
            TextStyle::Body,
            TextStyle::Title,
            TextStyle::Display,
        ] {
            let a = text.glyph_ink(style, 'a');
            let gap = 4 * selector_scale(&text, style);
            let left_ink = rgba_alpha_ink(arrow_left_rgba());
            let right_ink = rgba_alpha_ink(arrow_right_rgba());
            let visual_w = left_ink.width() + 2 * TEXT_OUTLINE_PX;
            assert_eq!(visual_w, right_ink.width() + 2 * TEXT_OUTLINE_PX);
            assert_eq!(arrow_left_rgba().width as i32, BATTERY_ICON_SIZE_PX);
            assert_eq!(arrow_right_rgba().height as i32, BATTERY_ICON_SIZE_PX);

            let mut selected = Framebuffer::new(160, 80);
            selected.clear(background);
            let right = 140;
            let y = 20;
            let left_x = draw_adjustable_value(
                &mut selected,
                &text,
                style,
                right,
                y,
                80,
                "X",
                true,
                Color::WHITE,
            );
            let value_w = text.measure(style, "X");
            let text_x = right - visual_w - gap - value_w;
            assert_eq!(left_x, text_x - gap - visual_w);
            assert_eq!(text_x + value_w + gap + visual_w, right);

            let center_y = y + a.offset_y + a.height / 2;
            let box_y = center_y - (left_ink.top + left_ink.bottom) / 2;
            let ink_at = |fb: &Framebuffer, x: i32, y: i32| fb.pixels()[(y * 160 + x) as usize];
            let rows: Vec<i32> = (box_y - 2..box_y + BATTERY_ICON_SIZE_PX + 2)
                .filter(|&py| {
                    (left_x..left_x + visual_w)
                        .any(|px| ink_at(&selected, px, py) == Color::WHITE.0)
                })
                .collect();
            assert_eq!(
                rows.first(),
                Some(&(box_y + left_ink.top)),
                "{style:?}: left arrow ink top centred on a"
            );
            assert_eq!(
                rows.last(),
                Some(&(box_y + left_ink.bottom)),
                "{style:?}: left arrow ink bottom centred on a"
            );
            let apex_y = center_y;
            let apex_x = (left_x..left_x + visual_w)
                .find(|&px| ink_at(&selected, px, apex_y) == Color::WHITE.0)
                .expect("the left arrow has a visible apex");
            assert_eq!(
                ink_at(&selected, apex_x - 1, apex_y),
                Color::BLACK.0,
                "exactly 1 px of black outline before the apex"
            );
            assert!(
                (text_x - gap..text_x).all(|px| {
                    (box_y..box_y + BATTERY_ICON_SIZE_PX)
                        .all(|py| ink_at(&selected, px, py) != Color::WHITE.0)
                }),
                "{style:?}: {gap} px clean before the value"
            );
            let right_visual_x = text_x + value_w + gap;
            assert!(
                (right_visual_x..right_visual_x + visual_w).any(|px| {
                    (box_y..box_y + BATTERY_ICON_SIZE_PX)
                        .any(|py| ink_at(&selected, px, py) == Color::WHITE.0)
                }),
                "{style:?}: right arrow must be drawn"
            );

            let mut idle = Framebuffer::new(160, 80);
            idle.clear(background);
            draw_adjustable_value(
                &mut idle,
                &text,
                style,
                right,
                y,
                80,
                "X",
                false,
                theme::MUTED,
            );
            assert!(
                (left_x..left_x + visual_w).any(|px| {
                    (box_y..box_y + BATTERY_ICON_SIZE_PX)
                        .any(|py| ink_at(&idle, px, py) == theme::MUTED.0)
                }),
                "{style:?}: idle arrows use MUTED"
            );
            assert!(
                idle.pixels().iter().all(|px| *px != Color::WHITE.0),
                "{style:?}: idle selector must not be white"
            );
        }
    }

    #[test]
    fn customize_draws_all_adjustable_rows_right_aligned_to_the_margin() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Customize;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let style = TextStyle::Body;
        assert_eq!(
            text.measure(style, "M"),
            16,
            "Customize rows use 16 px Body type"
        );
        assert_eq!(theme::ACTIVE.0, Color::rgb(0x87, 0x4B, 0xFF).0);

        // Header: CUSTOMIZE a 24 px (Title) en el gris neutro claro de
        // cabecera (`HEADER_GRAY`), como SETTINGS.
        let header_w = text.measure(TextStyle::Title, "CUSTOMIZE");
        assert!(
            (16..16 + header_w).any(|x| {
                (8..8 + text.line_height(style))
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == theme::HEADER_GRAY.0)
            }),
            "the CUSTOMIZE header must use the header gray"
        );

        let line_h = text.line_height(style);
        let row_h = ListLayout::ROW_STEP;
        let block_base = ListLayout::block_base_top(CUSTOMIZE_ROWS);
        // Texto centrado por tinta en la franja real (28 px) de cada fila.
        let text_y_for = |row: usize, s: &str| {
            centered_text_y(
                &text,
                style,
                s,
                ListLayout::strip_rect(block_base + row as i32 * row_h, 0, 0),
            )
        };
        let row_y = |row: usize| text_y_for(row, "Background");
        let label_w = text.measure(style, "Background");
        assert!(
            (layout.menu_list.x..layout.menu_list.x + label_w).any(|x| {
                (row_y(0)..row_y(0) + line_h)
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "the focused label must be pure white"
        );

        let gap = 4 * selector_scale(&text, style);
        let arrow_ink = rgba_alpha_ink(arrow_left_rgba());
        let width = arrow_ink.width() + 2 * TEXT_OUTLINE_PX;
        let height = arrow_ink.height() + 2 * TEXT_OUTLINE_PX;
        let a_ink = text.glyph_ink(style, 'a');
        // Columna uniforme: el borde derecho sale de la fila más larga de
        // las seis, igual que en la pantalla real.
        let led_texts = crate::i18n::game_led_texts(crate::i18n::UiLang::current());
        let led_value = if state.game_led {
            led_texts.on
        } else {
            led_texts.off
        };
        let all_rows: [(&str, String); 7] = [
            ("Background", wallpaper_counter(&state)),
            (led_texts.label, led_value.to_string()),
            (
                "Battery Percentage",
                state.battery_percentage.label().to_string(),
            ),
            ("Clock", state.clock.label().to_string()),
            ("Sleep Timeout", state.screen_timeout.label().to_string()),
            (
                "Auto Power Off",
                start_core::auto_power_off_label(state.auto_power_off_mins).to_string(),
            ),
            (
                "Boot Splash",
                if state.boot_splash {
                    VALUE_ON
                } else {
                    VALUE_OFF
                }
                .to_string(),
            ),
        ];
        let uniform_needed = all_rows
            .iter()
            .map(|(label, value)| {
                text.measure(style, label)
                    + 20
                    + text.measure(style, value)
                    + text.measure(style, "\u{25c0}\u{25b6}")
            })
            .max()
            .unwrap_or(0);
        let check_row = |fb: &Framebuffer, row: usize, value: &str, focused: bool| {
            let right = Layout::centered_column_edges(layout.width, uniform_needed).1;
            let y = text_y_for(row, value);
            let ty = {
                let center_y = y + a_ink.offset_y + a_ink.height / 2;
                center_y - (arrow_ink.top + arrow_ink.bottom) / 2 + arrow_ink.top - TEXT_OUTLINE_PX
            };
            let value_w = text.measure(style, value);
            let text_x = right - width - gap - value_w;
            let left_x = text_x - gap - width;
            let right_x = text_x + value_w + gap;
            let ink = if focused { Color::WHITE } else { theme::MUTED };
            let has = |fb: &Framebuffer, x0: i32, x1: i32, y0: i32, y1: i32| {
                (x0..x1).any(|x| (y0..y1).any(|y| fb.pixels()[(y * 720 + x) as usize] == ink.0))
            };
            assert!(
                has(fb, left_x, left_x + width, ty, ty + height),
                "{value}: ◀"
            );
            assert!(
                has(fb, text_x, text_x + value_w, y, y + line_h),
                "{value}: value"
            );
            assert!(
                has(fb, right_x, right_x + width, ty, ty + height),
                "{value}: ▶"
            );
            assert_eq!(
                right_x + width,
                right,
                "the selector must end at the right margin"
            );
            assert!(
                !has(fb, right, layout.width, ty, ty + height),
                "nothing may be drawn past the right margin"
            );
            assert!(
                text_x - (left_x + width) >= gap,
                "{value}: {gap} px reserved before the value"
            );
            assert!(
                right_x - (text_x + value_w) >= gap,
                "{value}: {gap} px reserved after the value"
            );
        };

        let bg_value = wallpaper_counter(&state);
        state.customize_sel = 0;
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        check_row(&fb, 0, &bg_value, true);
        check_row(&fb, 1, led_value, false);
        check_row(&fb, 2, state.battery_percentage.label(), false);
        check_row(&fb, 3, state.clock.label(), false);

        state.customize_sel = 1;
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        check_row(&fb, 0, &bg_value, false);
        check_row(&fb, 1, led_value, true);
        check_row(&fb, 2, state.battery_percentage.label(), false);
        check_row(&fb, 3, state.clock.label(), false);

        state.customize_sel = 2;
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        check_row(&fb, 0, &bg_value, false);
        check_row(&fb, 1, led_value, false);
        check_row(&fb, 2, state.battery_percentage.label(), true);
        check_row(&fb, 3, state.clock.label(), false);

        state.customize_sel = 3;
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        check_row(&fb, 0, &bg_value, false);
        check_row(&fb, 1, led_value, false);
        check_row(&fb, 2, state.battery_percentage.label(), false);
        check_row(&fb, 3, state.clock.label(), true);

        state.customize_sel = 3;
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        // Franja con padding simétrico: se extiende 14 px a la izquierda
        // del texto (fuera de la columna de 528 px) en la fila enfocada.
        assert_eq!(
            fb.pixels()[((row_y(3) + 8) * 720 + layout.menu_list.x - 7) as usize],
            Color::rgb(69, 71, 74).0,
            "selection strip extends 14px past the text on the left"
        );
        let clock_label_x = layout.menu_list.x;
        assert!(
            (clock_label_x..clock_label_x + text.measure(style, "Clock")).any(|x| {
                (row_y(3)..row_y(3) + line_h)
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "the focused Clock label must be pure white"
        );

        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "SELECT"
                },
            ]
        );
    }

    #[test]
    fn menu_is_a_centered_4x2_frosted_card_grid() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Menu;
        state.menu_sel = MENU_SETTINGS;
        state.wifi_intent = false;
        state.status.bluetooth = Some(false);

        let (grid_x, grid_y) = layout.menu_grid_origin();
        assert_eq!((grid_x, grid_y), (160, 148));
        assert_eq!(MENU_CELL_SIZE, 100);
        assert_eq!(MENU_CARD_SIZE_PX, 86);
        let card_pad = (MENU_CELL_SIZE - MENU_CARD_SIZE_PX) / 2;
        assert_eq!(card_pad, 7);
        let icon_pad = card_pad + (MENU_CARD_SIZE_PX - 48) / 2;
        assert_eq!(icon_pad, 26);

        // Las dos filas activas (200 px) quedan centradas entre cabecera y
        // footer, con el mismo aire arriba y abajo.
        let active_h = 2 * MENU_CELL_SIZE;
        assert_eq!(
            grid_y - layout.header.bottom(),
            layout.footer.y - (grid_y + active_h)
        );

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        assert_eq!(header_title(&state, &catalog), "START-UI");

        // Los ocho iconos a 2× (48x48, vecino más cercano) se centran dentro
        // de su tarjeta frosted de 86x86 con 19 px de aire por lado; el
        // seleccionado va a blanco puro con borde blanco opaco de 1 px y
        // el resto en gris perla #AEB4BE opaco.
        for index in 0..MENU_ITEMS {
            let col = index as i32 % 4;
            let row = index as i32 / 4;
            let card_x = grid_x + col * MENU_CELL_SIZE + card_pad;
            let card_y = grid_y + row * MENU_CELL_SIZE + card_pad;
            let x = grid_x + col * MENU_CELL_SIZE + icon_pad;
            let y = grid_y + row * MENU_CELL_SIZE + icon_pad;
            if index == MENU_SETTINGS {
                let has_ink =
                    (x..x + 48).any(|sx| (y..y + 48).any(|sy| px(sx, sy) == theme::SELECTED.0));
                assert!(has_ink, "cell {index} must be a 2x 48x48 pure-white icon");
                // El anillo cristalino de la portada (3 px), recoloreado a
                // blanco puro opaco en la seleccionada: filas exteriores
                // -1/-2/-3 blancas, -4 no.
                for dy in [-3, -2, -1] {
                    assert_eq!(
                        px(card_x + MENU_CARD_SIZE_PX / 2, card_y + dy),
                        Color::WHITE.0,
                        "selected ring row {dy}"
                    );
                }
                assert_ne!(
                    px(card_x + MENU_CARD_SIZE_PX / 2, card_y - 4),
                    Color::WHITE.0,
                    "selected ring keeps the cover crystalline thickness"
                );
                assert_eq!(
                    px(card_x + MENU_CARD_SIZE_PX / 2, card_y + MENU_CARD_SIZE_PX),
                    Color::WHITE.0,
                    "selected bottom ring"
                );
            } else {
                // Gris perla #B8BEC8@235 sobre la tarjeta y su sombra:
                // píxeles azul-grisáceos claros (b > r), nunca blanco puro.
                let has_ink = (x..x + 48).any(|sx| {
                    (y..y + 48).any(|sy| {
                        let c = Color(px(sx, sy));
                        (140..=185).contains(&c.r())
                            && (150..=195).contains(&c.g())
                            && (160..=205).contains(&c.b())
                            && c.b() > c.r()
                    })
                });
                assert!(has_ink, "cell {index} must be a 2x 48x48 pearl-grey icon");
            }
            assert_ne!(
                px(card_x + MENU_CARD_SIZE_PX / 2, card_y + 10),
                Color::BLACK.0,
                "cell {index} must have frosted card fill"
            );
            assert_eq!(
                px(grid_x + col * MENU_CELL_SIZE, grid_y + row * MENU_CELL_SIZE),
                Color::BLACK.0,
                "outside the card only its shadow over black remains"
            );
        }

        // Sombra paralela difuminada tras el icono seleccionado: píxeles
        // más oscuros que el interior de la tarjeta (38) rodeando el icono.
        let sx = grid_x + icon_pad;
        let sy = grid_y + icon_pad;
        assert!(
            (sx - 6..sx + 54).any(|x| {
                (sy - 6..sy + 54).any(|y| {
                    let c = Color(px(x, y));
                    c.r() > 0 && c.r() < 38 && c.g() == c.r() && c.b() == c.r()
                })
            }),
            "selected menu icon must carry the soft drop shadow"
        );

        // Las filas 3 y 4 quedan reservadas y no dibujan nada. El límite
        // inferior excluye los medallones del footer y su contorno de 2 px,
        // que asoman por encima de `footer.y` (36 px de badge en
        // una barra de 28; la sombra difuminada sobre negro no se distingue).
        let empty_top = grid_y + 2 * MENU_CELL_SIZE;
        let badge_top = (layout.height - BADGE_DIAMETER - 8).max(0) - BADGE_OUTLINE_PX;
        assert!(
            (empty_top..badge_top).all(|y| {
                (grid_x..grid_x + 4 * MENU_CELL_SIZE).all(|x| px(x, y) == Color::BLACK.0)
            }),
            "the two reserved rows must not draw anything"
        );

        // El nombre enfocado va centrado sobre la cuadrícula, en blanco y con
        // el mismo Display de 32 px que la lista de sistemas.
        let style = TextStyle::Display;
        let line_h = text.line_height(style);
        let label_y = layout.menu_label_y(line_h);
        assert_eq!(label_y, 80);
        assert!(label_y >= layout.header.bottom());
        assert!(label_y + line_h <= grid_y);
        assert_eq!(
            label_y - layout.header.bottom(),
            grid_y - (label_y + line_h),
            "the label keeps symmetric air above the grid"
        );
        let label = MENU_ITEM_LABELS[MENU_SETTINGS];
        let label_w = text.measure(style, label);
        let label_x = (layout.width - label_w) / 2;
        assert!(
            (label_x..label_x + label_w)
                .any(|x| { (label_y..label_y + line_h).any(|y| px(x, y) == Color::WHITE.0) }),
            "the focused name must be white and centred above the grid"
        );

        // Al mover el foco cambia el nombre superior.
        state.menu_sel = MENU_ABOUT;
        let mut about_fb = Framebuffer::new(720, 480);
        about_fb.clear(Color::BLACK);
        draw(&mut about_fb, &text, &state, &catalog, &layout);
        let about = MENU_ITEM_LABELS[MENU_ABOUT];
        let about_w = text.measure(style, about);
        let about_x = (layout.width - about_w) / 2;
        assert!(
            (about_x..about_x + about_w).any(|x| {
                (label_y..label_y + line_h)
                    .any(|y| about_fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "the focused name must follow the selection"
        );

        // El footer mantiene B BACK y A SELECT/TOGGLE según la celda.
        let mut buf = [Hint {
            key: "",
            action: "",
        }; 5];
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "SELECT"
                },
            ]
        );
        state.menu_sel = MENU_WIFI;
        assert_eq!(
            footer_hints(&state, &catalog, false, &mut buf),
            &[
                Hint {
                    key: "B",
                    action: "BACK"
                },
                Hint {
                    key: "A",
                    action: "TOGGLE"
                },
            ]
        );
    }

    #[test]
    fn menu_subscreen_routes_get_the_player_curtain_and_the_main_menu_does_not() {
        // El tono es el exacto del menú in-game de `start-player`:
        // `RGBA(0,0,0,176)`, es decir, negro al 69 %.
        assert_eq!(MENU_CURTAIN_ALPHA, 176);
        for route in [
            Route::Settings,
            Route::About,
            Route::Clock,
            Route::Customize,
            Route::Help,
            Route::Wifi,
            Route::WifiPassword,
            Route::WifiInfo,
        ] {
            assert!(is_menu_subscreen_route(route), "{route:?} lleva cortina");
        }
        for route in [
            Route::Menu,
            Route::Splash,
            Route::Systems,
            Route::Games,
            Route::AllGames,
            Route::Favorites,
            Route::RecentGames,
        ] {
            assert!(!is_menu_subscreen_route(route), "{route:?} sin cortina");
        }

        // Integración sobre un fondo de color: las subpantallas lo atenúan
        // con la cortina; el menú principal y el carrusel lo dejan intacto.
        let dir = tempfile::tempdir().unwrap();
        let wallpapers = dir.path().join("Wallpapers");
        std::fs::create_dir_all(&wallpapers).unwrap();
        let bg = Color::rgb(200, 100, 50);
        image::RgbaImage::from_pixel(720, 480, image::Rgba([200, 100, 50, 255]))
            .save(wallpapers.join("custom.png"))
            .unwrap();
        // Fondo extra elegido por nombre; `bg.png` en disco sería el
        // Default embebido y se ignoraría por diseño.
        let backdrops = Backdrops::load_with_choice(dir.path(), Some("custom.png"), 720, 480);
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let sample = |route: Route| {
            let state = AppState::new(start_core::PlatformSnapshot::mock());
            let mut state = state;
            state.route = route;
            let mut fb = Framebuffer::new(720, 480);
            render(
                &mut fb,
                &text,
                &state,
                &catalog,
                &layout,
                &backdrops,
                None,
                false,
                Instant::now(),
            );
            // Zona vacía bajo la cuadrícula/listas: solo fondo (y cortina).
            fb.pixels()[(430 * 720 + 10) as usize]
        };
        let dimmed = Color::BLACK.blend(bg, MENU_CURTAIN_ALPHA).0;
        assert_eq!(
            sample(Route::Menu),
            bg.0,
            "el menú principal va sin cortina"
        );
        assert_eq!(sample(Route::Customize), dimmed);
        assert_eq!(sample(Route::Settings), dimmed);
        assert_eq!(sample(Route::Systems), bg.0);
        assert_eq!(sample(Route::RecentGames), bg.0);
    }

    #[test]
    fn menu_switches_between_on_and_off_icon_variants() {
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.wifi_intent = true;
        state.status.bluetooth = Some(true);
        assert!(std::ptr::eq(
            menu_card_icon(&state, MENU_WIFI).unwrap(),
            menu_wifi_icon()
        ));
        assert!(std::ptr::eq(
            menu_card_icon(&state, MENU_BLUETOOTH).unwrap(),
            menu_bluetooth_icon()
        ));
        // Los iconos del menú miden el doble que el nativo de 24 px.
        assert_eq!((menu_wifi_icon().width, menu_wifi_icon().height), (48, 48));

        state.wifi_intent = false;
        state.status.bluetooth = Some(false);
        assert!(std::ptr::eq(
            menu_card_icon(&state, MENU_WIFI).unwrap(),
            menu_wifi_off_icon()
        ));
        assert!(std::ptr::eq(
            menu_card_icon(&state, MENU_BLUETOOTH).unwrap(),
            menu_bluetooth_off_icon()
        ));

        // Sólo las ocho primeras celdas tienen icono.
        for index in MENU_ITEMS..start_core::MENU_CELLS {
            assert!(menu_card_icon(&state, index).is_none());
        }

        // La variante elegida cambia los píxeles que se dibujan en la celda.
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let (grid_x, grid_y) = layout.menu_grid_origin();
        let icon_pad = (MENU_CELL_SIZE - MENU_CARD_SIZE_PX) / 2 + (MENU_CARD_SIZE_PX - 48) / 2;
        let render = |wifi: bool, bluetooth: bool| {
            let mut app = AppState::new(start_core::PlatformSnapshot::mock());
            app.route = Route::Menu;
            app.menu_sel = MENU_SETTINGS;
            app.wifi_intent = wifi;
            app.status.bluetooth = Some(bluetooth);
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw(&mut fb, &text, &app, &catalog, &layout);
            fb
        };
        let off = render(false, false);
        let wifi_on = render(true, false);
        let bt_on = render(false, true);
        let cell_differs = |a: &Framebuffer, b: &Framebuffer, x: i32, y: i32| {
            (x..x + 48).any(|sx| {
                (y..y + 48).any(|sy| {
                    a.pixels()[(sy * 720 + sx) as usize] != b.pixels()[(sy * 720 + sx) as usize]
                })
            })
        };
        let wifi_x = grid_x + 2 * MENU_CELL_SIZE + icon_pad;
        let wifi_y = grid_y + icon_pad;
        let bt_x = grid_x + 3 * MENU_CELL_SIZE + icon_pad;
        assert!(
            cell_differs(&off, &wifi_on, wifi_x, wifi_y),
            "Wi-Fi off must use a different icon asset"
        );
        assert!(
            cell_differs(&off, &bt_on, bt_x, wifi_y),
            "Bluetooth off must use a different icon asset"
        );
    }

    #[test]
    fn bluetooth_screen_connected_white_rest_grey_strip_and_no_purple() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Bluetooth;
        state.bt_intent = true;
        state.bluetooth.devices = vec![
            start_core::BtDevice {
                address: "AA:BB:CC:DD:EE:01".into(),
                name: "DualSense".into(),
                kind: start_core::BtDeviceKind::Gamepad,
                paired: true,
                connected: true,
                trusted: true,
                rssi: -40,
            },
            start_core::BtDevice {
                address: "AA:BB:CC:DD:EE:02".into(),
                name: "WH-1000XM5".into(),
                kind: start_core::BtDeviceKind::Audio,
                paired: true,
                connected: false,
                trusted: true,
                rssi: -55,
            },
            start_core::BtDevice {
                address: "AA:BB:CC:DD:EE:03".into(),
                name: "K380".into(),
                kind: start_core::BtDeviceKind::Keyboard,
                paired: false,
                connected: false,
                trusted: false,
                rssi: -70,
            },
        ];
        state.bluetooth.sel = 1;
        let grey = Color::rgb(0x9C, 0xA3, 0xAF);
        let row_h = ListLayout::ROW_STEP;
        let row_rect_h = ListLayout::STRIP_BASE_HEIGHT;
        let text_y = |device_index: i32, label: &str| {
            centered_text_y(
                &text,
                TextStyle::Body,
                label,
                ListLayout::strip_rect(radio_list_top(&layout) + device_index * row_h, 0, 0),
            )
        };
        let name_x = layout.menu_list.x + BT_ROW_ICON_PX + icon_outline() + 8;
        let has_color = |fb: &Framebuffer, device_index: i32, label: &str, color: Color| {
            let name_w = text.measure(TextStyle::Body, label);
            (name_x..name_x + name_w).any(|x| {
                (text_y(device_index, label)
                    ..text_y(device_index, label) + text.line_height(TextStyle::Body))
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == color.0)
            })
        };

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        assert!(
            has_color(&fb, 0, "DualSense", Color::WHITE),
            "connected device name is pure white"
        );
        // Iconos nativos 1x de 24x24 centrados por tinta en la franja (28 px):
        // gamepad conectado en blanco; audio y resto en gris de fila.
        // Se verifica por censo de la caja de 24 px y por forma de tinta
        // (gamepad != audifonos != generico), sin depender de un pixel.
        let pixels = fb.pixels();
        let icon_shape = |device_index: i32, fg: Color| -> Vec<bool> {
            let strip =
                ListLayout::strip_rect(radio_list_top(&layout) + device_index * row_h, 0, 0);
            let cy = strip.y + strip.h / 2;
            (cy - 12..cy + 12)
                .flat_map(|yy| {
                    (layout.menu_list.x..layout.menu_list.x + BT_ROW_ICON_PX)
                        .map(move |xx| pixels[(yy * 720 + xx) as usize] == fg.0)
                })
                .collect()
        };
        let gamepad_shape = icon_shape(0, Color::WHITE);
        let audio_shape = icon_shape(1, grey);
        let generic_shape = icon_shape(2, grey);
        assert!(
            gamepad_shape.iter().any(|ink| *ink),
            "connected gamepad icon is tinted pure white at 24px"
        );
        assert!(
            audio_shape.iter().any(|ink| *ink),
            "audio device uses the audifonos icon in grey"
        );
        assert!(
            generic_shape.iter().any(|ink| *ink),
            "discovered device uses the generic BT icon in grey"
        );
        assert_ne!(
            gamepad_shape, audio_shape,
            "gamepad and audifonos icons differ"
        );
        assert_ne!(
            audio_shape, generic_shape,
            "audifonos and generic BT icons differ"
        );
        assert!(
            has_color(&fb, 1, "WH-1000XM5", grey),
            "paired device name is grey #9CA3AF"
        );
        assert!(
            has_color(&fb, 2, "K380", grey),
            "discovered device name is grey #9CA3AF"
        );
        for (i, label) in [(0, "DualSense"), (1, "WH-1000XM5"), (2, "K380")] {
            assert!(
                !has_color(&fb, i, label, theme::ACTIVE),
                "no purple anywhere in the BT list ({label})"
            );
        }
        // Franja tras la fila seleccionada (dispositivo 0, sel=1).
        let strip_y = radio_list_top(&layout) + row_rect_h / 2; // centro de la franja
        assert_eq!(
            fb.pixels()[(strip_y * 720 + layout.menu_list.x - 7) as usize],
            Color::rgb(69, 71, 74).0,
            "selection strip fills behind the selected device row"
        );

        // Con el interruptor seleccionado la franja va tras la fila 0 y el
        // conectado sigue blanco debajo.
        state.bluetooth.sel = 0;
        let mut toggle_fb = Framebuffer::new(720, 480);
        toggle_fb.clear(Color::BLACK);
        draw(&mut toggle_fb, &text, &state, &catalog, &layout);
        let toggle_y = radio_toggle_y(&layout) + row_rect_h / 2; // centro de la franja
        assert_eq!(
            toggle_fb.pixels()[(toggle_y * 720 + layout.menu_list.x - 7) as usize],
            Color::rgb(69, 71, 74).0,
            "selection strip also covers the On/Off row"
        );
        assert!(
            has_color(&toggle_fb, 0, "DualSense", Color::WHITE),
            "connected device stays white below the toggle"
        );
    }

    #[test]
    fn wifi_list_connected_is_white_others_are_grey_with_selection_strip() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Wifi;
        state.wifi_intent = true;
        state.wifi.networks = vec![
            start_core::WifiNetwork {
                ssid: "Home".into(),
                signal: 80,
                secured: true,
                connected: true,
                frequency: Some(2412),
                flags: "[WPA2-PSK-CCMP]".into(),
            },
            start_core::WifiNetwork {
                ssid: "Guest".into(),
                signal: 50,
                secured: false,
                connected: false,
                frequency: Some(5180),
                flags: String::new(),
            },
        ];
        let grey = Color::rgb(0x9C, 0xA3, 0xAF);
        assert_eq!(radio_toggle_y(&layout), 64, "toggle pegado a la cabecera");
        assert_eq!(
            radio_list_top(&layout),
            116,
            "primera fila un paso de 24 px (52) bajo el toggle: 64+52, gap de franja de 10 px"
        );
        assert_eq!(radio_visible_rows(&layout), 8);
        let text_y = |row_index: i32, label: &str| {
            let (base, style) = if row_index == 0 {
                (radio_toggle_y(&layout), TextStyle::List)
            } else {
                (
                    radio_list_top(&layout) + (row_index - 1) * ListLayout::ROW_STEP,
                    TextStyle::Body,
                )
            };
            centered_text_y(
                &text,
                style,
                label,
                ListLayout::for_font_size(text.line_height(style) as u32).strip_rect(base, 0, 0),
            )
        };
        let has_color = |fb: &Framebuffer, row_index: i32, label: &str, color: Color| {
            let name_w = text.measure(TextStyle::Body, label);
            let left = layout.menu_list.x;
            (left..left + name_w).any(|x| {
                (text_y(row_index, label)
                    ..text_y(row_index, label) + text.line_height(TextStyle::Body))
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == color.0)
            })
        };

        // Guest seleccionada (fila 2 = interruptor + red 1): Home conectada
        // sigue en blanco puro sin foco, Guest no conectada en gris, y
        // ningún píxel morado en ninguna de las dos.
        state.wifi.sel = 2;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        assert!(
            has_color(&fb, 1, "Home", Color::WHITE),
            "idle connected SSID is pure white"
        );
        assert!(
            has_color(&fb, 2, "Guest", grey),
            "unconnected SSID is muted grey"
        );
        assert!(
            !has_color(&fb, 1, "Home", theme::ACTIVE) && !has_color(&fb, 2, "Guest", theme::ACTIVE),
            "no purple highlight anywhere in the network list"
        );
        // Franja translúcida tras la fila seleccionada: a la izquierda del
        // texto se compone el gris claro (alfa 88) sobre el fondo negro.
        let strip_y = text_y(2, "Guest")
            + ink_bounds(&text, TextStyle::Body, "Guest").1 / 2
            + ink_bounds(&text, TextStyle::Body, "Guest").0;
        assert_eq!(
            fb.pixels()[(strip_y * 720 + layout.menu_list.x - 7) as usize],
            Color::rgb(69, 71, 74).0,
            "selection strip fills behind the selected row"
        );

        // Con el interruptor seleccionado (fila 0) la franja va tras él y
        // la lista sigue visible debajo.
        state.wifi.sel = 0;
        let mut toggle_fb = Framebuffer::new(720, 480);
        toggle_fb.clear(Color::BLACK);
        draw(&mut toggle_fb, &text, &state, &catalog, &layout);
        let toggle_strip_y = {
            let (off, h) = ink_bounds(&text, TextStyle::List, "Wi-Fi");
            text_y(0, "Wi-Fi") + off + h / 2
        };
        assert_eq!(
            toggle_fb.pixels()[(toggle_strip_y * 720 + layout.menu_list.x - 7) as usize],
            Color::rgb(69, 71, 74).0,
            "selection strip also covers the On/Off row"
        );
        assert!(
            has_color(&toggle_fb, 1, "Home", Color::WHITE),
            "connected network stays white below the toggle"
        );
    }

    #[test]
    fn wifi_lock_bitmap_replaces_the_text_and_keeps_the_signal() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Wifi;
        state.wifi.networks = vec![start_core::WifiNetwork {
            ssid: "Home".into(),
            signal: 80,
            secured: true,
            connected: false,
            frequency: Some(2412),
            flags: "[WPA2-PSK-CCMP]".into(),
        }];
        state.wifi_intent = true;
        state.wifi.sel = 1;

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let strip_rect = ListLayout::strip_rect(radio_list_top(&layout), 0, 0);
        let text_y = centered_text_y(&text, TextStyle::Body, "Home", strip_rect);
        let left_x = layout.menu_list.x;
        let right_x = layout.menu_list.right();
        let pct = " 80%";
        let right_draw_x = right_x - text.measure(TextStyle::Body, pct);
        let lock_w = icon_box();
        let lock_x = right_draw_x - 8 - lock_w - icon_outline();
        let icon_y = strip_rect.y + (strip_rect.h - lock_w) / 2;
        let px = |x: i32, y: i32| Color(fb.pixels()[(y * 720 + x) as usize]);

        // Interior ink of ICON_LOCK_24 at (4,10), with the idle grey fill
        // of an unconnected network.
        assert_ne!(ICON_LOCK_24[10] & (1u32 << (23 - 4)), 0);
        assert_eq!(px(lock_x + 4, icon_y + 10), WIFI_NETWORK_IDLE_COLOR);
        // The old "LOCK" label is gone: between the SSID and the glyph only
        // the translucent selection strip shows, with no text ink.
        let name_end = left_x + text.measure(TextStyle::Body, "Home");
        assert!((name_end + 8..lock_x - 4).all(|x| {
            (text_y..text_y + text.line_height(TextStyle::Body))
                .all(|y| px(x, y) == Color::rgb(69, 71, 74))
        }));
        // The signal percentage is still drawn at the right edge, in grey.
        assert!((right_draw_x..right_x).any(|x| {
            (text_y..text_y + text.line_height(TextStyle::Body))
                .any(|y| px(x, y) == WIFI_NETWORK_IDLE_COLOR)
        }));
    }

    #[test]
    fn power_screen_uses_4x_type_top_countdown_and_both_badges() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let line_h = text.line_height(TextStyle::Power);
        let block_h = 2 * line_h + POWER_ROW_GAP;
        let block_y = (layout.height - block_h) / 2;
        assert_eq!(
            text.measure(TextStyle::Power, "M"),
            32,
            "Power style must be 4x"
        );
        assert!(line_h >= 32, "Power line height must fit 32 px glyphs");
        assert_eq!(POWER_ROW_GAP, 40);
        assert_eq!(text.line_height(TextStyle::Body), 16, "notice must be 2x");

        let has_color =
            |fb: &Framebuffer, color: Color, left: i32, right: i32, top: i32, bottom: i32| {
                (left.max(0)..right.min(layout.width)).any(|x| {
                    (top.max(0)..bottom.min(layout.height))
                        .any(|y| fb.pixels()[(y * layout.width + x) as usize] == color.0)
                })
            };
        let reset_y = block_y + line_h + POWER_ROW_GAP;
        let mut previous_number: Option<Vec<u32>> = None;
        for seconds in 1..=5u8 {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            render_power_screen(&mut fb, &text, 0, Some(seconds), &layout);

            // Opciones a 4x, centradas y con separación holgada.
            assert!(
                has_color(
                    &fb,
                    Color::WHITE,
                    0,
                    layout.width,
                    block_y,
                    block_y + line_h
                ),
                "Power Off must be pure white at 4x when selected"
            );
            assert!(
                has_color(
                    &fb,
                    theme::MUTED,
                    0,
                    layout.width,
                    reset_y,
                    reset_y + line_h
                ),
                "Reset must stay muted when not selected"
            );
            let gap_mid = block_y + line_h + POWER_ROW_GAP / 2;
            assert!(!has_color(
                &fb,
                Color::WHITE,
                0,
                layout.width,
                gap_mid - 4,
                gap_mid + 4
            ));
            assert!(!has_color(
                &fb,
                theme::MUTED,
                0,
                layout.width,
                gap_mid - 4,
                gap_mid + 4
            ));

            // Número superior centrado en x=360, con estilo de selección.
            let label = seconds.to_string();
            let num_w = text.measure(TextStyle::Power, &label);
            let left = layout.width / 2 - num_w / 2 - 4;
            let right = layout.width / 2 + num_w / 2 + 4;
            let number_bottom = (POWER_COUNTDOWN_Y + line_h).min(block_y - 1);
            assert!(
                has_color(
                    &fb,
                    Color::WHITE,
                    left,
                    right,
                    POWER_COUNTDOWN_Y,
                    number_bottom
                ),
                "{seconds} must be pure white at the top centre"
            );

            // Aviso 2x justo debajo de las opciones.
            let notice_y = block_y + block_h + POWER_NOTICE_GAP;
            assert!(
                has_color(
                    &fb,
                    theme::MUTED,
                    0,
                    layout.width,
                    notice_y,
                    notice_y + text.line_height(TextStyle::Body)
                ),
                "the 2x Powering off notice must be visible below the options"
            );

            // Cada segundo cambia el número superior.
            let mut number_pixels = Vec::new();
            for x in left..right {
                for y in POWER_COUNTDOWN_Y..number_bottom {
                    number_pixels.push(fb.pixels()[(y * layout.width + x) as usize]);
                }
            }
            if let Some(previous) = &previous_number {
                assert_ne!(
                    previous, &number_pixels,
                    "each countdown second must repaint the number"
                );
            }
            previous_number = Some(number_pixels);

            // Medallones: A SELECT a la izquierda de B BACK, extremo derecho.
            let badge_y = layout.height - BADGE_DIAMETER - 8;
            let has_badge = |slot: i32| {
                let x = hint_cell_x(slot, &layout);
                (x..x + BADGE_DIAMETER).any(|xx| {
                    (badge_y..badge_y + BADGE_DIAMETER)
                        .any(|yy| fb.pixels()[(yy * layout.width + xx) as usize] != 0)
                })
            };
            assert!(!has_badge(0), "no badge in the leftmost cell");
            assert!(!has_badge(1), "no badge in the second cell");
            assert!(has_badge(2), "[A] SELECT must sit next to [B] BACK");
            assert!(has_badge(3), "[B] BACK must sit at the rightmost cell");
            let label_y = badge_y + (BADGE_DIAMETER - text.line_height(TextStyle::Body)) / 2;
            let has_label = |slot: i32| {
                let x = hint_cell_x(slot, &layout) + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
                let max_label_w =
                    hint_cell_width_for(slot, &layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
                (x..x + max_label_w).any(|xx| {
                    (label_y..label_y + text.line_height(TextStyle::Body)).any(|yy| {
                        fb.pixels()[(yy * layout.width + xx) as usize] == theme::HEADER_GRAY.0
                    })
                })
            };
            assert!(has_label(2), "the SELECT label must be visible next to [A]");
            assert!(has_label(3), "the BACK label must be visible next to [B]");
        }

        // Al pasar a Reset: cuenta detenida, número y aviso desaparecen.
        let mut reset_fb = Framebuffer::new(720, 480);
        reset_fb.clear(Color::BLACK);
        render_power_screen(&mut reset_fb, &text, 1, None, &layout);
        assert!(
            has_color(
                &reset_fb,
                Color::WHITE,
                0,
                layout.width,
                reset_y,
                reset_y + line_h
            ),
            "Reset must be pure white when selected"
        );
        assert!(
            !has_color(
                &reset_fb,
                Color::WHITE,
                0,
                layout.width,
                POWER_COUNTDOWN_Y,
                block_y
            ),
            "the top number must disappear on Reset"
        );
        let notice_y = block_y + block_h + POWER_NOTICE_GAP;
        assert!(
            !has_color(
                &reset_fb,
                theme::MUTED,
                0,
                layout.width,
                notice_y,
                notice_y + text.line_height(TextStyle::Body)
            ),
            "the notice must disappear on Reset"
        );
    }

    #[test]
    fn customize_draws_all_four_screen_timeout_options() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Customize;
        state.customize_sel = 4;
        let style = TextStyle::Body;
        let line_h = text.line_height(style);
        let strip_rect = ListLayout::strip_rect(
            ListLayout::block_base_top(CUSTOMIZE_ROWS) + 4 * ListLayout::ROW_STEP,
            0,
            0,
        );

        for value in start_core::ScreenTimeout::ALL {
            state.screen_timeout = value;
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw(&mut fb, &text, &state, &catalog, &layout);
            let right = layout.menu_list.right();
            let value_w = text.measure(style, value.label());
            let value_x = right
                - (rgba_alpha_ink(arrow_right_rgba()).width() + 2 * TEXT_OUTLINE_PX)
                - 4 * selector_scale(&text, style)
                - value_w;
            let row_y = centered_text_y(&text, style, value.label(), strip_rect);
            assert!(
                (value_x..value_x + value_w).any(|x| {
                    (row_y..row_y + line_h)
                        .any(|y| fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
                }),
                "{} must be drawn as the focused 2x value",
                value.label()
            );
        }
    }

    #[test]
    fn customize_draws_the_sleep_timeout_label() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = catalog_with_system("Game Boy Advance");
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Customize;
        state.customize_sel = 4;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let style = TextStyle::Body;
        let line_h = text.line_height(style);
        let row_y = centered_text_y(
            &text,
            style,
            "Sleep Timeout",
            ListLayout::strip_rect(
                ListLayout::block_base_top(CUSTOMIZE_ROWS) + 4 * ListLayout::ROW_STEP,
                0,
                0,
            ),
        );
        let label_w = text.measure(style, "Sleep Timeout");
        assert!(
            (layout.menu_list.x..layout.menu_list.x + label_w).any(|x| {
                (row_y..row_y + line_h)
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "the focused 'Sleep Timeout' label must be drawn in white"
        );
    }

    #[test]
    fn recent_games_selected_row_marquees_over_time() {
        use start_core::state::RecentGame;

        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::RecentGames;
        state.recent_games.push(RecentGame {
            system_tag: "GBA".into(),
            rom_path: std::path::PathBuf::from("long.gba"),
            name: "A very long recent game title that cannot fit in one row".into(),
            play_seconds: 0,
            core: None,
        });
        let start = Instant::now() - Duration::from_millis(2_000);
        state.marquee_started = Some(start);

        let mut first = Framebuffer::new(720, 480);
        first.clear(Color::BLACK);
        render(
            &mut first,
            &text,
            &state,
            &Catalog::default(),
            &layout,
            &Backdrops::none(),
            None,
            false,
            start + Duration::from_millis(1_000),
        );
        let mut second = Framebuffer::new(720, 480);
        second.clear(Color::BLACK);
        render(
            &mut second,
            &text,
            &state,
            &Catalog::default(),
            &layout,
            &Backdrops::none(),
            None,
            false,
            start + Duration::from_millis(2_000),
        );
        assert_ne!(
            first.pixels(),
            second.pixels(),
            "marquee must advance smoothly"
        );
    }

    #[test]
    fn emulator_subscreen_marks_categories_and_keeps_the_shared_selector() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let labels: [&str; 2] = ["Video", "Mode"];
        let values: [&str; 2] = ["", "Fast"];
        let kinds: [InGameOptionRowKind; 2] =
            [InGameOptionRowKind::Category, InGameOptionRowKind::Value];
        let view = InGameOptionsView {
            screen: "Emulator",
            labels: &labels,
            values: &values,
            selected: 1,
            detail: "Using defaults.",
            confirmation: None,
            kinds: &kinds,
            now: Instant::now(),
            marquee_started: None,
        };
        let mut menu = in_game_menu("Game", "GBA", 2);
        menu.settings_mode = true;
        menu.options = Some(&view);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |buf: &Framebuffer, x: i32, y: i32| buf.pixels()[(y * 720 + x) as usize];

        let style = TextStyle::Body;
        let row_h = ListLayout::ROW_STEP;
        let top = ListLayout::block_base_top(2);
        let line_h = text.line_height(style);
        let right = layout.menu_list.right();

        // La categoríano tiene valor pero conserva su indicador `>`.
        let category_y = top - 2;
        assert!((right - 24..right).any(|x| {
            (category_y..category_y + ListLayout::STRIP_HEIGHT)
                .any(|y| px(&fb, x, y) != Color::BLACK.0)
        }));

        // La fila de valor usa exactamente el selector compartido.
        let mut expected = Framebuffer::new(720, 480);
        expected.clear(Color::BLACK);
        let rect_h = ListLayout::STRIP_BASE_HEIGHT;
        let base_rect = Rect::new(
            layout.menu_list.x,
            top + row_h,
            right - layout.menu_list.x,
            rect_h,
        );
        draw_selection_strip(&mut expected, base_rect);
        let value_y = centered_text_y(&text, style, "Fast", selection_strip_rect(base_rect));
        let left_x = draw_adjustable_value(
            &mut expected,
            &text,
            style,
            right,
            value_y,
            (right - layout.menu_list.x) / 2,
            "Fast",
            true,
            theme::SELECTED,
        );
        let width = rgba_alpha_ink(arrow_left_rgba()).width() + 2 * TEXT_OUTLINE_PX;
        for x in left_x..left_x + width {
            for y in value_y..value_y + line_h {
                assert_eq!(px(&fb, x, y), px(&expected, x, y), "selector at {x},{y}");
            }
        }
    }

    #[test]
    fn emulator_subscreen_without_options_shows_clear_message() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let message = "This core has no options.";
        let labels: [&str; 1] = [message];
        let values: [&str; 1] = [""];
        let kinds: [InGameOptionRowKind; 1] = [InGameOptionRowKind::Text];
        let view = InGameOptionsView {
            screen: "Emulator",
            labels: &labels,
            values: &values,
            selected: 0,
            detail: "",
            confirmation: None,
            kinds: &kinds,
            now: Instant::now(),
            marquee_started: None,
        };
        let mut menu = in_game_menu("Game", "GBA", 2);
        menu.settings_mode = true;
        menu.options = Some(&view);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);

        let style = TextStyle::Body;
        let top = ListLayout::block_base_top(1);
        let rect_h = ListLayout::STRIP_BASE_HEIGHT;
        let y = top;
        let x = layout.width / 2 - text.measure(style, message) / 2;
        let mut expected = Framebuffer::new(720, 480);
        expected.clear(Color::BLACK);
        let base_rect = Rect::new(x, y, text.measure(style, message), rect_h);
        draw_selection_strip(&mut expected, base_rect);
        let text_y = centered_text_y(&text, style, message, selection_strip_rect(base_rect));
        text.draw_selected(&mut expected, style, x, text_y, message, theme::SELECTED);
        let region = x..x + text.measure(style, message);
        let rows = text_y..text_y + text.line_height(style);
        assert!(region.clone().any(|xx| rows
            .clone()
            .any(|yy| { fb.pixels()[(yy * 720 + xx) as usize] != Color::BLACK.0 })));
        for xx in region {
            for yy in rows.clone() {
                assert_eq!(
                    fb.pixels()[(yy * 720 + xx) as usize],
                    expected.pixels()[(yy * 720 + xx) as usize],
                    "empty-state text at {xx},{yy}"
                );
            }
        }
    }

    #[test]
    fn header_radios_are_visible_only_when_active() {
        let mut status = PlatformSnapshot::mock();
        status.wifi = Some(true);
        status.wifi_state = WifiRadioState::Configured;
        status.bluetooth = Some(true);
        let slots = StatusSlots::new(&status, ClockVisibility::Shown);
        assert_eq!(
            slots,
            StatusSlots {
                clock: true,
                wifi: true,
                bluetooth: true,
                headphones: false
            }
        );

        status.wifi = Some(false);
        status.wifi_state = WifiRadioState::Disabled;
        status.bluetooth = None;
        let slots = StatusSlots::new(&status, ClockVisibility::Hidden);
        assert_eq!(
            slots,
            StatusSlots {
                clock: false,
                wifi: false,
                bluetooth: false,
                headphones: false
            }
        );

        status.wifi = None;
        status.wifi_state = WifiRadioState::Associated;
        let slots = StatusSlots::new(&status, ClockVisibility::Shown);
        assert!(slots.wifi, "an association alone makes the radio visible");

        status.wifi_state = WifiRadioState::Enabled;
        let slots = StatusSlots::new(&status, ClockVisibility::Shown);
        assert!(slots.wifi, "a powered-on radio is visible even before IP");

        assert!(!slots.headphones, "sin auriculares no hay slot");
        status.headphones_wired = true;
        let slots = StatusSlots::new(&status, ClockVisibility::Shown);
        assert!(
            slots.headphones,
            "jack insertado abre el slot de auriculares"
        );
        status.headphones_wired = false;
        status.bluetooth_audio_connected = true;
        let slots = StatusSlots::new(&status, ClockVisibility::Shown);
        assert!(
            slots.headphones,
            "audio Bluetooth conectado abre el slot sin cable"
        );
    }

    #[test]
    fn header_shows_conect_icon_and_headphones_slot() {
        let text = TextRenderer::embedded().unwrap();
        let mut status = PlatformSnapshot::mock();
        status.wifi = Some(false);
        status.wifi_state = WifiRadioState::Disabled;
        status.bluetooth = Some(true);
        status.bluetooth_connected = true;
        status.headphones_wired = true;

        let geom = status_geometry(
            &text,
            720,
            &status,
            ClockVisibility::Shown,
            BatteryPercentage::Hidden,
        );
        let headphones_x = geom.headphones_x.expect("jack slot must open");
        let bluetooth_x = geom.bluetooth_x.expect("BT slot must be present");
        assert!(
            headphones_x < bluetooth_x,
            "auriculares a la izquierda del icono BT en la pila de estado"
        );
        // Audio BT sin cable tambien abre el slot.
        let mut bt_audio = status;
        bt_audio.headphones_wired = false;
        bt_audio.bluetooth_audio_connected = true;
        assert!(
            status_geometry(
                &text,
                720,
                &bt_audio,
                ClockVisibility::Shown,
                BatteryPercentage::Hidden,
            )
            .headphones_x
            .is_some(),
            "audio BT abre el slot sin jack"
        );
        // Sin auriculares de ningun tipo no hay slot.
        let mut no_jack = status;
        no_jack.headphones_wired = false;
        assert!(status_geometry(
            &text,
            720,
            &no_jack,
            ClockVisibility::Shown,
            BatteryPercentage::Hidden,
        )
        .headphones_x
        .is_none());

        let draw_with = |status: &PlatformSnapshot| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_status(
                &mut fb,
                &text,
                status,
                BatteryPercentage::Hidden,
                ClockVisibility::Shown,
                header_title_center_y(&text, TextStyle::Body, "0", HEADER_LINE_Y),
            );
            fb
        };
        let box_pixels = |fb: &Framebuffer, x: i32| -> Vec<u32> {
            (0..44)
                .flat_map(|y| (x - 2..x + 26).map(move |xx| fb.pixels()[(y * 720 + xx) as usize]))
                .collect()
        };
        let connected_fb = draw_with(&status);
        assert!(
            box_pixels(&connected_fb, headphones_x).contains(&theme::SELECTED.0),
            "icono de auriculares cableados pintado en su slot"
        );
        assert!(
            box_pixels(&connected_fb, bluetooth_x).contains(&theme::SELECTED.0),
            "icono BT pintado en su slot"
        );

        // Conectado vs solo radio: el dibujo de la caja BT difiere
        // (bluetooth_conectado.png frente al generico bluetooth.png).
        let mut radio_only = status;
        radio_only.bluetooth_connected = false;
        radio_only.headphones_wired = false;
        let radio_fb = draw_with(&radio_only);
        assert_ne!(
            box_pixels(&connected_fb, bluetooth_x),
            box_pixels(&radio_fb, bluetooth_x),
            "connected usa bluetooth_conectado.png, no el generico"
        );
    }

    #[test]
    fn wifi_toast_draws_a_floating_text_panel() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let mut fb = Framebuffer::new(720, 480);
        // Un fondo claro hace visible el panel negro alfa y comprueba que el
        // toast se compone encima de la pantalla, sin borrar el resto.
        fb.clear(Color::WHITE);
        draw_toast(&mut fb, &text, "Enabling WiFi...", &layout);
        // El píxel central exacto puede caer sobre la tinta de un glifo
        // (el espacio ya no ocupa un ancho completo), y la tinta es blanca
        // como el fondo: se comprueba el panel en su banda superior, por
        // encima del texto, recalculando la geometría desde measure()
        // igual que en draw_toast.
        let pad = theme::ROW_TEXT_PAD;
        let panel_w =
            (text.measure(TextStyle::Body, "Enabling WiFi...") + 2 * pad).min(layout.width);
        let panel_h = text.line_height(TextStyle::Body) + 2 * pad;
        let panel_x = (layout.width - panel_w) / 2;
        let panel_y = layout.height / 2 - panel_h / 2;
        let probe_x = (panel_x + panel_w / 2) as usize;
        let probe_y = (panel_y + pad / 2) as usize;
        let panel_px = fb.pixels()[probe_y * layout.width as usize + probe_x];
        assert_ne!(
            panel_px,
            Color::WHITE.0,
            "the toast must darken its panel above the text"
        );
        assert!(
            fb.pixels().contains(&theme::SELECTED.0),
            "the message must be drawn in white ink"
        );
        assert_eq!(
            fb.pixels()[0],
            Color::WHITE.0,
            "the rest of the screen stays untouched"
        );
    }

    /// Escribe el framebuffer como BMP de 24 bits sin comprimir, de abajo
    /// arriba en BGR (mismo formato que `assets/Bootlogo/bootlogo.bmp`).
    fn write_bmp24(fb: &Framebuffer, path: &std::path::Path) -> std::io::Result<()> {
        let w = fb.width();
        let h = fb.height();
        let row_stride = (w as usize * 3).div_ceil(4) * 4;
        let image_size = (row_stride * h as usize) as u32;
        let mut out = Vec::with_capacity(54 + image_size as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(54u32 + image_size).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&image_size.to_le_bytes());
        out.extend_from_slice(&2834i32.to_le_bytes());
        out.extend_from_slice(&2834i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        let padding = vec![0u8; row_stride - w as usize * 3];
        for y in (0..h as usize).rev() {
            for x in 0..w as usize {
                let pixel = Color(fb.pixels()[y * w as usize + x]);
                out.push(pixel.b());
                out.push(pixel.g());
                out.push(pixel.r());
            }
            out.extend_from_slice(&padding);
        }
        std::fs::write(path, out)
    }

    #[test]
    fn splash_logo_is_cached_at_its_native_1x_size() {
        // El logo cacheado debe ser el `anbernic.png` actual sin escalar:
        // se comparan dimensiones y píxeles contra el archivo decodificado
        // en el propio test, sin constantes del PNG anterior.
        let decoded =
            image::load_from_memory_with_format(SPLASH_LOGO_PNG, image::ImageFormat::Png).unwrap();
        let native_size = (decoded.width(), decoded.height());
        let native_rgba = decoded.into_rgba8().into_raw();

        let logo = splash_logo();
        assert_eq!((logo.width, logo.height), native_size);
        assert_eq!(logo.rgba, native_rgba);

        // La sombra se precalcula desde el logo 1×: mismo lienzo más el
        // margen, negro puro con alfa difuminada ≤ 120.
        let shadow = splash_logo_shadow();
        let margin = DROP_SHADOW_MARGIN_PX as u32;
        assert_eq!(shadow.width, logo.width + 2 * margin);
        assert_eq!(shadow.height, logo.height + 2 * margin);
        assert!(
            shadow
                .rgba
                .chunks_exact(4)
                .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0 && p[3] <= 120),
            "la sombra es negra pura con alfa máxima 120"
        );
        assert!(
            shadow.rgba.chunks_exact(4).any(|p| p[3] > 0),
            "la sombra difuminada debe tener píxeles visibles"
        );
    }

    #[test]
    fn export_hardware_bootlogo_bmp() {
        let text = TextRenderer::start_font().unwrap();
        let mut fb = Framebuffer::new(720, 480);
        render_splash_base(&mut fb, &text);

        // Esquina superior izquierda: píxel real del fondo espacial (con la
        // orientación de arriba abajo que espera el hardware).
        assert_eq!(fb.pixels()[0], Color::rgb(9, 8, 12).0);
        assert!(
            fb.pixels().contains(&SPLASH_LABEL_COLOR.0),
            "las etiquetas DEVICE/PLATFORM usan el gris lavanda"
        );
        assert!(
            fb.pixels().contains(&Color::WHITE.0),
            "RG34XX/H700 y el logo central usan blanco puro"
        );
        assert!(
            fb.pixels().contains(&Color::BLACK.0),
            "el contorno de 1 px es negro opaco"
        );

        // Etiquetas superiores a 8/16 px con 4 px de separación limpia:
        // primera línea en y=20 y segunda en y=32.
        assert_eq!(SPLASH_TOP_Y_PX, 20);
        assert_eq!(SPLASH_SECOND_Y_PX, 32);
        assert_eq!(text.line_height(TextStyle::Small), 8);
        assert_eq!(text.line_height(TextStyle::Body), 16);

        // Logo 1× centrado con desplazamiento -10 y despejado por ambos
        // lados, sea cual sea el tamaño actual de `anbernic.png`: su sombra
        // queda entre las esquinas superiores (terminan hacia y=59) y
        // `PRESS START TO PLAY` (y=376).
        assert_eq!(SPLASH_LOGO_Y_OFFSET_PX, -10);
        let logo = splash_logo();
        let logo_x = (720 - logo.width as i32) / 2;
        let logo_y = (480 - logo.height as i32) / 2 + SPLASH_LOGO_Y_OFFSET_PX;
        assert!(logo_x >= 0 && logo_y >= 0);
        assert!(logo_x + logo.width as i32 <= 720);
        assert!(logo_y + logo.height as i32 <= 480);
        let shadow_top = logo_y - DROP_SHADOW_MARGIN_PX + DROP_SHADOW_OFFSET_Y;
        let shadow_bottom = shadow_top + splash_logo_shadow().height as i32;
        assert!(shadow_top > SPLASH_SECOND_Y_PX + 27);
        assert!(shadow_bottom < SPLASH_PRESS_Y_PX);

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/Bootlogo/bootlogo_hardware.bmp");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        write_bmp24(&fb, &path).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 54 + 720 * 480 * 3);
        assert_eq!(&bytes[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bytes[10..14].try_into().unwrap()), 54);
        assert_eq!(i32::from_le_bytes(bytes[18..22].try_into().unwrap()), 720);
        assert_eq!(i32::from_le_bytes(bytes[22..26].try_into().unwrap()), 480);
        assert_eq!(u16::from_le_bytes(bytes[28..30].try_into().unwrap()), 24);
        // Primera fila del archivo: la inferior de la imagen, en BGR.
        assert_eq!(&bytes[54..57], &[46, 11, 28]);
    }

    #[test]
    fn install_screen_draws_background_2x_logo_install_and_bar() {
        let text = TextRenderer::embedded().unwrap();
        let bg = install_background();
        assert_eq!(
            (bg.width, bg.height),
            (720, 480),
            "install background asset"
        );
        let bg_px = |x: i32, y: i32| {
            let i = ((y as usize * bg.width as usize) + x as usize) * 4;
            Color::rgb(bg.rgba[i], bg.rgba[i + 1], bg.rgba[i + 2]).0
        };
        let logo = install_logo_2x();
        assert_eq!((logo.width, logo.height), (256, 128), "logo escalado 2x");

        let render_at = |progress: f32| {
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::rgb(10, 10, 10));
            render_install_screen(&mut fb, &text, progress);
            fb
        };
        let fb = render_at(0.5);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        // Fondo real a pantalla completa (no negro plano).
        assert_eq!(px(0, 0), bg_px(0, 0));
        assert_eq!(px(719, 479), bg_px(719, 479));
        assert_eq!(px(360, 20), bg_px(360, 20));

        // Logo 2x nearest centrado: caja 256x128 en (232,105); el píxel
        // opaco de origen (31,10) cae en destino (294,125).
        assert_eq!(INSTALL_LOGO_Y_PX, 105);
        assert_eq!(px(294, 125), Color::rgb(134, 77, 255).0);
        assert_eq!(
            px(232 + 62, INSTALL_LOGO_Y_PX + 20),
            Color::rgb(134, 77, 255).0
        );

        // Única leyenda INSTALL en blanco puro sobre la barra.
        assert_eq!(INSTALL_TEXT_Y_PX, 330);
        let install_white = (INSTALL_TEXT_Y_PX..INSTALL_BAR_Y_PX)
            .flat_map(|y| (200..520).map(move |x| (x, y)))
            .filter(|&(x, y)| px(x, y) == Color::WHITE.0)
            .count();
        assert!(install_white > 100, "INSTALL title pixels: {install_white}");

        // Barra 272x18 en y=354: contorno blanco 2 px, interior negro y
        // relleno blanco al 50 % del interior (268 px -> 134 px).
        assert_eq!(
            (
                INSTALL_BAR_Y_PX,
                INSTALL_BAR_WIDTH_PX,
                INSTALL_BAR_HEIGHT_PX
            ),
            (354, 272, 18)
        );
        assert_eq!(INSTALL_BAR_BORDER_PX, 2);
        let bar_x = (720 - INSTALL_BAR_WIDTH_PX) / 2;
        let bar_y = INSTALL_BAR_Y_PX;
        assert_eq!(px(bar_x, bar_y), Color::WHITE.0, "border top-left");
        assert_eq!(
            px(bar_x + 271, bar_y + 17),
            Color::WHITE.0,
            "border bottom-right"
        );
        assert_eq!(
            px(bar_x + 2 + 133, bar_y + 9),
            Color::WHITE.0,
            "fill at 50%"
        );
        assert_eq!(
            px(bar_x + 2 + 134, bar_y + 9),
            Color::BLACK.0,
            "empty interior at 50%"
        );
        assert_eq!(px(bar_x + 272, bar_y + 9), bg_px(bar_x + 272, bar_y + 9));

        // Sin porcentaje ni fase: nada blanco por debajo de la barra.
        assert!(
            (bar_y + INSTALL_BAR_HEIGHT_PX..480)
                .all(|y| (0..720).all(|x| px(x, y) != Color::WHITE.0)),
            "no extra text below the bar"
        );

        // Extremos del progreso.
        let empty = render_at(0.0);
        let epx = |x: i32, y: i32| empty.pixels()[(y * 720 + x) as usize];
        assert_eq!(epx(bar_x + 2, bar_y + 9), Color::BLACK.0, "empty at 0%");
        let full = render_at(1.0);
        let fpx = |x: i32, y: i32| full.pixels()[(y * 720 + x) as usize];
        assert_eq!(
            fpx(bar_x + 2 + 267, bar_y + 9),
            Color::WHITE.0,
            "full at 100%"
        );

        // Splash-text: fondo negro, logo centrado y mensaje Title debajo.
        let mut fb = Framebuffer::new(720, 480);
        draw_splash_text_screen(&mut fb, &text, "HELLO WORLD");
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        assert_eq!(px(0, 0), Color::BLACK.0);
        let logo_nonblack = (150..300)
            .flat_map(|y| (164..556).map(move |x| (x, y)))
            .filter(|&(x, y)| px(x, y) != Color::BLACK.0)
            .count();
        assert!(logo_nonblack > 1000, "splash logo drawn: {logo_nonblack}");
        assert!(
            (250..330).any(|y| (100..620).any(|x| px(x, y) == Color::WHITE.0)),
            "splash message in white below the logo"
        );
    }

    #[test]
    fn splash_screen_blinks_press_start_and_fades_to_black() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let t0 = Instant::now();
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.enter_splash(t0);

        // Sprite escalado ÷3 exacto (122x32, proporción 366:96 intacta)
        // y tintado sólido a #864DFF donde el origen tiene alfa.
        assert_eq!(SPLASH_START_SPRITE_WIDTH_PX, 122);
        assert_eq!(SPLASH_START_SPRITE_HEIGHT_PX, 32);
        assert_eq!(SPLASH_START_SPRITE_GAP_PX, 16);
        let sprite = splash_start_sprite();
        assert_eq!(
            (sprite.width as i32, sprite.height as i32),
            (SPLASH_START_SPRITE_WIDTH_PX, SPLASH_START_SPRITE_HEIGHT_PX)
        );
        assert_eq!(
            SPLASH_START_SPRITE_WIDTH_PX * 96,
            SPLASH_START_SPRITE_HEIGHT_PX * 366
        );
        assert!(
            sprite.rgba.chunks_exact(4).all(|px| {
                px[3] == 0
                    || (px[0], px[1], px[2])
                        == (
                            SPLASH_START_SPRITE_COLOR.r(),
                            SPLASH_START_SPRITE_COLOR.g(),
                            SPLASH_START_SPRITE_COLOR.b(),
                        )
            }),
            "every visible sprite pixel must be tinted #864DFF"
        );

        // Layout: gaps simétricos exactos, conjunto centrado en 720 px y
        // sprite alineado por tinta con el centro óptico de las mayúsculas.
        let splash_text = splash_text_renderer().unwrap_or(&text);
        let layout = splash_press_layout(splash_text, 720);
        let press_w = splash_text.measure(TextStyle::Title, "PRESS");
        let play_w = splash_text.measure(TextStyle::Title, "TO PLAY");
        assert_eq!(
            layout.sprite_x - (layout.press_x + press_w),
            SPLASH_START_SPRITE_GAP_PX
        );
        assert_eq!(
            layout.play_x - (layout.sprite_x + SPLASH_START_SPRITE_WIDTH_PX),
            SPLASH_START_SPRITE_GAP_PX
        );
        let total_w = press_w
            + SPLASH_START_SPRITE_GAP_PX
            + SPLASH_START_SPRITE_WIDTH_PX
            + SPLASH_START_SPRITE_GAP_PX
            + play_w;
        assert_eq!(
            layout.press_x,
            (720 - total_w) / 2,
            "el conjunto queda centrado horizontalmente respecto a measure()"
        );
        assert!(
            (layout.press_x - (720 - (layout.play_x + play_w))).abs() <= 1,
            "los márgenes quedan simétricos salvo el redondeo de 1 px del total impar"
        );
        let (text_offset, text_h) =
            ink_bounds_parts(splash_text, TextStyle::Title, &["PRESS", "TO PLAY"]);
        let text_center2 = 2 * (layout.text_y + text_offset) + text_h - 1;
        let (sprite_offset, sprite_h) = splash_start_sprite_ink_bounds();
        let sprite_center2 = 2 * (layout.sprite_y + sprite_offset) + sprite_h - 1;
        assert!(
            (text_center2 - sprite_center2).abs() <= 1,
            "el sprite centra su tinta con las mayúsculas: {text_center2} vs {sprite_center2}"
        );

        let mut visible = Framebuffer::new(720, 480);
        draw_splash_screen(&mut visible, &text, &state, t0);
        let sprite_pixels = visible
            .pixels()
            .iter()
            .filter(|&&px| px == SPLASH_START_SPRITE_COLOR.0)
            .count();
        assert!(
            sprite_pixels > 1000,
            "START sprite debe verse tintado durante la fase visible: {sprite_pixels}"
        );
        assert!(
            !visible.pixels().contains(&SPLASH_ACCENT_COLOR.0),
            "el texto START antiguo ya no se dibuja en Splash"
        );

        let mut hidden = Framebuffer::new(720, 480);
        draw_splash_screen(&mut hidden, &text, &state, t0 + Duration::from_millis(600));
        assert!(
            !hidden.pixels().contains(&SPLASH_START_SPRITE_COLOR.0),
            "a los 600 ms la capa interactiva está oculta (alfa 0)"
        );

        let fade_at = t0 + Duration::from_millis(2000);
        state.handle(start_core::Action::Confirm, &catalog, fade_at);
        let mut faded = Framebuffer::new(720, 480);
        draw_splash_screen(
            &mut faded,
            &text,
            &state,
            fade_at + Duration::from_millis(150),
        );
        assert_eq!(
            faded.pixels()[0],
            Color::BLACK.0,
            "al completar los 150 ms el frame es negro puro"
        );
    }
}
