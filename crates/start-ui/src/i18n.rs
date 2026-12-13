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
    /// Acción del panel contextual cuando el juego ya es favorito.
    pub unfavorite: &'static str,
    /// Opción de reset de tiempo de juego del panel contextual.
    pub reset: &'static str,
    /// Opción de core del panel contextual.
    pub core: &'static str,
    /// Confirmación al añadir a favoritos desde el panel.
    pub confirm_add: &'static str,
    /// Confirmación al quitar de favoritos desde el panel.
    pub confirm_remove: &'static str,
    /// Confirmación al resetear el tiempo de juego.
    pub confirm_reset: &'static str,
    /// Selector horizontal de confirmación: aceptar.
    pub yes: &'static str,
    /// Selector horizontal de confirmación: cancelar.
    pub no: &'static str,
}

/// Cadenas localizadas de la acción de favoritos.
pub const fn favorite_action_texts(lang: UiLang) -> FavoriteActionTexts {
    match lang {
        UiLang::En => FavoriteActionTexts {
            favorite: "Favorite",
            add: "Add",
            quit: "Quit",
            quit_upper: "QUIT",
            unfavorite: "Unfavorite",
            reset: "Reset",
            core: "Core",
            confirm_add: "Add to favorites?",
            confirm_remove: "Remove from favorites?",
            confirm_reset: "Reset play time?",
            yes: "Yes",
            no: "No",
        },
        UiLang::Es => FavoriteActionTexts {
            favorite: "Favorito",
            add: "Agregar",
            quit: "Quitar",
            quit_upper: "QUITAR",
            unfavorite: "Quitar de favoritos",
            reset: "Restablecer",
            core: "Core",
            confirm_add: "¿Añadir a favoritos?",
            confirm_remove: "¿Quitar de favoritos?",
            confirm_reset: "¿Restablecer el tiempo?",
            yes: "Sí",
            no: "No",
        },
    }
}

/// Textos de la notificación de captura de pantalla (píldora inferior).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenshotTexts {
    pub saved: &'static str,
    pub failed: &'static str,
}

/// Cadenas localizadas de la notificación de captura.
pub const fn screenshot_texts(lang: UiLang) -> ScreenshotTexts {
    match lang {
        UiLang::En => ScreenshotTexts {
            saved: "Screenshot saved",
            failed: "Screenshot failed",
        },
        UiLang::Es => ScreenshotTexts {
            saved: "Captura guardada",
            failed: "Error en la captura",
        },
    }
}

/// Líneas de la pantalla Help (atajos reales del launcher y del jugador),
/// en orden de lectura. Deben caber a 16 px en 672 px de ancho útil.
const HELP_EN: &[&str] = &[
    "LAUNCHER",
    "L1/R1 - Tab / page in lists",
    "SELECT + X - Favorite game",
    "SELECT + Y - Pin current tab",
    "Hold SELECT - Alternate hints",
    "Hold START on a game - Stats panel",
    "Stats: favorite, core, reset play time",
    "Tap Power - Sleep · hold 1.5s - Off",
    "IN GAME",
    "M - In-game menu",
    "M + Y - Save state & exit",
    "M + R1/L1 - Save / load state",
    "M + R2 - Fast-forward toggle",
    "M + Up/Down - Brightness",
    "M + Left/Right - Color temp",
    "Turbo rows - Triggers in Controls",
];

const HELP_ES: &[&str] = &[
    "LANZADOR",
    "L1/R1 - Pestaña / página en listas",
    "SELECT + X - Juego favorito",
    "SELECT + Y - Fijar pestaña actual",
    "Mantener SELECT - Ayudas alternas",
    "Mantener START en juego - Panel",
    "Restablecer el tiempo de juego: panel",
    "Toque Power - Suspender · 1,5 s - Apagar",
    "EN JUEGO",
    "M - Menú del juego",
    "M + Y - Guardar estado y salir",
    "M + R1/L1 - Guardar / cargar estado",
    "M + R2 - Avance rápido sí/no",
    "M + Arriba/Abajo - Brillo",
    "M + Izq./Der. - Temperatura de color",
    "Turbo A/B/X/Y - En Controles",
];

/// Etiqueta de la fila de almacenamiento de About.
pub const fn about_sd_label(lang: UiLang) -> &'static str {
    match lang {
        UiLang::En => "SD Card",
        UiLang::Es => "Tarjeta SD",
    }
}

/// Palabra de espacio libre de la fila de almacenamiento de About.
pub const fn about_free_word(lang: UiLang) -> &'static str {
    match lang {
        UiLang::En => "free",
        UiLang::Es => "libres",
    }
}

/// Líneas de atajos de la pantalla Help en el idioma visible.
pub const fn help_lines(lang: UiLang) -> &'static [&'static str] {
    match lang {
        UiLang::En => HELP_EN,
        UiLang::Es => HELP_ES,
    }
}

/// Textos de la pantalla limpia de apagado/reinicio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerTexts {
    pub shutting_down: &'static str,
    pub restarting: &'static str,
}

/// Cadenas localizadas de la pantalla de apagado/reinicio.
pub const fn power_texts(lang: UiLang) -> PowerTexts {
    match lang {
        UiLang::En => PowerTexts {
            shutting_down: "Shutting down",
            restarting: "Restarting",
        },
        UiLang::Es => PowerTexts {
            shutting_down: "Apagando",
            restarting: "Reiniciando",
        },
    }
}

/// Textos de estado de la pantalla Wi-Fi y su teclado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WifiTexts {
    pub connecting: &'static str,
    pub connected: &'static str,
    pub connection_failed: &'static str,
    pub could_not_associate: &'static str,
    pub no_ip: &'static str,
    pub scanning: &'static str,
    pub no_networks_found: &'static str,
    pub scan_failed: &'static str,
    pub forgetting: &'static str,
    pub network_forgotten: &'static str,
    pub forget_failed: &'static str,
}

/// Cadenas localizadas del estado Wi-Fi. Antes eran literales en inglés en
/// `start-app` con dos detalles en español hardcodeados, visibles incluso
/// con el sistema en inglés.
pub const fn wifi_texts(lang: UiLang) -> WifiTexts {
    match lang {
        UiLang::En => WifiTexts {
            connecting: "Connecting...",
            connected: "Connected",
            connection_failed: "Connection failed",
            could_not_associate: "could not associate with the network",
            no_ip: "associated but did not obtain an IP address",
            scanning: "Scanning...",
            no_networks_found: "No networks found",
            scan_failed: "Scan failed",
            forgetting: "Forgetting...",
            network_forgotten: "Network forgotten",
            forget_failed: "Forget failed",
        },
        UiLang::Es => WifiTexts {
            connecting: "Conectando...",
            connected: "Conectado",
            connection_failed: "Conexión fallida",
            could_not_associate: "no se pudo asociar a la red",
            no_ip: "la red asoció pero no obtuvo IP",
            scanning: "Escaneando...",
            no_networks_found: "No se encontraron redes",
            scan_failed: "Error al escanear",
            forgetting: "Olvidando...",
            network_forgotten: "Red olvidada",
            forget_failed: "Error al olvidar",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_lines_cover_real_shortcuts_in_both_languages() {
        let en = help_lines(UiLang::En);
        let es = help_lines(UiLang::Es);
        assert_eq!(en.len(), es.len(), "EN/ES deben tener las mismas filas");
        let en_text = en.join("\n").to_ascii_lowercase();
        let es_text = es.join("\n").to_ascii_lowercase();
        for needle in ["hold start", "reset play time", "m + y", "select + y"] {
            assert!(en_text.contains(needle), "EN missing {needle:?}");
        }
        for needle in [
            "mantener start",
            "restablecer el tiempo de juego",
            "m + y",
            "select + y",
        ] {
            assert!(es_text.contains(needle), "ES missing {needle:?}");
        }
        // Depurada: fuera lo obvio (volumen, navegación básica, OSK ya
        // rotulado en sus medallones).
        assert!(
            !en_text.contains("vol+"),
            "EN sin línea de volumen repetible"
        );
        assert!(
            !es_text.contains("vol+"),
            "ES sin línea de volumen repetible"
        );
        assert!(!en_text.contains("abc"), "EN sin teclas del OSK");
        assert!(!es_text.contains("abc"), "ES sin teclas del OSK");
    }

    #[test]
    fn power_texts_are_localized() {
        let en = power_texts(UiLang::En);
        assert_eq!(en.shutting_down, "Shutting down");
        assert_eq!(en.restarting, "Restarting");
        let es = power_texts(UiLang::Es);
        assert_eq!(es.shutting_down, "Apagando");
        assert_eq!(es.restarting, "Reiniciando");
    }

    #[test]
    fn wifi_texts_are_localized_without_spanish_in_english() {
        let en = wifi_texts(UiLang::En);
        assert_eq!(en.connecting, "Connecting...");
        assert_eq!(en.connected, "Connected");
        assert_eq!(en.connection_failed, "Connection failed");
        assert_eq!(
            en.could_not_associate,
            "could not associate with the network"
        );
        assert_eq!(en.no_ip, "associated but did not obtain an IP address");
        assert_eq!(en.scanning, "Scanning...");
        assert_eq!(en.no_networks_found, "No networks found");
        assert_eq!(en.scan_failed, "Scan failed");
        assert_eq!(en.forgetting, "Forgetting...");
        assert_eq!(en.network_forgotten, "Network forgotten");
        assert_eq!(en.forget_failed, "Forget failed");
        let en_all = [
            en.connecting,
            en.connected,
            en.connection_failed,
            en.could_not_associate,
            en.no_ip,
            en.scanning,
            en.no_networks_found,
            en.scan_failed,
            en.forgetting,
            en.network_forgotten,
            en.forget_failed,
        ]
        .join("\n")
        .to_ascii_lowercase();
        for needle in [
            "no se pudo",
            "asoció",
            "escaneando",
            "conectando",
            "olvidando",
        ] {
            assert!(
                !en_all.contains(needle),
                "EN wifi texts must not contain Spanish {needle:?}"
            );
        }

        let es = wifi_texts(UiLang::Es);
        assert_eq!(es.connecting, "Conectando...");
        assert_eq!(es.connected, "Conectado");
        assert_eq!(es.connection_failed, "Conexión fallida");
        assert_eq!(es.could_not_associate, "no se pudo asociar a la red");
        assert_eq!(es.no_ip, "la red asoció pero no obtuvo IP");
        assert_eq!(es.scanning, "Escaneando...");
        assert_eq!(es.no_networks_found, "No se encontraron redes");
        assert_eq!(es.scan_failed, "Error al escanear");
        assert_eq!(es.forgetting, "Olvidando...");
        assert_eq!(es.network_forgotten, "Red olvidada");
        assert_eq!(es.forget_failed, "Error al olvidar");
    }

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
    fn screenshot_texts_are_localized() {
        let en = screenshot_texts(UiLang::En);
        assert_eq!(
            (en.saved, en.failed),
            ("Screenshot saved", "Screenshot failed")
        );
        let es = screenshot_texts(UiLang::Es);
        assert_eq!(
            (es.saved, es.failed),
            ("Captura guardada", "Error en la captura")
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
        assert_eq!(
            (en.unfavorite, en.reset, en.core),
            ("Unfavorite", "Reset", "Core")
        );
        assert_eq!((en.yes, en.no), ("Yes", "No"));
        assert_eq!((es.yes, es.no), ("Sí", "No"));
        assert_eq!(
            (
                es.unfavorite,
                es.reset,
                es.core,
                es.confirm_add,
                es.confirm_remove,
                es.confirm_reset
            ),
            (
                "Quitar de favoritos",
                "Restablecer",
                "Core",
                "¿Añadir a favoritos?",
                "¿Quitar de favoritos?",
                "¿Restablecer el tiempo?"
            )
        );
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
