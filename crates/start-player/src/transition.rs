//! Fase 4: curvas de inserción, eyección y deslizamiento del menú.

/// Duración de la animación de inserción, en segundos.
pub const INSERT_S: f32 = 0.73;
/// Duración de la animación de eyección, en segundos.
pub const EJECT_S: f32 = 0.45;
/// Momento en el que el cartucho ya se considera asentado.
pub const SEATED_AT: f32 = 0.45;

/// Interpolación suave (`smoothstep`) para las transiciones.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_is_clamped_and_symmetric() {
        assert_eq!(ease(-1.0), 0.0);
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        assert_eq!(ease(2.0), 1.0);
        assert!((ease(0.25) + ease(0.75) - 1.0).abs() < 1e-6);
    }
}
