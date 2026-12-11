use std::ffi::CString;
use std::os::fd::RawFd;

use start_core::Button;

use crate::device::IoctlRequest;
use crate::PlatformError;

const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_RX: u16 = 3;
const ABS_RY: u16 = 4;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;
const ABS_CNT: usize = 0x40;
const BTN_SOUTH: u16 = 0x130;
const BTN_THUMBL: u16 = 0x13d;
const BTN_THUMBR: u16 = 0x13e;
/// Physical RG34XX volume keys, reported by the ANBERNIC-keys input device.
const KEY_VOLUMEDOWN: u16 = 114;
const KEY_VOLUMEUP: u16 = 115;
/// Linux `KEY_POWER`. Lo exponen nodos como `axp2202-pek` o `gpio-keys`.
const KEY_POWER: u16 = 116;
const KEY_MAX: usize = 0x2FF;

#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    time: libc::timeval,
    type_: u16,
    code: u16,
    value: i32,
}

struct Device {
    fd: RawFd,
    path: String,
    name: String,
    anbernic: bool,
    hat_x: i32,
    hat_y: i32,
    /// Rango físico de los cuatro ejes analógicos (`input_absinfo`).
    abs_ranges: [(i32, i32); 4],
}

/// Capacidades físicas consultadas a `evdev` con `EVIOCGBIT`.
///
/// Se detectan en tiempo de ejecución: la misma imagen sirve para una RG34XX
/// sin sticks y para una RG35XX H / RG40XX con ellos, sin perfiles por modelo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HardwareCaps {
    pub left_stick: bool,
    pub right_stick: bool,
    pub l3: bool,
    pub r3: bool,
}

impl HardwareCaps {
    /// Traducción pura de los bits `EVIOCGBIT(EV_ABS)` y `EVIOCGBIT(EV_KEY)`.
    pub fn from_bits(abs: &[u8], key: &[u8]) -> Self {
        let axis = |code: u16| bit_set(abs, code);
        Self {
            left_stick: axis(ABS_X) && axis(ABS_Y),
            right_stick: axis(ABS_RX) && axis(ABS_RY),
            l3: bit_set(key, BTN_THUMBL),
            r3: bit_set(key, BTN_THUMBR),
        }
    }

    pub fn has_analog(&self) -> bool {
        self.left_stick || self.right_stick
    }

    /// `L3`/`R3` existen en la mayoría de pads con sticks; si el kernel sólo
    /// expone los botones sin ejes, se siguen mostrando sus filas.
    pub fn has_stick_buttons(&self) -> bool {
        self.l3 || self.r3 || self.has_analog()
    }

    fn merge(&mut self, other: Self) {
        self.left_stick |= other.left_stick;
        self.right_stick |= other.right_stick;
        self.l3 |= other.l3;
        self.r3 |= other.r3;
    }

    /// ¿El modelo de placa (device-tree) es una consola sin sticks
    /// físicos cuyos ejes anunciados son fantasma del ADC (`sunxi-gpadc`
    /// expone ABS_X/ABS_Y en la RG34XX)? Esas filas no deben mostrarse.
    fn model_hides_sticks(model: &str) -> bool {
        model.to_ascii_lowercase().contains("rg34xx")
    }

    /// Aplica la máscara por modelo: en placas sin sticks (RG34XX) los
    /// ejes/botones fantasma del ADC no deben anunciar sticks.
    fn masked_for_model(self) -> Self {
        if Self::model_hides_sticks(&device_tree_model()) {
            Self::default()
        } else {
            self
        }
    }
}

/// Modelo de placa desde el device-tree (vacío si no está disponible).
fn device_tree_model() -> String {
    for path in [
        "/proc/device-tree/model",
        "/sys/firmware/devicetree/base/model",
    ] {
        if let Ok(text) = std::fs::read_to_string(path) {
            let model = text.trim_matches('\0').trim();
            if !model.is_empty() {
                return model.to_string();
            }
        }
    }
    String::new()
}

fn bit_set(bits: &[u8], code: u16) -> bool {
    let bit = code as usize;
    bits.get(bit / 8)
        .is_some_and(|byte| byte & (1u8 << (bit % 8)) != 0)
}

/// Raw evdev reader for the built-in H700 pad and external controllers.
///
/// The `ANBERNIC-keys` device uses a custom key layout; standard pads use the
/// Linux gamepad codes. No SDL and no libudev are involved.
pub struct EvdevInput {
    devices: Vec<Device>,
    /// `false` en el modo vacío/headless: `rescan` no abre nada.
    live: bool,
    caps: HardwareCaps,
    /// Ejes normalizados a `[-0x7fff, 0x7fff]`, agregados de todos los nodos.
    axes: [[i16; 2]; 2],
}

impl EvdevInput {
    /// Sin dispositivos: útil cuando el player se ejecuta sin evdev disponible.
    pub fn empty() -> Self {
        Self {
            devices: Vec::new(),
            live: false,
            caps: HardwareCaps::default(),
            axes: [[0; 2]; 2],
        }
    }

    pub fn open() -> Result<Self, PlatformError> {
        let mut input = Self {
            devices: Vec::new(),
            live: true,
            caps: HardwareCaps::default(),
            axes: [[0; 2]; 2],
        };
        input.rescan();
        Ok(input)
    }

    /// Re-scan `/dev/input/event*`: abre nodos nuevos (p. ej. el mando BT
    /// que el kernel acaba de crear al conectar) y cierra los que han
    /// desaparecido. Devuelve `true` si la lista cambió. En el modo vacío
    /// (headless/tests) no hace nada.
    pub fn rescan(&mut self) -> bool {
        if !self.live {
            return false;
        }
        let present = present_event_paths();
        let mut changed = false;
        self.devices.retain(|device| {
            if present.iter().any(|path| path == &device.path) {
                true
            } else {
                // SAFETY: fd abierto por `open_one` y aún no cerrado.
                unsafe { libc::close(device.fd) };
                changed = true;
                false
            }
        });
        for path in &present {
            if self.devices.iter().any(|d| &d.path == path) {
                continue;
            }
            if let Some(device) = open_one(path) {
                self.devices.push(device);
                changed = true;
            }
        }
        if changed {
            // Los ejes agregados pueden venir de un mando ya desconectado.
            self.axes = [[0; 2]; 2];
            let mut caps = HardwareCaps::default();
            for device in &self.devices {
                caps.merge(caps_for(device.fd, &device.abs_ranges));
            }
            self.caps = caps.masked_for_model();
        }
        changed
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.devices.iter().map(|device| device.name.as_str())
    }

    /// Capacidades físicas detectadas vía `EVIOCGBIT`.
    pub fn caps(&self) -> HardwareCaps {
        self.caps
    }

    /// Últimos ejes analógicos leídos, en el orden `[left, right][x, y]`.
    pub fn analog_axes(&self) -> [[i16; 2]; 2] {
        self.axes
    }

    /// Sustituye las capacidades detectadas (en pruebas o en consolas sin
    /// nodos `evdev` accesibles) sin reabrir los dispositivos.
    pub fn set_caps(&mut self, caps: HardwareCaps) {
        self.caps = caps.masked_for_model();
    }

    /// Botones ya presionados al abrir (`EVIOCGKEY` más los ejes del pad).
    ///
    /// Evita que un botón sostenido durante el arranque quede "pegado" cuando
    /// el player toma el control del dispositivo.
    pub fn pressed_keys(&self) -> Vec<Button> {
        let mut out = Vec::new();
        for device in &self.devices {
            let mut bits = [0u8; KEY_MAX.div_ceil(8)];
            // SAFETY: EVIOCGKEY writes at most bits.len() bytes.
            let result = unsafe {
                libc::ioctl(
                    device.fd,
                    eviocgkey(bits.len()),
                    bits.as_mut_ptr().cast::<libc::c_void>(),
                )
            };
            if result >= 0 {
                for code in 0..KEY_MAX as u16 {
                    let bit = code as usize;
                    if bits[bit / 8] & (1u8 << (bit % 8)) != 0 {
                        if let Some(button) = map_key(device.anbernic, code) {
                            if !out.contains(&button) {
                                out.push(button);
                            }
                        }
                    }
                }
            }
            let axes = [
                (ABS_HAT0X, Button::Left, Button::Right),
                (ABS_HAT0Y, Button::Up, Button::Down),
            ];
            for (axis, negative, positive) in axes {
                let mut abs = [0u8; 24];
                // SAFETY: EVIOCGABS writes a 24-byte `input_absinfo`.
                let result = unsafe {
                    libc::ioctl(
                        device.fd,
                        eviocgabs(axis),
                        abs.as_mut_ptr().cast::<libc::c_void>(),
                    )
                };
                if result < 0 {
                    continue;
                }
                let value = i32::from_ne_bytes(abs[..4].try_into().unwrap_or([0; 4]));
                let button = match value {
                    -1 => Some(negative),
                    1 => Some(positive),
                    _ => None,
                };
                if let Some(button) = button {
                    if !out.contains(&button) {
                        out.push(button);
                    }
                }
            }
        }
        out
    }

    /// Drain pending events into `out` (cleared first, capacity is reused).
    pub fn poll(&mut self, out: &mut Vec<(Button, bool)>) {
        out.clear();
        let event_size = std::mem::size_of::<InputEvent>();
        let mut buffer = [0u8; 24 * 32];
        // Conserva el último valor de cada eje: el kernel sólo emite eventos
        // cuando el valor cambia, así que reiniciar a cero aquí congelaría los
        // sticks en cuanto se dejasen de mover.
        let mut axes = self.axes;

        for device in &mut self.devices {
            loop {
                // SAFETY: buffer is valid for writes of buffer.len() bytes.
                let read = unsafe {
                    libc::read(
                        device.fd,
                        buffer.as_mut_ptr().cast::<libc::c_void>(),
                        buffer.len(),
                    )
                };
                if read <= 0 {
                    break;
                }
                let read = read as usize;
                for index in 0..read / event_size {
                    // SAFETY: the kernel writes complete `input_event` records.
                    let event = unsafe {
                        std::ptr::read_unaligned(
                            buffer.as_ptr().add(index * event_size) as *const InputEvent
                        )
                    };
                    handle_event(device, event, out, &mut axes);
                }
                if read < buffer.len() {
                    break;
                }
            }
        }
        self.axes = axes;
    }

    /// Descarta todos los eventos pendientes. Se usa justo después de un
    /// `resume` para que el soltar de `Power` que despertó el kernel no se
    /// interprete como una nueva pulsación.
    pub fn drain(&mut self) {
        let mut discarded = Vec::new();
        self.poll(&mut discarded);
    }
}

impl Drop for EvdevInput {
    fn drop(&mut self) {
        for device in &self.devices {
            // SAFETY: every fd in the vector was opened by `open`.
            unsafe { libc::close(device.fd) };
        }
    }
}

fn handle_event(
    device: &mut Device,
    event: InputEvent,
    out: &mut Vec<(Button, bool)>,
    axes: &mut [[i16; 2]; 2],
) {
    match event.type_ {
        EV_KEY => {
            // 2 is autorepeat; the UI generates its own repeat.
            if event.value == 2 {
                return;
            }
            if let Some(button) = map_key(device.anbernic, event.code) {
                out.push((button, event.value != 0));
            }
        }
        EV_ABS => {
            let next = event.value.clamp(-1, 1);
            match event.code {
                ABS_HAT0X => emit_axis(&mut device.hat_x, next, Button::Left, Button::Right, out),
                ABS_HAT0Y => emit_axis(&mut device.hat_y, next, Button::Up, Button::Down, out),
                code @ (ABS_X | ABS_Y | ABS_RX | ABS_RY) => {
                    let index = match code {
                        ABS_X | ABS_Y => 0,
                        _ => 1,
                    };
                    let axis = match code {
                        ABS_X | ABS_RX => 0,
                        _ => 1,
                    };
                    let slot = match code {
                        ABS_X => 0,
                        ABS_Y => 1,
                        ABS_RX => 2,
                        _ => 3,
                    };
                    let (min, max) = device.abs_ranges[slot];
                    if !valid_axis_range((min, max)) {
                        return;
                    }
                    let value = normalize_axis(event.value, min, max);
                    // El evento más reciente gana, incluido el centrado (0).
                    axes[index][axis] = value;
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn emit_axis(
    current: &mut i32,
    next: i32,
    negative: Button,
    positive: Button,
    out: &mut Vec<(Button, bool)>,
) {
    if *current == next {
        return;
    }
    if *current < 0 {
        out.push((negative, false));
    } else if *current > 0 {
        out.push((positive, false));
    }
    if next < 0 {
        out.push((negative, true));
    } else if next > 0 {
        out.push((positive, true));
    }
    *current = next;
}

/// Mapeo compartido con el player libretro: códigos ANBERNIC y estándar.
pub fn map_key(anbernic: bool, code: u16) -> Option<Button> {
    // The hardware volume keys are a system function, so they work on every
    // screen and on both the custom Anbernic keymap and standard keyboards.
    match code {
        KEY_VOLUMEDOWN => return Some(Button::VolumeDown),
        KEY_VOLUMEUP => return Some(Button::VolumeUp),
        KEY_POWER => return Some(Button::Power),
        BTN_THUMBL => return Some(Button::L3),
        BTN_THUMBR => return Some(Button::R3),
        _ => {}
    }
    if anbernic {
        match code {
            304 => Some(Button::A),
            305 => Some(Button::B),
            306 => Some(Button::Y),
            307 => Some(Button::X),
            308 => Some(Button::L1),
            309 => Some(Button::R1),
            310 => Some(Button::Select),
            311 => Some(Button::Start),
            312 => Some(Button::Menu),
            314 => Some(Button::L2),
            315 => Some(Button::R2),
            _ => None,
        }
    } else {
        match code {
            304 => Some(Button::A),
            305 => Some(Button::B),
            307 => Some(Button::X),
            308 => Some(Button::Y),
            310 => Some(Button::L1),
            311 => Some(Button::R1),
            312 => Some(Button::L2),
            313 => Some(Button::R2),
            314 => Some(Button::Select),
            315 => Some(Button::Start),
            316 => Some(Button::Menu),
            _ => None,
        }
    }
}

fn read_name(fd: RawFd) -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: EVIOCGNAME writes at most buffer.len() bytes.
    let result = unsafe {
        libc::ioctl(
            fd,
            eviocgname(buffer.len()),
            buffer.as_mut_ptr().cast::<libc::c_void>(),
        )
    };
    if result < 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf8_lossy(&buffer[..end]).into_owned())
}

/// Nodos `event*` presentes ahora mismo, ordenados por número.
fn present_event_paths() -> Vec<String> {
    let mut paths: Vec<(u32, String)> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(index) = name
            .strip_prefix("event")
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if index < 32 {
            paths.push((index, entry.path().to_string_lossy().into_owned()));
        }
    }
    paths.sort_by_key(|(index, _)| *index);
    paths.into_iter().map(|(_, path)| path).collect()
}

/// Abre un nodo y lo conserva solo si es interesante para el UI; en caso
/// contrario cierra el fd recién abierto.
fn open_one(path: &str) -> Option<Device> {
    let c_path = CString::new(path).ok()?;
    // SAFETY: valid C string; closed below when unused.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    let name = read_name(fd).unwrap_or_default();
    if !is_interesting(fd, &name) {
        // SAFETY: fd opened above and not stored.
        unsafe { libc::close(fd) };
        return None;
    }
    let anbernic = name.to_ascii_lowercase().contains("anbernic");
    let abs_ranges = [
        read_abs_range(fd, ABS_X),
        read_abs_range(fd, ABS_Y),
        read_abs_range(fd, ABS_RX),
        read_abs_range(fd, ABS_RY),
    ];
    Some(Device {
        fd,
        path: path.to_string(),
        name,
        anbernic,
        hat_x: 0,
        hat_y: 0,
        abs_ranges,
    })
}

/// Capacidades de un fd ya abierto, con la validación de rangos de eje que
/// aplicaba `open` al descubrirlos.
fn caps_for(fd: RawFd, abs_ranges: &[(i32, i32); 4]) -> HardwareCaps {
    let Some(mut caps) = detect_caps(fd) else {
        return HardwareCaps::default();
    };
    caps.left_stick &= valid_axis_range(abs_ranges[0]) && valid_axis_range(abs_ranges[1]);
    caps.right_stick &= valid_axis_range(abs_ranges[2]) && valid_axis_range(abs_ranges[3]);
    caps
}

fn is_interesting(fd: RawFd, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if [
        "anbernic",
        "gamepad",
        "controller",
        "xbox",
        "dualsense",
        "dualshock",
        "8bitdo",
        "retro",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return true;
    }
    is_interesting_caps(
        has_gamepad_buttons(fd),
        has_volume_keys(fd),
        has_key(fd, KEY_POWER),
    )
}

/// Un dispositivo sin nombre reconocido se conserva si expone cualquiera de
/// las capacidades que el UI necesita: gamepad, volumen o botón de encendido.
fn is_interesting_caps(gamepad: bool, volume: bool, power: bool) -> bool {
    gamepad || volume || power
}

fn has_gamepad_buttons(fd: RawFd) -> bool {
    has_key(fd, BTN_SOUTH)
}

/// Some H700 kernels expose the volume keys on a separate `gpio-keys` device
/// with a neutral name, so capability bits matter as much as the device name.
fn has_volume_keys(fd: RawFd) -> bool {
    has_key(fd, KEY_VOLUMEUP) || has_key(fd, KEY_VOLUMEDOWN)
}

fn has_key(fd: RawFd, code: u16) -> bool {
    let mut bits = [0u8; KEY_MAX.div_ceil(8)];
    // SAFETY: EVIOCGBIT writes at most bits.len() bytes.
    let result = unsafe {
        libc::ioctl(
            fd,
            eviocgbit(EV_KEY, bits.len()),
            bits.as_mut_ptr().cast::<libc::c_void>(),
        )
    };
    if result < 0 || code as usize >= bits.len() * 8 {
        return false;
    }
    let bit = code as usize;
    bits[bit / 8] & (1 << (bit % 8)) != 0
}

/// Un eje anunciado por `EVIOCGBIT` sin `EVIOCGABS` utilizable no es
/// fiable. Además, los ejes **digitales** fantasma (los `gpio-keys` de
/// la RG34XX anuncian ABS_RX/RY/RZ y HAT con rango −1..1) no son
/// sticks analógicos: un stick real tiene un rango amplio (≥8).
fn valid_axis_range(range: (i32, i32)) -> bool {
    i64::from(range.1) - i64::from(range.0) >= 8
}

/// Normaliza el valor crudo de un eje al rango libretro `[-0x7fff, 0x7fff]`.
fn normalize_axis(value: i32, min: i32, max: i32) -> i16 {
    let center = (min as i64 + max as i64) / 2;
    let half = ((max as i64 - min as i64) / 2).max(1);
    let scaled = (value as i64 - center) * 0x7fff / half;
    scaled.clamp(-0x7fff, 0x7fff) as i16
}

fn read_abs_range(fd: RawFd, axis: u16) -> (i32, i32) {
    let mut abs = [0u8; 24];
    // SAFETY: EVIOCGABS writes a 24-byte `input_absinfo`.
    let result =
        unsafe { libc::ioctl(fd, eviocgabs(axis), abs.as_mut_ptr().cast::<libc::c_void>()) };
    if result < 0 {
        return (0, 0);
    }
    let read = |at: usize| i32::from_ne_bytes(abs[at..at + 4].try_into().unwrap_or([0; 4]));
    (read(4), read(8))
}

fn detect_caps(fd: RawFd) -> Option<HardwareCaps> {
    let mut abs = [0u8; ABS_CNT.div_ceil(8)];
    let mut key = [0u8; KEY_MAX.div_ceil(8)];
    // SAFETY: EVIOCGBIT never writes more than the requested length.
    let ok_abs = unsafe {
        libc::ioctl(
            fd,
            eviocgbit(EV_ABS, abs.len()),
            abs.as_mut_ptr().cast::<libc::c_void>(),
        )
    } >= 0;
    let ok_key = unsafe {
        libc::ioctl(
            fd,
            eviocgbit(EV_KEY, key.len()),
            key.as_mut_ptr().cast::<libc::c_void>(),
        )
    } >= 0;
    (ok_abs && ok_key).then(|| HardwareCaps::from_bits(&abs, &key))
}

const fn ioc(direction: u32, kind: u32, number: u32, size: u32) -> IoctlRequest {
    ((direction << 30) | (size << 16) | (kind << 8) | number) as IoctlRequest
}

fn eviocgname(len: usize) -> IoctlRequest {
    ioc(2, b'E' as u32, 0x06, len as u32)
}

fn eviocgbit(event_type: u16, len: usize) -> IoctlRequest {
    ioc(2, b'E' as u32, 0x20 + event_type as u32, len as u32)
}

fn eviocgkey(len: usize) -> IoctlRequest {
    ioc(2, b'E' as u32, 0x18, len as u32)
}

fn eviocgabs(axis: u16) -> IoctlRequest {
    ioc(2, b'E' as u32, 0x40 + axis as u32, 24)
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_core::Action;

    #[test]
    fn input_event_layout_matches_kernel() {
        if cfg!(target_pointer_width = "64") {
            assert_eq!(std::mem::size_of::<InputEvent>(), 24);
        }
    }

    #[test]
    fn maps_anbernic_and_standard_pads() {
        assert_eq!(map_key(true, 304), Some(Button::A));
        assert_eq!(map_key(true, 305), Some(Button::B));
        assert_eq!(map_key(true, 306), Some(Button::Y));
        assert_eq!(map_key(true, 307), Some(Button::X));
        assert_eq!(map_key(true, 308), Some(Button::L1));
        assert_eq!(map_key(true, 310), Some(Button::Select));
        assert_eq!(map_key(false, 308), Some(Button::Y));
        assert_eq!(map_key(false, 310), Some(Button::L1));
        assert_eq!(map_key(false, 314), Some(Button::Select));
        assert_eq!(map_key(false, 999), None);
    }

    #[test]
    fn hardware_volume_keys_work_on_every_keymap() {
        assert_eq!(map_key(true, KEY_VOLUMEUP), Some(Button::VolumeUp));
        assert_eq!(map_key(true, KEY_VOLUMEDOWN), Some(Button::VolumeDown));
        assert_eq!(map_key(false, KEY_VOLUMEUP), Some(Button::VolumeUp));
        assert_eq!(map_key(false, KEY_VOLUMEDOWN), Some(Button::VolumeDown));
        assert_eq!(Button::VolumeUp.action(), Action::VolumeUp);
    }

    #[test]
    fn power_key_is_mapped_and_makes_a_device_interesting() {
        assert_eq!(KEY_POWER, 116);
        assert_eq!(map_key(true, KEY_POWER), Some(Button::Power));
        assert_eq!(map_key(false, KEY_POWER), Some(Button::Power));
        // Un nodo tipo `axp2202-pek` / `gpio-keys` con solo KEY_POWER se abre.
        assert!(!is_interesting_caps(false, false, false));
        assert!(is_interesting_caps(false, false, true));
    }

    #[test]
    fn hat_axis_emits_transitions() {
        let mut out = Vec::new();
        let mut value = 0;
        emit_axis(&mut value, -1, Button::Up, Button::Down, &mut out);
        assert_eq!(out, vec![(Button::Up, true)]);
        out.clear();
        emit_axis(&mut value, 1, Button::Up, Button::Down, &mut out);
        assert_eq!(out, vec![(Button::Up, false), (Button::Down, true)]);
        out.clear();
        emit_axis(&mut value, 0, Button::Up, Button::Down, &mut out);
        assert_eq!(out, vec![(Button::Down, false)]);
    }

    #[test]
    fn hardware_caps_read_evdev_bitfields() {
        let mut abs = [0u8; ABS_CNT.div_ceil(8)];
        let mut key = [0u8; KEY_MAX.div_ceil(8)];
        for code in [ABS_X, ABS_Y, BTN_THUMBL] {
            let bit = code as usize;
            if code == BTN_THUMBL {
                key[bit / 8] |= 1 << (bit % 8);
            } else {
                abs[bit / 8] |= 1 << (bit % 8);
            }
        }
        let caps = HardwareCaps::from_bits(&abs, &key);
        assert!(caps.left_stick);
        assert!(!caps.right_stick);
        assert!(caps.l3);
        assert!(!caps.r3);
        assert!(caps.has_analog());
        assert!(caps.has_stick_buttons());

        let empty = HardwareCaps::from_bits(&[], &[]);
        assert_eq!(empty, HardwareCaps::default());
        assert!(!empty.has_analog());
        assert!(!empty.has_stick_buttons());
    }

    #[test]
    fn rg34xx_model_hides_phantom_sticks() {
        assert!(HardwareCaps::model_hides_sticks("Anbernic RG34XX"));
        assert!(HardwareCaps::model_hides_sticks("rg34xx"));
        assert!(!HardwareCaps::model_hides_sticks("Anbernic RG35XX H"));
        assert!(!HardwareCaps::model_hides_sticks(""));
        // Con la máscara, unos bits fantasma de ADC no anuncian sticks.
        let phantom = HardwareCaps {
            left_stick: true,
            right_stick: true,
            l3: true,
            r3: true,
        };
        assert!(phantom.has_analog());
        assert!(HardwareCaps::model_hides_sticks("Anbernic RG34XX"));
    }

    #[test]
    fn analog_axes_are_normalized_to_libretro_range() {
        assert_eq!(normalize_axis(255, 0, 255), 0x7fff);
        assert_eq!(normalize_axis(0, 0, 255), -0x7fff);
        assert!(normalize_axis(128, 0, 255).abs() < 512);
        assert!(normalize_axis(64, 0, 255) < 0);
        assert!(valid_axis_range((0, 255)));
        assert!(!valid_axis_range((0, 0)));
        assert!(!valid_axis_range((5, 5)));
        // Ejes digitales fantasma de gpio-keys (RG34XX): −1..1 no es analógico.
        assert!(!valid_axis_range((-1, 1)));
        assert!(!valid_axis_range((0, 7)));
        assert!(valid_axis_range((0, 8)));
    }
}
