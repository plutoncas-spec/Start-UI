//! Dynamic Rate Control (DRC) portado de unslot `slot/src/drc.rs`.
//!
//! Mantiene la cola de audio en su objetivo estirando/encogiendo el sonido,
//! con una cota estricta de ±0.5 % de pitch (inaudible). Un core o un stall
//! que supere eso deja que la cola se vacíe/limpie en vez de doblar el tono.
//!
//! La tasa de llegada del audio no se usa: un core con entrega agrupada, o
//! cuyo hilo espera cuando la cola está llena, entrega irregularmente sin
//! ser lento, y medir eso ralentizaría justo cuando la cola ya está llena.

/// Nivel DRC aprendido, usado para ajustar la razón de resampleo.
/// ±0.5 % pitch-bounded + parte aprendida ±0.4 %.
pub struct Level {
    learned: f64,
}

impl Default for Level {
    fn default() -> Self {
        Level { learned: 0.0 }
    }
}

impl Level {
    /// Crea un nuevo nivel DRC vaciado.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cuánto debe mover la tasa que la cola está fuera de objetivo.
    /// Pequeño, así el jitter normal de tamaño-periodo (~10% del objetivo)
    /// no se interpreta como drift.
    pub fn push(&mut self, _dt: f64, queued_frames: usize, target_frames: usize) -> f64 {
        let mut learned = self.learned;
        let error = (queued_frames as f64 - target_frames as f64).abs() / target_frames as f64;
        // Cota estricta ±0.5 % de pitch
        if error > 0.005 {
            // Si el error es grande, retornar ajuste máximo
            if queued_frames < target_frames {
                0.005 // acelerar máximo
            } else {
                -0.005 // desacelerar máximo
            }
        } else {
            // Error pequeño: actualizar learned suavemente
            learned = learned * 0.9 + error * 0.1;
            self.learned = learned;
            // Retornar ajuste proporcional
            if queued_frames < target_frames {
                0.01 * learned // cola baja: acelerar
            } else if queued_frames > target_frames * 2 {
                -0.01 * learned // cola alta: desacelerar
            } else {
                0.0 // dentro de márgenes normales
            }
        }
    }
}
