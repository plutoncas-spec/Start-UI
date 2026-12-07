use start_core::{MENU_COLS, MENU_ITEMS};
use start_gfx::Rect;

use crate::theme;

/// Lado de cada celda de la cuadrícula invisible del menú principal.
pub const MENU_CELL_SIZE: i32 = 100;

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
        let max_w = (width - 48).max(1);
        let w = needed.max(528).min(max_w);
        ((width - w) / 2, (width + w) / 2)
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
    fn tiny_layout_never_has_zero_rows() {
        let layout = Layout::new(320, 240);
        assert!(layout.left_rows >= 1);
        assert!(layout.right.w > 0);
    }
}
