//! Direct `/dev/rfkill` access for the H700 Wi-Fi and Bluetooth radios.
//!
//! The kernel exposes one fixed-size event per radio. Reading it gives the real
//! soft/hard block state; writing a CHANGE event is the native equivalent of
//! `rfkill block/unblock`.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub const DEVICE: &str = "/dev/rfkill";
const EVENT_LEN: usize = 8;
const TYPE_WLAN: u8 = 0;
const TYPE_BLUETOOTH: u8 = 2;
const OP_CHANGE: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Radio {
    Wlan,
    Bluetooth,
}

impl Radio {
    pub fn type_id(self) -> u8 {
        match self {
            Self::Wlan => TYPE_WLAN,
            Self::Bluetooth => TYPE_BLUETOOTH,
        }
    }

    fn from_id(id: u8) -> Option<Self> {
        match id {
            TYPE_WLAN => Some(Self::Wlan),
            TYPE_BLUETOOTH => Some(Self::Bluetooth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RfkillEvent {
    pub index: u32,
    pub radio: Radio,
    pub soft: bool,
    pub hard: bool,
}

/// Encode the little-endian `struct rfkill_event` expected by the kernel.
pub fn encode_event(index: u32, radio: Radio, soft: bool, hard: bool) -> [u8; EVENT_LEN] {
    let mut bytes = [0_u8; EVENT_LEN];
    bytes[..4].copy_from_slice(&index.to_ne_bytes());
    bytes[4] = radio.type_id();
    bytes[5] = OP_CHANGE;
    bytes[6] = u8::from(soft);
    bytes[7] = u8::from(hard);
    bytes
}

/// Decode one event read from `/dev/rfkill`.
pub fn decode_event(bytes: &[u8]) -> Option<RfkillEvent> {
    if bytes.len() < EVENT_LEN {
        return None;
    }
    let index = u32::from_ne_bytes(bytes[..4].try_into().ok()?);
    Some(RfkillEvent {
        index,
        radio: Radio::from_id(bytes[4])?,
        soft: bytes[6] != 0,
        hard: bytes[7] != 0,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RadioState {
    pub present: bool,
    pub soft: bool,
    pub hard: bool,
}

/// Fold ADD/CHANGE events into the latest state of one radio type.
/// `true` means soft-blocked; hard blocks are never cleared by userspace.
pub fn state_from_events(events: &[RfkillEvent], radio: Radio) -> RadioState {
    let mut state = RadioState::default();
    for event in events.iter().filter(|event| event.radio == radio) {
        state.present = true;
        state.soft = event.soft;
        state.hard = event.hard;
    }
    state
}

/// `None` when the radio is absent or the device is unavailable.
pub fn blocked_from_events(events: &[RfkillEvent], radio: Radio) -> Option<bool> {
    let states: Vec<RadioState> = events
        .iter()
        .filter(|event| event.radio == radio)
        .fold(Vec::<(u32, RadioState)>::new(), |mut acc, event| {
            if let Some(slot) = acc.iter_mut().find(|(index, _)| *index == event.index) {
                slot.1 = RadioState {
                    present: true,
                    soft: event.soft,
                    hard: event.hard,
                };
            } else {
                acc.push((
                    event.index,
                    RadioState {
                        present: true,
                        soft: event.soft,
                        hard: event.hard,
                    },
                ));
            }
            acc
        })
        .into_iter()
        .map(|(_, state)| state)
        .collect();
    if states.is_empty() {
        return None;
    }
    // H700 may expose two WLAN PHYs; one unblocked radio means Wi-Fi is on.
    Some(states.iter().all(|state| state.soft || state.hard))
}

fn device() -> io::Result<std::fs::File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(Path::new(DEVICE))
}

fn read_events(file: &mut std::fs::File) -> io::Result<Vec<RfkillEvent>> {
    let mut events = Vec::new();
    let mut buffer = [0_u8; EVENT_LEN];
    loop {
        match file.read(&mut buffer) {
            Ok(EVENT_LEN) => {
                if let Some(event) = decode_event(&buffer) {
                    events.push(event);
                }
            }
            Ok(0) | Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error),
        }
    }
    Ok(events)
}

pub fn events() -> io::Result<Vec<RfkillEvent>> {
    let mut file = device()?;
    read_events(&mut file)
}

pub fn state(radio: Radio) -> Option<RadioState> {
    let events = events().ok()?;
    let states: Vec<RadioState> = events
        .iter()
        .filter(|event| event.radio == radio)
        .map(|event| RadioState {
            present: true,
            soft: event.soft,
            hard: event.hard,
        })
        .collect();
    states.into_iter().last()
}

/// Query the real block state. Soft and hard blocks both mean "off".
pub fn blocked(radio: Radio) -> Option<bool> {
    blocked_from_events(&events().ok()?, radio)
}

/// Write a CHANGE event for every radio of this type. Returns `false` when the
/// radio is absent (the caller can then fall back to another controller).
pub fn set_blocked(radio: Radio, blocked: bool) -> io::Result<bool> {
    let current = events()?;
    let mut indexes = Vec::new();
    for event in &current {
        if event.radio == radio && !indexes.contains(&event.index) {
            indexes.push(event.index);
        }
    }
    let mut file = device()?;
    for index in &indexes {
        let bytes = encode_event(*index, radio, blocked, false);
        file.write_all(&bytes)?;
    }
    Ok(!indexes.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_roundtrip_keeps_index_type_and_blocks() {
        let event = encode_event(7, Radio::Bluetooth, true, false);
        assert_eq!(event.len(), EVENT_LEN);
        assert_eq!(
            decode_event(&event),
            Some(RfkillEvent {
                index: 7,
                radio: Radio::Bluetooth,
                soft: true,
                hard: false,
            })
        );
        assert_eq!(decode_event(&event[..4]), None);
    }

    #[test]
    fn multiple_wlan_phys_are_on_when_one_is_unblocked() {
        let events = [
            RfkillEvent {
                index: 0,
                radio: Radio::Wlan,
                soft: true,
                hard: false,
            },
            RfkillEvent {
                index: 1,
                radio: Radio::Wlan,
                soft: false,
                hard: false,
            },
            RfkillEvent {
                index: 2,
                radio: Radio::Bluetooth,
                soft: true,
                hard: false,
            },
        ];
        assert_eq!(blocked_from_events(&events, Radio::Wlan), Some(false));
        assert_eq!(blocked_from_events(&events, Radio::Bluetooth), Some(true));
        let only_wlan = &events[..2];
        assert!(state_from_events(only_wlan, Radio::Wlan).present);
    }

    #[test]
    fn hard_blocked_radio_is_off() {
        let events = [RfkillEvent {
            index: 0,
            radio: Radio::Wlan,
            soft: false,
            hard: true,
        }];
        assert_eq!(blocked_from_events(&events, Radio::Wlan), Some(true));
    }

    #[test]
    fn no_events_means_radio_is_unknown() {
        assert_eq!(blocked_from_events(&[], Radio::Wlan), None);
        assert!(!state_from_events(&[], Radio::Bluetooth).present);
    }
}
