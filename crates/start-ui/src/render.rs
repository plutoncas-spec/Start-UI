use std::fmt::{self, Write};
use std::time::Instant;

use start_core::{
    state_view_inner_width, AppState, BatteryPercentage, Catalog, ClockVisibility, OsdKind,
    PlatformSnapshot, Route, CUSTOMIZE_ROWS, MENU_BLUETOOTH, MENU_ITEMS, MENU_WIFI,
    STATE_VIEW_BORDER, STATE_VIEW_BOTTOM_BORDER, STATE_VIEW_HEIGHT, STATE_VIEW_INNER_HEIGHT,
};
use start_gfx::{
    Color, Framebuffer, Rect, TextRenderer, TextStyle, INNER_SHADOW, TEXT_OUTLINE_ALPHA,
    TEXT_OUTLINE_PX,
};

use crate::backdrop::{Backdrops, CoverImage};
use crate::layout::Layout;
use crate::theme;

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
const BADGE_DIAMETER: i32 = 12 * BADGE_SCALE;
/// Sombra interior opaca del círculo: equivalente a
/// `rgba(0x8C, 0x8C, 0x8C, 0xFF)` en un framebuffer `0x00RRGGBB`.
const BADGE_INNER_SHADOW: Color = Color::rgb(0x8C, 0x8C, 0x8C);
/// La sombra del medallón ocupa 2 px hacia dentro; el texto conserva 1 px.
const BADGE_INNER_SHADOW_PX: i32 = 2;
/// Clean gap between the badge and its 16 px label.
const HINT_KEY_ACTION_GAP: i32 = 8;
/// Standard left/right margin of the interface on a 720 px screen.
const HINT_SIDE_MARGIN: i32 = 16;
/// Invisible four-cell grid shared by every bottom hint bar.
const HINT_CELLS: i32 = 4;
/// RGBA exacto del fondo de la barra inferior de medallones del Menú In-Game:
/// `Color::BLACK` con alfa 204. El rectángulo del OSD usa el mismo valor.
const IN_GAME_BAR_BG_ALPHA: u8 = 204;
/// The `N GAMES` counter is a 2 px-block rectangle with one chamfered corner
/// block on each end, not an oval and not a plain text run.
const GAMES_BADGE_PAD_X: i32 = 10;
const GAMES_BADGE_PAD_Y: i32 = 6;
const GAMES_BADGE_BLOCK: i32 = 2;

/// El cursor triangular que precedía a las listas se eliminó por completo.
/// Este símbolo permanece como no-op para que los módulos que aún lo importan
/// sigan compilando. El selector `◀ opción ▶` es otro helper, específico de
/// las filas ajustables con Izquierda/Derecha.
pub fn draw_list_cursor(
    _fb: &mut Framebuffer,
    _text: &TextRenderer,
    _text_x: i32,
    _text_y: i32,
    _style: TextStyle,
) {
}

/// Lado de la máscara cuadrada: el triángulo más grande (Display, 4×) mide 13×20.
const SELECTOR_MASK_SIDE: usize = 32;

/// Altura del selector: la tinta de la `a` minúscula, siempre `5 * scale`.
fn selector_scale(text: &TextRenderer, style: TextStyle) -> i32 {
    (text.glyph_ink(style, 'a').height / 5).max(1)
}

/// Ancho hasta el vértice de un triángulo equilátero de altura `h`:
/// `round(h * sqrt(3) / 2)`. Con `h = 5 * scale` da 9 px en 2× y 13 px en 3×,
/// de modo que la base vertical y los dos lados inclinados miden lo mismo.
fn selector_triangle_width(height: i32) -> i32 {
    ((height as f32) * 0.8660254).round().max(1.0) as i32
}

/// Máscaras espejo de `◀` y `▶`, recortadas en una rejilla de píxel entero.
fn selector_triangle_masks(
    height: i32,
    width: i32,
) -> (
    [[bool; SELECTOR_MASK_SIDE]; SELECTOR_MASK_SIDE],
    [[bool; SELECTOR_MASK_SIDE]; SELECTOR_MASK_SIDE],
) {
    let mut left = [[false; SELECTOR_MASK_SIDE]; SELECTOR_MASK_SIDE];
    let mut right = [[false; SELECTOR_MASK_SIDE]; SELECTOR_MASK_SIDE];
    let center = (height - 1) as f32 / 2.0;
    let reach = (width - 1) as f32;
    for row in 0..height {
        let distance = ((row as f32 - center).abs() / center.max(1.0) * reach).round() as i32;
        for col in distance.min(width - 1)..width {
            left[row as usize][col as usize] = true;
            right[row as usize][(width - 1 - col) as usize] = true;
        }
    }
    (left, right)
}

/// Dibuja un triángulo con contorno negro de 1 px al 50 % y, si está
/// seleccionado, sombra interior de 1 px en izquierda y abajo.
fn draw_selector_triangle(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    height: i32,
    width: i32,
    mask: &[[bool; SELECTOR_MASK_SIDE]; SELECTOR_MASK_SIDE],
    selected: bool,
) {
    let inside = |row: i32, col: i32| {
        row >= 0 && row < height && col >= 0 && col < width && mask[row as usize][col as usize]
    };

    // Contorno: se dibuja una sola vez por píxel para no acumular alfa.
    let mut outline = [[false; SELECTOR_MASK_SIDE]; SELECTOR_MASK_SIDE];
    for row in 0..height {
        for col in 0..width {
            if !inside(row, col) {
                continue;
            }
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if !inside(row + dy, col + dx) {
                        outline[(row + dy + 1) as usize][(col + dx + 1) as usize] = true;
                    }
                }
            }
        }
    }
    for (row, cells) in outline.iter().enumerate().take((height + 2) as usize) {
        for (col, &set) in cells.iter().enumerate().take((width + 2) as usize) {
            if set {
                fb.fill_rect_alpha(
                    Rect::new(x + col as i32 - 1, y + row as i32 - 1, 1, 1),
                    Color::BLACK,
                    TEXT_OUTLINE_ALPHA,
                );
            }
        }
    }

    let ink = if selected { Color::WHITE } else { theme::MUTED };
    for row in 0..height {
        for col in 0..width {
            if inside(row, col) {
                fb.fill_rect(Rect::new(x + col, y + row, 1, 1), ink);
            }
        }
    }
    if selected {
        for row in 0..height {
            for col in 0..width {
                if inside(row, col) && (!inside(row, col - 1) || !inside(row + 1, col)) {
                    fb.fill_rect(Rect::new(x + col, y + row, 1, 1), INNER_SHADOW);
                }
            }
        }
    }
}

/// Selector horizontal compartido por todas las filas ajustables:
/// `◀ valor ▶`, alineado por su borde derecho a `right`.
///
/// Los triángulos son equiláteros, miden la tinta de la `a` minúscula
/// (`5 * scale`) y se centran verticalmente con ella. Hay `4 * scale` px limpios
/// entre cada triángulo y el valor. Con foco son blanco puro con contorno negro
/// al 50 % y sombra interior; sin foco, `theme::MUTED` sin sombra. El color del
/// valor lo elige la lista (así Wi-Fi ON conserva su violeta), pero el selector
/// sigue siempre la misma regla de foco.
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
    let height = 5 * scale;
    let width = selector_triangle_width(height);
    let gap = 4 * scale;
    let available = max_value_w.max(0);
    let text_w = text.measure(style, value).min(available);
    let text_x = right - width - gap - text_w;
    let a_ink = text.glyph_ink(style, 'a');
    let tri_y = y + a_ink.offset_y + (a_ink.height - height) / 2;
    let (left_mask, right_mask) = selector_triangle_masks(height, width);

    draw_selector_triangle(
        fb,
        text_x - gap - width,
        tri_y,
        height,
        width,
        &left_mask,
        selected,
    );
    if selected {
        text.draw_truncated_selected(fb, style, text_x, y, text_w, value, value_color);
    } else {
        text.draw_truncated(fb, style, text_x, y, text_w, value, value_color);
    }
    draw_selector_triangle(
        fb,
        text_x + text_w + gap,
        tri_y,
        height,
        width,
        &right_mask,
        selected,
    );
    text_x - gap - width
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

fn b_label(select_held: bool, is_root: bool) -> &'static str {
    if select_held && !is_root {
        "HOME"
    } else {
        "BACK"
    }
}

/// Active hints for the current view. M only on Systems/Games/RecentGames.
fn footer_hints<'a>(
    state: &AppState,
    catalog: &Catalog,
    select_held: bool,
    buf: &'a mut [Hint; 5],
) -> &'a [Hint] {
    let is_root = state.is_root();
    let back = b_label(select_held, is_root);
    let mut n = 0usize;
    let mut push = |k: &'static str, a: &'static str| {
        buf[n] = Hint { key: k, action: a };
        n += 1;
    };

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
        Route::About => {
            push("B", back);
        }
        Route::Clock => {
            push("B", back);
            push("A", "SAVE");
        }
        Route::Wifi => {
            push("X", "SCAN");
            push("B", back);
            push("A", "SELECT");
        }
        Route::WifiPassword => {
            push("Y", "SHIFT");
            push("X", "DEL");
            push("B", "BACK");
            push("A", "KEY");
        }
        Route::WifiInfo => {
            push("X", "FORGET");
            push("B", back);
        }
        Route::Systems => {
            push("M", "MENU");
            push("Y", "RECENT");
            push("A", "OPEN");
        }
        Route::Games => {
            let has_resume = selected_game_has_resume(state, catalog) && !select_held;
            push("M", "MENU");
            push("B", back);
            push("A", if has_resume { "RESUME" } else { "LAUNCH" });
        }
        Route::Customize => {
            push("B", back);
            push("A", "SELECT");
        }
        Route::RecentGames => {
            if state.recent_games.is_empty() {
                push("B", back);
            } else {
                let has_resume = selected_recent_has_resume(state);
                let a = if select_held || !has_resume {
                    "LAUNCH"
                } else {
                    "RESUME"
                };
                let x = if select_held { "CLEAR" } else { "QUIT" };
                push("M", "MENU");
                push("X", x);
                push("B", back);
                push("A", a);
            }
        }
    }
    &buf[..n]
}

/// Width of one of the four equal, invisible cells of the footer grid.
fn hint_cell_width(layout: &Layout) -> i32 {
    (layout.width - HINT_SIDE_MARGIN * 2).max(0) / HINT_CELLS
}

/// Left edge of a cell: 0 is leftmost, 3 is the rightmost (A).
fn hint_cell_x(slot: i32, layout: &Layout) -> i32 {
    HINT_SIDE_MARGIN + slot * hint_cell_width(layout)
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
        _ => None,
    }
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
        Route::Menu => draw_menu_screen(fb, text, state, layout, now),
        Route::Systems => draw_systems_screen(fb, text, state, catalog, layout, now),
        Route::Games => draw_games_screen(fb, text, state, catalog, layout, cover, now),
        Route::Customize => draw_customize_screen(fb, text, state, layout),
        Route::RecentGames => draw_recent_screen(fb, text, state, layout, cover, now),
        Route::Wifi => draw_wifi_screen(fb, text, state, layout, now),
        Route::WifiPassword => draw_wifi_password_screen(fb, text, state, layout),
        Route::WifiInfo => draw_wifi_info_screen(fb, text, state, layout),
        // The app draws plugin modules between the shell and the overlays.
        Route::Settings | Route::About | Route::Clock => {}
    }
    // The app calls `render_overlays` once after the body (including plugin
    // screens) so the transient OSD is never composited twice.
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
    fb: &mut Framebuffer,
    _text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    now: Instant,
) {
    // Toast flotante deshabilitado: no mostrar mensajes al entrar/salir de juegos.
    if let Some((kind, value)) = state.osd.visible(now) {
        draw_osd(fb, layout, kind, value);
    }
}

/// Etiquetas del menú principal, compartidas con el cálculo del marquee.
pub const MENU_ITEM_LABELS: [&str; MENU_ITEMS] = ["Customize", "Settings", "Wi-Fi", "Bluetooth"];
/// Opciones de la Pantalla de Apagado, compartida por Start-UI y start-player.
pub const POWER_ITEMS: [&str; 2] = ["Power Off", "Reset"];
/// Espacio libre entre el final de una fila y el inicio de la siguiente.
const POWER_ROW_GAP: i32 = 40;
/// Y del número de cuenta regresiva, centrado en la parte superior.
pub const POWER_COUNTDOWN_Y: i32 = 16;
/// Separación bajo las opciones del aviso `Powering off in Ns` (2x = 16 px).
const POWER_NOTICE_GAP: i32 = 16;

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
        *pixel = Color::BLACK.blend(Color(*pixel), 176).0;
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
}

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
    let row_h = theme::GAME_ROW_HEIGHT;
    let block_h = SETTINGS_ITEMS.len() as i32 * row_h;
    let top = (layout.height - block_h) / 2;
    let style = TextStyle::Body;
    let line_h = text.line_height(style);
    for (index, item) in SETTINGS_ITEMS.iter().enumerate() {
        let center_y = top + index as i32 * row_h + row_h / 2;
        let x = layout.width / 2 - text.measure(style, item) / 2;
        let y = center_y - line_h / 2;
        let selected = index == menu.settings_selected.min(SETTINGS_ITEMS.len() - 1);
        let color = if selected {
            theme::SELECTED
        } else {
            theme::MUTED
        };
        if selected {
            text.draw_selected(fb, style, x, y, item, color);
        } else {
            text.draw(fb, style, x, y, item, color);
        }
    }
}

/// Compone el menú sobre una copia del último frame del core: velo Negro al
/// 69 % (`RGBA(0,0,0,176)`), cabecera 2x blanca, lista principal 3x a la
/// izquierda y los medallones de la barra inferior.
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
    let available = (status_left_x(
        text,
        layout.width,
        menu.clock,
        menu.status.wifi == Some(true),
        menu.status.bluetooth == Some(true),
    ) - x
        - 8)
    .max(0);
    let header = if menu.settings_mode {
        "SETTINGS"
    } else {
        menu.title
    };
    text.draw_truncated(fb, TextStyle::Body, x, y, available, header, Color::WHITE);
    draw_status(fb, text, &menu.status, menu.battery_percentage, menu.clock);

    if menu.settings_mode {
        render_settings(fb, text, menu, layout);
    } else if menu.controls_mode {
        render_controls(fb, text, menu, layout);
    } else {
        let block_y = layout.menu_rows_y(IN_GAME_ITEMS.len());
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
            let row_y = block_y + index as i32 * theme::MENU_ROW_HEIGHT;
            let row_h = theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET;
            let color = if index == menu.selected {
                theme::SELECTED
            } else {
                theme::MUTED
            };
            let text_y = row_y + (row_h - text.line_height(TextStyle::List)) / 2;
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

    // Barra inferior oscura exclusiva del Menú In-Game: pegada al borde inferior,
    // altura = alto_medallón + 16px (8px aire arriba/abajo alrededor del medallón).
    let bar_h = BADGE_DIAMETER + 16;
    let bar_y = (layout.height - bar_h).max(0);
    draw_bottom_bar(fb, layout, bar_y, bar_h);
    // La casilla 1 sólo se ocupa con X cuando hay un estado que borrar.
    let mut slot_hints = [
        HINTS_IN_GAME[0],
        HINTS_IN_GAME[1],
        HINTS_IN_GAME[2],
        HINT_DELETE,
    ];
    let hints = if menu.settings_mode || menu.controls_mode {
        HINTS_SUBSCREEN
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
    let row_h = theme::GAME_ROW_HEIGHT;
    let visible = menu
        .controls
        .len()
        .min((layout.list.h / row_h).max(1) as usize);
    let start = menu
        .controls_selected
        .saturating_sub(visible.saturating_sub(1));
    let block_h = visible as i32 * row_h;
    let top = (layout.height - block_h) / 2;
    for (i, (label, mapped)) in menu.controls.iter().enumerate().skip(start).take(visible) {
        let y = top + (i - start) as i32 * row_h;
        let selected = i == menu.controls_selected;
        let color = if selected {
            theme::SELECTED
        } else {
            theme::MUTED
        };
        let left = layout.list.x + 40;
        let right = layout.list.right() - 40;
        let text_y = y + (row_h - text.line_height(TextStyle::Body)) / 2;
        if selected {
            text.draw_selected(fb, TextStyle::Body, left, text_y, label, color);
        } else {
            text.draw(fb, TextStyle::Body, left, text_y, label, color);
        }
        let value = if menu.capturing && selected && *label != "Reset Defaults" {
            "Press button..."
        } else {
            *mapped
        };
        let vw = text.measure(TextStyle::Body, value);
        let value_color = if selected {
            theme::SELECTED
        } else {
            theme::DIM
        };
        let value_y = y + (row_h - text.line_height(TextStyle::Body)) / 2;
        if selected {
            text.draw_selected(fb, TextStyle::Body, right - vw, value_y, value, value_color);
        } else {
            text.draw(fb, TextStyle::Body, right - vw, value_y, value, value_color);
        }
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
        Route::Customize => "CUSTOMIZE",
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

/// Todas las cabeceras usan el mismo tamaño/estilo que Games, salvo
/// `Customize`, que usa el 2×/16 px pedido para esta sección.
fn header_styles(state: &AppState) -> (TextStyle, TextStyle) {
    if state.route == Route::Customize {
        (TextStyle::Body, TextStyle::Body)
    } else {
        (TextStyle::Title, TextStyle::Body)
    }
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

/// Leftmost pixel used by the right-hand status cluster, so long titles can be
/// clipped with `...` before reaching it. Elements are stacked right-to-left
/// with the same uniform `CLOCK_BATTERY_GAP` between every visible pair.
fn status_left_x(
    text: &TextRenderer,
    width: i32,
    clock: ClockVisibility,
    wifi_connected: bool,
    bluetooth_connected: bool,
) -> i32 {
    let right = width - 16;
    let body_x = right - TEXT_OUTLINE_PX - BATTERY_BODY_WIDTH;
    let mut cursor = body_x - BATTERY_TERMINAL_WIDTH - TEXT_OUTLINE_PX;
    if clock == ClockVisibility::Shown {
        let time_w = text.measure(TextStyle::Body, "00:00");
        cursor -= CLOCK_BATTERY_GAP + time_w;
    }
    if wifi_connected {
        cursor -= CLOCK_BATTERY_GAP + status_pill_width(text, "Wi-Fi") + TEXT_OUTLINE_PX;
    }
    if bluetooth_connected {
        cursor -= CLOCK_BATTERY_GAP + status_pill_width(text, "BT") + TEXT_OUTLINE_PX;
    }
    cursor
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
    let available = (status_left_x(
        text,
        layout.width,
        state.clock,
        state.status.wifi == Some(true),
        state.status.bluetooth == Some(true),
    ) - x
        - 8
        - badge_w
        - gap
        - count_w)
        .max(0);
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
        let title_color = if state.route == Route::Customize {
            Color::WHITE
        } else {
            theme::HEADER
        };
        text.draw_truncated(fb, title_style, x, y, available, title, title_color)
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

    draw_status(
        fb,
        text,
        &state.status,
        state.battery_percentage,
        state.clock,
    );
}

fn draw_status(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    status: &PlatformSnapshot,
    battery_percentage: BatteryPercentage,
    clock: ClockVisibility,
) {
    let right = fb.width() as i32 - 16;
    let line_y = 8;

    // Right-to-left stack: [batería] GAP [reloj] GAP [Wi-Fi] GAP [BT].
    // Every visible element consumes the same gap, so hiding the clock closes
    // its slot completely and shifts the pills flush against the battery.
    let body_x = right - TEXT_OUTLINE_PX - BATTERY_BODY_WIDTH;
    let mut cursor = body_x - BATTERY_TERMINAL_WIDTH - TEXT_OUTLINE_PX;

    if clock == ClockVisibility::Shown {
        let mut time = StackBuf::<8>::new();
        if status.time_valid {
            let _ = write!(time, "{:02}:{:02}", status.hour, status.minute);
        } else {
            let _ = write!(time, "--:--");
        }
        let time_w = text.measure(TextStyle::Body, time.as_str());
        cursor -= CLOCK_BATTERY_GAP + time_w;
        text.draw(
            fb,
            TextStyle::Body,
            cursor,
            line_y,
            time.as_str(),
            theme::SELECTED,
        );
    }

    // Centre the taller pill on the same 16 px text line as the clock.
    let text_h = text.line_height(TextStyle::Counter);
    let pad = GAMES_BADGE_PAD_Y;
    let pill_h =
        ((text_h + 2 * pad) + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let pill_y = line_y + (text.line_height(TextStyle::Body) - pill_h) / 2;

    if status.wifi == Some(true) {
        let wifi_right = cursor - CLOCK_BATTERY_GAP;
        let rect = draw_status_pill(fb, text, wifi_right, pill_y, "Wi-Fi");
        cursor = rect.x - TEXT_OUTLINE_PX;
    }

    if status.bluetooth == Some(true) {
        let bt_right = cursor - CLOCK_BATTERY_GAP;
        let _rect = draw_status_pill(fb, text, bt_right, pill_y, "BT");
    }

    let body_h = battery_body_height(text);
    let body_y = line_y + (text.line_height(TextStyle::Body) - body_h) / 2;
    draw_battery(
        fb,
        text,
        body_x,
        body_y,
        status.battery_percent,
        status.charging,
        battery_percentage,
    );
}

/// Pixel-art battery with the terminal on the left. `x,y` is the top-left of
/// the white chamfered body, before its 2 px black silhouette. The silhouette
/// matches `assets/bateria.png`: a plain chamfered rectangle with a small tab
/// centred on the straight left edge, not a stepped neck. Body and tab share
/// one continuous 2 px black outline.
///
/// Inside, a 2 px white frame, a 2 px black gap and a flat level well make the
/// casing distinct from the charge. The level drains left to right: the empty
/// half grows from the inner left edge while the remaining charge stays flush
/// against the inner right edge. The optional 8 px integer stays pure black.
fn draw_battery(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    x: i32,
    y: i32,
    percent: Option<u8>,
    charging: bool,
    percentage: BatteryPercentage,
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

    let core_cols = (0..cols)
        .filter(|&col| (0..rows).any(|row| core(row, col)))
        .count();
    let core_cells = core_cols;
    let filled_cells = match percent {
        Some(0) | None => 0,
        Some(value) => ((value as usize * core_cells + 50) / 100).clamp(1, core_cells),
    };
    let level_color = if charging {
        BATTERY_CHARGING
    } else if percent.is_some_and(|value| value < 20) {
        BATTERY_LOW
    } else {
        theme::SELECTED
    };
    // Cada columna del pozo tiene el mismo número de celdas, así que el
    // porcentaje se traduce en columnas enteras. Las columnas cargadas son las
    // más a la derecha: el vacío crece desde el borde izquierdo interior.
    let filled_cols = (filled_cells * core_cols + core_cells / 2)
        .checked_div(core_cells)
        .unwrap_or(0);
    let first_filled = core_cols.saturating_sub(filled_cols) as i32;
    let mut col_index = 0;
    for col in 0..cols {
        if !(0..rows).any(|row| core(row, col)) {
            continue;
        }
        let color = if col_index >= first_filled {
            level_color
        } else {
            theme::DIM
        };
        for row in 0..rows {
            if core(row, col) {
                block(row, col, color);
            }
        }
        col_index += 1;
    }

    if percentage == BatteryPercentage::Shown {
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

    // Sombra interior de 2 px sobre la silueta circular, calculada píxel a
    // píxel. Sólo se pinta dentro del relleno blanco; el contorno exterior y
    // el recorte de la letra, que se dibuja después, quedan intactos.
    let white_at = |px: i32, py: i32| -> bool {
        if !(0..BADGE_DIAMETER).contains(&px) || !(0..BADGE_DIAMETER).contains(&py) {
            return false;
        }
        KEY_BADGE[(py / BADGE_SCALE) as usize].as_bytes()[(px / BADGE_SCALE) as usize] == b'#'
    };
    for py in 0..BADGE_DIAMETER {
        for px in 0..BADGE_DIAMETER {
            if !white_at(px, py) {
                continue;
            }
            let near_edge =
                (1..=BADGE_INNER_SHADOW_PX).any(|d| !white_at(px - d, py) || !white_at(px, py + d));
            if near_edge {
                fb.fill_rect(Rect::new(x + px, y + py, 1, 1), BADGE_INNER_SHADOW);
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
    let mut buf = [Hint {
        key: "",
        action: "",
    }; 5];
    let hints = footer_hints(state, catalog, select_held, &mut buf);
    draw_hints(fb, text, hints, layout);
}

/// Footer medallions shared by the launcher and the in-game menu.
///
/// The bar is split into four equal invisible cells across the standard side
/// margins. Active hints are packed from the right in global priority order
/// (A, B, X, Y/M): the first takes cell 3, the next cell 2, and so on. Empty
/// cells always remain on the left. Every badge is left-aligned inside its own
/// cell, so changing a label never moves the medallion; no cell edge is drawn.
fn draw_hints(fb: &mut Framebuffer, text: &TextRenderer, hints: &[Hint], layout: &Layout) {
    // Slot by priority: A, B, X, Y, M. Keeps the frame allocation-free.
    let mut active: [Option<Hint>; 5] = [None; 5];
    for hint in hints {
        if let Some(priority) = hint_priority(hint.key) {
            active[priority as usize] = Some(*hint);
        }
    }

    let mut cells: [Option<Hint>; HINT_CELLS as usize] = [None; HINT_CELLS as usize];
    let mut slot = HINT_CELLS - 1;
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
    let label_style = TextStyle::Body;
    let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
    let label_y = badge_y + (BADGE_DIAMETER - text.line_height(label_style)) / 2;
    let max_label_w = (hint_cell_width(layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP).max(0);
    let x = hint_cell_x(slot, layout);
    draw_key_badge(fb, x, badge_y);
    draw_key_letter(fb, text, x, badge_y, hint.key);

    let label_x = x + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
    text.draw_truncated(
        fb,
        label_style,
        label_x,
        label_y,
        max_label_w,
        hint.action,
        theme::BADGE_LABEL,
    );
}

/// Screen 1: every system in one full-width column, just its name.
fn draw_systems_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    catalog: &Catalog,
    layout: &Layout,
    now: Instant,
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

        // 32 px names centred on the full screen; the focus keeps the text at
        // this exact X and only adds the triangle to its left.
        let text_y = row.y + (row.h - text.line_height(TextStyle::Display)) / 2;
        let text_x = layout.width / 2 - text.measure(TextStyle::Display, &system.name) / 2;
        let max_w = (row.w - 2 * theme::ROW_TEXT_PAD).max(0);
        draw_list_text(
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
            layout.width / 2 - max_w / 2,
        );
    }
}

/// `Customize`: cuatro filas, cada una con su valor justificado al margen derecho.
/// La fila activa lleva el foco (blanco puro y sombra interior de 1 px); las
/// demás quedan en gris. Arriba/Abajo cambian de fila e Izquierda/Derecha/A el valor.
fn draw_customize_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
) {
    let style = TextStyle::Body;
    let line_h = text.line_height(style);
    let row_gap = line_h + 12;
    let rows_count = CUSTOMIZE_ROWS as i32;
    let block_h = rows_count * line_h + (rows_count - 1) * row_gap;
    let top = layout.list.y + (layout.list.h - block_h) / 2;
    let rows = [
        ("Startup Screen", state.startup_screen.label()),
        ("Battery Percentage", state.battery_percentage.label()),
        ("Clock", state.clock.label()),
        ("Sleep Timeout", state.screen_timeout.label()),
    ];
    let selected = state.customize_sel.min(rows.len() - 1);
    for (index, (label, value)) in rows.iter().enumerate() {
        let y = top + index as i32 * row_gap;
        let focused = index == selected;
        if focused {
            text.draw_selected(fb, style, HINT_SIDE_MARGIN, y, label, Color::WHITE);
            draw_adjustable_value(
                fb,
                text,
                style,
                layout.width - HINT_SIDE_MARGIN,
                y,
                layout.width / 2,
                value,
                true,
                Color::WHITE,
            );
        } else {
            text.draw(fb, style, HINT_SIDE_MARGIN, y, label, theme::MUTED);
            draw_adjustable_value(
                fb,
                text,
                style,
                layout.width - HINT_SIDE_MARGIN,
                y,
                layout.width / 2,
                value,
                false,
                theme::MUTED,
            );
        }
    }
}

/// Marco con un bloque de chaflán por esquina: contorno negro al 50 % y relleno
/// negro con la alfa indicada (160 en el numerador `1 / N`, 204 en el OSD para
/// igualar la barra inferior del Menú In-Game). Misma geometría en ambos.
fn draw_chamfered_panel(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32, fill_alpha: u8) {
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

/// Píldora de estado con margen perimetral uniforme: pad = (h-text_h)/2, w = text_w + 2*pad.
/// Misma estética que numerador de juegos: chamfer 2px, relleno negro 160, contorno negro 50%.
fn draw_status_pill(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    right: i32,
    y: i32,
    label: &str,
) -> Rect {
    let text_w = text.measure(TextStyle::Counter, label);
    let text_h = text.line_height(TextStyle::Counter);
    let pad = GAMES_BADGE_PAD_Y; // uniforme en 4 lados
    let w = ((text_w + 2 * pad) + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let h = ((text_h + 2 * pad) + GAMES_BADGE_BLOCK - 1) / GAMES_BADGE_BLOCK * GAMES_BADGE_BLOCK;
    let x = right - w;

    draw_chamfered_panel(fb, x, y, w, h, 160);

    let text_x = x + (w - text_w) / 2;
    let text_y = y + (h - text_h) / 2;
    text.draw_plain(
        fb,
        TextStyle::Counter,
        text_x,
        text_y,
        label,
        theme::BADGE_LABEL,
    );
    Rect::new(x, y, w, h)
}

fn draw_games_counter(fb: &mut Framebuffer, text: &TextRenderer, right: i32, y: i32, label: &str) {
    let _ = draw_status_pill(fb, text, right, y, label);
}

// Glifos nativos 8x8 en la retícula de píxeles enteros de Start.ttf.
// `#` = Color::WHITE, `.` = transparente. Se escalan por enteros sin AA.
const OSD_ICON_VOLUME: [&str; 8] = [
    "...#.#..", "..##..#.", "####.#.#", "####.#.#", "####.#.#", "####.#.#", "..##..#.", "...#.#..",
];
const OSD_ICON_BRIGHTNESS: [&str; 8] = [
    "#..##..#", "........", "..####..", "#.####.#", "#.####.#", "..####..", "........", "#..##..#",
];
const OSD_ICON_TEMPERATURE: [&str; 8] = [
    "...##...", "...##.#.", "...##...", "...##.#.", "..####..", ".######.", ".######.", "..####..",
];

/// Escala entera de los glifos: 1x = 8 px, 2x = 16 px, 3x = 24 px.
/// El OSD completo usa 3x para igualar la altura del icono y de la barra.
const OSD_ICON_SCALE: i32 = 3;
const OSD_ICON_SIZE: i32 = 8;
/// Caja fija del glifo; la barra nunca se desplaza al cambiar de icono.
const OSD_ICON_BOX: i32 = OSD_ICON_SIZE * OSD_ICON_SCALE;
/// Hueco reservado en el panel para el icono. Mantiene la barra en su
/// coordenada histórica aunque el glifo pase de 12x12 a 8x8.
const OSD_ICON_SLOT: i32 = 12 * OSD_ICON_SCALE;
/// Separación fija icono->barra y margen perimetral del rectángulo OSD.
const OSD_GAP: i32 = 8;
const OSD_PAD: i32 = GAMES_BADGE_PAD_Y;
/// El doble del cuerpo de la batería; a 3x la altura pasa de 20 a 24 px para
/// quedar alineada con el icono de 24 px. Sin terminal derecho.
const OSD_BAR_WIDTH: i32 = BATTERY_BODY_WIDTH * 2;
const OSD_BAR_HEIGHT: i32 = 24;

/// Icono pixelado con silueta negra al 50 %, alineado al borde izquierdo de su caja fija.
/// `scale` es cualquier múltiplo entero; cada celda del bitmap ocupa `scale` px.
fn draw_osd_icon(fb: &mut Framebuffer, x: i32, y: i32, rows: &[&str], scale: i32) {
    let size = rows.len() as i32;
    let filled = |row: i32, col: i32| -> bool {
        (0..size).contains(&row)
            && (0..size).contains(&col)
            && rows[row as usize].as_bytes().get(col as usize) == Some(&b'#')
    };
    for row in -1..=size {
        for col in -1..=size {
            if filled(row, col) {
                continue;
            }
            let touches = (-1..=1).any(|dr| (-1..=1).any(|dc| filled(row + dr, col + dc)));
            if touches {
                fb.fill_rect_alpha(
                    Rect::new(x + col * scale, y + row * scale, scale, scale),
                    Color::BLACK,
                    128,
                );
            }
        }
    }
    for row in 0..size {
        for col in 0..size {
            if filled(row, col) {
                fb.fill_rect(
                    Rect::new(x + col * scale, y + row * scale, scale, scale),
                    Color::WHITE,
                );
            }
        }
    }
}

/// Barra con el diseño del cuerpo de la batería (chaflán + contorno al 50 %),
/// sin terminal derecho. El relleno es continuo y proporcional a 0..100 %.
fn draw_osd_bar(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32, percent: u8) {
    let block = GAMES_BADGE_BLOCK;
    let cols = w / block;
    let rows = h / block;
    let body_filled = |row: i32, col: i32| {
        (0..rows).contains(&row)
            && (0..cols).contains(&col)
            && !((row == 0 || row == rows - 1) && (col == 0 || col == cols - 1))
    };
    let cell = |row: i32, col: i32| Rect::new(x + col * block, y + row * block, block, block);

    // Mismo contorno de 2 px al 50 % que el cuerpo de la batería.
    for row in -1..=rows {
        for col in -1..=cols {
            if body_filled(row, col) {
                continue;
            }
            let touches = (-1..=1).any(|dr| (-1..=1).any(|dc| body_filled(row + dr, col + dc)));
            if touches {
                fb.fill_rect_alpha(cell(row, col), Color::BLACK, 128);
            }
        }
    }

    // Carcasa blanca, separación negra y pozo gris: calcado de la batería.
    for row in 0..rows {
        for col in 0..cols {
            if body_filled(row, col) {
                fb.fill_rect(cell(row, col), theme::SELECTED);
            }
        }
    }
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
    let well = |row: i32, col: i32| body_filled(row, col) && !frame(row, col) && !gap(row, col);

    for row in 0..rows {
        for col in 0..cols {
            if gap(row, col) {
                fb.fill_rect(cell(row, col), Color::BLACK);
            }
        }
    }

    let mut cells = 0;
    for row in 0..rows {
        for col in 0..cols {
            if well(row, col) {
                cells += 1;
            }
        }
    }
    let filled = (percent.min(100) as i32 * cells + 50) / 100;
    let mut seen = 0;
    for col in 0..cols {
        for row in 0..rows {
            if !well(row, col) {
                continue;
            }
            let color = if seen < filled {
                theme::SELECTED
            } else {
                theme::DIM
            };
            fb.fill_rect(cell(row, col), color);
            seen += 1;
        }
    }
}

/// OSD temporal centrado en pantalla: rectángulo del numerador, icono en caja
/// fija y barra de nivel. Ni el marco ni la barra se mueven al cambiar de modo.
pub fn draw_osd(fb: &mut Framebuffer, layout: &Layout, kind: OsdKind, value: u8) {
    // El panel conserva su geometría histórica: el hueco del icono sigue siendo
    // de 12*scale aunque el glifo visible ocupe sólo 8*scale.
    let rect_w = OSD_PAD + OSD_ICON_SLOT + OSD_GAP + OSD_BAR_WIDTH + OSD_PAD;
    let rect_h = OSD_PAD + OSD_ICON_SLOT + OSD_PAD;
    let x = (layout.width - rect_w) / 2;
    let y = (layout.height - rect_h) / 2;

    // Mismo RGBA que el fondo de la barra de medallones del Menú In-Game.
    draw_chamfered_panel(fb, x, y, rect_w, rect_h, IN_GAME_BAR_BG_ALPHA);

    let icon_x = x + OSD_PAD;
    let bar_x = icon_x + OSD_ICON_SLOT + OSD_GAP;
    let bar_y = y + (rect_h - OSD_BAR_HEIGHT) / 2;
    // El glifo queda centrado verticalmente con la barra continua de doble ancho.
    let icon_y = bar_y + (OSD_BAR_HEIGHT - OSD_ICON_BOX) / 2;
    let icon = match kind {
        OsdKind::Volume => &OSD_ICON_VOLUME[..],
        OsdKind::Brightness => &OSD_ICON_BRIGHTNESS[..],
        OsdKind::ColorTemperature => &OSD_ICON_TEMPERATURE[..],
    };
    draw_osd_icon(fb, icon_x, icon_y, icon, OSD_ICON_SCALE);

    draw_osd_bar(fb, bar_x, bar_y, OSD_BAR_WIDTH, OSD_BAR_HEIGHT, value);
}

/// Screen Recent Games: estética idéntica a Games, con fuente en state.recent_games.
fn draw_recent_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    cover: Option<&crate::backdrop::CoverImage>,
    now: Instant,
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
        let text_x = row.x + theme::ROW_TEXT_PAD;
        let max_w = (row.w - theme::ROW_TEXT_PAD * 2).max(0);
        draw_list_text(
            fb,
            text,
            TextStyle::Body,
            text_x,
            row.y + (row.h - text.line_height(TextStyle::Body)) / 2,
            max_w,
            &game.name,
            if selected {
                theme::SELECTED
            } else {
                theme::MUTED
            },
            selected,
            now,
            state.marquee_started,
            text_x,
        );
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
        // Misma regla que el Menu: foco blanco; sin foco, la red conectada
        // usa el violeta global y las demás el gris estándar.
        let fg = theme::focus_color(selected, net.connected);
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
        draw_list_text(
            fb,
            text,
            TextStyle::Body,
            left_x,
            text_y,
            name_w,
            &net.ssid,
            fg,
            selected,
            now,
            state.marquee_started,
            left_x,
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

    for (r, row_keys) in layout_keys
        .iter()
        .enumerate()
        .take(start_core::WIFI_OSK_ROWS)
    {
        let mut c = 0usize;
        while c < start_core::WIFI_OSK_COLS {
            let key = row_keys[c];
            let mut span = 1usize;
            while c + span < start_core::WIFI_OSK_COLS && row_keys[c + span] == key {
                span += 1;
            }
            let is_blank = matches!(key, start_core::WifiOskKey::Char('\0'));
            if !is_blank {
                let x = grid_x + c as i32 * cell_w;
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
        let y = layout.list.bottom() - text.line_height(TextStyle::Body) - 8;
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
    let lh = text.line_height(TextStyle::Body) + 10;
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
) {
    if max_w <= 0 {
        return;
    }
    let full_w = text.measure(style, label);
    let sep_w = text.measure(style, sep);
    let cycle = (full_w + sep_w).max(1);
    let mut draw_x = x - (offset % cycle);
    // dibuja dos ciclos para cubrir el área visible durante el loop
    for _ in 0..2 {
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
            fb, text, style, text_x, text_y, clip_x, max_w, label, sep, offset, color,
        );
    } else if selected {
        text.draw_truncated_selected(fb, style, text_x, text_y, max_w, label, color);
    } else {
        text.draw_truncated(fb, style, text_x, text_y, max_w, label, color);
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
        let row = Rect::new(
            layout.list.x,
            y,
            list_w,
            theme::GAME_ROW_HEIGHT - 2 * theme::ROW_INSET,
        );
        let selected = index == state.game_sel;
        let color = if selected {
            theme::SELECTED
        } else {
            theme::MUTED
        };
        let text_x = row.x + theme::ROW_TEXT_PAD;
        let text_y = row.y + (row.h - text.line_height(TextStyle::Body)) / 2;
        draw_list_text(
            fb,
            text,
            TextStyle::Body,
            text_x,
            text_y,
            text_max_w,
            &game.name,
            color,
            selected,
            now,
            state.marquee_started,
            text_x,
        );
    }
}

/// Full-screen menu: a centred column of 24 px options in 48 px rows, one
/// whole size below the 32 px `SYSTEMS` list. No panel, fill, accent bar or
/// duplicated hint text inside it. The shell draws the background, the
/// `START-UI` title, the status cluster and the A/B badges.
fn draw_menu_screen(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    state: &AppState,
    layout: &Layout,
    now: Instant,
) {
    let block_y = layout.menu_rows_y(MENU_ITEMS);
    for (index, item) in MENU_ITEM_LABELS.iter().enumerate() {
        let y = block_y + index as i32 * theme::MENU_ROW_HEIGHT;
        let row = Rect::new(
            layout.list.x,
            y,
            layout.list.w,
            theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET,
        );
        let selected = index == state.menu_sel;
        let on = match index {
            MENU_WIFI => state.status.wifi == Some(true),
            MENU_BLUETOOTH => state.status.bluetooth == Some(true),
            _ => false,
        };
        // El propio rótulo es el interruptor: no hay texto ni píldora a la
        // derecha. El foco manda: blanco puro; sin foco, violeta si está ON y
        // gris estándar si está OFF.
        let color = theme::focus_color(selected, on);
        let text_y = row.y + (row.h - text.line_height(TextStyle::List)) / 2;
        let text_x = layout.width / 2 - text.measure(TextStyle::List, item) / 2;
        let max_w = (row.w - 2 * theme::ROW_TEXT_PAD).max(0);
        draw_list_text(
            fb,
            text,
            TextStyle::List,
            text_x,
            text_y,
            max_w,
            item,
            color,
            selected,
            now,
            state.marquee_started,
            layout.width / 2 - max_w / 2,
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
    use start_core::MENU_CUSTOMIZE;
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
        state.route = Route::Customize;
        assert_eq!(header_title(&state, &catalog), "CUSTOMIZE");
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
    fn standard_headers_use_games_title_style_but_customize_uses_body() {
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

        other.route = Route::Customize;
        assert_eq!(header_styles(&other), (TextStyle::Body, TextStyle::Body));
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
        draw_battery(
            &mut fb,
            &text,
            x,
            y,
            Some(100),
            false,
            BatteryPercentage::Hidden,
        );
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
        assert_eq!(px(x - 1, terminal_y + BATTERY_TERMINAL_HEIGHT), outline);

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
        draw_battery(
            &mut full,
            &text,
            x,
            y,
            Some(100),
            false,
            BatteryPercentage::Shown,
        );
        assert_eq!(px(&full, frame_x, sample_y), theme::SELECTED.0);
        assert_eq!(px(&full, gap_x, sample_y), Color::BLACK.0);
        assert_eq!(px(&full, core_x, sample_y), theme::SELECTED.0);
        assert_eq!(px(&full, core_right, right_y), theme::SELECTED.0);
        assert!(has_black_label(&full, "100"), "100 must be black on white");

        let mut partial = Framebuffer::new(720, 480);
        partial.clear(Color::BLACK);
        draw_battery(
            &mut partial,
            &text,
            x,
            y,
            Some(95),
            false,
            BatteryPercentage::Shown,
        );
        // El drenado va de izquierda a derecha: la carga restante queda pegada
        // al borde derecho interior.
        assert_eq!(px(&partial, core_x, sample_y), theme::DIM.0);
        assert_eq!(px(&partial, core_right, right_y), theme::SELECTED.0);
        assert!(has_black_label(&partial, "95"));

        let mut low = Framebuffer::new(720, 480);
        low.clear(Color::BLACK);
        draw_battery(
            &mut low,
            &text,
            x,
            y,
            Some(10),
            false,
            BatteryPercentage::Shown,
        );
        assert_eq!(px(&low, core_x, sample_y), theme::DIM.0);
        assert_eq!(px(&low, core_right, right_y), BATTERY_LOW.0);

        let mut charging = Framebuffer::new(720, 480);
        charging.clear(Color::BLACK);
        draw_battery(
            &mut charging,
            &text,
            x,
            y,
            Some(100),
            true,
            BatteryPercentage::Shown,
        );
        assert_eq!(px(&charging, core_x, sample_y), BATTERY_CHARGING.0);
        assert!(has_black_label(&charging, "100"));

        let mut unknown = Framebuffer::new(720, 480);
        unknown.clear(Color::BLACK);
        draw_battery(
            &mut unknown,
            &text,
            x,
            y,
            None,
            false,
            BatteryPercentage::Shown,
        );
        assert_eq!(px(&unknown, core_x, sample_y), theme::DIM.0);
        assert_eq!(px(&unknown, core_right, right_y), theme::DIM.0);
        assert!(has_black_label(&unknown, "--"));
    }

    #[test]
    fn battery_at_half_drains_the_left_inner_half_first() {
        let text = TextRenderer::embedded().unwrap();
        let (x, y) = (100, 20);
        let body_h = battery_body_height(&text);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_battery(
            &mut fb,
            &text,
            x,
            y,
            Some(50),
            false,
            BatteryPercentage::Shown,
        );
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];

        // Fila 4, por encima de los glifos: mitad izquierda vacía y mitad
        // derecha llena, con el relleno pegado al borde derecho interior.
        let sample_y = y + 4;
        let left_half = x + 6..x + 16;
        let right_half = x + 20..x + 30;
        assert!(
            left_half.clone().all(|xx| px(xx, sample_y) == theme::DIM.0),
            "the left half of the well must be empty at 50%"
        );
        assert!(
            right_half
                .clone()
                .all(|xx| px(xx, sample_y) == theme::SELECTED.0),
            "the right half of the well must stay filled at 50%"
        );
        assert_eq!(px(x + 5, sample_y), theme::DIM.0, "inner left edge empty");
        assert_eq!(
            px(x + 30, sample_y),
            theme::SELECTED.0,
            "inner right edge full"
        );
        assert_eq!(body_h, 20);
    }

    #[test]
    fn hidden_percentage_draws_only_the_clean_battery_icon() {
        let text = TextRenderer::embedded().unwrap();
        let (x, y) = (100, 20);
        let body_h = battery_body_height(&text);
        let glyph_y = y + (body_h - text.line_height(TextStyle::Small)) / 2;
        let pct_w = text.measure(TextStyle::Small, "87");
        let glyph_x = x + (BATTERY_BODY_WIDTH - pct_w) / 2;
        let has_black_text = |fb: &Framebuffer| {
            (glyph_x..glyph_x + pct_w).any(|xx| {
                (glyph_y..glyph_y + text.line_height(TextStyle::Small))
                    .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == Color::BLACK.0)
            })
        };

        let mut shown = Framebuffer::new(720, 480);
        shown.clear(Color::BLACK);
        draw_battery(
            &mut shown,
            &text,
            x,
            y,
            Some(87),
            false,
            BatteryPercentage::Shown,
        );
        assert!(
            has_black_text(&shown),
            "Shown must draw the 8 px percentage"
        );

        let mut hidden = Framebuffer::new(720, 480);
        hidden.clear(Color::BLACK);
        draw_battery(
            &mut hidden,
            &text,
            x,
            y,
            Some(87),
            false,
            BatteryPercentage::Hidden,
        );
        assert!(
            !has_black_text(&hidden),
            "Hidden must leave the icon clean, with no empty slot for the label"
        );
        assert_eq!(
            hidden.pixels()[(y * 720 + x + 34) as usize],
            Color::BLACK.0,
            "the right margin stays flush with the icon"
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
    fn status_cluster_stacks_clock_wifi_and_bluetooth_with_uniform_gap() {
        let text = TextRenderer::embedded().unwrap();
        let width = 720;
        let right = width - 16;
        let body_x = right - TEXT_OUTLINE_PX - BATTERY_BODY_WIDTH;
        let cluster_left = body_x - BATTERY_TERMINAL_WIDTH - TEXT_OUTLINE_PX;
        let time_w = text.measure(TextStyle::Body, "12:34");
        let wifi_w = status_pill_width(&text, "Wi-Fi");
        let bt_w = status_pill_width(&text, "BT");

        let mut status = PlatformSnapshot::mock();
        status.wifi = Some(true);
        status.bluetooth = Some(true);
        status.hour = 12;
        status.minute = 34;
        status.time_valid = true;

        // Con reloj: [BT] GAP [Wi-Fi] GAP [Reloj] GAP [Batería].
        let time_x_shown = cluster_left - CLOCK_BATTERY_GAP - time_w;
        let wifi_right_shown = time_x_shown - CLOCK_BATTERY_GAP;
        let bt_right_shown = wifi_right_shown - wifi_w - TEXT_OUTLINE_PX - CLOCK_BATTERY_GAP;

        // Sin reloj: [BT] GAP [Wi-Fi] GAP [Batería]; los iconos se desplazan
        // exactamente el ancho del reloj + un GAP hacia la derecha.
        let wifi_right_hidden = cluster_left - CLOCK_BATTERY_GAP;
        let bt_right_hidden = wifi_right_hidden - wifi_w - TEXT_OUTLINE_PX - CLOCK_BATTERY_GAP;
        assert_eq!(
            wifi_right_hidden - wifi_right_shown,
            CLOCK_BATTERY_GAP + time_w
        );
        assert_eq!(bt_right_hidden - bt_right_shown, CLOCK_BATTERY_GAP + time_w);

        let has_color = |fb: &Framebuffer, x0: i32, x1: i32, color: Color| {
            (x0..x1).any(|x| (8..40).any(|y| fb.pixels()[(y * width + x) as usize] == color.0))
        };

        let mut fb = Framebuffer::new(width as u32, 480);
        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &status,
            BatteryPercentage::Hidden,
            ClockVisibility::Shown,
        );
        assert!(
            has_color(&fb, time_x_shown, time_x_shown + time_w, theme::SELECTED),
            "Shown must draw the white clock"
        );
        assert!(
            has_color(
                &fb,
                wifi_right_shown - wifi_w,
                wifi_right_shown,
                theme::BADGE_LABEL
            ),
            "Wi-Fi pill must sit one GAP left of the clock"
        );
        assert!(
            has_color(
                &fb,
                bt_right_shown - bt_w,
                bt_right_shown,
                theme::BADGE_LABEL
            ),
            "BT pill must sit one GAP left of Wi-Fi"
        );

        fb.clear(Color::BLACK);
        draw_status(
            &mut fb,
            &text,
            &status,
            BatteryPercentage::Hidden,
            ClockVisibility::Hidden,
        );
        assert!(
            !has_color(&fb, time_x_shown, time_x_shown + time_w, theme::SELECTED),
            "Hidden must remove the clock entirely"
        );
        assert!(
            has_color(
                &fb,
                wifi_right_hidden - wifi_w,
                wifi_right_hidden,
                theme::BADGE_LABEL
            ),
            "Wi-Fi must shift right by the clock width + GAP"
        );
        assert!(
            has_color(
                &fb,
                bt_right_hidden - bt_w,
                bt_right_hidden,
                theme::BADGE_LABEL
            ),
            "BT must shift right by the same amount and keep the GAP"
        );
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
        let clean_margin = (y..y + text.line_height(TextStyle::Body))
            .all(|py| (layout.list.x..x).all(|px| fb.pixels()[(py * 720 + px) as usize] != white));
        assert!(
            clean_margin,
            "left margin must stay clean: no triangle cursor"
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
            (top + GAMES_BADGE_PAD_Y
                ..top + GAMES_BADGE_PAD_Y + text.line_height(TextStyle::Counter))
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
        let status = status_left_x(
            &text,
            layout.width,
            state.clock,
            state.status.wifi == Some(true),
            state.status.bluetooth == Some(true),
        );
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
        let catalog = catalog_with_system("Game Boy Advance");
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        let layout = Layout::new(720, 480);
        assert_eq!(hint_cell_width(&layout), 172);
        assert_eq!(
            (0..HINT_CELLS)
                .map(|s| hint_cell_x(s, &layout))
                .collect::<Vec<_>>(),
            [16, 188, 360, 532]
        );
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
                _ => 99,
            });
            assert_eq!(
                ordered.as_slice(),
                hints,
                "hints must follow global M,Y,X,B,A order for {route:?}"
            );
            for hint in hints {
                assert!(matches!(hint.key, "A" | "B" | "X" | "Y" | "M"));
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
                    key: "Y",
                    action: "RECENT"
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
            if !white_at(px, py) {
                Color::BLACK.0
            } else if (1..=BADGE_INNER_SHADOW_PX)
                .any(|d| !white_at(px - d, py) || !white_at(px, py + d))
            {
                BADGE_INNER_SHADOW.0
            } else {
                Color::rgb(255, 255, 255).0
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
        let outline = Color::rgb(0, 0, 0).blend(background, 128).0;
        let fill = Color::rgb(255, 255, 255).0;
        assert_eq!(opx(114, 100), fill, "top cell interior stays pure white");
        assert_eq!(opx(113, 100), BADGE_INNER_SHADOW.0, "inner shaded pixel");
        assert_eq!(
            opx(112, 100),
            BADGE_INNER_SHADOW.0,
            "left edge is shaded inside"
        );
        assert_eq!(opx(109, 100), outline, "3 px stepped outline");
        assert_eq!(
            opx(100, 100),
            background.0,
            "outline stops outside the circle"
        );
        assert_eq!(opx(102, 112), fill, "middle cell interior stays pure white");
        assert_eq!(opx(101, 112), BADGE_INNER_SHADOW.0, "inner shaded pixel");
        assert_eq!(
            opx(100, 112),
            BADGE_INNER_SHADOW.0,
            "bottom-left edge is shaded"
        );
        assert_eq!(opx(97, 112), outline);
        assert_eq!(opx(96, 112), background.0);
    }

    #[test]
    fn hint_labels_and_osd_ignore_the_inner_shadow() {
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
        let label_w = (hint_cell_width(&layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP).max(0);
        let label_h = text.line_height(TextStyle::Body);
        for py in label_y..label_y + label_h {
            for px in label_x..label_x + label_w {
                assert_ne!(
                    fb.pixels()[(py * 720 + px) as usize],
                    BADGE_INNER_SHADOW.0,
                    "hint label pixel {px},{py} must stay plain"
                );
            }
        }

        let rect_w = OSD_PAD + OSD_ICON_SLOT + OSD_GAP + OSD_BAR_WIDTH + OSD_PAD;
        let rect_h = OSD_PAD + OSD_ICON_SLOT + OSD_PAD;
        let osd_x = (layout.width - rect_w) / 2;
        let osd_y = (layout.height - rect_h) / 2;
        for py in osd_y..osd_y + rect_h {
            for px in osd_x..osd_x + rect_w {
                assert_ne!(
                    fb.pixels()[(py * 720 + px) as usize],
                    BADGE_INNER_SHADOW.0,
                    "OSD pixel {px},{py} must stay plain"
                );
            }
        }
    }

    #[test]
    fn badge_inner_shadow_leaves_the_key_cutout_intact() {
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_key_badge(&mut fb, 100, 100);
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
                        "letter cutout stays black"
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
    fn osd_is_centered_with_a_fixed_panel_and_bar() {
        let layout = Layout::new(720, 480);
        let rect_w = OSD_PAD + OSD_ICON_SLOT + OSD_GAP + OSD_BAR_WIDTH + OSD_PAD;
        let rect_h = OSD_PAD + OSD_ICON_SLOT + OSD_PAD;
        let x = (layout.width - rect_w) / 2;
        let y = (layout.height - rect_h) / 2;

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_osd(&mut fb, &layout, OsdKind::Volume, 100);
        let inside = (y..y + rect_h).any(|py| {
            (x..x + rect_w).any(|px| fb.pixels()[(py * 720 + px) as usize] != Color::BLACK.0)
        });
        assert!(inside, "the OSD must be drawn at the screen centre");
        let outside = (0..layout.height).any(|py| {
            (0..layout.width).any(|px| {
                let panel =
                    (x - 2..x + rect_w + 2).contains(&px) && (y - 2..y + rect_h + 2).contains(&py);
                !panel && fb.pixels()[(py * 720 + px) as usize] != Color::BLACK.0
            })
        });
        assert!(!outside, "the OSD must not spill outside the centred panel");

        // Icon box and bar are fixed, so switching mode cannot move the frame.
        let mut other = Framebuffer::new(720, 480);
        other.clear(Color::BLACK);
        draw_osd(&mut other, &layout, OsdKind::ColorTemperature, 0);
        for py in y..y + OSD_PAD {
            for px in x..x + rect_w {
                assert_eq!(
                    fb.pixels()[(py * 720 + px) as usize],
                    other.pixels()[(py * 720 + px) as usize],
                    "the OSD panel must not move with the mode"
                );
            }
        }
        // El icono visible es 8*scale (24 px), con hueco reservado de 12*scale (36 px).
        assert_eq!(OSD_ICON_BOX, 24);
        assert_eq!(OSD_ICON_SLOT, 36);

        // La barra no se mueve al cambiar de icono (mismo valor en los tres modos).
        let mut third = Framebuffer::new(720, 480);
        third.clear(Color::BLACK);
        draw_osd(&mut third, &layout, OsdKind::Brightness, 100);
        let bar_x = x + OSD_PAD + OSD_ICON_SLOT + OSD_GAP;
        let bar_y = y + (rect_h - OSD_BAR_HEIGHT) / 2;
        for py in bar_y..bar_y + OSD_BAR_HEIGHT {
            for px in bar_x..bar_x + OSD_BAR_WIDTH {
                assert_eq!(
                    fb.pixels()[(py * 720 + px) as usize],
                    third.pixels()[(py * 720 + px) as usize],
                    "the level bar must keep its fixed position"
                );
            }
        }
        assert_eq!(OSD_BAR_WIDTH, 72);
        assert_eq!(OSD_BAR_HEIGHT, 24);
    }

    #[test]
    fn osd_panel_uses_the_in_game_footer_rgba() {
        assert_eq!(IN_GAME_BAR_BG_ALPHA, 204, "Color::BLACK with alpha 204");
        let layout = Layout::new(720, 480);

        let mut bar = Framebuffer::new(720, 480);
        bar.clear(Color::WHITE);
        let bar_h = BADGE_DIAMETER + 16;
        let bar_y = layout.height - bar_h;
        draw_bottom_bar(&mut bar, &layout, bar_y, bar_h);
        let bar_pixel = bar.pixels()[(bar_y * 720 + 10) as usize];

        let mut osd = Framebuffer::new(720, 480);
        osd.clear(Color::WHITE);
        draw_osd(&mut osd, &layout, OsdKind::Volume, 100);
        let rect_w = OSD_PAD + OSD_ICON_SLOT + OSD_GAP + OSD_BAR_WIDTH + OSD_PAD;
        let rect_h = OSD_PAD + OSD_ICON_SLOT + OSD_PAD;
        let rx = (layout.width - rect_w) / 2;
        let ry = (layout.height - rect_h) / 2;
        // Hueco entre el hueco del icono y la barra: relleno puro del panel.
        let gap_x = rx + OSD_PAD + OSD_ICON_SLOT + OSD_GAP / 2;
        let gap_y = ry + rect_h / 2;
        let panel_pixel = osd.pixels()[(gap_y * 720 + gap_x) as usize];

        assert_eq!(
            panel_pixel, bar_pixel,
            "the centred OSD rectangle must use the exact in-game footer RGBA"
        );
    }

    #[test]
    fn osd_icons_are_exact_native_8x8_bitmaps() {
        let cases: [(OsdKind, &[&str]); 3] = [
            (OsdKind::Volume, &OSD_ICON_VOLUME),
            (OsdKind::Brightness, &OSD_ICON_BRIGHTNESS),
            (OsdKind::ColorTemperature, &OSD_ICON_TEMPERATURE),
        ];
        let layout = Layout::new(720, 480);
        let rect_h = OSD_PAD + OSD_ICON_SLOT + OSD_PAD;
        let rect_x =
            (layout.width - (OSD_PAD + OSD_ICON_SLOT + OSD_GAP + OSD_BAR_WIDTH + OSD_PAD)) / 2;
        let rect_y = (layout.height - rect_h) / 2;
        let bar_y = rect_y + (rect_h - OSD_BAR_HEIGHT) / 2;
        let icon_x = rect_x + OSD_PAD;
        let icon_y = bar_y + (OSD_BAR_HEIGHT - OSD_ICON_BOX) / 2;
        let scale = OSD_ICON_SCALE;

        for (kind, rows) in cases {
            assert_eq!(rows.len(), 8, "bitmaps must be native 8x8");
            assert!(
                rows.iter().all(|row| row.len() == 8),
                "every row must be 8 cells wide"
            );
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw_osd(&mut fb, &layout, kind, 100);
            for (row, line) in rows.iter().enumerate() {
                for (col, cell) in line.bytes().enumerate() {
                    let px = icon_x + col as i32 * scale + scale / 2;
                    let py = icon_y + row as i32 * scale + scale / 2;
                    let actual = fb.pixels()[(py * 720 + px) as usize];
                    if cell == b'#' {
                        assert_eq!(
                            actual,
                            Color::WHITE.0,
                            "{kind:?} cell ({row},{col}) must be pure white"
                        );
                    } else {
                        assert_ne!(
                            actual,
                            Color::WHITE.0,
                            "{kind:?} cell ({row},{col}) must stay transparent"
                        );
                    }
                }
            }
        }

        // Contorno negro al 50 % alrededor de los píxeles blancos.
        let mut outline = Framebuffer::new(64, 64);
        outline.clear(Color::WHITE);
        draw_osd_icon(&mut outline, 8, 8, &OSD_ICON_VOLUME, scale);
        let white = Color::WHITE;
        let half_black = Color::rgb(
            ((white.r() as u32 * 127 + 127) / 255) as u8,
            ((white.g() as u32 * 127 + 127) / 255) as u8,
            ((white.b() as u32 * 127 + 127) / 255) as u8,
        )
        .0;
        assert_eq!(
            outline.pixels()[((8 + 1) * 64 + (8 + 2 * scale + 1)) as usize],
            half_black,
            "outline must be black at alpha 128 over a white backdrop"
        );

        // Cualquier múltiplo entero escala la celda sin antialiasing.
        for scale in [1, 2, 3] {
            let mut fb = Framebuffer::new(64, 64);
            fb.clear(Color::BLACK);
            draw_osd_icon(&mut fb, 8, 8, &OSD_ICON_VOLUME, scale);
            let hashes = OSD_ICON_VOLUME
                .iter()
                .map(|row| row.bytes().filter(|b| *b == b'#').count())
                .sum::<usize>();
            let whites = (8..8 + 8 * scale)
                .flat_map(|py| (8..8 + 8 * scale).map(move |px| (px, py)))
                .filter(|(px, py)| fb.pixels()[*py as usize * 64 + *px as usize] == Color::WHITE.0)
                .count();
            assert_eq!(whites, hashes * (scale as usize * scale as usize));
        }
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
            let black: Vec<(i32, i32)> = (x..x + BADGE_DIAMETER)
                .flat_map(|px_x| (badge_y..badge_y + BADGE_DIAMETER).map(move |px_y| (px_x, px_y)))
                .filter(|&(px_x, px_y)| px(px_x, px_y) == Color::BLACK.0)
                .collect();
            assert!(!black.is_empty(), "{} letter must be drawn", hint.key);

            let label_x = x + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
            let max_label_w = hint_cell_width(&layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
            let label_color = (label_x..label_x + max_label_w).any(|px_x| {
                (label_y..label_y + text.line_height(TextStyle::Body))
                    .any(|py| px(px_x, py) == theme::BADGE_LABEL.0)
            });
            assert!(
                label_color,
                "{} label must use badge label color at 16 px",
                hint.action
            );
        }
        // Con 3 medallones se usan las casillas 1, 2 y 3; la 0 queda vacía.
        assert_eq!(used_slots, 1);
        assert_eq!(hint_cell_x(3, &layout), 532);
        assert_eq!(hint_cell_x(0, &layout), 16);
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
                    key: "Y",
                    action: "RECENT"
                },
                Hint {
                    key: "A",
                    action: "OPEN"
                },
            ]
        );

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw_hints(&mut fb, &text, &hints, &layout);

        let badge_y = (layout.height - BADGE_DIAMETER - 8).max(0);
        let white = Color::rgb(255, 255, 255).0;
        let has_badge = |slot: i32| {
            let x = hint_cell_x(slot, &layout);
            (x..x + BADGE_DIAMETER).any(|xx| {
                (badge_y..badge_y + BADGE_DIAMETER)
                    .any(|yy| fb.pixels()[(yy * 720 + xx) as usize] == white)
            })
        };
        assert!(!has_badge(0), "cell 0 stays empty");
        assert!(has_badge(1), "M MENU takes cell 1");
        assert!(has_badge(2), "Y RECENT takes cell 2");
        assert!(has_badge(3), "A OPEN takes cell 3");

        let max_label_w = hint_cell_width(&layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
        for hint in &hints {
            assert!(
                text.measure(TextStyle::Body, hint.action) <= max_label_w,
                "{} label must fit inside its own cell",
                hint.action
            );
        }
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
    fn in_game_header_is_16px_white_and_list_starts_at_the_games_margin() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);
        let menu = in_game_menu("Game", "GBA", 0);
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        render_in_game(&mut fb, &text, &menu, &layout);
        let px = |x: i32, y: i32| fb.pixels()[(y * 720 + x) as usize];
        let white = Color::WHITE.0;

        let header_w = text.measure(TextStyle::Body, "Game");
        assert_eq!(text.line_height(TextStyle::Body), 16);
        assert!(
            (16..16 + header_w).any(|x| (8..24).any(|y| px(x, y) == white)),
            "header must be pure white at badge-label size"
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
    fn state_view_has_native_width_250px_frame_and_eight_dots() {
        let text = TextRenderer::embedded().unwrap();
        let layout = Layout::new(720, 480);

        for (tag, inner_w) in [("GBA", 330), ("PS", 293), ("GB", 244)] {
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
        let w = hint_cell_width(layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
        (x0..x0 + w)
            .rev()
            .find(|&x| {
                (y0..y0 + line_h)
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == theme::BADGE_LABEL.0)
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

        let header_w = text.measure(TextStyle::Body, "SETTINGS");
        assert!(
            (16..16 + header_w).any(|x| (8..24).any(|y| px(x, y) == Color::WHITE.0)),
            "SETTINGS header must be white 16 px"
        );

        let row_h = theme::GAME_ROW_HEIGHT;
        let top = (layout.height - SETTINGS_ITEMS.len() as i32 * row_h) / 2;
        for (index, item) in SETTINGS_ITEMS.iter().enumerate() {
            let center_y = top + index as i32 * row_h + row_h / 2;
            let x = layout.width / 2 - text.measure(TextStyle::Body, item) / 2;
            let y = center_y - text.line_height(TextStyle::Body) / 2;
            let expected = if index == 4 {
                Color::WHITE
            } else {
                theme::MUTED
            };
            assert!(
                (x..x + text.measure(TextStyle::Body, item))
                    .any(|xx| (y..y + 16).any(|yy| px(xx, yy) == expected.0)),
                "{item} must be centred at 16 px"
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
    fn adjustable_selector_triangles_are_equilateral_and_match_the_a_ink() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let outline = Color::BLACK.blend(background, TEXT_OUTLINE_ALPHA).0;

        for style in [
            TextStyle::Small,
            TextStyle::Body,
            TextStyle::Title,
            TextStyle::Display,
        ] {
            let a = text.glyph_ink(style, 'a');
            let scale = selector_scale(&text, style);
            let height = 5 * scale;
            let width = selector_triangle_width(height);
            let gap = 4 * scale;
            assert_eq!(a.height, height, "the selector height is the lowercase a");
            let equilateral = ((height as f32) * 0.8660254).round().max(1.0) as i32;
            assert_eq!(
                width, equilateral,
                "{style:?}: {width}px wide for a {height}px equilateral triangle"
            );
            assert_eq!(
                width,
                ((height as f32) * 3.0_f32.sqrt() / 2.0).round().max(1.0) as i32,
                "the width is exactly round(h * sqrt(3)/2)"
            );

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
            let text_x = right - width - gap - value_w;
            assert_eq!(left_x, text_x - gap - width);
            assert_eq!(text_x + value_w + gap + width, right);
            let tri_y = y + a.offset_y + (a.height - height) / 2;
            assert_eq!(
                tri_y + height / 2,
                y + a.offset_y + a.height / 2,
                "the triangle is centred with the lowercase a"
            );

            let ink_at = |fb: &Framebuffer, x: i32, y: i32| fb.pixels()[(y * 160 + x) as usize];
            let is_ink = |color: u32| color == Color::WHITE.0 || color == INNER_SHADOW.0;
            let rows: Vec<i32> = (tri_y - 2..tri_y + height + 2)
                .filter(|&py| (left_x..left_x + width).any(|px| is_ink(ink_at(&selected, px, py))))
                .collect();
            assert_eq!(rows.first(), Some(&tri_y), "{style:?}: triangle top");
            assert_eq!(
                rows.last(),
                Some(&(tri_y + height - 1)),
                "{style:?}: triangle bottom"
            );

            let apex_y = tri_y + height / 2;
            let apex_x = (left_x..left_x + width)
                .find(|&px| is_ink(ink_at(&selected, px, apex_y)))
                .expect("the triangle has a visible apex");
            assert_eq!(
                ink_at(&selected, apex_x - 1, apex_y),
                outline,
                "exactly 1 px of black at 50% surrounds the triangle"
            );
            assert!(
                (left_x..left_x + width)
                    .flat_map(|px| (tri_y..tri_y + height).map(move |py| (px, py)))
                    .any(|(px, py)| ink_at(&selected, px, py) == INNER_SHADOW.0),
                "{style:?}: the selected triangle has a 1 px inner shadow"
            );
            assert!(
                (text_x - gap + 1..text_x - 1).all(|px| {
                    (tri_y..tri_y + height).all(|py| !is_ink(ink_at(&selected, px, py)))
                }),
                "{style:?}: {gap} px of clean space before the value"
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
                (left_x..left_x + width)
                    .flat_map(|px| (tri_y..tri_y + height).map(move |py| (px, py)))
                    .any(|(px, py)| ink_at(&idle, px, py) == theme::MUTED.0),
                "{style:?}: idle triangles use TEXT_MUTED"
            );
            assert!(
                idle.pixels()
                    .iter()
                    .all(|px| *px != Color::WHITE.0 && *px != INNER_SHADOW.0),
                "{style:?}: idle selector is white-free and shadow-free"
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
        assert_eq!(text.measure(style, "M"), 16, "Customize must use 2x type");
        assert_eq!(theme::ACTIVE.0, Color::rgb(0x87, 0x4B, 0xFF).0);

        // Header: CUSTOMIZE in pure white at 16 px.
        let header_w = text.measure(style, "CUSTOMIZE");
        assert!(
            (16..16 + header_w).any(|x| {
                (8..8 + text.line_height(style))
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "the CUSTOMIZE header must be pure white"
        );

        let line_h = text.line_height(style);
        let row_gap = line_h + 12;
        let block_h = CUSTOMIZE_ROWS as i32 * line_h + (CUSTOMIZE_ROWS as i32 - 1) * row_gap;
        let block_y = layout.list.y + (layout.list.h - block_h) / 2;
        let row_y = |row: usize| block_y + row as i32 * row_gap;
        let label_w = text.measure(style, "Startup Screen");
        assert!(
            (HINT_SIDE_MARGIN..HINT_SIDE_MARGIN + label_w).any(|x| {
                (row_y(0)..row_y(0) + line_h)
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "the focused label must be pure white"
        );

        let scale = selector_scale(&text, style);
        let height = 5 * scale;
        let width = selector_triangle_width(height);
        let gap = 4 * scale;
        let a_ink = text.glyph_ink(style, 'a');
        let tri_y = |row: usize| row_y(row) + a_ink.offset_y + (a_ink.height - height) / 2;
        let right = layout.width - HINT_SIDE_MARGIN;
        let check_row = |fb: &Framebuffer, row: usize, value: &str, focused: bool| {
            let y = row_y(row);
            let ty = tri_y(row);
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

        for value in ["Systems", "Recent Games"] {
            state.startup_screen = match value {
                "Systems" => start_core::StartupScreen::Systems,
                _ => start_core::StartupScreen::RecentGames,
            };
            fb.clear(Color::BLACK);
            draw(&mut fb, &text, &state, &catalog, &layout);
            check_row(&fb, 0, value, true);
            check_row(&fb, 1, state.battery_percentage.label(), false);
            check_row(&fb, 2, state.clock.label(), false);
            check_row(&fb, 3, state.screen_timeout.label(), false);
        }
        state.customize_sel = 1;
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        check_row(&fb, 0, state.startup_screen.label(), false);
        check_row(&fb, 1, "Hidden", true);
        check_row(&fb, 2, state.clock.label(), false);
        check_row(&fb, 3, state.screen_timeout.label(), false);

        state.customize_sel = 2;
        state.clock = start_core::ClockVisibility::Hidden;
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        check_row(&fb, 0, state.startup_screen.label(), false);
        check_row(&fb, 1, state.battery_percentage.label(), false);
        check_row(&fb, 2, "Hidden", true);
        check_row(&fb, 3, state.screen_timeout.label(), false);

        let clock_label_x = HINT_SIDE_MARGIN;
        assert!(
            (clock_label_x..clock_label_x + text.measure(style, "Clock")).any(|x| {
                (row_y(2)..row_y(2) + line_h)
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
    fn menu_is_a_full_screen_centered_list_without_a_panel() {
        const ITEMS: [&str; MENU_ITEMS] = ["Customize", "Settings", "Wi-Fi", "Bluetooth"];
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
            (16 + menu_w + 8..16 + system_w).all(|x| (8..8 + text.line_height(TextStyle::Title))
                .all(|y| px(x, y) != theme::HEADER.0)),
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
        assert_eq!(theme::ACTIVE.0, Color::rgb(0x87, 0x4B, 0xFF).0);
        assert_eq!(start_gfx::text::TEXT_OUTLINE_ALPHA, 128);
        let block_y = layout.menu_rows_y(ITEMS.len());
        for (index, item) in ITEMS.iter().enumerate() {
            let row_y = block_y + index as i32 * theme::MENU_ROW_HEIGHT;
            let row_h = theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET;
            let text_y = row_y + (row_h - text.line_height(TextStyle::Title)) / 2;
            let left = layout.width / 2 - text.measure(TextStyle::Title, item) / 2;
            let on = match index {
                MENU_WIFI => state.status.wifi == Some(true),
                MENU_BLUETOOTH => state.status.bluetooth == Some(true),
                _ => false,
            };
            let expected = theme::focus_color(index == state.menu_sel, on).0;
            let has_color = (left..left + text.measure(TextStyle::Title, item)).any(|x| {
                (text_y..text_y + text.line_height(TextStyle::Title)).any(|y| px(x, y) == expected)
            });
            assert!(has_color, "{item} must be a centred 24 px option");
            assert_eq!(
                px(layout.list.x, row_y),
                Color::BLACK.0,
                "menu rows have no fill or accent bar"
            );

            // No hay ON/OFF ni píldora a la derecha: el rótulo es el switch.
            if matches!(index, MENU_WIFI | MENU_BLUETOOTH) {
                let clear_from = left + text.measure(TextStyle::Title, item) + 16;
                assert!(
                    (clear_from..layout.list.right())
                        .all(|x| { (row_y..row_y + row_h).all(|y| px(x, y) == Color::BLACK.0) }),
                    "{item} must not draw a right-hand ON/OFF label"
                );
            }
        }

        // Bluetooth empieza OFF: gris de lista. Al seleccionarlo, blanco puro.
        let bt_y = block_y + MENU_BLUETOOTH as i32 * theme::MENU_ROW_HEIGHT;
        let bt_row_h = theme::MENU_ROW_HEIGHT - 2 * theme::ROW_INSET;
        let bt_text_y = bt_y + (bt_row_h - text.line_height(TextStyle::Title)) / 2;
        let bt_w = text.measure(TextStyle::Title, "Bluetooth");
        let bt_left = layout.width / 2 - bt_w / 2;
        state.menu_sel = MENU_BLUETOOTH;
        let mut selected_fb = Framebuffer::new(720, 480);
        selected_fb.clear(Color::BLACK);
        draw(&mut selected_fb, &text, &state, &catalog, &layout);
        assert!(
            (bt_left..bt_left + bt_w).any(|x| {
                (bt_text_y..bt_text_y + text.line_height(TextStyle::Title))
                    .any(|y| selected_fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "an OFF switch turns pure white when selected"
        );

        // Wi-Fi ON también pasa a blanco puro cuando tiene el foco.
        state.menu_sel = MENU_WIFI;
        let mut on_selected_fb = Framebuffer::new(720, 480);
        on_selected_fb.clear(Color::BLACK);
        draw(&mut on_selected_fb, &text, &state, &catalog, &layout);
        let wifi_y = block_y + MENU_WIFI as i32 * theme::MENU_ROW_HEIGHT;
        let wifi_text_y = wifi_y + (bt_row_h - text.line_height(TextStyle::Title)) / 2;
        let wifi_w = text.measure(TextStyle::Title, "Wi-Fi");
        let wifi_left = layout.width / 2 - wifi_w / 2;
        assert!(
            (wifi_left..wifi_left + wifi_w).any(|x| {
                (wifi_text_y..wifi_text_y + text.line_height(TextStyle::Title))
                    .any(|y| on_selected_fb.pixels()[(y * 720 + x) as usize] == Color::WHITE.0)
            }),
            "focus overrides the ON purple with pure white"
        );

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

        state.menu_sel = MENU_CUSTOMIZE;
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
    fn wifi_list_focus_wins_over_connected_purple() {
        let text = TextRenderer::embedded().unwrap();
        let catalog = Catalog::default();
        let layout = Layout::new(720, 480);
        let mut state = AppState::new(start_core::PlatformSnapshot::mock());
        state.route = Route::Wifi;
        state.wifi.networks = vec![
            start_core::WifiNetwork {
                ssid: "Home".into(),
                signal: 80,
                secured: true,
                connected: true,
            },
            start_core::WifiNetwork {
                ssid: "Guest".into(),
                signal: 50,
                secured: false,
                connected: false,
            },
        ];
        state.wifi.sel = 0;

        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);
        let name_w = text.measure(TextStyle::Body, "Home");
        let left = layout.list.x + theme::ROW_TEXT_PAD;
        let row_h = theme::GAME_ROW_HEIGHT - 2 * theme::ROW_INSET;
        let text_y = layout.list.y + (row_h - text.line_height(TextStyle::Body)) / 2;
        let has_color = |fb: &Framebuffer, color: Color| {
            (left..left + name_w).any(|x| {
                (text_y..text_y + text.line_height(TextStyle::Body))
                    .any(|y| fb.pixels()[(y * 720 + x) as usize] == color.0)
            })
        };
        assert!(
            has_color(&fb, Color::WHITE),
            "focused connected SSID is white"
        );

        state.wifi.sel = 1;
        let mut idle_fb = Framebuffer::new(720, 480);
        idle_fb.clear(Color::BLACK);
        draw(&mut idle_fb, &text, &state, &catalog, &layout);
        assert!(
            has_color(&idle_fb, theme::ACTIVE),
            "idle connected SSID is purple"
        );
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
            // La sombra interior del texto seleccionado es `#8C8C8C` en el
            // renderer, distinta del gris frío de los medallones.
            assert!(
                has_color(
                    &fb,
                    Color::rgb(0x8C, 0x8C, 0x8C),
                    left,
                    right,
                    POWER_COUNTDOWN_Y,
                    number_bottom
                ),
                "{seconds} must use the selected-text inner shadow"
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
            let max_label_w = hint_cell_width(&layout) - BADGE_DIAMETER - HINT_KEY_ACTION_GAP;
            let has_label = |slot: i32| {
                let x = hint_cell_x(slot, &layout) + BADGE_DIAMETER + HINT_KEY_ACTION_GAP;
                (x..x + max_label_w).any(|xx| {
                    (label_y..label_y + text.line_height(TextStyle::Body)).any(|yy| {
                        fb.pixels()[(yy * layout.width + xx) as usize] == theme::BADGE_LABEL.0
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
        state.customize_sel = 3;
        let style = TextStyle::Body;
        let line_h = text.line_height(style);
        let row_gap = line_h + 12;
        let block_h = CUSTOMIZE_ROWS as i32 * line_h + (CUSTOMIZE_ROWS as i32 - 1) * row_gap;
        let row_y = layout.list.y + (layout.list.h - block_h) / 2 + 3 * row_gap;

        for value in start_core::ScreenTimeout::ALL {
            state.screen_timeout = value;
            let mut fb = Framebuffer::new(720, 480);
            fb.clear(Color::BLACK);
            draw(&mut fb, &text, &state, &catalog, &layout);
            let right = layout.width - HINT_SIDE_MARGIN;
            let value_w = text.measure(style, value.label());
            let value_x = right
                - selector_triangle_width(5 * selector_scale(&text, style))
                - 4 * selector_scale(&text, style)
                - value_w;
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
        state.customize_sel = 3;
        let mut fb = Framebuffer::new(720, 480);
        fb.clear(Color::BLACK);
        draw(&mut fb, &text, &state, &catalog, &layout);

        let style = TextStyle::Body;
        let line_h = text.line_height(style);
        let row_gap = line_h + 12;
        let block_h = CUSTOMIZE_ROWS as i32 * line_h + (CUSTOMIZE_ROWS as i32 - 1) * row_gap;
        let row_y = layout.list.y + (layout.list.h - block_h) / 2 + 3 * row_gap;
        let label_w = text.measure(style, "Sleep Timeout");
        assert!(
            (HINT_SIDE_MARGIN..HINT_SIDE_MARGIN + label_w).any(|x| {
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
}
