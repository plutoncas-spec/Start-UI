use start_gfx::Color;

pub const BG: Color = Color::BLACK;
pub const FG: Color = Color::FG;
/// Pure white: the only selection cue in lists and modals.
/// Equivalent to `Color::WHITE`; the focus always wins over ON purple.
pub const SELECTED: Color = Color::WHITE;
/// Gris del texto no seleccionado en listas y filas: 0x72 opaco, un paso más
/// oscuro que el gris histórico para que el blanco puro del foco destaque.
/// El renderizador mantiene su silueta negra al 50 % (`alpha = 128`).
pub const MUTED: Color = Color::rgb(0x72, 0x72, 0x72);
pub const DIM: Color = Color::DIM;
/// Cabecera: mitad entre gris actual (172,172,172) y blanco (255,255,255).
/// ((255+172)/2, (255+172)/2, (255+172)/2) = (213,213,213)
pub const HEADER: Color = Color::WHITE;
/// Gris intermedio anterior de cabeceras/etiquetas: 50/50 entre blanco (255,255,255) y gris original de etiquetas (DIM 90,90,90).
/// ((255+90)/2, (255+90)/2, (255+90)/2) = (172,172,172)
pub const BADGE_LABEL: Color = Color::WHITE;
/// Gris neutro claro sin tinte azulado (`#B0B0B4`) para el título de la
/// cabecera de sección (incluido el indicador de carrusel) y las etiquetas
/// de acción junto a los medallones inferiores. El resto de textos de
/// contenido sigue en blanco puro (`SELECTED`/`HEADER`/`BADGE_LABEL`).
pub const HEADER_GRAY: Color = Color::rgb(176, 176, 180);
/// "UI" en cabecera START-UI.
pub const HEADER_UI: Color = Color::rgb(0x87, 0x4B, 0xFF);
/// Color activo de switches ON: #874BFFFF (alfa 0xFF, opaco).
pub const ACTIVE: Color = Color::rgb(0x87, 0x4B, 0xFF);
/// Contorno negro al 50% alrededor del switch activo.
pub const ACTIVE_OUTLINE_ALPHA: u8 = 128;

/// Regla global de color: con foco, blanco puro; sin foco, violeta si está
/// activo/encendido y gris estándar si está apagado. El renderizador de texto
/// añade siempre su silueta negra al 50% (`TEXT_OUTLINE_ALPHA`).
pub const fn focus_color(selected: bool, active: bool) -> Color {
    if selected {
        Color::WHITE
    } else if active {
        ACTIVE
    } else {
        MUTED
    }
}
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
pub const GAME_ROW_HEIGHT: i32 = 40;
/// Vertical inset of the selection bar inside a row.
pub const ROW_INSET: i32 = 4;
/// Horizontal inset of the row text from the selection bar edges.
pub const ROW_TEXT_PAD: i32 = 16;
pub const PAD: i32 = 14;
pub const HEADER_HEIGHT: i32 = 44;
pub const FOOTER_HEIGHT: i32 = 28;
pub const PANEL_TITLE_HEIGHT: i32 = 30;
pub const LEFT_WIDTH_PERCENT: i32 = 40;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_gray_is_the_light_neutral_gray_and_scope_is_limited() {
        assert_eq!(HEADER_GRAY, Color::rgb(176, 176, 180));
        // El resto de superficies de texto de contenido sigue en blanco.
        assert_eq!(SELECTED, Color::WHITE);
        assert_eq!(HEADER, Color::WHITE);
        assert_eq!(BADGE_LABEL, Color::WHITE);
    }
}
