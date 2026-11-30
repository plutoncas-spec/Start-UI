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
// uAPI `enum rfkill_type`: ALL=0, WLAN=1, BLUETOOTH=2. Using ALL here used to
// match neither `phy0` nor `phy1`, so a Wi-Fi block was silently skipped.
pub const TYPE_WLAN: u8 = 1;
pub const TYPE_BLUETOOTH: u8 = 2;
pub const TYPE_ALL: u8 = 0;
pub const OP_CHANGE: u8 = 2;
pub const OP_CHANGE_ALL: u8 = 3;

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
fn encode_change(
    index: u32,
    radio_type: u8,
    op: u8,
    soft: bool,
    hard: bool,
) -> [u8; EVENT_LEN] {
    let mut bytes = [0_u8; EVENT_LEN];
    bytes[..4].copy_from_slice(&index.to_ne_bytes());
    bytes[4] = radio_type;
    bytes[5] = op;
    bytes[6] = u8::from(soft);
    bytes[7] = u8::from(hard);
    bytes
}

pub fn encode_event(index: u32, radio: Radio, soft: bool, hard: bool) -> [u8; EVENT_LEN] {
    encode_change(index, radio.type_id(), OP_CHANGE, soft, hard)
}

/// Kernel fallback used when no per-index ADD event has been seen yet.
fn encode_change_all(radio: Radio, soft: bool) -> [u8; EVENT_LEN] {
    encode_change(0, radio.type_id(), OP_CHANGE_ALL, soft, false)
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

/// Collect every kernel index for one radio type; the H700 has two WLAN PHYs.
fn indexes_for(events: &[RfkillEvent], radio: Radio) -> Vec<u32> {
    let mut indexes = Vec::new();
    for event in events.iter().filter(|event| event.radio == radio) {
        if !indexes.contains(&event.index) {
            indexes.push(event.index);
        }
    }
    indexes
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ChangePlan {
    PerRadio(Vec<u32>),
    ChangeAll,
}

fn plan_for(events: &[RfkillEvent], radio: Radio) -> ChangePlan {
    let indexes = indexes_for(events, radio);
    if indexes.is_empty() {
        ChangePlan::ChangeAll
    } else {
        ChangePlan::PerRadio(indexes)
    }
}

/// Write CHANGE events for every known radio of this type, falling back to
/// `RFKILL_OP_CHANGE_ALL` when no index has been observed. An unconfirmed
/// write is an error: the UI must never publish a toggle the kernel rejected.
pub fn set_blocked(radio: Radio, blocked: bool) -> io::Result<()> {
    let plan = plan_for(&events()?, radio);
    let mut file = device()?;
    match &plan {
        ChangePlan::PerRadio(indexes) => {
            for index in indexes {
                file.write_all(&encode_event(*index, radio, blocked, false))?;
            }
        }
        ChangePlan::ChangeAll => {
            file.write_all(&encode_change_all(radio, blocked))?;
        }
    }
    file.flush()?;
    let confirmed = blocked_from_events(&events()?, radio);
    if confirmed != Some(blocked) {
        return Err(io::Error::other(format!(
            "rfkill {radio:?} did not confirm block={blocked}: {confirmed:?}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_type_ids_match_the_kernel_uapi() {
        assert_eq!(TYPE_ALL, 0);
        assert_eq!(TYPE_WLAN, 1);
        assert_eq!(TYPE_BLUETOOTH, 2);
        assert_eq!(OP_CHANGE, 2);
        assert_eq!(OP_CHANGE_ALL, 3);
        assert_eq!(Radio::Wlan.type_id(), 1);
        assert_eq!(Radio::Bluetooth.type_id(), 2);
        assert_eq!(Radio::from_id(0), None, "RFKILL_TYPE_ALL is not a radio");
    }

    #[test]
    fn change_all_falls_back_when_no_index_was_observed() {
        let events = [
            RfkillEvent {
                index: 0,
                radio: Radio::Bluetooth,
                soft: true,
                hard: false,
            },
        ];
        assert_eq!(plan_for(&events, Radio::Wlan), ChangePlan::ChangeAll);
        let bytes = encode_change_all(Radio::Wlan, false);
        assert_eq!(&bytes[..4], &0_u32.to_ne_bytes());
        assert_eq!(bytes[4], TYPE_WLAN);
        assert_eq!(bytes[5], OP_CHANGE_ALL);
        assert_eq!(bytes[6], 0);
        assert_eq!(bytes[7], 0);
        let wlan = [RfkillEvent {
            index: 1,
            radio: Radio::Wlan,
            soft: true,
            hard: false,
        }];
        assert_eq!(
            plan_for(&wlan, Radio::Wlan),
            ChangePlan::PerRadio(vec![1])
        );
    }

    #[test]
    fn real_h700_events_cover_both_wlan_phys() {
        // Index 0 is Bluetooth, indexes 1 and 2 are the two WLAN PHYs.
        let raw = [
            [0, 0, 0, 0, 2, 0, 1, 0],
            [1, 0, 0, 0, 1, 0, 0, 0],
            [2, 0, 0, 0, 1, 0, 0, 0],
        ];
        let events: Vec<_> = raw.iter().map(|bytes| decode_event(bytes).unwrap()).collect();
        assert_eq!(events[0].radio, Radio::Bluetooth);
        assert_eq!(events[1].radio, Radio::Wlan);
        assert_eq!(events[2].radio, Radio::Wlan);
        assert_eq!(indexes_for(&events, Radio::Wlan), vec![1, 2]);
        assert_eq!(blocked_from_events(&events, Radio::Wlan), Some(false));

        let blocked: Vec<_> = events
            .iter()
            .map(|event| RfkillEvent { soft: true, ..*event })
            .collect();
        assert_eq!(blocked_from_events(&blocked, Radio::Wlan), Some(true));
        assert_eq!(indexes_for(&blocked, Radio::Wlan), vec![1, 2]);
    }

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
