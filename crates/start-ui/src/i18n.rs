//! Textos cortos localizados de la interfaz (`En` por defecto, `Es` si
//! `START_UI_LANG`/`LC_ALL`/`LANG` empiezan por `es`). Solo cubre las
//! cadenas del estado vacío de primer arranque por ahora.

use std::sync::OnceLock;

/// Idioma de los textos localizados de la UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLang {
    #[default]
    En,
    Es,
}

impl UiLang {
    /// Idioma actual, detectado una sola vez desde el entorno.
    pub fn current() -> Self {
        static LANG: OnceLock<UiLang> = OnceLock::new();
        *LANG.get_or_init(Self::detect_from_env)
    }

    fn detect_from_env() -> Self {
        for var in ["START_UI_LANG", "LC_ALL", "LANG"] {
            if let Some(value) = std::env::var_os(var) {
                let value = value.to_string_lossy();
                if value.len() >= 2 && value[..2].eq_ignore_ascii_case("es") {
                    return Self::Es;
                }
            }
        }
        Self::En
    }
}

/// Textos de la tarjeta de estado vacío (sin juegos en la SD).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmptyStateTexts {
    pub title: &'static str,
    pub instruction: &'static str,
}

/// Cadenas localizadas del estado vacío.
pub const fn empty_state_texts(lang: UiLang) -> EmptyStateTexts {
    match lang {
        UiLang::En => EmptyStateTexts {
            title: "No games found",
            instruction: "Add your ROMs to /Roms/<system> on the SD card, then press Menu -> Power -> Restart",
        },
        UiLang::Es => EmptyStateTexts {
            title: "No se encontraron juegos",
            instruction: "Agrega tus juegos en /Roms/<sistema> en la SD y pulsa Menu -> Apagar -> Reiniciar",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_state_texts_are_localized() {
        let en = empty_state_texts(UiLang::En);
        assert_eq!(en.title, "No games found");
        assert!(en.instruction.contains("/Roms/<system>"));
        assert!(en.instruction.contains("Menu -> Power -> Restart"));
        let es = empty_state_texts(UiLang::Es);
        assert_eq!(es.title, "No se encontraron juegos");
        assert!(es.instruction.contains("/Roms/<sistema>"));
        assert!(es.instruction.contains("Menu -> Apagar -> Reiniciar"));
    }
}
