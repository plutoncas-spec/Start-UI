//! Animaciones puras del launcher sobre búferes `u32` ya dibujados.
//!
//! Aquí vive la composición del deslizamiento horizontal entre pestañas del
//! carrusel (`Systems` / `AllGames` / `Favorites` / `RecentGames`): la sesión
//! captura la pestaña saliente una sola vez, renderiza la entrante una sola
//! vez y cada fotograma intermedio se compone copiando filas con
//! `copy_from_slice`, sin volver a dibujar la pantalla. La curva es la misma
//! `cubic_out` de las transiciones entrada/salida de juego en `start-player`
//! (`transition.rs`); se duplica aquí porque `start-ui` no puede depender de
//! `start-player` (la dependencia es la inversa).

use std::time::Duration;

/// Duración del deslizamiento entre pestañas: 160 ms ≈ 10 frames a 60 FPS
/// en la pantalla 720×480 de la RG34XX. Es la única constante a ajustar si en
/// dispositivo se percibe demasiado rápido o demasiado lento.
pub const TAB_SLIDE_DURATION: Duration = Duration::from_millis(160);

/// Duración del micro-rebote elástico de portada/tarjetas (y de la fila
/// seleccionada en Systems): 120 ms (≈7 frames a 60 FPS). Sin capturas
/// ni reescalado: los elementos se dibujan desplazados unos píxeles y
/// vuelven a su sitio.
pub const TAB_NUDGE_DURATION: Duration = Duration::from_millis(120);

/// Amplitud máxima del micro-rebote, en píxeles. 6 px es el máximo
/// simétrico prudente medido en 720×480: deja ≥1 px de aire en todas las
/// direcciones (abajo manda: el alfa de portada/contador llega a 421 y la
/// valla más cercana, medallion_paint_top, está en 428).
pub const TAB_NUDGE_AMPLITUDE_PX: i32 = 6;

/// Desplazamiento del micro-rebote transcurridos `elapsed`:
/// `amplitude * 4t(1-t)` con `t = elapsed / TAB_NUDGE_DURATION`
/// clampado a `[0, 1]` (parábola suave de ida y vuelta). Arranca en 0,
/// alcanza exactamente `amplitude` en la mitad (60 ms, con signo) y
/// vuelve a 0 al cumplirse la duración (saturado después). Nunca
/// desborda: |resultado| ≤ |amplitude|.
pub fn nudge_offset(elapsed: Duration, amplitude: i32) -> i32 {
    let t = (elapsed.as_secs_f32() / TAB_NUDGE_DURATION.as_secs_f32()).clamp(0.0, 1.0);
    (amplitude as f32 * 4.0 * t * (1.0 - t)).round() as i32
}

/// `cubic_out`: `1 - (1 - t)^3` con `t` clampado a `0.0..=1.0`.
/// Salida rápida y asentamiento suave (misma curva que las fases de
/// entrada/salida de juego en `start-player::transition::cubic_out`).
pub fn cubic_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

/// Desplazamiento en píxeles a aplicar transcurrido `elapsed` para un ancho
/// de pantalla `width`: `round(cubic_out(elapsed / duración) * width)`,
/// clampado a `0..=width`. Monótono creciente; a partir de la duración
/// permanece saturado en `width`.
pub fn tab_slide_offset(elapsed: Duration, width: u32) -> usize {
    let width = width as usize;
    if width == 0 {
        return 0;
    }
    let t = (elapsed.as_secs_f32() / TAB_SLIDE_DURATION.as_secs_f32()).clamp(0.0, 1.0);
    let offset = (cubic_out(t) * width as f32).round() as usize;
    offset.min(width)
}

/// Compone en `out` el fotograma del deslizamiento horizontal entre `prev`
/// (pestaña saliente) y `next` (entrante), ambos de `width`×`height` píxeles
/// empaquetados sin pitch (formato de `start_gfx::Framebuffer`).
///
/// `direction >= 0` avanza (R1): el contenido se desplaza hacia la izquierda
/// y la entrante aparece por la derecha. `direction < 0` retrocede (L1): se
/// desplaza hacia la derecha y la entrante aparece por la izquierda.
/// `offset_px` es el desplazamiento ya aplicado por la curva (ver
/// [`tab_slide_offset`]); con 0 el resultado es `prev` en ambos sentidos y
/// con `width` o más es `next`.
///
/// Guarda de seguridad: si algún búfer es más corto que `width * height` se
/// cae a copia directa de `next` (o de `prev` si `next` tampoco cabe), en vez
/// de indexar fuera de rango; nunca entra en pánico.
///
/// No debe llamarse con `out` solapado con `prev` o `next`: la sesión
/// conserva los tres búferes separados a propósito.
pub fn compose_tab_slide(
    prev: &[u32],
    next: &[u32],
    width: u32,
    height: u32,
    offset_px: usize,
    direction: i32,
    out: &mut [u32],
) {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return;
    }
    let expected = w.saturating_mul(h);
    if prev.len() < expected || next.len() < expected || out.len() < expected {
        // Respaldo instantáneo: preferir la entrante, como en
        // `ensure_same_size` de las transiciones de juego.
        if next.len() >= expected && out.len() >= expected {
            out[..expected].copy_from_slice(&next[..expected]);
        } else if prev.len() >= expected && out.len() >= expected {
            out[..expected].copy_from_slice(&prev[..expected]);
        }
        return;
    }

    let offset = offset_px.min(w);
    if direction >= 0 {
        // Hacia la izquierda: primero el resto visible de la saliente
        // (desplazada a la izquierda), después la entrante por la derecha.
        let keep_prev = w - offset;
        for y in 0..h {
            let row = y * w;
            out[row..row + keep_prev].copy_from_slice(&prev[row + offset..row + w]);
            out[row + keep_prev..row + w].copy_from_slice(&next[row..row + offset]);
        }
    } else {
        // Hacia la derecha: primero la entrante por la izquierda, después el
        // resto visible de la saliente (desplazada a la derecha).
        let keep_prev = w - offset;
        for y in 0..h {
            let row = y * w;
            out[row..row + offset].copy_from_slice(&next[row + keep_prev..row + w]);
            out[row + offset..row + w].copy_from_slice(&prev[row..row + keep_prev]);
        }
    }
}

/// Compone el deslizamiento horizontal de una **región** rectangular.
///
/// `prev` y `next` son búferes empaquetados de `region_w`×`region_h` (solo la
/// región que se desplaza: tira del título de sección o banda de contenido),
/// mientras que `out` es el framebuffer completo con su `out_stride` y la
/// región se escribe en `(out_x, out_y)`. Todo lo que quede fuera del
/// rectángulo destino permanece intacto: así la barra de estado superior y
/// los medallones inferiores quedan 100 % estáticos durante el slide.
///
/// Mismas convenciones que [`compose_tab_slide`]: `direction >= 0` desplaza
/// hacia la izquierda (entrante por la derecha) y `< 0` hacia la derecha;
/// `offset_px` clampado a `region_w`. Ante búferes cortos o un rectángulo
/// que no cabe en `out`, cae a copia directa de la entrante (o no toca nada
/// si ni eso cabe) sin entrar en pánico.
#[allow(clippy::too_many_arguments)]
pub fn compose_tab_slide_region(
    prev: &[u32],
    next: &[u32],
    region_w: u32,
    region_h: u32,
    out: &mut [u32],
    out_stride: u32,
    out_x: u32,
    out_y: u32,
    offset_px: usize,
    direction: i32,
) {
    let rw = region_w as usize;
    let rh = region_h as usize;
    let stride = out_stride as usize;
    let x0 = out_x as usize;
    let y0 = out_y as usize;
    if rw == 0 || rh == 0 || stride == 0 || x0 + rw > stride {
        return;
    }
    let area = rw.saturating_mul(rh);
    // Comprobación estricta: el rectángulo destino completo debe caber.
    let dst_fit =
        y0 + rh <= out.len().div_ceil(stride) && out.len() >= (y0 + rh - 1) * stride + x0 + rw;
    if !dst_fit {
        return;
    }
    if prev.len() < area || next.len() < area {
        // Respaldo instantáneo de la región: copiar la entrante (o la
        // saliente si aquella no cabe) fila a fila sobre el rectángulo.
        let src = if next.len() >= area {
            next
        } else if prev.len() >= area {
            prev
        } else {
            return;
        };
        for row in 0..rh {
            let dst_row = (y0 + row) * stride + x0;
            out[dst_row..dst_row + rw].copy_from_slice(&src[row * rw..row * rw + rw]);
        }
        return;
    }

    let offset = offset_px.min(rw);
    if direction >= 0 {
        let keep_prev = rw - offset;
        for row in 0..rh {
            let src_row = row * rw;
            let dst_row = (y0 + row) * stride + x0;
            out[dst_row..dst_row + keep_prev]
                .copy_from_slice(&prev[src_row + offset..src_row + rw]);
            out[dst_row + keep_prev..dst_row + rw]
                .copy_from_slice(&next[src_row..src_row + offset]);
        }
    } else {
        let keep_prev = rw - offset;
        for row in 0..rh {
            let src_row = row * rw;
            let dst_row = (y0 + row) * stride + x0;
            out[dst_row..dst_row + offset]
                .copy_from_slice(&next[src_row + keep_prev..src_row + rw]);
            out[dst_row + offset..dst_row + rw]
                .copy_from_slice(&prev[src_row..src_row + keep_prev]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffers_4x2() -> (Vec<u32>, Vec<u32>) {
        let prev: Vec<u32> = (0..8).collect();
        let next: Vec<u32> = (100..108).collect();
        (prev, next)
    }

    #[test]
    fn cubic_out_bounds_and_clamp() {
        assert_eq!(cubic_out(0.0), 0.0);
        assert_eq!(cubic_out(1.0), 1.0);
        assert!((cubic_out(0.5) - 0.875).abs() < 1e-6);
        assert_eq!(cubic_out(-1.0), 0.0);
        assert_eq!(cubic_out(2.0), 1.0);
    }

    #[test]
    fn offset_zero_and_full_duration() {
        assert_eq!(tab_slide_offset(Duration::ZERO, 720), 0);
        assert_eq!(tab_slide_offset(TAB_SLIDE_DURATION, 720), 720);
        assert_eq!(tab_slide_offset(Duration::from_secs(5), 720), 720);
        assert_eq!(tab_slide_offset(Duration::from_millis(80), 720), 630);
        assert_eq!(tab_slide_offset(Duration::from_millis(80), 0), 0);
    }

    #[test]
    fn offset_is_monotonic_and_never_exceeds_width() {
        let mut last = 0;
        for ms in (0..=320).step_by(8) {
            let offset = tab_slide_offset(Duration::from_millis(ms), 720);
            assert!(offset >= last, "offset retrocedió en {ms} ms");
            assert!(offset <= 720);
            last = offset;
        }
        assert_eq!(last, 720);
    }

    #[test]
    fn nudge_starts_and_ends_at_zero_with_peak_at_midpoint() {
        assert_eq!(TAB_NUDGE_DURATION, Duration::from_millis(120));
        assert_eq!(TAB_NUDGE_AMPLITUDE_PX, 6);
        // 0 px en t=0, exactamente ±4 px a los 60 ms, 0 px desde los 120 ms.
        assert_eq!(nudge_offset(Duration::ZERO, 4), 0);
        assert_eq!(nudge_offset(Duration::ZERO, -4), 0);
        assert_eq!(nudge_offset(Duration::from_millis(60), 4), 4);
        assert_eq!(nudge_offset(Duration::from_millis(60), -4), -4);
        assert_eq!(nudge_offset(TAB_NUDGE_DURATION, 4), 0);
        assert_eq!(nudge_offset(TAB_NUDGE_DURATION, -4), 0);
        assert_eq!(nudge_offset(Duration::from_secs(2), 4), 0);
    }

    #[test]
    fn nudge_rises_then_falls_within_amplitude() {
        let mut prev = 0;
        for ms in (0..=60).step_by(10) {
            let v = nudge_offset(Duration::from_millis(ms), 4);
            assert!(v >= prev && v <= 4, "subida no monótona en {ms} ms: {v}");
            prev = v;
        }
        assert_eq!(prev, 4);
        for ms in (60..=120).step_by(10) {
            let v = nudge_offset(Duration::from_millis(ms), 4);
            assert!(v <= prev && v >= 0, "bajada no monótona en {ms} ms: {v}");
            prev = v;
        }
        assert_eq!(prev, 0);
        assert_eq!(nudge_offset(Duration::from_millis(60), 7), 7);
        assert_eq!(nudge_offset(Duration::from_millis(60), -3), -3);
    }

    #[test]
    fn compose_at_zero_offset_shows_prev_in_both_directions() {
        let (prev, next) = buffers_4x2();
        let mut out = vec![u32::MAX; 8];
        compose_tab_slide(&prev, &next, 4, 2, 0, 1, &mut out);
        assert_eq!(out, prev);
        compose_tab_slide(&prev, &next, 4, 2, 0, -1, &mut out);
        assert_eq!(out, prev);
    }

    #[test]
    fn compose_at_full_offset_shows_next_in_both_directions() {
        let (prev, next) = buffers_4x2();
        let mut out = vec![u32::MAX; 8];
        compose_tab_slide(&prev, &next, 4, 2, 4, 1, &mut out);
        assert_eq!(out, next);
        compose_tab_slide(&prev, &next, 4, 2, 4, -1, &mut out);
        assert_eq!(out, next);
        // Offset más allá del ancho: mismo resultado, sin desbordar.
        compose_tab_slide(&prev, &next, 4, 2, 999, 1, &mut out);
        assert_eq!(out, next);
        compose_tab_slide(&prev, &next, 4, 2, 999, -1, &mut out);
        assert_eq!(out, next);
    }

    #[test]
    fn compose_halfway_left_slide_copies_row_segments() {
        let (prev, next) = buffers_4x2();
        let mut out = vec![u32::MAX; 8];
        // Hacia la izquierda, offset 2: resto de prev a la izquierda y
        // comienzo de next a la derecha, fila a fila sin sangrado.
        compose_tab_slide(&prev, &next, 4, 2, 2, 1, &mut out);
        assert_eq!(out, vec![2, 3, 100, 101, 6, 7, 104, 105]);
    }

    #[test]
    fn compose_halfway_right_slide_copies_row_segments() {
        let (prev, next) = buffers_4x2();
        let mut out = vec![u32::MAX; 8];
        // Hacia la derecha, offset 2: final de next a la izquierda y resto
        // de prev a la derecha, fila a fila sin sangrado.
        compose_tab_slide(&prev, &next, 4, 2, 2, -1, &mut out);
        assert_eq!(out, vec![102, 103, 0, 1, 106, 107, 4, 5]);
    }

    #[test]
    fn compose_odd_width_and_single_pixel_offset() {
        let prev: Vec<u32> = (0..9).collect();
        let next: Vec<u32> = (100..109).collect();
        let mut out = vec![u32::MAX; 9];
        compose_tab_slide(&prev, &next, 3, 3, 1, 1, &mut out);
        assert_eq!(out, vec![1, 2, 100, 4, 5, 103, 7, 8, 106]);
        compose_tab_slide(&prev, &next, 3, 3, 1, -1, &mut out);
        assert_eq!(out, vec![102, 0, 1, 105, 3, 4, 108, 6, 7]);
    }

    #[test]
    fn compose_identical_buffers_is_identity_at_the_ends_and_when_uniform() {
        // Con prev == next, componer a mitad desplaza el contenido: solo es
        // identidad en los extremos (offset 0 y offset completo)…
        let frame: Vec<u32> = (0..12).map(|i| i * 7).collect();
        let mut out = vec![u32::MAX; 12];
        compose_tab_slide(&frame, &frame, 4, 3, 0, 1, &mut out);
        assert_eq!(out, frame);
        compose_tab_slide(&frame, &frame, 4, 3, 4, -1, &mut out);
        assert_eq!(out, frame);
        // …o si cada fila es uniforme, caso en el que desplazar no cambia
        // ningún píxel.
        let uniform: Vec<u32> = vec![
            10, 10, 10, 10, //
            20, 20, 20, 20, //
            30, 30, 30, 30,
        ];
        compose_tab_slide(&uniform, &uniform, 4, 3, 2, 1, &mut out);
        assert_eq!(out, uniform);
        compose_tab_slide(&uniform, &uniform, 4, 3, 3, -1, &mut out);
        assert_eq!(out, uniform);
    }

    #[test]
    fn compose_with_short_buffer_falls_back_without_panicking() {
        let (prev, next) = buffers_4x2();
        let mut out = vec![u32::MAX; 8];
        // prev corto: respaldo a copia directa de next.
        compose_tab_slide(&prev[..3], &next, 4, 2, 2, 1, &mut out);
        assert_eq!(out, next);
        // next corto y prev válido: respaldo a prev.
        compose_tab_slide(&prev, &next[..3], 4, 2, 2, 1, &mut out);
        assert_eq!(out, prev);
        // Dimensiones cero: no toca la salida ni entra en pánico.
        let mut untouched = vec![42; 8];
        compose_tab_slide(&prev, &next, 0, 2, 2, 1, &mut untouched);
        compose_tab_slide(&prev, &next, 4, 0, 2, -1, &mut untouched);
        assert_eq!(untouched, vec![42; 8]);
    }

    #[test]
    fn region_compose_only_touches_its_rectangle() {
        // Frame 6x4 centinela; región 3x2 en (2, 1).
        let (prev, next) = buffers_4x2();
        let prev_region = &prev[..6];
        let next_region = &next[..6];
        let mut out = vec![9u32; 24];

        // Hacia la izquierda, offset 1: fuera de la región todo sigue a 9.
        compose_tab_slide_region(prev_region, next_region, 3, 2, &mut out, 6, 2, 1, 1, 1);
        // Región empaquetada de 3 de ancho: filas [0,1,2]/[3,4,5] y
        // [100,101,102]/[103,104,105].
        assert_eq!(
            out,
            vec![
                9, 9, 9, 9, 9, 9, //
                9, 9, 1, 2, 100, 9, //
                9, 9, 4, 5, 103, 9, //
                9, 9, 9, 9, 9, 9,
            ]
        );

        // Hacia la derecha, offset 1 sobre el mismo destino limpio.
        let mut out = vec![9u32; 24];
        compose_tab_slide_region(prev_region, next_region, 3, 2, &mut out, 6, 2, 1, 1, -1);
        assert_eq!(
            out,
            vec![
                9, 9, 9, 9, 9, 9, //
                9, 9, 102, 0, 1, 9, //
                9, 9, 105, 3, 4, 9, //
                9, 9, 9, 9, 9, 9,
            ]
        );
    }

    #[test]
    fn region_compose_zero_and_full_offsets() {
        let (prev, next) = buffers_4x2();
        let mut out = vec![9u32; 24];
        compose_tab_slide_region(&prev[..6], &next[..6], 3, 2, &mut out, 6, 2, 1, 0, 1);
        assert_eq!(&out[8..11], &prev[0..3]);
        assert_eq!(&out[14..17], &prev[3..6]);
        compose_tab_slide_region(&prev[..6], &next[..6], 3, 2, &mut out, 6, 2, 1, 3, -1);
        assert_eq!(&out[8..11], &next[0..3]);
        assert_eq!(&out[14..17], &next[3..6]);
    }

    #[test]
    fn region_compose_guards_do_not_panic_or_overwrite() {
        let (prev, next) = buffers_4x2();
        let mut out = vec![9u32; 24];
        // Región que se sale del destino por la derecha: no toca nada.
        compose_tab_slide_region(&prev[..6], &next[..6], 3, 2, &mut out, 6, 5, 0, 1, 1);
        assert_eq!(out, vec![9u32; 24]);
        // Región que se sale por abajo: no toca nada.
        compose_tab_slide_region(&prev[..6], &next[..6], 3, 2, &mut out, 6, 0, 3, 1, 1);
        assert_eq!(out, vec![9u32; 24]);
        // Búferes de origen cortos: respaldo a copia de la entrante en la región.
        compose_tab_slide_region(&prev[..2], &next[..6], 3, 2, &mut out, 6, 2, 1, 1, 1);
        assert_eq!(&out[8..11], &next[0..3]);
        assert_eq!(&out[14..17], &next[3..6]);
        assert_eq!(out[0], 9);
        assert_eq!(out[23], 9);
    }

    #[test]
    fn band_slide_keeps_header_and_footer_rows_static() {
        // Modelo actual: una única banda central (filas 2..5 de un frame
        // 6x6) entre cabecera (0..2) y pie (5..6), que nunca se escriben.
        let width = 6usize;
        let prev_full: Vec<u32> = (0..36).map(|i| i as u32).collect();
        let next_full: Vec<u32> = (100..136).map(|i| i as u32).collect();
        let pack = |src: &[u32], y0: usize, y1: usize| -> Vec<u32> {
            src[y0 * width..y1 * width].to_vec()
        };
        let (header_h, footer_y) = (2u32, 5u32);
        let prev_band = pack(&prev_full, header_h as usize, footer_y as usize);
        let next_band = pack(&next_full, header_h as usize, footer_y as usize);

        for direction in [1, -1] {
            for offset in [1usize, 2, 3, 5] {
                // Partir del frame de la entrante (cabecera y pie ya
                // cambiados al instante) y componer solo la banda.
                let mut out = next_full.clone();
                compose_tab_slide_region(
                    &prev_band,
                    &next_band,
                    width as u32,
                    footer_y - header_h,
                    &mut out,
                    width as u32,
                    0,
                    header_h,
                    offset,
                    direction,
                );
                // Cabecera completa y pie idénticos a la entrante (fijos).
                assert_eq!(
                    &out[..header_h as usize * width],
                    &next_full[..header_h as usize * width],
                    "cabecera tocada (dir {direction}, offset {offset})"
                );
                assert_eq!(
                    &out[footer_y as usize * width..],
                    &next_full[footer_y as usize * width..],
                    "pie tocado (dir {direction}, offset {offset})"
                );
                // La banda sí se ha movido respecto a ambos extremos.
                let band = header_h as usize * width..footer_y as usize * width;
                assert_ne!(&out[band.clone()], &prev_full[band.clone()]);
                assert_ne!(&out[band.clone()], &next_full[band]);
            }
        }
    }
}
