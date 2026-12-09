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
            instruction: "Power off, insert the SD card into your PC, copy ROMs to /Roms/<system>, and power back on",
        },
        UiLang::Es => EmptyStateTexts {
            title: "No se encontraron juegos",
            instruction: "Apaga la consola, inserta la SD en tu PC, copia tus ROMs en /Roms/<sistema> y enciende",
        },
    }
}

/// Textos de la fila `Game LED` de `Customize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameLedTexts {
    pub label: &'static str,
    pub on: &'static str,
    pub off: &'static str,
}

/// Cadenas localizadas de la fila del LED de juego.
pub const fn game_led_texts(lang: UiLang) -> GameLedTexts {
    match lang {
        UiLang::En => GameLedTexts {
            label: "Game LED",
            on: "On",
            off: "Off",
        },
        UiLang::Es => GameLedTexts {
            label: "LED en juego",
            on: "Activado",
            off: "Desactivado",
        },
    }
}

/// Textos de la acción de favoritos en la tarjeta de metadatos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FavoriteActionTexts {
    /// Ya favorito fuera de `Favorites` (la acción solo agrega).
    pub favorite: &'static str,
    /// Aún no favorito.
    pub add: &'static str,
    /// Dentro de `Favorites`: quitar de la lista.
    pub quit: &'static str,
    /// Versión en MAYÚSCULAS de `quit` para las etiquetas de medallón
    /// (`QUIT` / `QUITAR`), igual que el resto de acciones del footer.
    pub quit_upper: &'static str,
}

/// Cadenas localizadas de la acción de favoritos.
pub const fn favorite_action_texts(lang: UiLang) -> FavoriteActionTexts {
    match lang {
        UiLang::En => FavoriteActionTexts {
            favorite: "Favorite",
            add: "Add",
            quit: "Quit",
            quit_upper: "QUIT",
        },
        UiLang::Es => FavoriteActionTexts {
            favorite: "Favorito",
            add: "Agregar",
            quit: "Quitar",
            quit_upper: "QUITAR",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_led_texts_are_localized() {
        let en = game_led_texts(UiLang::En);
        assert_eq!((en.label, en.on, en.off), ("Game LED", "On", "Off"));
        let es = game_led_texts(UiLang::Es);
        assert_eq!(
            (es.label, es.on, es.off),
            ("LED en juego", "Activado", "Desactivado")
        );
    }

    #[test]
    fn favorite_action_texts_are_localized() {
        let en = favorite_action_texts(UiLang::En);
        assert_eq!((en.favorite, en.add, en.quit), ("Favorite", "Add", "Quit"));
        assert_eq!(en.quit_upper, "QUIT");
        assert_eq!(en.quit_upper, en.quit.to_ascii_uppercase());
        let es = favorite_action_texts(UiLang::Es);
        assert_eq!(
            (es.favorite, es.add, es.quit),
            ("Favorito", "Agregar", "Quitar")
        );
        assert_eq!(es.quit_upper, "QUITAR");
        assert_eq!(es.quit_upper, es.quit.to_ascii_uppercase());
    }

    #[test]
    fn empty_state_texts_are_localized() {
        let en = empty_state_texts(UiLang::En);
        assert_eq!(en.title, "No games found");
        assert_eq!(
            en.instruction,
            "Power off, insert the SD card into your PC, copy ROMs to /Roms/<system>, and power back on"
        );
        let es = empty_state_texts(UiLang::Es);
        assert_eq!(es.title, "No se encontraron juegos");
        assert_eq!(
            es.instruction,
            "Apaga la consola, inserta la SD en tu PC, copia tus ROMs en /Roms/<sistema> y enciende"
        );
    }
}
