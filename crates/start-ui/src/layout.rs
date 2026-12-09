use start_core::{MENU_COLS, MENU_ITEMS};
use start_gfx::Rect;

use crate::theme;

/// Lado de cada celda de la cuadrícula invisible del menú principal.
pub const MENU_CELL_SIZE: i32 = 100;

/// Fuente única de verdad de la geometría de las listas con franja
/// selectora de todo el sistema (`Settings`, `Customize`, `Wi-Fi`,
/// `Bluetooth`, `Date & Time` y su lista de ciudades, `About`, `Help` y
/// los menús/subdirectorios in-game de `start-player`).
///
/// - Paso entre filas `ROW_STEP = 36` px; franja real `STRIP_HEIGHT = 28`
///   px (separación limpia de 8 px entre franjas).
/// - El rectángulo que recibe [`crate::render::draw_selection_strip`] es
///   la base de la fila (`STRIP_BASE_HEIGHT = 24` px): la franja dibujada
///   se expande 2 px arriba/abajo y 14 px a izquierda/derecha.
/// - Columna centrada uniforme de 528 px (96..624 en 720×480), ensanchada
///   simétricamente solo si el contenido no cabe, con 24 px mínimos de
///   margen lateral.
/// - El bloque de filas se centra en el área útil 56..424 px (centro 240).
pub struct ListLayout;

/// Métricas de lista derivadas proporcionalmente del tamaño de fuente:
/// mismas relaciones tinta/aire-interior/aire-entre-filas a cualquier
/// escala (16 px → franja 28 / paso 36; 24 px → franja 42 / paso 52;
/// 32 px → franja 52 / paso 62).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListMetrics {
    pub font_px: u32,
    pub strip_height: i32,
    pub row_step: i32,
    pub strip_gap: i32,
    /// Altura del rectángulo base que recibe `draw_selection_strip`
    /// (la franja real se expande ±2 px hasta `strip_height`).
    pub strip_base_height: i32,
}

impl ListMetrics {
    pub const fn new(font_px: u32) -> Self {
        let f = font_px as i32;
        // Anclas exactas: 16 → 28, 24 → 42, 32 → 56 (1,75 × fuente).
        let strip_height = f + (3 * f) / 4;
        // Separación entre franjas: 8 px a 16 px, 10 px a 24 px, 12 a 32.
        let strip_gap = f / 4 + 4;
        Self {
            font_px,
            strip_height,
            row_step: strip_height + strip_gap,
            strip_gap,
            strip_base_height: strip_height - 4,
        }
    }

    /// Altura real de un bloque de `count` filas con estas métricas.
    pub const fn block_height(&self, count: usize) -> i32 {
        if count == 0 {
            0
        } else {
            (count as i32 - 1) * self.row_step + self.strip_height
        }
    }

    /// `y` de la franja real de la primera fila centrando el bloque en
    /// el área útil compartida (56..424).
    pub fn block_strip_top(&self, count: usize) -> i32 {
        ListLayout::AREA_TOP_Y + ((ListLayout::AREA_HEIGHT - self.block_height(count)) / 2).max(0)
    }

    /// `y` del rectángulo base de la primera fila (franja + 2 px).
    pub fn block_base_top(&self, count: usize) -> i32 {
        self.block_strip_top(count) + 2
    }

    /// Igual que [`Self::block_base_top`] centrando en `area`.
    pub fn block_base_top_in(&self, area: Rect, count: usize) -> i32 {
        area.y + ((area.h - self.block_height(count)) / 2).max(0) + 2
    }

    /// Filas máximas que caben en el área útil con estas métricas.
    pub fn max_rows(&self) -> usize {
        (((ListLayout::AREA_HEIGHT - self.strip_height) / self.row_step) + 1).max(1) as usize
    }

    /// Rectángulo real de la franja para una fila cuyo rectángulo base
    /// empieza en `base_top` entre `left` y `right`.
    pub fn strip_rect(&self, base_top: i32, left: i32, right: i32) -> Rect {
        Rect::new(
            left - ListLayout::STRIP_TEXT_PAD_PX,
            base_top - 2,
            (right - left) + 2 * ListLayout::STRIP_TEXT_PAD_PX,
            self.strip_height,
        )
    }

    /// Rectángulo base de la fila `index` de un bloque que empieza en
    /// `block_base`.
    pub fn row_base_rect(&self, block_base: i32, index: usize, left: i32, right: i32) -> Rect {
        Rect::new(
            left,
            block_base + index as i32 * self.row_step,
            right - left,
            self.strip_base_height,
        )
    }
}

impl ListLayout {
    /// Paso vertical entre filas de las listas de 16 px (36 px).
    pub const ROW_STEP: i32 = Self::for_font_size(16).row_step;
    /// Altura real de la franja selectora de las listas de 16 px.
    pub const STRIP_HEIGHT: i32 = Self::for_font_size(16).strip_height;
    /// Separación limpia entre franjas consecutivas (36 − 28).
    pub const STRIP_GAP: i32 = Self::ROW_STEP - Self::STRIP_HEIGHT;
    /// Altura del rectángulo base que se pasa a `draw_selection_strip`
    /// (la franja real se expande ±2 px hasta `STRIP_HEIGHT`).
    pub const STRIP_BASE_HEIGHT: i32 = Self::STRIP_HEIGHT - 4;
    /// Ancho base de la columna centrada de las listas de menú.
    pub const COLUMN_WIDTH: i32 = 528;
    /// Margen lateral mínimo al ensanchar la columna.
    pub const COLUMN_MIN_MARGIN: i32 = 24;
    /// Padding horizontal simétrico de la franja alrededor del texto.
    pub const STRIP_TEXT_PAD_PX: i32 = 14;
    /// Área útil vertical para centrar los bloques de filas.
    pub const AREA_TOP_Y: i32 = 56;
    pub const AREA_BOTTOM_Y: i32 = 424;
    pub const AREA_HEIGHT: i32 = Self::AREA_BOTTOM_Y - Self::AREA_TOP_Y;

    /// Métricas proporcionales para listas con fuente de `font_px` px:
    /// 16 px → paso 36 / franja 28; 24 px → paso 52 / franja 42.
    pub const fn for_font_size(font_px: u32) -> ListMetrics {
        ListMetrics::new(font_px)
    }

    /// Bordes (izq, der) de la columna centrada para un contenido de
    /// `needed` px: mínimo `COLUMN_WIDTH`, ensanchando hasta dejar solo
    /// `COLUMN_MIN_MARGIN` px de margen por lado si el texto lo exige.
    pub fn column_edges(screen_w: i32, needed: i32) -> (i32, i32) {
        let max_w = (screen_w - 2 * Self::COLUMN_MIN_MARGIN).max(1);
        let w = needed.max(Self::COLUMN_WIDTH).min(max_w);
        ((screen_w - w) / 2, (screen_w + w) / 2)
    }

    /// Altura real ocupada por un bloque de `count` filas (franjas +
    /// separaciones entre ellas).
    pub fn block_height(count: usize) -> i32 {
        Self::for_font_size(16).block_height(count)
    }

    /// `y` (rectángulo base) de la primera fila de un bloque de `count`
    /// filas centrado en el área útil 56..424.
    pub fn block_base_top(count: usize) -> i32 {
        Self::for_font_size(16).block_base_top(count)
    }

    /// Igual que [`Self::block_base_top`] centrando en `area` (el área de
    /// contenido que reciben los módulos de `start-plugins`).
    pub fn block_base_top_in(area: Rect, count: usize) -> i32 {
        Self::for_font_size(16).block_base_top_in(area, count)
    }

    /// Rectángulo real de la franja para una fila cuyo rectángulo base
    /// empieza en `base_top` (expande ±2 px en vertical, como
    /// `draw_selection_strip`).
    pub fn strip_rect(base_top: i32, left: i32, right: i32) -> Rect {
        Self::for_font_size(16).strip_rect(base_top, left, right)
    }

    /// Rectángulo base (el que recibe `draw_selection_strip`) de la fila
    /// `index` de un bloque cuyo primer rectángulo base empieza en
    /// `block_base`.
    pub fn row_base_rect(block_base: i32, index: usize, left: i32, right: i32) -> Rect {
        Self::for_font_size(16).row_base_rect(block_base, index, left, right)
    }

    /// Máximo de filas que caben en el área útil.
    pub fn max_rows() -> usize {
        Self::for_font_size(16).max_rows()
    }
}

/// Static geometry for the current screen size.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub header: Rect,
    pub footer: Rect,
    pub left: Rect,
    pub right: Rect,
    pub left_list: Rect,
    pub right_list: Rect,
    pub left_rows: usize,
    pub right_rows: usize,
    /// Full-width single column used by the Systems and Games screens.
    pub list: Rect,
    /// Columna centrada uniforme (528 px en 720×480: x=96..624) para las
    /// vistas de lista de menú (Settings, Customize, Wi-Fi, Bluetooth,
    /// Date & Time, About, Help). Misma Y/alto que `list`.
    pub menu_list: Rect,
    /// Row capacity for the 32 px Systems list.
    pub rows: usize,
    /// Row capacity for the compact 16 px Games list.
    pub game_rows: usize,
}

impl Layout {
    pub fn new(width: u32, height: u32) -> Self {
        let width = width as i32;
        let height = height as i32;

        let header_h = theme::HEADER_HEIGHT.min(height / 5).max(28);
        let footer_h = theme::FOOTER_HEIGHT.min(height / 6).max(20);
        let content_y = header_h;
        let content_h = (height - header_h - footer_h).max(1);

        let left_w = (width * theme::LEFT_WIDTH_PERCENT / 100).clamp(170, 320);

        let header = Rect::new(0, 0, width, header_h);
        let footer = Rect::new(0, height - footer_h, width, footer_h);
        let left = Rect::new(0, content_y, left_w, content_h);
        let right = Rect::new(left_w, content_y, width - left_w, content_h);

        let title_h = theme::PANEL_TITLE_HEIGHT.min(content_h / 3);
        let list_y = content_y + theme::PAD + title_h;
        let list_h = (content_y + content_h - theme::PAD - list_y).max(theme::ROW_HEIGHT);
        let rows = (list_h / theme::ROW_HEIGHT).max(1) as usize;
        let game_rows = (list_h / theme::GAME_ROW_HEIGHT).max(1) as usize;

        let left_list = Rect::new(left.x + 8, list_y, (left.w - 16).max(1), list_h);
        let right_list = Rect::new(
            right.x + theme::PAD,
            list_y,
            (right.w - theme::PAD * 2).max(1),
            list_h,
        );

        let menu_w = 528.min((width - 48).max(1));
        let menu_list = Rect::new((width - menu_w) / 2, list_y, menu_w, list_h);

        Self {
            width,
            height,
            header,
            footer,
            left,
            right,
            left_list,
            right_list,
            left_rows: rows,
            right_rows: rows,
            list: Rect::new(theme::PAD, list_y, (width - theme::PAD * 2).max(1), list_h),
            menu_list,
            rows,
            game_rows,
        }
    }

    /// Bordes (izq, der) de la columna centrada para un contenido de
    /// `needed` px: mínimo 528 px, ensanchando hasta dejar solo 24 px de
    /// margen por lado si el texto largo lo exige.
    pub fn centered_column_edges(width: i32, needed: i32) -> (i32, i32) {
        ListLayout::column_edges(width, needed)
    }

    /// Y of the Systems list block, centred on the whole screen so the top
    /// and bottom margins are symmetric. `visible` is the number of rows drawn.
    pub fn systems_rows_y(&self, visible: usize) -> i32 {
        let block = (visible as i32 * theme::ROW_HEIGHT).min(self.list.h);
        (self.height - block) / 2
    }

    /// Y of the system-menu block. Its 24 px rows are smaller than the 32 px
    /// Systems rows, so the four menu options need their own symmetric centring.
    pub fn menu_rows_y(&self, visible: usize) -> i32 {
        let block = (visible as i32 * theme::MENU_ROW_HEIGHT).min(self.list.h);
        (self.height - block) / 2
    }

    /// Origen de la cuadrícula del menú principal: 4x4 celdas de 100x100. Las
    /// dos filas activas (200 px) se centran verticalmente entre la cabecera y
    /// el footer; las filas reservadas quedan por debajo y no dibujan nada.
    pub fn menu_grid_origin(&self) -> (i32, i32) {
        let grid_w = MENU_COLS as i32 * MENU_CELL_SIZE;
        let active_rows = MENU_ITEMS.div_ceil(MENU_COLS);
        let active_h = active_rows as i32 * MENU_CELL_SIZE;
        let x = (self.width - grid_w) / 2;
        let top = self.header.bottom();
        let y = top + ((self.footer.y - top - active_h) / 2).max(0);
        (x, y)
    }

    /// Y del nombre de la celda enfocada, centrado en el hueco entre la
    /// cabecera y la cuadrícula activa para dejar aire simétrico arriba y abajo.
    pub fn menu_label_y(&self, line_height: i32) -> i32 {
        let (_x, grid_y) = self.menu_grid_origin();
        let top = self.header.bottom();
        top + ((grid_y - top - line_height) / 2).max(0)
    }

    /// `y` que centra un bloque de `block_h` px entre `top_bound` y
    /// `bottom_bound`: `top + (bottom - top - block_h) / 2`, con margen
    /// nunca negativo si el bloque no cabe (queda pegado arriba).
    pub fn centered_block_top(&self, top_bound: i32, bottom_bound: i32, block_h: i32) -> i32 {
        top_bound + ((bottom_bound - top_bound - block_h) / 2).max(0)
    }

    /// Bordes horizontales simétricos de las tarjetas de juegos
    /// (`TARJETA` superior + `CONTADOR` inferior) respecto a la portada:
    ///
    /// - `cards_x = right_margin`, donde
    ///   `right_margin = screen_width - (cover.x + cover.w)` (14 px en
    ///   720×480 con la portada de 300×300 en `x=406`).
    /// - `cards_right = cover.x - card_gap`, con `card_gap` la separación
    ///   vertical entre ambas tarjetas (20 px), reutilizada aquí como
    ///   separación entre el borde derecho de las tarjetas y el borde
    ///   izquierdo de la portada.
    /// - `cards_w = cards_right - cards_x` (372 px en 720×480).
    ///
    /// Devuelve `(cards_x, cards_w)`.
    pub fn game_cards_horizontal(&self, cover: Rect, card_gap: i32) -> (i32, i32) {
        let right_margin = self.width - (cover.x + cover.w);
        let cards_x = right_margin;
        let cards_right = cover.x - card_gap;
        let cards_w = (cards_right - cards_x).max(1);
        (cards_x, cards_w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rg34xx_layout_has_expected_geometry() {
        let layout = Layout::new(720, 480);
        assert_eq!(layout.header.h, 44);
        assert_eq!(layout.footer.y, 452);
        assert_eq!(layout.left.w + layout.right.w, 720);
        assert_eq!(layout.rows, 5, "32 px system rows fit five per screen");
        assert_eq!(layout.left_rows, layout.right_rows);
        assert_eq!(layout.list.x, theme::PAD);
        assert_eq!(layout.list.w, 720 - theme::PAD * 2);
        assert_eq!((layout.menu_list.x, layout.menu_list.w), (96, 528));
        assert_eq!(layout.menu_list.right(), 624);
        assert_eq!(Layout::centered_column_edges(720, 200), (96, 624));
        assert_eq!(Layout::centered_column_edges(720, 660), (30, 690));
        assert_eq!(Layout::centered_column_edges(720, 5000), (24, 696));
        assert_eq!(layout.rows, layout.left_rows);
        assert!(
            layout.game_rows > layout.rows,
            "the compact 16 px game list should fit more rows"
        );
        assert_eq!(layout.systems_rows_y(1), (480 - theme::ROW_HEIGHT) / 2);
        assert_eq!(
            layout.systems_rows_y(layout.rows),
            (480 - layout.rows as i32 * theme::ROW_HEIGHT) / 2
        );
        let block = layout.rows as i32 * theme::ROW_HEIGHT;
        let top = layout.systems_rows_y(layout.rows);
        assert_eq!(top, 480 - top - block, "margins must be symmetric");

        let menu_block = 4 * theme::MENU_ROW_HEIGHT;
        let menu_top = layout.menu_rows_y(4);
        assert_eq!(menu_top, 480 - menu_top - menu_block);
        assert_eq!(menu_top, (480 - menu_block) / 2);

        let (grid_x, grid_y) = layout.menu_grid_origin();
        assert_eq!((grid_x, grid_y), (160, 148));
        assert_eq!(grid_x + 4 * MENU_CELL_SIZE, layout.width - grid_x);
        let active_h = 2 * MENU_CELL_SIZE;
        assert_eq!(
            grid_y - layout.header.bottom(),
            layout.footer.y - (grid_y + active_h),
            "the two active rows must be centred between header and footer"
        );
        assert!(grid_y >= layout.header.bottom());
        assert!(grid_y + active_h <= layout.footer.y);

        let label_y = layout.menu_label_y(32);
        assert_eq!(label_y, 80);
        assert!(label_y >= layout.header.bottom());
        assert!(label_y + 32 <= grid_y);
        assert_eq!(
            label_y - layout.header.bottom(),
            grid_y - (label_y + 32),
            "the label must be centred in the gap above the grid"
        );
    }

    #[test]
    fn list_layout_is_the_single_shared_strip_geometry() {
        assert_eq!(ListLayout::ROW_STEP, 36);
        assert_eq!(ListLayout::STRIP_HEIGHT, 28);
        assert_eq!(ListLayout::STRIP_GAP, 8);
        assert_eq!(ListLayout::STRIP_BASE_HEIGHT, 24);
        assert_eq!(ListLayout::COLUMN_WIDTH, 528);
        assert_eq!(ListLayout::STRIP_TEXT_PAD_PX, 14);
        assert_eq!(ListLayout::AREA_TOP_Y, 56);
        assert_eq!(ListLayout::AREA_BOTTOM_Y, 424);
        assert_eq!(ListLayout::AREA_HEIGHT, 368);
        assert_eq!(ListLayout::column_edges(720, 200), (96, 624));
        assert_eq!(ListLayout::column_edges(720, 660), (30, 690));
        assert_eq!(ListLayout::column_edges(720, 5000), (24, 696));
        assert_eq!(ListLayout::block_height(0), 0);
        assert_eq!(ListLayout::block_height(1), 28);
        assert_eq!(ListLayout::block_height(2), 64);
        assert_eq!(ListLayout::block_height(10), 352);
        assert_eq!(ListLayout::block_base_top(1), 228);
        assert_eq!(ListLayout::block_base_top(10), 66);
        assert_eq!(ListLayout::max_rows(), 10);
        let first = ListLayout::strip_rect(ListLayout::block_base_top(2), 96, 624);
        let second = ListLayout::strip_rect(
            ListLayout::block_base_top(2) + ListLayout::ROW_STEP,
            96,
            624,
        );
        assert_eq!(first.h, ListLayout::STRIP_HEIGHT);
        assert_eq!(second.y - first.bottom(), ListLayout::STRIP_GAP);
        assert_eq!(
            (first.x, first.right()),
            (
                96 - ListLayout::STRIP_TEXT_PAD_PX,
                624 + ListLayout::STRIP_TEXT_PAD_PX
            )
        );

        // Proporcionalidad por tamaño de fuente (anclas exactas).
        let m16 = ListLayout::for_font_size(16);
        assert_eq!((m16.strip_height, m16.row_step, m16.strip_gap), (28, 36, 8));
        assert_eq!(m16.strip_base_height, 24);
        let m24 = ListLayout::for_font_size(24);
        assert_eq!(
            (m24.strip_height, m24.row_step, m24.strip_gap),
            (42, 52, 10)
        );
        assert_eq!(m24.strip_base_height, 38);
        let m32 = ListLayout::for_font_size(32);
        assert_eq!(
            (m32.strip_height, m32.row_step, m32.strip_gap),
            (56, 68, 12)
        );
        assert_eq!(m24.block_height(2), 94);
        assert_eq!(m24.max_rows(), 7);
        let r0 = m24.strip_rect(m24.block_base_top(2), 96, 624);
        let r1 = m24.strip_rect(m24.block_base_top(2) + m24.row_step, 96, 624);
        assert_eq!(r0.h, 42);
        assert_eq!(r1.y - r0.bottom(), 10);
    }

    #[test]
    fn game_cards_horizontal_mirrors_the_cover_margins() {
        let layout = Layout::new(720, 480);
        let cover = Rect::new(406, 106, 300, 300);
        let (cards_x, cards_w) = layout.game_cards_horizontal(cover, 20);
        let right_margin = layout.width - (cover.x + cover.w);
        assert_eq!(right_margin, 14);
        assert_eq!(cards_x, right_margin);
        assert_eq!(
            cards_x + cards_w,
            cover.x - 20,
            "separación tarjetas↔portada = separación entre tarjetas"
        );
        assert_eq!((cards_x, cards_w), (14, 372));
    }

    #[test]
    fn centered_block_top_centres_between_bounds() {
        let layout = Layout::new(720, 480);
        // Hueco título(91)..medallones(436) para el bloque de 300 px.
        assert_eq!(layout.centered_block_top(91, 436, 300), 113);
        assert_eq!(layout.centered_block_top(0, 100, 40), 30);
        assert_eq!(
            layout.centered_block_top(10, 50, 300),
            10,
            "un bloque que no cabe queda pegado al límite superior"
        );
    }

    #[test]
    fn tiny_layout_never_has_zero_rows() {
        let layout = Layout::new(320, 240);
        assert!(layout.left_rows >= 1);
        assert!(layout.right.w > 0);
    }
}
