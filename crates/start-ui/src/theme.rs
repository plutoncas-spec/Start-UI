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

/// Tinte principal del acento: mezcla desde blanco puro hacia el acento
/// en este porcentaje (cabecera de sección, etiqueta de acción junto al
/// medallón e iconos dentro de las tarjetas; los textos van en blanco
/// puro). Conserva ≥6,2:1 sobre negro.
pub const ACCENT_TINT_MEDIUM_PCT: u8 = 62;
/// Tinte de marcos del acento, solo para anillos/marcos de tarjetas y
/// portada: máxima presencia sobre cualquier wallpaper. Decorativo:
/// conserva ≥4,2:1 sobre negro incluso en el peor caso (Cobalt).
pub const ACCENT_TINT_STRONG_PCT: u8 = 78;
/// Gris neutro luminoso (sin tinte azulado) del título de cabecera
/// cuando el acento activo es `Default` (con cualquier otro color se
/// usa el tinte principal).
pub const HEADER_DEFAULT: Color = Color::rgb(176, 176, 180);
/// Gris neutro luminoso de las etiquetas de acción de los medallones
/// cuando el acento activo es `Default`: el mismo tono que la cabecera.
pub const BADGE_LABEL_DEFAULT: Color = Color::rgb(176, 176, 180);

/// Tintes derivados del acento elegido: niveles principal y de marcos
/// por mezcla desde blanco puro, más el trazo `badge_ink` fijo en el
/// gris neutro `rgb(84, 84, 88)` en todos los temas (contorno y
/// divisor `L | R`) y el glifo `badge_glyph` en el color puro del
/// acento (gris neutro en `Default`). Con
/// `AccentColor::Default` ([`AccentTints::WHITE`]) los niveles son
/// blanco puro y ambos trazos son el mismo gris neutro. Se calcula
/// una vez por frame/sitio, nunca píxel a píxel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccentTints {
    pub medium: Color,
    pub strong: Color,
    pub badge_ink: Color,
    pub badge_glyph: Color,
}

impl AccentTints {
    pub const WHITE: Self = Self {
        medium: Color::WHITE,
        strong: Color::WHITE,
        badge_ink: Color::rgb(84, 84, 88),
        badge_glyph: Color::rgb(84, 84, 88),
    };
}

/// Tintes del acento elegido por mezcla desde blanco puro.
pub fn accent_tints(accent: AccentColor) -> AccentTints {
    if accent == AccentColor::Default {
        return AccentTints::WHITE;
    }
    let [r, g, b] = accent.rgb();
    let accent_color = Color::rgb(r, g, b);
    let medium = Color::tint_white(Color::WHITE, accent_color, ACCENT_TINT_MEDIUM_PCT);
    AccentTints {
        medium,
        strong: Color::tint_white(Color::WHITE, accent_color, ACCENT_TINT_STRONG_PCT),
        badge_ink: Color::rgb(84, 84, 88),
        badge_glyph: accent_color,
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
        assert_eq!(coral.medium, Color::rgb(255, 176, 147));
        assert_eq!(coral.strong, Color::rgb(255, 155, 119));
        assert_eq!(coral.badge_ink, Color::rgb(84, 84, 88));
        assert_eq!(coral.badge_glyph, Color::rgb(255, 127, 80));
        let cobalt = accent_tints(AccentColor::Cobalt);
        assert_eq!(cobalt.medium, Color::rgb(97, 141, 203));
        assert_eq!(cobalt.strong, Color::rgb(56, 111, 189));
        assert_eq!(cobalt.badge_ink, Color::rgb(84, 84, 88));
        assert_eq!(cobalt.badge_glyph, Color::rgb(0, 71, 171));
        // `badge_ink` es el gris neutro fijo en todos los temas; el
        // glifo usa el color puro del acento (gris neutro en `Default`).
        for accent in AccentColor::ALL {
            let [r, g, b] = accent.rgb();
            let expected_glyph = if accent == AccentColor::Default {
                Color::rgb(84, 84, 88)
            } else {
                Color::rgb(r, g, b)
            };
            assert_eq!(
                accent_tints(accent).badge_ink,
                Color::rgb(84, 84, 88),
                "{accent:?} badge_ink"
            );
            assert_eq!(
                accent_tints(accent).badge_glyph,
                expected_glyph,
                "{accent:?} badge_glyph"
            );
        }
    }

    #[test]
    fn accent_tints_keep_wcag_contrast_on_black() {
        // Peor caso teórico: Cobalt en ambos niveles de tinte
        // (principal ≈6,2:1, marcos ≈4,2:1 sobre negro; marcos es
        // decorativo). `badge_ink` es un gris neutro fijo en todos los
        // temas, así que no entra en esta tabla de contrastes.
        for accent in AccentColor::ALL {
            let tints = accent_tints(accent);
            assert!(
                contrast_on_black(tints.medium) >= 6.0,
                "{accent:?} medium contrast"
            );
            assert!(
                contrast_on_black(tints.strong) >= 4.0,
                "{accent:?} strong contrast"
            );
        }
    }
}
