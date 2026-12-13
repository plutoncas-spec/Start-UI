//! Shared allocation-free key/value row helpers for plugin screens.

use std::fmt::{self, Write};

use start_gfx::{Color, Framebuffer, Rect, TextRenderer, TextStyle};
use start_ui::layout::ListLayout;
use start_ui::render::centered_text_y;
use start_ui::render::draw_adjustable_value as render_adjustable_value;
use start_ui::theme;

/// Paso vertical de fila compartido por todo el sistema
/// (`ListLayout::ROW_STEP`, 34 px); la franja real mide 28 px.
pub const ROW_HEIGHT: i32 = ListLayout::for_font_size(16).row_step;

pub struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    pub fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Default for StackBuf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.len + s.len() > N {
            return Err(fmt::Error);
        }
        self.buf[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// Vertical origin (top del rectángulo base de la franja de la primera
/// fila) de un bloque de `count` filas centrado en `area`, con la
/// geometría única `ListLayout`.
pub fn block_y(area: Rect, count: usize) -> i32 {
    ListLayout::for_font_size(16).block_base_top_in(area, count)
}

/// A crisp 16 px label on the left, using the global focus/active colour rule.
pub fn draw_label(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    area: Rect,
    y: i32,
    label: &str,
    selected: bool,
    active: bool,
) {
    let max_label = (area.w / 2 - 16).max(0);
    let color = theme::focus_color(selected, active);
    // Etiqueta centrada por su tinta real en la franja real (28 px sobre
    // el paso compartido de 34 px), igual que en el resto de listas.
    let row_rect = ListLayout::for_font_size(16).strip_rect(y, area.x, area.right());
    let label_y = centered_text_y(text, TextStyle::Body, label, row_rect);
    if selected {
        text.draw_truncated_selected(
            fb,
            TextStyle::Body,
            area.x,
            label_y,
            max_label,
            label,
            color,
        );
    } else {
        text.draw_truncated(
            fb,
            TextStyle::Body,
            area.x,
            label_y,
            max_label,
            label,
            color,
        );
    }
}

/// Right-aligned 16 px value, right-aligned inside the row's half.
pub fn draw_value(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    area: Rect,
    y: i32,
    value: &str,
    color: Color,
    selected: bool,
) {
    let right = area.right() - 8;
    let max_value = (area.w / 2).max(80);
    // Valor centrado por su tinta real en la franja real.
    let row_rect = ListLayout::for_font_size(16).strip_rect(y, area.x, area.right());
    let value_y = centered_text_y(text, TextStyle::Body, value, row_rect);
    if text.measure(TextStyle::Body, value) <= max_value {
        let x = right - text.measure(TextStyle::Body, value);
        if selected {
            text.draw_selected(fb, TextStyle::Body, x, value_y, value, color);
        } else {
            text.draw(fb, TextStyle::Body, x, value_y, value, color);
        }
    } else if selected {
        text.draw_truncated_selected(
            fb,
            TextStyle::Body,
            right - max_value,
            value_y,
            max_value,
            value,
            color,
        );
    } else {
        text.draw_truncated(
            fb,
            TextStyle::Body,
            right - max_value,
            value_y,
            max_value,
            value,
            color,
        );
    }
}

/// Same right-aligned 16 px value, but wrapped in the shared `◀ valor ▶`
/// selector used by every row that Left/Right can adjust.
pub fn draw_adjustable_value(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    area: Rect,
    y: i32,
    value: &str,
    color: Color,
    selected: bool,
) {
    // Valor centrado por su tinta real en la franja real.
    let row_rect = ListLayout::for_font_size(16).strip_rect(y, area.x, area.right());
    let value_y = centered_text_y(text, TextStyle::Body, value, row_rect);
    render_adjustable_value(
        fb,
        text,
        TextStyle::Body,
        area.right() - 8,
        value_y,
        (area.w / 2).max(80),
        value,
        selected,
        color,
    );
}

/// Ensancha `area` simétricamente si etiqueta + valor + 20 px no caben en
/// los 528 px de la columna, respetando 24 px mínimos de margen lateral.
fn widened_area(area: Rect, fb_w: i32, text: &TextRenderer, label: &str, value: &str) -> Rect {
    let needed = text.measure(TextStyle::Body, label) + 20 + text.measure(TextStyle::Body, value);
    if needed <= area.w {
        return area;
    }
    let w = needed.min((fb_w - 48).max(1));
    Rect::new((fb_w - w) / 2, area.y, w, area.h)
}

/// A crisp 16 px label on the left and its value on the right, both in
/// the normal foreground white (`theme::FG`) with the usual text outline:
/// solo lectura informativa (About), sin estado de foco que resaltar.
pub fn draw_key_value(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    area: Rect,
    y: i32,
    label: &str,
    value: &str,
    selected: bool,
) {
    let area = widened_area(area, fb.width() as i32, text, label, value);
    let max_label = (area.w / 2 - 16).max(0);
    let row_rect = ListLayout::for_font_size(16).strip_rect(y, area.x, area.right());
    let label_y = centered_text_y(text, TextStyle::Body, label, row_rect);
    text.draw_truncated(
        fb,
        TextStyle::Body,
        area.x,
        label_y,
        max_label,
        label,
        theme::FG,
    );
    draw_value(fb, text, area, y, value, theme::FG, selected);
}

/// Etiqueta y valor con selector para una fila ajustable con Izquierda/Derecha.
pub fn draw_adjustable_key_value(
    fb: &mut Framebuffer,
    text: &TextRenderer,
    area: Rect,
    y: i32,
    label: &str,
    value: &str,
    selected: bool,
) {
    let area = widened_area(area, fb.width() as i32, text, label, value);
    draw_label(fb, text, area, y, label, selected, false);
    draw_adjustable_value(
        fb,
        text,
        area,
        y,
        value,
        theme::focus_color(selected, false),
        selected,
    );
}
