use start_gfx::Color;

pub const BG: Color = Color::BLACK;
pub const FG: Color = Color::FG;
/// Pure white: the only selection cue in lists and modals.
pub const SELECTED: Color = Color::rgb(255, 255, 255);
pub const MUTED: Color = Color::MUTED;
pub const DIM: Color = Color::DIM;
/// Cabecera: mitad entre gris actual (172,172,172) y blanco (255,255,255).
/// ((255+172)/2, (255+172)/2, (255+172)/2) = (213,213,213)
pub const HEADER: Color = Color::rgb(213, 213, 213);
/// Gris intermedio anterior de cabeceras/etiquetas: 50/50 entre blanco (255,255,255) y gris original de etiquetas (DIM 90,90,90).
/// ((255+90)/2, (255+90)/2, (255+90)/2) = (172,172,172)
pub const BADGE_LABEL: Color = Color::rgb(172, 172, 172);
/// "UI" en cabecera START-UI.
pub const HEADER_UI: Color = Color::rgb(0x87, 0x4B, 0xFF);
pub const FAINT: Color = Color::FAINT;
pub const ACCENT: Color = Color::ACCENT;
pub const ACCENT_DIM: Color = Color::ACCENT_DIM;
pub const HIGHLIGHT: Color = Color::HIGHLIGHT;
pub const HIGHLIGHT_IDLE: Color = Color::HIGHLIGHT_IDLE;
pub const BORDER: Color = Color::BORDER;
pub const TOAST_BG: Color = Color::TOAST_BG;
pub const OK: Color = Color::OK;
pub const WARN: Color = Color::WARN;
pub const CHARGE: Color = Color::CHARGE;

/// Full-width system rows, sized for the 32 px Press Start 2P glyphs.
pub const ROW_HEIGHT: i32 = 64;
/// System-menu rows, proportionally sized for its 24 px Press Start 2P glyphs.
pub const MENU_ROW_HEIGHT: i32 = 48;
/// Compact game rows, sized for the 16 px Press Start 2P glyphs so more games
/// fit on screen and long titles stay readable.
pub const GAME_ROW_HEIGHT: i32 = 32;
/// Vertical inset of the selection bar inside a row.
pub const ROW_INSET: i32 = 4;
/// Horizontal inset of the row text from the selection bar edges.
pub const ROW_TEXT_PAD: i32 = 16;
pub const PAD: i32 = 14;
pub const HEADER_HEIGHT: i32 = 44;
pub const FOOTER_HEIGHT: i32 = 28;
pub const PANEL_TITLE_HEIGHT: i32 = 30;
pub const LEFT_WIDTH_PERCENT: i32 = 40;
