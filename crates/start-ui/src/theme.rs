use start_core::AccentColor;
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

/// Tinte sutil del acento: mezcla desde blanco puro hacia el acento en
/// este porcentaje (título del juego, fila seleccionada de `Systems`,
/// texto/iconos de tarjetas, contador, tarjeta vacía, etiqueta junto al
/// medallón). Conserva ≥13,8:1 de contraste sobre negro.
pub const ACCENT_TINT_SUBTLE_PCT: u8 = 24;
/// Tinte medio del acento (título de cabecera de sección y relleno +
/// divisor de los medallones inferiores: mismo tono en ambos). Conserva
/// ≥8,5:1 sobre negro (también la letra negra del medallón sobre el
/// relleno teñido).
pub const ACCENT_TINT_MEDIUM_PCT: u8 = 48;
/// Tinte fuerte del acento, solo para marcos/anillos (tarjetas, portada):
/// máxima presencia sobre cualquier wallpaper. Conserva ≥5,4:1 sobre
/// negro incluso en el peor caso (Cobalt).
pub const ACCENT_TINT_STRONG_PCT: u8 = 68;

/// Tres niveles de tinte derivados del acento elegido (o blanco puro con
/// `AccentColor::Default`). Se calcula una vez por frame/sitio, nunca
/// píxel a píxel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccentTints {
    pub subtle: Color,
    pub medium: Color,
    pub strong: Color,
}

impl AccentTints {
    pub const WHITE: Self = Self {
        subtle: Color::WHITE,
        medium: Color::WHITE,
        strong: Color::WHITE,
    };
}

/// Tintes del acento elegido por mezcla desde blanco puro.
pub fn accent_tints(accent: AccentColor) -> AccentTints {
    if accent == AccentColor::Default {
        return AccentTints::WHITE;
    }
    let [r, g, b] = accent.rgb();
    let accent_color = Color::rgb(r, g, b);
    AccentTints {
        subtle: Color::tint_white(Color::WHITE, accent_color, ACCENT_TINT_SUBTLE_PCT),
        medium: Color::tint_white(Color::WHITE, accent_color, ACCENT_TINT_MEDIUM_PCT),
        strong: Color::tint_white(Color::WHITE, accent_color, ACCENT_TINT_STRONG_PCT),
    }
}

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

    fn luminance(color: Color) -> f32 {
        let linear = |channel: u8| -> f32 {
            let c = f32::from(channel) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }

    fn contrast_on_black(color: Color) -> f32 {
        (luminance(color) + 0.05) / 0.05
    }

    #[test]
    fn accent_tints_match_the_curated_table() {
        assert_eq!(accent_tints(AccentColor::Default), AccentTints::WHITE);
        let coral = accent_tints(AccentColor::Coral);
        assert_eq!(coral.subtle, Color::rgb(255, 224, 213));
        assert_eq!(coral.medium, Color::rgb(255, 194, 171));
        assert_eq!(coral.strong, Color::rgb(255, 168, 136));
        let cobalt = accent_tints(AccentColor::Cobalt);
        assert_eq!(cobalt.subtle, Color::rgb(194, 211, 235));
        assert_eq!(cobalt.medium, Color::rgb(133, 167, 215));
        assert_eq!(cobalt.strong, Color::rgb(82, 130, 198));
    }

    #[test]
    fn accent_tints_keep_wcag_contrast_on_black() {
        // Peor caso teórico: Cobalt en los tres niveles
        // (sutil ≈13,8:1, medio ≈8,5:1, fuerte ≈5,4:1 sobre negro).
        // Los umbrales dejan margen de redondeo sin bajar de AA.
        for accent in AccentColor::ALL {
            let tints = accent_tints(accent);
            assert!(
                contrast_on_black(tints.subtle) >= 13.0,
                "{accent:?} subtle contrast"
            );
            assert!(
                contrast_on_black(tints.medium) >= 8.0,
                "{accent:?} medium contrast"
            );
            assert!(
                contrast_on_black(tints.strong) >= 5.0,
                "{accent:?} strong contrast"
            );
        }
    }
}
