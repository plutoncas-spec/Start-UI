use std::ffi::CString;
use std::os::fd::RawFd;

use start_core::Button;

use crate::device::IoctlRequest;
use crate::PlatformError;

const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;
const BTN_SOUTH: u16 = 0x130;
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
    name: String,
    anbernic: bool,
    hat_x: i32,
    hat_y: i32,
}

/// Raw evdev reader for the built-in H700 pad and external controllers.
///
/// The `ANBERNIC-keys` device uses a custom key layout; standard pads use the
/// Linux gamepad codes. No SDL and no libudev are involved.
pub struct EvdevInput {
    devices: Vec<Device>,
}

impl EvdevInput {
    /// Sin dispositivos: útil cuando el player se ejecuta sin evdev disponible.
    pub fn empty() -> Self {
        Self {
            devices: Vec::new(),
        }
    }

    pub fn open() -> Result<Self, PlatformError> {
        let mut devices = Vec::new();

        for index in 0..32 {
            let path = format!("/dev/input/event{index}");
            let Ok(c_path) = CString::new(path.clone()) else {
                continue;
            };
            // SAFETY: valid C string; the fd is closed below when unused.
            let fd = unsafe {
                libc::open(
                    c_path.as_ptr(),
                    libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                continue;
            }

            let name = read_name(fd).unwrap_or_default();
            if !is_interesting(fd, &name) {
                // SAFETY: fd was opened above and is not stored.
                unsafe { libc::close(fd) };
                continue;
            }

            let anbernic = name.to_ascii_lowercase().contains("anbernic");
            devices.push(Device {
                fd,
                name,
                anbernic,
                hat_x: 0,
                hat_y: 0,
            });
        }

        Ok(Self { devices })
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.devices.iter().map(|device| device.name.as_str())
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
                    handle_event(device, event, out);
                }
                if read < buffer.len() {
                    break;
                }
            }
        }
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

fn handle_event(device: &mut Device, event: InputEvent, out: &mut Vec<(Button, bool)>) {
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
}
