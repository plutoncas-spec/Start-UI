use start_gfx::Rect;

use crate::theme;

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
            rows,
            game_rows,
        }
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
    }

    #[test]
    fn tiny_layout_never_has_zero_rows() {
        let layout = Layout::new(320, 240);
        assert!(layout.left_rows >= 1);
        assert!(layout.right.w > 0);
    }
}
