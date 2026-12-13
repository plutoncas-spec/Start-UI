//! Entrada `evdev` exclusiva del player, construida sobre el lector de Start-UI.
//!
//! La tabla de códigos de la RG34XX vive en `start-platform`; aquí se traduce
//! `start_core::Button` a `RETRO_DEVICE_JOYPAD`, se gestionan los botones de
//! sistema (Menú, VOL+, VOL-, Power), los 16 mapeos y los ejes analógicos.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use start_core::input::Button;
use start_platform::device::{evdev::EvdevInput, HardwareCaps};

use crate::core::ButtonMask;

pub use start_core::input::Button as PadButton;

/// Volumen del sistema H700, 0..20, igual que `start_platform::Hal`.
pub const DEFAULT_VOLUME: u8 = 12;
pub const MAX_VOLUME: u8 = 20;

/// Número de botones mapeados: los 14 históricos más `L3`/`R3`.
pub const MAPPING_SLOTS: usize = 16;

/// Eventos de sistema que no pertenecen al pad libretro.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hotkeys {
    pub menu: bool,
    /// Flanco de subida de Menú: alterna el menú in-game.
    pub menu_toggle: bool,
    pub volume_up: bool,
    pub volume_down: bool,
    pub power: bool,
}

/// Traducción a los bits `RETRO_DEVICE_ID_JOYPAD_*`.
pub fn retro_mask(button: Button) -> ButtonMask {
    retro_mask_for(button, button)
}

/// Aplica una reasignación: `physical` es el botón pulsado en la consola y
/// `logical` es el ID RETRO_DEVICE_JOYPAD que se entrega al core.
pub fn retro_mask_for(physical: Button, logical: Button) -> ButtonMask {
    match physical {
        Button::Menu | Button::VolumeUp | Button::VolumeDown | Button::Power => {
            ButtonMask::default()
        }
        _ => match logical {
            Button::Up => ButtonMask::UP,
            Button::Down => ButtonMask::DOWN,
            Button::Left => ButtonMask::LEFT,
            Button::Right => ButtonMask::RIGHT,
            Button::A => ButtonMask::A,
            Button::B => ButtonMask::B,
            Button::X => ButtonMask::X,
            Button::Y => ButtonMask::Y,
            Button::L1 => ButtonMask::L,
            Button::R1 => ButtonMask::R,
            Button::L2 => ButtonMask::L2,
            Button::R2 => ButtonMask::R2,
            Button::L3 => ButtonMask::L3,
            Button::R3 => ButtonMask::R3,
            Button::Select => ButtonMask::SELECT,
            Button::Start => ButtonMask::START,
            Button::Menu | Button::VolumeUp | Button::VolumeDown | Button::Power => {
                ButtonMask::default()
            }
        },
    }
}

pub fn button_name(button: Button) -> &'static str {
    match button {
        Button::Up => "Up",
        Button::Down => "Down",
        Button::Left => "Left",
        Button::Right => "Right",
        Button::A => "A",
        Button::B => "B",
        Button::X => "X",
        Button::Y => "Y",
        Button::L1 => "L1",
        Button::R1 => "R1",
        Button::L2 => "L2",
        Button::R2 => "R2",
        Button::L3 => "L3",
        Button::R3 => "R3",
        Button::Start => "Start",
        Button::Select => "Select",
        Button::Menu => "Menu",
        Button::Power => "Power",
        Button::VolumeUp => "Vol+",
        Button::VolumeDown => "Vol-",
    }
}

/// Destino lógico asignable a un botón físico, al estilo NextUI: además de
/// los botones normales admite `None` (el físico no entrega nada al core).
///
/// Las variantes `TurboA`/`TurboB`/`TurboX`/`TurboY` son **legado**: el
/// modelo anterior las mezclaba como destinos de mapeo, pero el modelo
/// vigente vive en filas Turbo independientes
/// (`ControlValues::turbo_a`…`turbo_y`, el físico disparador). Se conservan
/// en el enum solo para que los TOML ya desplegados con
/// `logical = "TurboA"`… sigan cargando sin error; la normalización al
/// cargar (`ControlValues::normalize_turbo_triggers`) deja el mapeo en
/// el botón normal propio del físico y reclama el trigger, y si una sobrevive por
/// construcción directa, `mapped_mask` la trata como ese botón normal.
/// Quedan fuera de ambas listas de ciclo y de la UI.
///
/// Compatibilidad TOML: serde serializa por nombre de variante, igual que
/// `start_core::input::Button`, así que los tokens de los destinos
/// preexistentes (`"A"`, `"L1"`, `"Start"`…) no cambian y los archivos
/// antiguos siguen cargando con sus mapeos intactos. `L3`/`R3` se conservan
/// al final (fuera de la lista canónica de ciclo) para no un-asignar los
/// slots de stick en hardware con analógicos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BindTarget {
    None,
    A,
    B,
    X,
    Y,
    TurboA,
    TurboB,
    TurboX,
    TurboY,
    L1,
    R1,
    L2,
    R2,
    Start,
    Select,
    Up,
    Down,
    Left,
    Right,
    L3,
    R3,
}

impl BindTarget {
    /// Lista canónica de ciclo con ◀/▶ en el menú de controles (filas
    /// normales), en este orden exacto y con wrap-around. Solo destinos
    /// normales: sin variantes Turbo (ahora filas independientes) y sin
    /// `L3`/`R3`.
    pub const CYCLE: [BindTarget; 15] = [
        BindTarget::None,
        BindTarget::A,
        BindTarget::B,
        BindTarget::X,
        BindTarget::Y,
        BindTarget::L1,
        BindTarget::R1,
        BindTarget::L2,
        BindTarget::R2,
        BindTarget::Start,
        BindTarget::Select,
        BindTarget::Up,
        BindTarget::Down,
        BindTarget::Left,
        BindTarget::Right,
    ];

    pub const fn from_button(button: Button) -> Self {
        match button {
            Button::A => BindTarget::A,
            Button::B => BindTarget::B,
            Button::X => BindTarget::X,
            Button::Y => BindTarget::Y,
            Button::L1 => BindTarget::L1,
            Button::R1 => BindTarget::R1,
            Button::L2 => BindTarget::L2,
            Button::R2 => BindTarget::R2,
            Button::L3 => BindTarget::L3,
            Button::R3 => BindTarget::R3,
            Button::Start => BindTarget::Start,
            Button::Select => BindTarget::Select,
            Button::Up => BindTarget::Up,
            Button::Down => BindTarget::Down,
            Button::Left => BindTarget::Left,
            Button::Right => BindTarget::Right,
            Button::Menu | Button::Power | Button::VolumeUp | Button::VolumeDown => {
                BindTarget::None
            }
        }
    }

    /// Botón libretro subyacente; `None` para el destino `None`.
    pub const fn button(self) -> Option<Button> {
        match self {
            BindTarget::None => core::option::Option::None,
            BindTarget::A | BindTarget::TurboA => core::option::Option::Some(Button::A),
            BindTarget::B | BindTarget::TurboB => core::option::Option::Some(Button::B),
            BindTarget::X | BindTarget::TurboX => core::option::Option::Some(Button::X),
            BindTarget::Y | BindTarget::TurboY => core::option::Option::Some(Button::Y),
            BindTarget::L1 => core::option::Option::Some(Button::L1),
            BindTarget::R1 => core::option::Option::Some(Button::R1),
            BindTarget::L2 => core::option::Option::Some(Button::L2),
            BindTarget::R2 => core::option::Option::Some(Button::R2),
            BindTarget::L3 => core::option::Option::Some(Button::L3),
            BindTarget::R3 => core::option::Option::Some(Button::R3),
            BindTarget::Start => core::option::Option::Some(Button::Start),
            BindTarget::Select => core::option::Option::Some(Button::Select),
            BindTarget::Up => core::option::Option::Some(Button::Up),
            BindTarget::Down => core::option::Option::Some(Button::Down),
            BindTarget::Left => core::option::Option::Some(Button::Left),
            BindTarget::Right => core::option::Option::Some(Button::Right),
        }
    }

    pub const fn is_turbo(self) -> bool {
        matches!(
            self,
            BindTarget::TurboA | BindTarget::TurboB | BindTarget::TurboX | BindTarget::TurboY
        )
    }

    /// Forma normal del destino: una variante Turbo legada se convierte en
    /// su botón homónimo (`TurboA` → `A`); el resto queda igual. Es la
    /// conversión que aplica la migración al cargar y el trato seguro que
    /// da `mapped_mask` a una variante legada que sobreviva sin normalizar.
    pub const fn as_normal(self) -> Self {
        match self {
            BindTarget::TurboA => BindTarget::A,
            BindTarget::TurboB => BindTarget::B,
            BindTarget::TurboX => BindTarget::X,
            BindTarget::TurboY => BindTarget::Y,
            other => other,
        }
    }

    /// Fila Turbo independiente a la que pertenecía esta variante legada.
    pub const fn turbo_kind(self) -> Option<TurboKind> {
        match self {
            BindTarget::TurboA => core::option::Option::Some(TurboKind::A),
            BindTarget::TurboB => core::option::Option::Some(TurboKind::B),
            BindTarget::TurboX => core::option::Option::Some(TurboKind::X),
            BindTarget::TurboY => core::option::Option::Some(TurboKind::Y),
            _ => core::option::Option::None,
        }
    }

    /// Siguiente/anterior destino de la lista canónica, con wrap-around.
    /// Un destino fuera de la lista (`L3`/`R3`, p. ej. al ciclar su fila)
    /// entra por el principio (delta ≥ 0) o por el final (delta < 0).
    pub fn cycled(self, delta: i32) -> Self {
        let len = BindTarget::CYCLE.len() as i32;
        match BindTarget::CYCLE.iter().position(|target| *target == self) {
            Some(index) => {
                let next = (index as i32 + delta).rem_euclid(len) as usize;
                BindTarget::CYCLE
                    .get(next)
                    .copied()
                    .unwrap_or(BindTarget::None)
            }
            None => {
                if delta < 0 {
                    BindTarget::CYCLE
                        .last()
                        .copied()
                        .unwrap_or(BindTarget::None)
                } else {
                    BindTarget::CYCLE
                        .first()
                        .copied()
                        .unwrap_or(BindTarget::None)
                }
            }
        }
    }
}

impl From<Button> for BindTarget {
    fn from(button: Button) -> Self {
        BindTarget::from_button(button)
    }
}

/// Etiqueta visible de un destino en las filas de controles.
pub fn target_name(target: BindTarget) -> &'static str {
    match target {
        BindTarget::None => "None",
        BindTarget::A => "A",
        BindTarget::B => "B",
        BindTarget::X => "X",
        BindTarget::Y => "Y",
        BindTarget::TurboA => "Turbo A",
        BindTarget::TurboB => "Turbo B",
        BindTarget::TurboX => "Turbo X",
        BindTarget::TurboY => "Turbo Y",
        BindTarget::L1 => "L1",
        BindTarget::R1 => "R1",
        BindTarget::L2 => "L2",
        BindTarget::R2 => "R2",
        BindTarget::L3 => "L3",
        BindTarget::R3 => "R3",
        BindTarget::Start => "Start",
        BindTarget::Select => "Select",
        BindTarget::Up => "Up",
        BindTarget::Down => "Down",
        BindTarget::Left => "Left",
        BindTarget::Right => "Right",
    }
}

/// Una de las cuatro filas Turbo independientes: el destino libretro que
/// pulsa rápido (`A`/`B`/`X`/`Y`) mientras su físico disparador está
/// pulsado y la fase turbo está en ON. El disparador vive en
/// `ControlValues::turbo_a`…`turbo_y`, no en los mapeos normales.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurboKind {
    A,
    B,
    X,
    Y,
}

impl TurboKind {
    pub const ALL: [TurboKind; 4] = [TurboKind::A, TurboKind::B, TurboKind::X, TurboKind::Y];

    /// Botón libretro que esta fila turbo pulsa.
    pub const fn target_button(self) -> Button {
        match self {
            TurboKind::A => Button::A,
            TurboKind::B => Button::B,
            TurboKind::X => Button::X,
            TurboKind::Y => Button::Y,
        }
    }

    /// Etiqueta de la fila en el menú de controles.
    pub const fn label(self) -> &'static str {
        match self {
            TurboKind::A => "Turbo A",
            TurboKind::B => "Turbo B",
            TurboKind::X => "Turbo X",
            TurboKind::Y => "Turbo Y",
        }
    }
}

/// Lista de ciclo ◀/▶ de las filas Turbo: el físico disparador que se
/// activa ese turbo, en este orden exacto y con wrap-around. `None` =
/// turbo desactivado (default de las cuatro). Sin `L3`/`R3` ni botones de
/// sistema (`Menu`, volumen, `Power`).
pub const TURBO_TRIGGER_CYCLE: [Option<Button>; 15] = [
    None,
    Some(Button::A),
    Some(Button::B),
    Some(Button::X),
    Some(Button::Y),
    Some(Button::L1),
    Some(Button::R1),
    Some(Button::L2),
    Some(Button::R2),
    Some(Button::Start),
    Some(Button::Select),
    Some(Button::Up),
    Some(Button::Down),
    Some(Button::Left),
    Some(Button::Right),
];

/// ¿Puede este físico disparar un turbo? Solo los 14 botones normales de
/// `TURBO_TRIGGER_CYCLE` (sin `L3`/`R3` ni teclas de sistema).
pub fn is_turbo_trigger_button(button: Button) -> bool {
    TURBO_TRIGGER_CYCLE.contains(&Some(button))
}

/// Siguiente/anterior disparador de la lista Turbo, con wrap-around. Un
/// valor fuera de la lista (p. ej. `L3` de un TOML editado a mano) entra
/// por el principio (delta ≥ 0) o por el final (delta < 0).
pub fn cycle_turbo_trigger(current: Option<Button>, delta: i32) -> Option<Button> {
    let len = TURBO_TRIGGER_CYCLE.len() as i32;
    match TURBO_TRIGGER_CYCLE
        .iter()
        .position(|trigger| *trigger == current)
    {
        Some(index) => {
            let next = (index as i32 + delta).rem_euclid(len) as usize;
            TURBO_TRIGGER_CYCLE.get(next).copied().unwrap_or(None)
        }
        None => {
            if delta < 0 {
                TURBO_TRIGGER_CYCLE.last().copied().unwrap_or(None)
            } else {
                TURBO_TRIGGER_CYCLE.first().copied().unwrap_or(None)
            }
        }
    }
}

/// Un botón físico puede enviar un ID lógico distinto, no enviar nada
/// (`BindTarget::None`) y exigir `M` pulsado (`modifier`). Los pulsos
/// turbo ya no viven aquí: son filas independientes sobre un físico
/// disparador (`ControlValues::turbo_*`). El campo conserva el nombre
/// `logical` para que los TOML existentes sigan cargando sin migración.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mapping {
    pub physical: Button,
    pub logical: BindTarget,
    #[serde(default)]
    pub modifier: bool,
}

impl Mapping {
    pub const fn plain(physical: Button, logical: Button) -> Self {
        Self {
            physical,
            logical: BindTarget::from_button(logical),
            modifier: false,
        }
    }

    pub const fn plain_target(physical: Button, logical: BindTarget) -> Self {
        Self {
            physical,
            logical,
            modifier: false,
        }
    }
}

/// Los 14 mapeos históricos, exactamente como hasta ahora.
pub const DEFAULT_MAPPINGS: [Mapping; 14] = [
    Mapping::plain(Button::A, Button::A),
    Mapping::plain(Button::B, Button::B),
    Mapping::plain(Button::X, Button::X),
    Mapping::plain(Button::Y, Button::Y),
    Mapping::plain(Button::L1, Button::L1),
    Mapping::plain(Button::R1, Button::R1),
    Mapping::plain(Button::L2, Button::L2),
    Mapping::plain(Button::R2, Button::R2),
    Mapping::plain(Button::Start, Button::Start),
    Mapping::plain(Button::Select, Button::Select),
    Mapping::plain(Button::Up, Button::Up),
    Mapping::plain(Button::Down, Button::Down),
    Mapping::plain(Button::Left, Button::Left),
    Mapping::plain(Button::Right, Button::Right),
];

/// Los mismos 14 más los dos clicks de stick, que sólo se muestran en hardware
/// que realmente los expone.
pub const fn default_mappings() -> [Mapping; MAPPING_SLOTS] {
    let mut out = [Mapping::plain(Button::A, Button::A); MAPPING_SLOTS];
    let mut i = 0;
    while i < DEFAULT_MAPPINGS.len() {
        out[i] = DEFAULT_MAPPINGS[i];
        i += 1;
    }
    out[14] = Mapping::plain(Button::L3, Button::L3);
    out[15] = Mapping::plain(Button::R3, Button::R3);
    out
}

/// Configuración de mandos persistida dentro de `OptionsConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlValues {
    pub mappings: [Mapping; MAPPING_SLOTS],
    /// En consolas con analógicos, el stick izquierdo se entrega al core.
    pub left_stick: bool,
    /// En consolas con analógicos, el stick derecho se entrega al core.
    pub right_stick: bool,
    /// Sólo para consolas sin sticks: la cruceta alimenta el stick izquierdo.
    pub dpad_as_left_stick: bool,
    /// 0 = sin zona muerta; los demás valores descartan `n * 512` de radio.
    pub deadzone: u8,
    /// Físico que dispara el pulso rápido sobre A (`None` = desactivado).
    /// El mapeo normal de ese físico no se toca: puede seguir entregando
    /// su botón continuo a la vez. Opcionales en TOML (`serde(default)`):
    /// los archivos sin estos campos cargan con `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turbo_a: Option<Button>,
    /// Físico que dispara el pulso rápido sobre B.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turbo_b: Option<Button>,
    /// Físico que dispara el pulso rápido sobre X.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turbo_x: Option<Button>,
    /// Físico que dispara el pulso rápido sobre Y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turbo_y: Option<Button>,
}

impl Default for ControlValues {
    fn default() -> Self {
        Self {
            mappings: default_mappings(),
            left_stick: true,
            right_stick: true,
            dpad_as_left_stick: false,
            deadzone: 0,
            turbo_a: None,
            turbo_b: None,
            turbo_x: None,
            turbo_y: None,
        }
    }
}

impl ControlValues {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Migración del archivo histórico `.system/h700/controls/<system>.toml`.
    pub fn from_legacy(legacy: [Button; 14]) -> Self {
        let mut values = Self::default();
        for (slot, logical) in legacy.into_iter().enumerate() {
            values.mappings[slot].logical = BindTarget::from_button(logical);
        }
        values
    }

    /// Botón subyacente de cada destino (`TurboA` → `A`); `Menu` actúa de
    /// centinela sin bit libretro para el destino `None`.
    pub fn logicals(&self) -> [Button; MAPPING_SLOTS] {
        self.mappings
            .map(|mapping| mapping.logical.button().unwrap_or(Button::Menu))
    }

    /// Los cuatro disparadores turbo en orden A/B/X/Y.
    pub fn turbo_triggers(&self) -> [Option<Button>; 4] {
        [self.turbo_a, self.turbo_b, self.turbo_x, self.turbo_y]
    }

    /// Disparador actual de una fila Turbo.
    pub fn turbo_trigger(&self, kind: TurboKind) -> Option<Button> {
        match kind {
            TurboKind::A => self.turbo_a,
            TurboKind::B => self.turbo_b,
            TurboKind::X => self.turbo_x,
            TurboKind::Y => self.turbo_y,
        }
    }

    /// Asigna el disparador de una fila Turbo con unicidad entre las
    /// cuatro: si otro turbo ya tenía ese físico, el otro pasa a `None`
    /// (el mapeo normal de ese físico no se toca). Un valor fuera de la
    /// lista permitida (`L3`/`R3`, teclas de sistema) se trata como
    /// `None`. La deduplicación de datos al cargar vive en
    /// `normalize_turbo_triggers`; `mapped_mask` tolera duplicados
    /// construidos a mano (TOML editado) con una OR correcta.
    pub fn set_turbo_trigger(&mut self, kind: TurboKind, trigger: Option<Button>) {
        let trigger = trigger.filter(|button| is_turbo_trigger_button(*button));
        if let Some(button) = trigger {
            if kind != TurboKind::A && self.turbo_a == Some(button) {
                self.turbo_a = None;
            }
            if kind != TurboKind::B && self.turbo_b == Some(button) {
                self.turbo_b = None;
            }
            if kind != TurboKind::X && self.turbo_x == Some(button) {
                self.turbo_x = None;
            }
            if kind != TurboKind::Y && self.turbo_y == Some(button) {
                self.turbo_y = None;
            }
        }
        match kind {
            TurboKind::A => self.turbo_a = trigger,
            TurboKind::B => self.turbo_b = trigger,
            TurboKind::X => self.turbo_x = trigger,
            TurboKind::Y => self.turbo_y = trigger,
        }
    }

    /// Saneado + migración Turbo al cargar, sin error. Idempotente.
    ///
    /// 1. Un disparador guardado fuera de la lista permitida
    ///    (`TURBO_TRIGGER_CYCLE` sin el `None`: sin `L3`/`R3`/`Menu`/…)
    ///    pasa a `None`; duplicados entre turbos explícitos se quedan con
    ///    el primero en orden A/B/X/Y y el resto a `None`.
    /// 2. Migración del formato anterior: cada mapeo con
    ///    `logical = "TurboX"` se convierte en el botón normal propio de
    ///    su físico (el destino por defecto de ese slot: un
    ///    `R2 -> TurboA` pasa a `R2 -> R2`) y, si el disparador de ese
    ///    Turbo está libre y ningún otro turbo usa ya ese físico, lo
    ///    reclama como `turbo_x = Some(physical)`. Así el físico
    ///    conserva su botón continuo y gana los pulsos del Turbo.
    ///    Precedencia: el primer mapeo en orden de array reclama el
    ///    disparador; un disparador explícito del TOML nunca se pisa.
    pub fn normalize_turbo_triggers(&mut self) {
        // 1a. Validación de la lista permitida.
        for field in [
            &mut self.turbo_a,
            &mut self.turbo_b,
            &mut self.turbo_x,
            &mut self.turbo_y,
        ] {
            if let Some(button) = *field {
                if !is_turbo_trigger_button(button) {
                    *field = None;
                }
            }
        }
        // 1b. Unicidad entre explícitos: gana A, luego B, X, Y.
        let mut seen: [Option<Button>; 4] = [None; 4];
        for (index, trigger) in self.turbo_triggers().iter().enumerate() {
            match trigger {
                Some(button) if seen.contains(&Some(*button)) => seen[index] = None,
                slot => seen[index] = *slot,
            }
        }
        self.turbo_a = seen[0];
        self.turbo_b = seen[1];
        self.turbo_x = seen[2];
        self.turbo_y = seen[3];
        // 2. Migración de destinos Turbo legados, en orden de mappings.
        for index in 0..MAPPING_SLOTS {
            let legacy = self.mappings[index].logical;
            let Some(kind) = legacy.turbo_kind() else {
                continue;
            };
            let physical = self.mappings[index].physical;
            if is_turbo_trigger_button(physical)
                && self.turbo_trigger(kind).is_none()
                && !self.turbo_triggers().contains(&Some(physical))
            {
                self.set_turbo_trigger(kind, Some(physical));
            }
            self.mappings[index].logical = BindTarget::from_button(physical);
        }
    }

    /// El valor efectivo de «D-Pad as Left Stick» solo puede ser
    /// `true` en sistemas con stick analógico (hoy solo PS1): en
    /// sistemas puramente digitales se fuerza a `false` para no
    /// alterar la cruceta por accidente (p. ej. TOML heredado). También
    /// normaliza los triggers Turbo y migra los destinos Turbo legados
    /// (ver `normalize_turbo_triggers`).
    pub fn sanitize_for_tag(&mut self, tag: &str) {
        if !tag.eq_ignore_ascii_case("PS") {
            self.dpad_as_left_stick = false;
        }
        self.normalize_turbo_triggers();
    }

    pub fn visible_slots(&self, caps: HardwareCaps) -> usize {
        // Sin ejes analógicos (RG34XX) no hay L3/R3 que exponer: el
        // driver puede anunciar los botones aunque no haya sticks.
        if caps.has_analog() {
            MAPPING_SLOTS
        } else {
            14
        }
    }
}

fn read_system_volume() -> Result<u8, String> {
    // Native ALSA mixer read; no `amixer` subprocess and no text parsing.
    start_platform::system_volume()
        .map(|level| level.min(MAX_VOLUME))
        .ok_or_else(|| "lineout volume is not available".to_string())
}

/// Período completo del pulso turbo: 30 Hz (~33,3 ms), sincronizado con el
/// bucle de juego. La fase ON ocupa la primera mitad (~50 % de duty).
pub const TURBO_PERIOD: Duration = Duration::from_micros(33_334);
const TURBO_HALF_PERIOD: Duration = Duration::from_micros(16_667);

/// Fase ON del pulso turbo para un tiempo transcurrido y un periodo dado:
/// alterna cada media periodo dentro de cada periodo completo. Función
/// pura: todos los destinos turbo comparten esta misma fase (reloj
/// global); el periodo lo fija `Pad::set_turbo_period` (p. ej. desde la
/// opción de cadencia del core, `fceumm_turbo_delay`).
pub fn turbo_pulse_on(elapsed: Duration, period: Duration) -> bool {
    if period.is_zero() {
        return true;
    }
    (elapsed.as_micros() % period.as_micros()) < (period.as_micros() / 2)
}

/// Estado libretro que resulta de los botones físicos pulsados, los mapeos
/// de `controls`, el modificador `M` y la fase turbo actual. Función pura,
/// sin lectura evdev: el estado de cada destino es la OR de cualquier
/// físico asignado a él.
///
/// Dos capas independientes:
/// - Mapeos normales: cada físico pulsado aporta su destino siempre que
///   no exija `M` sin pulsar. Una variante Turbo legada que sobreviva sin
///   normalizar (construcción directa) vale aquí como su botón homónimo
///   normal (`TurboA` → `A` continuo), sin pánico: `button()` ya resuelve
///   el homónimo y no se aplica compuerta de fase a esta capa.
/// - Triggers Turbo (`controls.turbo_*`): si el físico disparador está
///   efectivamente pulsado (el `is_pressed` que pasa `Pad` ya filtra la
///   supresión al reanudar) y la fase está en ON, se activa el bit del
///   botón homónimo a la vez que el mapeo normal de ese físico sigue
///   aportando lo suyo (p. ej. R2→R2 continuo + pulsos en A). El botón
///   normal homónimo (A físico) no se ve afectado. Si el mapping del
///   disparador exige `M` (`modifier = true`), el turbo respeta la misma
///   compuerta que el modelo anterior aplicaba a los destinos Turbo.
///   Un disparador fuera de la lista permitida (TOML sin sanear) se
///   ignora; dos turbos sobre el mismo físico (también sin sanear)
///   pulsan ambos destinos por OR.
pub fn mapped_mask(
    controls: &ControlValues,
    modifier_held: bool,
    turbo_on: bool,
    is_pressed: impl Fn(Button) -> bool,
) -> ButtonMask {
    let mut mask = ButtonMask::default();
    let defaults = default_mappings();
    for (default, mapping) in defaults.iter().zip(controls.mappings.iter()) {
        if !is_pressed(default.physical) {
            continue;
        }
        if mapping.modifier && !modifier_held {
            continue;
        }
        let Some(button) = mapping.logical.button() else {
            continue;
        };
        mask = mask.with(retro_mask_for(default.physical, button));
    }
    if turbo_on {
        for (kind, trigger) in TurboKind::ALL.iter().zip(controls.turbo_triggers().iter()) {
            let Some(physical) = *trigger else {
                continue;
            };
            if !is_turbo_trigger_button(physical) || !is_pressed(physical) {
                continue;
            }
            let modifier_required = defaults
                .iter()
                .zip(controls.mappings.iter())
                .find(|(default, _)| default.physical == physical)
                .map(|(_, mapping)| mapping.modifier)
                .unwrap_or(false);
            if modifier_required && !modifier_held {
                continue;
            }
            mask = mask.with(retro_mask_for(physical, kind.target_button()));
        }
    }
    mask
}

/// Pad libretro con estado propio, sin depender del bucle del menú.
pub struct Pad {
    devices: EvdevInput,
    samples: Vec<(Button, bool)>,
    /// Físicos pulsados por índice de `default_mappings()`; es la entrada
    /// real de `mapped_mask` (permite OR entre físicos con el mismo destino).
    held: [bool; MAPPING_SLOTS],
    /// Físicos suprimidos al reanudar desde el menú in-game, un bit por
    /// índice de `default_mappings()` (el mismo índice que `held`: A=0,
    /// B=1, X=2, Y=3, L1=4, R1=5, L2=6, R2=7, Start=8, Select=9, Up=10,
    /// Down=11, Left=12, Right=13, L3=14, R3=15). El estado efectivo es
    /// `held && !suppressed`. El bit se limpia al soltar el físico
    /// (`apply` con `down == false`) o cuando otro camino fuerza su
    /// `held` a `false` (`clear*`); nunca mientras siga pulsado.
    suppressed_mask: u32,
    /// Máscara sin compuertas de modificador/fase turbo (solo para ejes).
    base: ButtonMask,
    mask: ButtonMask,
    hotkeys: Hotkeys,
    volume: u8,
    controls: ControlValues,
    axes: [[i16; 2]; 2],
    modifier_held: bool,
    turbo_on: bool,
    turbo_next: Instant,
    turbo_period: Duration,
    last_rescan: Instant,
}

impl Pad {
    /// Abre todos los dispositivos relevantes y siembra el estado con las
    /// teclas ya pulsadas (`EVIOCGKEY`), para no heredar botones "pegados".
    pub fn open() -> Self {
        let devices = match EvdevInput::open() {
            Ok(devices) => devices,
            Err(error) => {
                eprintln!("start-player: evdev: {error}");
                EvdevInput::empty()
            }
        };
        Self::from_devices(devices)
    }

    fn from_devices(devices: EvdevInput) -> Self {
        let caps = devices.caps();
        let axes = devices.analog_axes();
        let mut pad = Self {
            devices,
            samples: Vec::new(),
            held: [false; MAPPING_SLOTS],
            suppressed_mask: 0,
            base: ButtonMask::default(),
            mask: ButtonMask::default(),
            hotkeys: Hotkeys::default(),
            volume: DEFAULT_VOLUME,
            controls: ControlValues::default(),
            axes,
            modifier_held: false,
            turbo_on: true,
            turbo_next: Instant::now() + TURBO_HALF_PERIOD,
            turbo_period: TURBO_PERIOD,
            last_rescan: Instant::now(),
        };
        pad.set_caps(caps);
        for button in pad.devices.pressed_keys() {
            pad.apply(button, true);
        }
        pad.hotkeys.menu_toggle = false;
        pad
    }

    /// Sin dispositivos: útil para pruebas y para ejecuciones headless.
    pub fn empty() -> Self {
        Self::from_devices(EvdevInput::empty())
    }

    fn mapping_index(physical: Button) -> Option<usize> {
        default_mappings()
            .iter()
            .position(|m| m.physical == physical)
    }

    pub fn controls(&self) -> &ControlValues {
        &self.controls
    }

    pub fn set_controls(&mut self, controls: ControlValues) {
        self.controls = controls;
        self.recompute();
    }

    pub fn reset_mappings(&mut self) {
        self.controls = ControlValues::default();
        self.held = [false; MAPPING_SLOTS];
        // `held` queda olvidado: la supresión anclada a esos niveles también.
        self.suppressed_mask = 0;
        self.base = ButtonMask::default();
        self.recompute();
    }

    /// Botón subyacente del destino asignado al físico (`TurboA` → `A`,
    /// `None` → `Menu`, centinela sin bit libretro).
    pub fn logical_for(&self, physical: Button) -> Button {
        Self::mapping_index(physical)
            .map(|idx| {
                self.controls.mappings[idx]
                    .logical
                    .button()
                    .unwrap_or(Button::Menu)
            })
            .unwrap_or(physical)
    }

    /// Capacidades detectadas por `EVIOCGBIT` en `start-platform`.
    pub fn caps(&self) -> HardwareCaps {
        self.devices.caps()
    }

    pub fn set_caps(&mut self, caps: HardwareCaps) {
        self.devices.set_caps(caps);
    }

    /// Copia de los ejes leídos del `evdev` prestado por `start-app`.
    pub fn set_analog_axes(&mut self, axes: [[i16; 2]; 2]) {
        self.axes = axes;
    }

    /// Ejes ya filtrados por zona muerta y por `D-Pad as Left Stick`.
    pub fn analog_axes(&self) -> [[i16; 2]; 2] {
        let mut axes = self.axes;
        if !self.controls.left_stick {
            axes[0] = [0, 0];
        }
        if !self.controls.right_stick {
            axes[1] = [0, 0];
        }
        if self.controls.dpad_as_left_stick && !self.devices.caps().left_stick {
            let mut x = 0;
            let mut y = 0;
            if self.base.has(ButtonMask::LEFT) {
                x = -0x7fff;
            }
            if self.base.has(ButtonMask::RIGHT) {
                x = 0x7fff;
            }
            if self.base.has(ButtonMask::UP) {
                y = -0x7fff;
            }
            if self.base.has(ButtonMask::DOWN) {
                y = 0x7fff;
            }
            axes[0] = [x, y];
        }
        let cut = i32::from(self.controls.deadzone.min(8)) * 512;
        for stick in &mut axes {
            for axis in stick {
                let value = i32::from(*axis);
                *axis = if value.abs() <= cut { 0 } else { *axis };
            }
        }
        axes
    }

    /// Actualiza el modificador `M` sin reenviar eventos al core.
    pub fn set_modifier(&mut self, held: bool) {
        self.modifier_held = held;
        self.recompute();
    }

    /// Fija el periodo completo del pulso turbo (defecto 30 Hz). La sesión
    /// lo deriva de la opción de cadencia del core cuando existe
    /// (`fceumm_turbo_delay`, `gambatte_turbo_period`); cero se ignora.
    pub fn set_turbo_period(&mut self, period: Duration) {
        if period.is_zero() {
            return;
        }
        self.turbo_period = period;
        self.turbo_next = Instant::now() + period / 2;
    }

    /// Periodo completo del pulso turbo vigente.
    pub fn turbo_period(&self) -> Duration {
        self.turbo_period
    }

    /// Alterna la fase del turbo (mitad del periodo vigente). Llamado una
    /// vez por ciclo del `Pacer`, sin hilos ni temporizadores externos.
    pub fn tick_turbo(&mut self, now: Instant) {
        if now < self.turbo_next {
            return;
        }
        self.turbo_next = now + self.turbo_period / 2;
        self.turbo_on = !self.turbo_on;
        self.recompute();
    }

    /// Captura de supresión al volver del menú in-game a la partida:
    /// marca suprimidos TODOS los físicos actualmente en `held` para que
    /// el botón mantenido en ese instante no se filtre al core en el
    /// primer `retro_run` tras reanudar. Debe llamarse tras actualizar
    /// `held` con las samples de ese poll y antes de ese `retro_run`.
    /// Con `held` vacío es un no-op (la máscara queda intacta).
    pub fn swallow_held_on_resume(&mut self) {
        for (index, down) in self.held.iter().enumerate() {
            if *down {
                self.suppressed_mask |= 1u32 << index;
            }
        }
        self.recompute();
    }

    /// ¿Está suprimido este físico (mantenido al reanudar y aún sin
    /// soltar)? Las teclas de sistema (`Menu`, volumen, `Power`) no
    /// tienen índice en `held` y nunca se suprimen por esta vía.
    pub fn is_suppressed(&self, physical: Button) -> bool {
        Self::mapping_index(physical)
            .map(|index| self.suppressed_mask & (1u32 << index) != 0)
            .unwrap_or(false)
    }

    fn clear_suppressed_bit(&mut self, index: usize) {
        self.suppressed_mask &= !(1u32 << index);
    }

    fn recompute(&mut self) {
        let held = self.held;
        let suppressed = self.suppressed_mask;
        let defaults = default_mappings();
        // Único punto de filtrado: el estado efectivo de un físico es
        // `held && !suppressed`, y de aquí salen a la vez el mapeo normal,
        // los triggers Turbo (si el físico no entra, no genera pulsos) y
        // `base` (D-Pad como stick izquierdo). Los ejes analógicos reales
        // (`set_analog_axes`) no pasan por aquí y no cambian. La compuerta
        // de modificador no se ve afectada: `Menu` no ocupa ningún índice
        // de `held` (lo trata `apply` aparte y fija `modifier_held`), así
        // que no puede capturarse como suprimido; un físico suprimido con
        // `modifier = true` ni siquiera llega a `mapped_mask`.
        let is_pressed = |physical: Button| -> bool {
            defaults
                .iter()
                .position(|mapping| mapping.physical == physical)
                .map(|index| held[index] && suppressed & (1u32 << index) == 0)
                .unwrap_or(false)
        };
        let base = mapped_mask(&self.controls, true, true, is_pressed);
        let mask = mapped_mask(
            &self.controls,
            self.modifier_held,
            self.turbo_on,
            is_pressed,
        );
        self.base = base;
        self.mask = mask;
    }

    fn apply(&mut self, button: Button, down: bool) {
        match button {
            Button::Menu => {
                self.hotkeys.menu_toggle = down && !self.hotkeys.menu;
                self.hotkeys.menu = down;
                self.modifier_held = down;
            }
            Button::VolumeUp => {
                self.hotkeys.volume_up = down;
                if down {
                    self.adjust_volume(1);
                }
            }
            Button::VolumeDown => {
                self.hotkeys.volume_down = down;
                if down {
                    self.adjust_volume(-1);
                }
            }
            Button::Power => self.hotkeys.power = down,
            other => {
                if let Some(index) = Self::mapping_index(other) {
                    self.held[index] = down;
                    if !down {
                        // Único momento de limpieza normal de la supresión:
                        // el físico pasa a no pulsado. Mientras sigue
                        // pulsado el bit permanece aunque lleguen más
                        // eventos de bajada.
                        self.clear_suppressed_bit(index);
                    }
                }
            }
        }
        self.recompute();
    }

    fn adjust_volume(&mut self, delta: i8) {
        let next =
            (i16::from(self.volume) + i16::from(delta)).clamp(0, i16::from(MAX_VOLUME)) as u8;
        if next == self.volume {
            return;
        }
        let _ = start_platform::set_system_volume(next);
        self.volume = next;
    }

    pub fn sync_volume(&mut self) {
        if let Ok(vol) = read_system_volume() {
            self.volume = vol.min(MAX_VOLUME);
        }
    }

    pub fn set_volume(&mut self, volume: u8) {
        let next = volume.min(MAX_VOLUME);
        self.volume = next;
    }

    /// Drena los eventos pendientes y devuelve los cambios de sistema.
    pub fn poll(&mut self) -> Hotkeys {
        self.hotkeys.menu_toggle = false;
        // Mandos BT en caliente: el kernel crea su nodo evdev al conectar;
        // reescaneo ligero a 1 Hz (sin cambios = coste de un read_dir).
        let now = Instant::now();
        if now.duration_since(self.last_rescan) >= Duration::from_secs(1) {
            self.last_rescan = now;
            if self.devices.rescan() {
                let caps = self.devices.caps();
                self.set_caps(caps);
            }
        }
        self.devices.poll(&mut self.samples);
        for index in 0..self.samples.len() {
            let (button, down) = self.samples[index];
            self.apply(button, down);
        }
        self.hotkeys
    }

    /// Eventos `(botón, pulsado)` del último `poll`, en orden.
    pub fn events(&self) -> &[(Button, bool)] {
        &self.samples
    }

    /// Inyecta un evento externo (útil cuando otro módulo posee el evdev).
    pub fn apply_event(&mut self, button: Button, down: bool) {
        self.apply(button, down);
    }

    /// Quita de la máscara los botones que un atajo acaba de consumir:
    /// suelta todo físico cuyo destino (normal o turbo) tenga esos bits.
    pub fn clear_bits(&mut self, bits: ButtonMask) {
        if bits != ButtonMask::default() {
            let defaults = default_mappings();
            for (index, mapping) in self.controls.mappings.iter().enumerate() {
                let Some(button) = mapping.logical.button() else {
                    continue;
                };
                if bits.has(retro_mask_for(defaults[index].physical, button)) {
                    self.held[index] = false;
                    // Forzado a no pulsado: su supresión ya no aplica; la
                    // próxima pulsación física llegará limpia. Acceso
                    // directo al campo: el bucle tiene `controls` prestado.
                    self.suppressed_mask &= !(1u32 << index);
                }
            }
            // Igual que el modelo anterior (destino Turbo en el mapeo): si
            // el atajo consumió el bit de un Turbo, su físico disparador
            // también se suelta para que no siga pulsando ese bit.
            for (kind, trigger) in TurboKind::ALL
                .iter()
                .zip(self.controls.turbo_triggers().iter())
            {
                let Some(physical) = *trigger else {
                    continue;
                };
                if bits.has(retro_mask_for(physical, kind.target_button())) {
                    if let Some(index) = Self::mapping_index(physical) {
                        self.held[index] = false;
                        self.suppressed_mask &= !(1u32 << index);
                    }
                }
            }
        }
        self.recompute();
    }

    /// Quita el botón físico pulsado junto a `M`, usando su ID lógico real
    /// aunque el usuario haya remapeado ese botón.
    pub fn clear_button(&mut self, physical: Button) {
        if let Some(index) = Self::mapping_index(physical) {
            self.held[index] = false;
            // Consumido por un atajo: equivale a soltarlo para la supresión
            // (la liberación del físico llega por esta vía en sesión, sin
            // pasar por `apply`).
            self.clear_suppressed_bit(index);
        }
        self.recompute();
    }

    /// Quita las direcciones de la máscara cuando `M` pasa a ser modificador.
    /// Así el core no sigue moviéndose si el D-pad ya estaba pulsado.
    pub fn clear_directionals(&mut self) {
        let mut bits = ButtonMask::default();
        for button in [Button::Up, Button::Down, Button::Left, Button::Right] {
            bits = bits.with(retro_mask_for(button, self.logical_for(button)));
        }
        self.clear_bits(bits);
    }

    /// Máscara actual de `RETRO_DEVICE_JOYPAD` para el puerto 0.
    pub fn mask(&self) -> ButtonMask {
        self.mask
    }

    pub fn hotkeys(&self) -> Hotkeys {
        self.hotkeys
    }

    pub fn volume(&self) -> u8 {
        self.volume
    }

    /// Limpieza al abrir el menú in-game y ante otros reseteos duros
    /// (suspensión, modal de apagado): evita botones sostenidos y olvida
    /// también la supresión, porque olvida los niveles `held` capturados.
    /// Los cierres a partida NO usan esta vía: capturan con
    /// `swallow_held_on_resume` para no filtrar lo mantenido.
    pub fn clear(&mut self) {
        self.held = [false; MAPPING_SLOTS];
        self.suppressed_mask = 0;
        self.base = ButtonMask::default();
        self.mask = ButtonMask::default();
        self.hotkeys = Hotkeys::default();
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_platform::device::evdev::map_key;

    #[test]
    fn maps_every_retro_button() {
        assert_eq!(retro_mask(Button::A), ButtonMask::A);
        assert_eq!(retro_mask(Button::B), ButtonMask::B);
        assert_eq!(retro_mask(Button::X), ButtonMask::X);
        assert_eq!(retro_mask(Button::Y), ButtonMask::Y);
        assert_eq!(retro_mask(Button::L1), ButtonMask::L);
        assert_eq!(retro_mask(Button::R1), ButtonMask::R);
        assert_eq!(retro_mask(Button::L2), ButtonMask::L2);
        assert_eq!(retro_mask(Button::R2), ButtonMask::R2);
        assert_eq!(retro_mask(Button::L3), ButtonMask::L3);
        assert_eq!(retro_mask(Button::R3), ButtonMask::R3);
        assert_eq!(retro_mask(Button::Select), ButtonMask::SELECT);
        assert_eq!(retro_mask(Button::Start), ButtonMask::START);
        assert_eq!(retro_mask(Button::Menu), ButtonMask::default());
    }

    #[test]
    fn shared_rg34xx_table_includes_triggers_and_power() {
        assert_eq!(map_key(true, 314), Some(Button::L2));
        assert_eq!(map_key(true, 315), Some(Button::R2));
        assert_eq!(map_key(false, 312), Some(Button::L2));
        assert_eq!(map_key(false, 313), Some(Button::R2));
        assert_eq!(map_key(true, 116), Some(Button::Power));
        assert_eq!(map_key(false, 304), Some(Button::A));
    }

    #[test]
    fn menu_toggle_is_an_edge_and_clear_removes_stuck_buttons() {
        let mut pad = Pad::empty();
        pad.apply(Button::A, true);
        pad.apply(Button::Menu, true);
        assert_eq!(pad.mask(), ButtonMask::A);
        assert!(pad.hotkeys.menu_toggle);
        pad.apply(Button::Menu, true);
        assert!(!pad.hotkeys.menu_toggle);
        pad.clear();
        assert_eq!(pad.mask(), ButtonMask::default());
        assert_eq!(pad.hotkeys, Hotkeys::default());
    }

    #[test]
    fn releasing_a_button_removes_only_its_bit() {
        let mut pad = Pad::empty();
        pad.apply(Button::A, true);
        pad.apply(Button::Start, true);
        pad.apply(Button::A, false);
        assert_eq!(pad.mask(), ButtonMask::START);
    }

    #[test]
    fn first_fourteen_defaults_are_unchanged() {
        let defaults = default_mappings();
        for (index, expected) in DEFAULT_MAPPINGS.iter().enumerate() {
            assert_eq!(defaults[index].physical, expected.physical);
            assert_eq!(defaults[index].logical, expected.logical);
            assert!(!defaults[index].modifier);
        }
        assert_eq!(defaults[14].logical, BindTarget::L3);
        assert_eq!(defaults[15].logical, BindTarget::R3);
    }

    #[test]
    fn modifier_mapping_only_reaches_the_core_with_m_held() {
        let mut controls = ControlValues::default();
        controls.mappings[0].modifier = true;
        let mut pad = Pad::empty();
        pad.set_controls(controls);
        pad.apply_event(Button::A, true);
        assert_eq!(pad.mask(), ButtonMask::default());
        pad.apply_event(Button::Menu, true);
        assert_eq!(pad.mask(), ButtonMask::A);
        pad.apply_event(Button::Menu, false);
        assert_eq!(pad.mask(), ButtonMask::default());
    }

    #[test]
    fn visible_slots_hide_stick_buttons_without_analog_axes() {
        let no_axes = crate::input::HardwareCaps {
            left_stick: false,
            right_stick: false,
            l3: true,
            r3: true,
        };
        assert_eq!(
            ControlValues::default().visible_slots(no_axes),
            14,
            "RG34XX: sin ejes no hay L3/R3 aunque el driver anuncie los botones"
        );
        let with_axes = crate::input::HardwareCaps {
            left_stick: true,
            right_stick: false,
            l3: true,
            r3: true,
        };
        assert_eq!(
            ControlValues::default().visible_slots(with_axes),
            MAPPING_SLOTS
        );
    }

    #[test]
    fn sanitize_for_tag_clears_dpad_stick_off_ps() {
        let mut controls = ControlValues {
            dpad_as_left_stick: true,
            ..ControlValues::default()
        };
        controls.sanitize_for_tag("GBA");
        assert!(!controls.dpad_as_left_stick, "GBA fuerza false");
        controls.dpad_as_left_stick = true;
        controls.sanitize_for_tag("SG");
        assert!(!controls.dpad_as_left_stick, "SG fuerza false");
        controls.dpad_as_left_stick = true;
        controls.sanitize_for_tag("PS");
        assert!(controls.dpad_as_left_stick, "PS conserva el valor");
        controls.sanitize_for_tag("ps");
        assert!(controls.dpad_as_left_stick, "case-insensitive");
    }

    #[test]
    fn cycle_reaches_turbo_a_at_its_canonical_position_and_wraps() {
        // Ciclo normal exacto, sin Turbo*: None,A,B,X,Y,L1,R1,L2,R2,Start,
        // Select,Up,Down,Left,Right (15) y con wrap-around.
        assert_eq!(BindTarget::CYCLE.len(), 15);
        assert_eq!(
            BindTarget::CYCLE,
            [
                BindTarget::None,
                BindTarget::A,
                BindTarget::B,
                BindTarget::X,
                BindTarget::Y,
                BindTarget::L1,
                BindTarget::R1,
                BindTarget::L2,
                BindTarget::R2,
                BindTarget::Start,
                BindTarget::Select,
                BindTarget::Up,
                BindTarget::Down,
                BindTarget::Left,
                BindTarget::Right,
            ]
        );
        assert!(!BindTarget::CYCLE.iter().any(|target| target.is_turbo()));
        assert_eq!(BindTarget::None.cycled(5), BindTarget::L1);
        assert_eq!(BindTarget::A.cycled(4), BindTarget::L1);
        assert_eq!(BindTarget::Y.cycled(1), BindTarget::L1);
        assert_eq!(BindTarget::Right.cycled(1), BindTarget::None);
        assert_eq!(BindTarget::None.cycled(-1), BindTarget::Right);
        // Wrap completo: 15 pasos vuelven al origen sin repetir destinos.
        let mut seen = Vec::new();
        let mut current = BindTarget::None;
        for _ in 0..BindTarget::CYCLE.len() {
            current = current.cycled(1);
            seen.push(current);
        }
        assert_eq!(current, BindTarget::None);
        // Las etiquetas Turbo legadas se conservan para tokens viejos.
        assert_eq!(target_name(BindTarget::TurboA), "Turbo A");
        assert_eq!(target_name(BindTarget::TurboB), "Turbo B");
        assert_eq!(target_name(BindTarget::TurboX), "Turbo X");
        assert_eq!(target_name(BindTarget::TurboY), "Turbo Y");
    }

    #[test]
    fn turbo_trigger_cycle_is_exact_and_wraps() {
        assert_eq!(TURBO_TRIGGER_CYCLE.len(), 15);
        assert_eq!(TURBO_TRIGGER_CYCLE[0], None);
        assert_eq!(TURBO_TRIGGER_CYCLE[1], Some(Button::A));
        assert_eq!(TURBO_TRIGGER_CYCLE[4], Some(Button::Y));
        assert_eq!(TURBO_TRIGGER_CYCLE[5], Some(Button::L1));
        assert_eq!(TURBO_TRIGGER_CYCLE[14], Some(Button::Right));
        assert_eq!(cycle_turbo_trigger(None, 1), Some(Button::A));
        assert_eq!(cycle_turbo_trigger(Some(Button::Y), 1), Some(Button::L1));
        assert_eq!(cycle_turbo_trigger(Some(Button::Right), 1), None);
        assert_eq!(cycle_turbo_trigger(None, -1), Some(Button::Right));
        // Fuera de lista (L3): entra por el principio/final según el signo.
        assert_eq!(cycle_turbo_trigger(Some(Button::L3), 1), None);
        assert_eq!(
            cycle_turbo_trigger(Some(Button::L3), -1),
            Some(Button::Right)
        );
        // Wrap completo sin repetir disparadores.
        let mut current = None;
        for _ in 0..TURBO_TRIGGER_CYCLE.len() {
            current = cycle_turbo_trigger(current, 1);
        }
        assert_eq!(current, None);
    }

    #[test]
    fn set_turbo_trigger_deduplicates_and_rejects_out_of_list() {
        let mut controls = ControlValues::default();
        controls.set_turbo_trigger(TurboKind::A, Some(Button::R2));
        assert_eq!(controls.turbo_a, Some(Button::R2));
        // Asignar el mismo físico a Turbo B deja Turbo A en None.
        controls.set_turbo_trigger(TurboKind::B, Some(Button::R2));
        assert_eq!(controls.turbo_a, None);
        assert_eq!(controls.turbo_b, Some(Button::R2));
        // Fuera de la lista permitida: se trata como None.
        controls.set_turbo_trigger(TurboKind::B, Some(Button::L3));
        assert_eq!(controls.turbo_b, None);
        controls.set_turbo_trigger(TurboKind::X, Some(Button::Menu));
        assert_eq!(controls.turbo_x, None);
        // El mapeo normal del físico nunca se toca al asignar triggers.
        assert_eq!(controls.mappings[7].logical, BindTarget::R2);
    }

    #[test]
    fn turbo_pulse_alternates_on_off_at_30_hz() {
        let on = |micros: u64| turbo_pulse_on(Duration::from_micros(micros), TURBO_PERIOD);
        assert!(on(0));
        assert!(on(16_000));
        assert!(!on(17_000));
        assert!(!on(33_000));
        assert!(on(34_000), "segundo periodo empieza en ON");
        assert!(!on(50_500));
    }

    #[test]
    fn turbo_pulse_respects_a_custom_period() {
        // Periodo de 100 ms (p. ej. delay del core de 6 frames a 60 Hz):
        // ON durante los primeros 50 ms de cada periodo.
        let period = Duration::from_millis(100);
        assert!(turbo_pulse_on(Duration::from_millis(49), period));
        assert!(!turbo_pulse_on(Duration::from_millis(50), period));
        assert!(!turbo_pulse_on(Duration::from_millis(99), period));
        assert!(turbo_pulse_on(Duration::from_millis(100), period));
        // Periodo cero: siempre ON (sin división por cero).
        assert!(turbo_pulse_on(Duration::from_secs(9), Duration::ZERO));
    }

    #[test]
    fn pad_set_turbo_period_ignores_zero_and_recomputation_uses_it() {
        let mut pad = Pad::empty();
        assert_eq!(pad.turbo_period(), TURBO_PERIOD);
        pad.set_turbo_period(Duration::from_millis(100));
        assert_eq!(pad.turbo_period(), Duration::from_millis(100));
        pad.set_turbo_period(Duration::ZERO);
        assert_eq!(
            pad.turbo_period(),
            Duration::from_millis(100),
            "el cero se ignora"
        );
    }

    #[test]
    fn mapped_mask_turbo_pulses_only_its_target_and_ors_with_normal() {
        // Modelo independiente: R2 dispara Turbo A y L2 dispara Turbo B,
        // sin tocar sus mapeos normales (R2->R2, L2->L2 por defecto).
        let controls = ControlValues {
            turbo_a: Some(Button::R2),
            turbo_b: Some(Button::L2),
            ..ControlValues::default()
        };
        let mask = |pressed: &[Button], turbo_on: bool| {
            mapped_mask(&controls, false, turbo_on, |button| {
                pressed.contains(&button)
            })
        };
        // R2 pulsado: bit R2 por su mapeo normal siempre, pulsos en A
        // solo en fase ON.
        assert_eq!(
            mask(&[Button::R2], true),
            ButtonMask::A.with(ButtonMask::R2)
        );
        assert_eq!(mask(&[Button::R2], false), ButtonMask::R2);
        // A físico (normal) pulsado: A continuo en ambas fases (el turbo
        // asignado a R2 no lo afecta).
        assert_eq!(mask(&[Button::A], true), ButtonMask::A);
        assert_eq!(mask(&[Button::A], false), ButtonMask::A);
        // Ambos a la vez: OR, A continuo incluso en fase OFF.
        assert_eq!(
            mask(&[Button::R2, Button::A], false),
            ButtonMask::A.with(ButtonMask::R2)
        );
        assert_eq!(
            mask(&[Button::R2, Button::A], true),
            ButtonMask::A.with(ButtonMask::R2)
        );
        // L2 como disparador de Turbo B es análogo sobre B.
        assert_eq!(
            mask(&[Button::L2], true),
            ButtonMask::B.with(ButtonMask::L2)
        );
        assert_eq!(mask(&[Button::L2], false), ButtonMask::L2);
        assert_eq!(
            mask(&[Button::L2, Button::B], false),
            ButtonMask::B.with(ButtonMask::L2)
        );
        // Sin pulsar el físico turbo no hay pulsos aunque la fase avance.
        assert_eq!(mask(&[], true), ButtonMask::default());
        assert_eq!(mask(&[], false), ButtonMask::default());
    }

    #[test]
    fn mapped_mask_two_triggers_on_distinct_physicals_share_the_phase() {
        let controls = ControlValues {
            turbo_a: Some(Button::R2),
            turbo_b: Some(Button::L2),
            ..ControlValues::default()
        };
        let pressed = |button: Button| matches!(button, Button::R2 | Button::L2);
        assert_eq!(
            mapped_mask(&controls, false, true, pressed),
            ButtonMask::A
                .with(ButtonMask::B)
                .with(ButtonMask::L2)
                .with(ButtonMask::R2)
        );
        assert_eq!(
            mapped_mask(&controls, false, false, pressed),
            ButtonMask::L2.with(ButtonMask::R2)
        );
    }

    #[test]
    fn mapped_mask_trigger_none_never_pulses_and_duplicates_or() {
        // Sin triggers (default): pulsar R2 solo da R2, nunca A.
        let controls = ControlValues::default();
        let mask = mapped_mask(&controls, false, true, |button| button == Button::R2);
        assert_eq!(mask, ButtonMask::R2);
        // Duplicado construido a mano (TOML sin sanear): la función pura
        // no entra en pánico y la OR pulsa ambos destinos en fase ON.
        let controls = ControlValues {
            turbo_a: Some(Button::R2),
            turbo_b: Some(Button::R2),
            ..ControlValues::default()
        };
        let pressed = |button: Button| button == Button::R2;
        assert_eq!(
            mapped_mask(&controls, false, true, pressed),
            ButtonMask::A.with(ButtonMask::B).with(ButtonMask::R2)
        );
        assert_eq!(
            mapped_mask(&controls, false, false, pressed),
            ButtonMask::R2
        );
    }

    #[test]
    fn mapped_mask_trigger_respects_the_physical_modifier_gate() {
        let mut controls = ControlValues::default();
        controls.mappings[7].modifier = true; // R2 físico exige M
        controls.turbo_a = Some(Button::R2);
        let pressed = |button: Button| button == Button::R2;
        // Sin M no llega ni R2 normal ni el pulso turbo sobre A.
        assert_eq!(
            mapped_mask(&controls, false, true, pressed),
            ButtonMask::default()
        );
        assert_eq!(
            mapped_mask(&controls, true, true, pressed),
            ButtonMask::A.with(ButtonMask::R2)
        );
        assert_eq!(mapped_mask(&controls, true, false, pressed), ButtonMask::R2);
    }

    #[test]
    fn mapped_mask_legacy_turbo_target_behaves_as_its_normal_button() {
        // Construcción directa sin normalizar: R2 -> TurboA legado vale
        // como A normal continuo en ambas fases (sin pánico).
        let mut controls = ControlValues::default();
        controls.mappings[7].logical = BindTarget::TurboA;
        let pressed = |button: Button| button == Button::R2;
        assert_eq!(mapped_mask(&controls, false, true, pressed), ButtonMask::A);
        assert_eq!(mapped_mask(&controls, false, false, pressed), ButtonMask::A);
    }

    #[test]
    fn turbo_target_folds_at_every_half_period_tick_in_pad() {
        // R2 dispara pulsos en A.
        let controls = ControlValues {
            turbo_a: Some(Button::R2),
            ..ControlValues::default()
        };
        let mut pad = Pad::empty();
        pad.set_controls(controls);
        pad.apply_event(Button::R2, true);
        // Fase ON inicial: pulso en A + R2 normal continuo.
        assert_eq!(pad.mask(), ButtonMask::A.with(ButtonMask::R2));
        let now = Instant::now();
        pad.tick_turbo(now + TURBO_HALF_PERIOD);
        // Fase OFF: se apaga el pulso, queda el R2 normal.
        assert_eq!(pad.mask(), ButtonMask::R2);
        pad.tick_turbo(now + TURBO_HALF_PERIOD * 2);
        assert_eq!(pad.mask(), ButtonMask::A.with(ButtonMask::R2));
        // Con el A físico también pulsado, la fase OFF ya no quita A (OR).
        pad.apply_event(Button::A, true);
        pad.tick_turbo(now + TURBO_HALF_PERIOD * 3);
        assert_eq!(pad.mask(), ButtonMask::A.with(ButtonMask::R2));
    }

    #[test]
    fn bind_target_toml_tokens_keep_old_names_and_turbo_roundtrips() {
        for (target, token) in [
            (BindTarget::A, "A"),
            (BindTarget::B, "B"),
            (BindTarget::X, "X"),
            (BindTarget::Y, "Y"),
            (BindTarget::L1, "L1"),
            (BindTarget::R1, "R1"),
            (BindTarget::L2, "L2"),
            (BindTarget::R2, "R2"),
            (BindTarget::Start, "Start"),
            (BindTarget::Select, "Select"),
            (BindTarget::Up, "Up"),
            (BindTarget::Down, "Down"),
            (BindTarget::Left, "Left"),
            (BindTarget::Right, "Right"),
            (BindTarget::TurboA, "TurboA"),
            (BindTarget::None, "None"),
        ] {
            let value = toml::Value::try_from(target).unwrap();
            assert_eq!(value.as_str(), Some(token), "token de {target:?}");
        }
        // Formato nuevo: el turbo vive en el campo trigger, el mapeo de
        // R2 sigue siendo normal; los tokens viejos no cambian y un
        // trigger en None se omite al serializar (vuelve como None).
        let mut controls = ControlValues {
            turbo_a: Some(Button::R2),
            ..ControlValues::default()
        };
        controls.mappings[1].logical = BindTarget::X; // B -> X (remapeo viejo)
        let text = toml::to_string(&controls).unwrap();
        assert!(text.contains("turbo_a = \"R2\""), "{text}");
        assert!(!text.contains("turbo_b"), "{text}");
        assert!(text.contains("logical = \"X\""), "{text}");
        assert!(!text.contains("TurboA"), "{text}");
        let loaded: ControlValues = toml::from_str(&text).unwrap();
        assert_eq!(loaded, controls);
        // Default completo (triggers None): roundtrip exacta sin campos.
        let text = toml::to_string(&ControlValues::default()).unwrap();
        assert!(!text.contains("turbo_"), "{text}");
        let loaded: ControlValues = toml::from_str(&text).unwrap();
        assert_eq!(loaded, ControlValues::default());
        // TOML sin campos turbo (anterior a esta versión): valores None.
        let sin_campos: ControlValues = toml::from_str(
            "left_stick = true\nright_stick = true\ndpad_as_left_stick = false\ndeadzone = 0\n",
        )
        .unwrap();
        assert_eq!(sin_campos.turbo_triggers(), [None, None, None, None]);
    }

    #[test]
    fn legacy_turbo_target_migrates_to_normal_plus_trigger() {
        // Fixture legado: R2 (slot 7) con logical = "TurboA", sin campos
        // turbo_*. Debe cargar sin error y, tras normalizar, mapear
        // R2 -> R2 con turbo_a = Some(R2).
        let mut fixture = String::from(
            "left_stick = true\nright_stick = true\ndpad_as_left_stick = false\ndeadzone = 0\n",
        );
        for (index, mapping) in default_mappings().iter().enumerate() {
            fixture.push_str("[[mappings]]\n");
            fixture.push_str(&format!(
                "physical = \"{}\"\n",
                button_name(mapping.physical)
            ));
            let logical = if index == 7 {
                "TurboA"
            } else {
                button_name(mapping.logical.button().unwrap())
            };
            fixture.push_str(&format!("logical = \"{logical}\"\n"));
            fixture.push_str("modifier = false\n");
        }
        let mut loaded: ControlValues = toml::from_str(&fixture).unwrap();
        assert_eq!(loaded.mappings[7].logical, BindTarget::TurboA);
        loaded.sanitize_for_tag("GBA");
        assert_eq!(loaded.mappings[7].logical, BindTarget::R2);
        assert_eq!(loaded.turbo_a, Some(Button::R2));
        assert_eq!(loaded.turbo_b, None);
        assert_eq!(loaded.turbo_x, None);
        assert_eq!(loaded.turbo_y, None);
        // Idempotente: una segunda normalización no cambia nada.
        let migrated = loaded.clone();
        loaded.sanitize_for_tag("GBA");
        assert_eq!(loaded, migrated);
    }

    #[test]
    fn legacy_turbo_migration_precedence_first_wins_and_explicit_kept() {
        // Dos mapeos legados al mismo TurboA: gana el primero en orden de
        // array (L2, slot 6) y ambos quedan con el botón normal propio
        // de su físico (L2->L2, R2->R2).
        let mut controls = ControlValues::default();
        controls.mappings[6].logical = BindTarget::TurboA; // L2 físico
        controls.mappings[7].logical = BindTarget::TurboA; // R2 físico
        controls.normalize_turbo_triggers();
        assert_eq!(controls.mappings[6].logical, BindTarget::L2);
        assert_eq!(controls.mappings[7].logical, BindTarget::R2);
        assert_eq!(controls.turbo_a, Some(Button::L2));

        // Trigger explícito ya ocupado: no se pisa; el mapeo legado se
        // convierte igualmente en el botón normal propio de su físico.
        let mut controls = ControlValues {
            turbo_a: Some(Button::B),
            ..ControlValues::default()
        };
        controls.mappings[7].logical = BindTarget::TurboA; // R2 físico
        controls.normalize_turbo_triggers();
        assert_eq!(controls.mappings[7].logical, BindTarget::R2);
        assert_eq!(controls.turbo_a, Some(Button::B));
    }

    #[test]
    fn sanitize_drops_invalid_and_duplicate_triggers() {
        // L3 y Menu están fuera de la lista permitida; X duplica a B.
        let mut controls = ControlValues {
            turbo_a: Some(Button::L3),
            turbo_b: Some(Button::R2),
            turbo_x: Some(Button::R2),
            turbo_y: Some(Button::Menu),
            ..ControlValues::default()
        };
        controls.normalize_turbo_triggers();
        assert_eq!(controls.turbo_a, None);
        assert_eq!(controls.turbo_b, Some(Button::R2));
        assert_eq!(controls.turbo_x, None);
        assert_eq!(controls.turbo_y, None);
    }

    #[test]
    fn legacy_toml_with_turbo_field_loads_without_migrating_it() {
        // Fixture con la forma antigua: cada mapeo trae `turbo = true` en el
        // slot A. El campo ya no existe en el struct: serde lo ignora y el
        // físico A sigue mapeando a A (sin migración automática a TurboA).
        let mut fixture = String::from(
            "left_stick = true\nright_stick = true\ndpad_as_left_stick = false\ndeadzone = 0\n",
        );
        for (index, mapping) in default_mappings().iter().enumerate() {
            fixture.push_str("[[mappings]]\n");
            fixture.push_str(&format!(
                "physical = \"{}\"\n",
                button_name(mapping.physical)
            ));
            let logical = if index == 1 {
                "X"
            } else {
                button_name(mapping.logical.button().unwrap())
            };
            fixture.push_str(&format!("logical = \"{logical}\"\n"));
            fixture.push_str("modifier = false\n");
            if index == 0 {
                fixture.push_str("turbo = true\n");
            }
        }
        let loaded: ControlValues = toml::from_str(&fixture).unwrap();
        assert_eq!(loaded.mappings[0].logical, BindTarget::A);
        assert_eq!(loaded.mappings[1].logical, BindTarget::X);
        assert_eq!(loaded.mappings[7].logical, BindTarget::R2);
        assert!(!loaded.mappings[0].modifier);
    }

    #[test]
    fn dpad_can_feed_the_left_analog_stick() {
        let mut pad = Pad::empty();
        pad.apply_event(Button::Left, true);
        assert_eq!(pad.analog_axes()[0], [0, 0]);
        let mut controls = pad.controls().clone();
        controls.dpad_as_left_stick = true;
        pad.set_controls(controls);
        assert_eq!(pad.analog_axes()[0], [-0x7fff, 0]);
    }

    #[test]
    fn l3_r3_slots_use_their_remapped_logical_buttons() {
        use start_core::input::Button;

        let mut pad = Pad::empty();
        let mut controls = ControlValues::default();
        controls.mappings[14].logical = BindTarget::X;
        controls.mappings[15].logical = BindTarget::Y;
        pad.set_controls(controls);

        pad.apply_event(Button::L3, true);
        assert!(pad.mask().has(retro_mask(Button::X)));
        assert!(!pad.mask().has(retro_mask(Button::L3)));
        pad.apply_event(Button::R3, true);
        assert!(pad.mask().has(retro_mask(Button::Y)));
        assert!(!pad.mask().has(retro_mask(Button::R3)));

        pad.clear_button(Button::L3);
        assert!(!pad.mask().has(retro_mask(Button::X)));
    }

    #[test]
    fn swallow_filters_held_b_until_release_and_repress() {
        let mut pad = Pad::empty();
        pad.apply_event(Button::B, true);
        assert_eq!(pad.mask(), ButtonMask::B);
        // Cierre del menú manteniendo B: el core ya no lo recibe.
        pad.swallow_held_on_resume();
        assert!(pad.is_suppressed(Button::B));
        assert!(!pad.mask().has(ButtonMask::B));
        assert_eq!(pad.mask(), ButtonMask::default());
        // Soltar limpia el bit; la siguiente pulsación sí llega.
        pad.apply_event(Button::B, false);
        assert!(!pad.is_suppressed(Button::B));
        pad.apply_event(Button::B, true);
        assert!(pad.mask().has(ButtonMask::B));
    }

    #[test]
    fn swallow_multiple_buttons_clean_independently_on_each_release() {
        let mut pad = Pad::empty();
        pad.apply_event(Button::B, true);
        pad.apply_event(Button::X, true);
        pad.apply_event(Button::Start, true);
        pad.swallow_held_on_resume();
        assert_eq!(pad.mask(), ButtonMask::default());
        assert!(pad.is_suppressed(Button::B));
        assert!(pad.is_suppressed(Button::X));
        assert!(pad.is_suppressed(Button::Start));
        // Soltar solo B: B vuelve a llegar; X y Start siguen suprimidos.
        pad.apply_event(Button::B, false);
        pad.apply_event(Button::B, true);
        assert!(pad.mask().has(ButtonMask::B));
        assert!(!pad.mask().has(ButtonMask::X));
        assert!(!pad.mask().has(ButtonMask::START));
        // Soltar X limpia solo X.
        pad.apply_event(Button::X, false);
        assert!(!pad.is_suppressed(Button::X));
        assert!(pad.is_suppressed(Button::Start));
        pad.apply_event(Button::X, true);
        assert!(pad.mask().has(ButtonMask::X));
        assert!(!pad.mask().has(ButtonMask::START));
        // Start se libera con su propia soltura.
        pad.apply_event(Button::Start, false);
        pad.apply_event(Button::Start, true);
        assert!(pad.mask().has(ButtonMask::START));
    }

    #[test]
    fn swallow_suppresses_turbo_physical_until_release_and_repress() {
        // R2 dispara Turbo A.
        let controls = ControlValues {
            turbo_a: Some(Button::R2),
            ..ControlValues::default()
        };
        let mut pad = Pad::empty();
        pad.set_controls(controls);
        pad.apply_event(Button::R2, true);
        assert_eq!(pad.mask(), ButtonMask::A.with(ButtonMask::R2));
        // R2 mantenido al reanudar: suprimido el físico, ni su R2 normal
        // ni los pulsos de A llegan, en ninguna fase.
        pad.swallow_held_on_resume();
        assert_eq!(pad.mask(), ButtonMask::default());
        let now = Instant::now();
        pad.tick_turbo(now + TURBO_HALF_PERIOD);
        assert_eq!(pad.mask(), ButtonMask::default());
        pad.tick_turbo(now + TURBO_HALF_PERIOD * 2);
        assert_eq!(pad.mask(), ButtonMask::default());
        // Tras soltar y volver a pulsar, ambos reaparecen (fase ON).
        pad.apply_event(Button::R2, false);
        pad.apply_event(Button::R2, true);
        assert_eq!(pad.mask(), ButtonMask::A.with(ButtonMask::R2));
    }

    #[test]
    fn swallow_with_nothing_held_is_noop() {
        let mut pad = Pad::empty();
        pad.swallow_held_on_resume();
        assert_eq!(pad.suppressed_mask, 0);
        assert_eq!(pad.mask(), ButtonMask::default());
        pad.apply_event(Button::A, true);
        assert_eq!(pad.mask(), ButtonMask::A);
    }

    #[test]
    fn swallow_keeps_modifier_gate_semantics_after_release() {
        // `Menu` no ocupa índice de `held`: no se suprime y la compuerta
        // de los mapeos con `modifier = true` sigue siendo su estado.
        let mut controls = ControlValues::default();
        controls.mappings[0].modifier = true; // A solo llega con M pulsado
        let mut pad = Pad::empty();
        pad.set_controls(controls);
        pad.apply_event(Button::A, true);
        assert_eq!(pad.mask(), ButtonMask::default());
        pad.apply_event(Button::Menu, true);
        assert_eq!(pad.mask(), ButtonMask::A);
        pad.swallow_held_on_resume();
        assert!(pad.is_suppressed(Button::A));
        assert!(!pad.is_suppressed(Button::Menu));
        assert_eq!(pad.mask(), ButtonMask::default());
        // Soltar y repulsar A con M aún pulsado: vuelve a pasar la compuerta.
        pad.apply_event(Button::A, false);
        pad.apply_event(Button::A, true);
        assert_eq!(pad.mask(), ButtonMask::A);
        // Soltar M cierra la compuerta como siempre.
        pad.apply_event(Button::Menu, false);
        assert_eq!(pad.mask(), ButtonMask::default());
    }

    #[test]
    fn clear_and_clear_button_drop_suppression_when_forcing_release() {
        // Reset duro: olvida `held` y también la supresión capturada.
        let mut pad = Pad::empty();
        pad.apply_event(Button::B, true);
        pad.swallow_held_on_resume();
        assert!(pad.is_suppressed(Button::B));
        pad.clear();
        assert_eq!(pad.suppressed_mask, 0);
        pad.apply_event(Button::B, true);
        assert!(pad.mask().has(ButtonMask::B));

        // Consumo por atajo en sesión: `clear_button` equivale a soltarlo.
        let mut pad = Pad::empty();
        pad.apply_event(Button::B, true);
        pad.swallow_held_on_resume();
        pad.clear_button(Button::B);
        assert!(!pad.is_suppressed(Button::B));
        pad.apply_event(Button::B, true);
        assert!(pad.mask().has(ButtonMask::B));
    }
}
