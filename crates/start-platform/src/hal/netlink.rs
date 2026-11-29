//! Minimal RTM Netlink client for the `wlan0` interface.
//!
//! Uses `NETLINK_ROUTE` directly: `RTM_NEWLINK` to raise/lower the interface,
//! `RTM_GETLINK` for MAC/flags, `RTM_GETADDR` for the IPv4 address and
//! `RTM_GETROUTE` for the default gateway. No `ifconfig` or `ip ... | awk`.

use std::ffi::CString;
use std::io;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

const NETLINK_ROUTE: libc::c_int = 0;
const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const RTM_GETROUTE: u16 = 26;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 0x01;
const NLM_F_ACK: u16 = 0x04;
const NLM_F_DUMP: u16 = 0x300;
const IFLA_ADDRESS: u16 = 1;
const IFA_ADDRESS: u16 = 1;
const RTA_OIF: u16 = 2;
const RTA_GATEWAY: u16 = 4;
const IFF_UP: u32 = 0x01;
const AF_INET: u8 = 2;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);

#[repr(C)]
struct SockaddrNl {
    nl_family: libc::sa_family_t,
    nl_pad: u16,
    nl_pid: u32,
    nl_groups: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkInfo {
    pub ip: String,
    pub mac: String,
    pub gateway: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NlMessage<'a> {
    kind: u16,
    flags: u16,
    seq: u32,
    payload: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NlAttr<'a> {
    kind: u16,
    value: &'a [u8],
}

fn nlmsg_align(len: usize) -> usize {
    (len + 3) & !3
}

fn append_message(buffer: &mut Vec<u8>, kind: u16, flags: u16, seq: u32, payload: &[u8]) {
    let len = (16 + payload.len()) as u32;
    buffer.extend_from_slice(&len.to_ne_bytes());
    buffer.extend_from_slice(&kind.to_ne_bytes());
    buffer.extend_from_slice(&flags.to_ne_bytes());
    buffer.extend_from_slice(&seq.to_ne_bytes());
    // nlmsg_pid: the kernel fills this in when the request has a bound socket.
    buffer.extend_from_slice(&0_u32.to_ne_bytes());
    buffer.extend_from_slice(payload);
}

fn parse_messages(bytes: &[u8]) -> Vec<NlMessage<'_>> {
    let mut messages = Vec::new();
    let mut offset = 0;
    while offset + 16 <= bytes.len() {
        let len = u32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        if len < 16 || offset + len > bytes.len() {
            break;
        }
        messages.push(NlMessage {
            kind: u16::from_ne_bytes(bytes[offset + 4..offset + 6].try_into().unwrap()),
            flags: u16::from_ne_bytes(bytes[offset + 6..offset + 8].try_into().unwrap()),
            seq: u32::from_ne_bytes(bytes[offset + 8..offset + 12].try_into().unwrap()),
            payload: &bytes[offset + 16..offset + len],
        });
        offset += nlmsg_align(len);
    }
    messages
}

fn parse_attributes(bytes: &[u8]) -> Vec<NlAttr<'_>> {
    let mut attributes = Vec::new();
    let mut offset = 0;
    while offset + 4 <= bytes.len() {
        let len = u16::from_ne_bytes(bytes[offset..offset + 2].try_into().unwrap()) as usize;
        if len < 4 || offset + len > bytes.len() {
            break;
        }
        attributes.push(NlAttr {
            kind: u16::from_ne_bytes(bytes[offset + 2..offset + 4].try_into().unwrap()),
            value: &bytes[offset + 4..offset + len],
        });
        offset += nlmsg_align(len);
    }
    attributes
}

/// `struct ifinfomsg` used by both RTM_GETLINK dumps and RTM_NEWLINK changes.
fn ifinfomsg(index: u32, flags: u32, change: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(16);
    payload.push(0); // AF_UNSPEC
    payload.push(0); // pad
    payload.extend_from_slice(&0_u16.to_ne_bytes()); // type
    payload.extend_from_slice(&(index as i32).to_ne_bytes());
    payload.extend_from_slice(&flags.to_ne_bytes());
    payload.extend_from_slice(&change.to_ne_bytes());
    payload
}

fn dump_payload(family: u8) -> Vec<u8> {
    vec![family]
}

#[cfg(test)]
fn link_message(index: u32, up: bool) -> Vec<u8> {
    let mut message = Vec::new();
    let payload = ifinfomsg(index, if up { IFF_UP } else { 0 }, IFF_UP);
    append_message(
        &mut message,
        RTM_NEWLINK,
        NLM_F_REQUEST | NLM_F_ACK,
        1,
        &payload,
    );
    message
}

fn parse_link_flags(payload: &[u8]) -> Option<(u32, u32)> {
    if payload.len() < 16 {
        return None;
    }
    let index = i32::from_ne_bytes(payload[4..8].try_into().ok()?) as u32;
    let flags = u32::from_ne_bytes(payload[8..12].try_into().ok()?);
    Some((index, flags))
}

fn parse_link_mac(payload: &[u8]) -> Option<(u32, String)> {
    let (index, _) = parse_link_flags(payload)?;
    let attribute = parse_attributes(payload.get(16..)?)
        .into_iter()
        .find(|attr| attr.kind == IFLA_ADDRESS && attr.value.len() >= 6)?;
    let mac = attribute.value[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(":");
    Some((index, mac))
}

fn parse_address(payload: &[u8]) -> Option<(u32, Ipv4Addr)> {
    if payload.len() < 8 || payload[0] != AF_INET {
        return None;
    }
    let index = u32::from_ne_bytes(payload[4..8].try_into().ok()?);
    let attribute = parse_attributes(payload.get(8..)?)
        .into_iter()
        .find(|attr| attr.kind == IFA_ADDRESS && attr.value.len() >= 4)?;
    Some((
        index,
        Ipv4Addr::new(
            attribute.value[0],
            attribute.value[1],
            attribute.value[2],
            attribute.value[3],
        ),
    ))
}

fn parse_gateway(payload: &[u8], interface_index: u32) -> Option<Ipv4Addr> {
    if payload.len() < 12 || payload[1] != 0 {
        return None; // only default routes (dst_len == 0)
    }
    let attributes = parse_attributes(payload.get(12..)?);
    let oif = attributes
        .iter()
        .find(|attr| attr.kind == RTA_OIF && attr.value.len() >= 4)?;
    let route_index = u32::from_ne_bytes(oif.value[..4].try_into().ok()?);
    if route_index != interface_index {
        return None;
    }
    let gateway = attributes
        .iter()
        .find(|attr| attr.kind == RTA_GATEWAY && attr.value.len() >= 4)?;
    Some(Ipv4Addr::new(
        gateway.value[0],
        gateway.value[1],
        gateway.value[2],
        gateway.value[3],
    ))
}

struct NetlinkSocket {
    fd: libc::c_int,
    seq: u32,
}

impl NetlinkSocket {
    fn new() -> io::Result<Self> {
        // SAFETY: AF_NETLINK + SOCK_RAW with a zeroed sockaddr_nl is the documented
        // way to open a route-netlink socket; the fd is closed in Drop.
        let fd = unsafe {
            libc::socket(
                NETLINK_ROUTE,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                NETLINK_ROUTE,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let address = SockaddrNl {
            nl_family: NETLINK_ROUTE as libc::sa_family_t,
            nl_pad: 0,
            nl_pid: 0,
            nl_groups: 0,
        };
        // SAFETY: `address` lives for the duration of the call and the length
        // matches its `repr(C)` layout.
        let bound = unsafe {
            libc::bind(
                fd,
                &address as *const SockaddrNl as *const libc::sockaddr,
                std::mem::size_of::<SockaddrNl>() as libc::socklen_t,
            )
        };
        if bound < 0 {
            let error = io::Error::last_os_error();
            unsafe {
                libc::close(fd);
            }
            return Err(error);
        }
        Ok(Self { fd, seq: 1 })
    }

    fn send(&mut self, kind: u16, flags: u16, payload: &[u8]) -> io::Result<u32> {
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        let mut message = Vec::new();
        append_message(&mut message, kind, flags, seq, payload);
        // SAFETY: `message` is a valid byte slice owned by this call.
        let written = unsafe {
            libc::send(
                self.fd,
                message.as_ptr() as *const libc::c_void,
                message.len(),
                0,
            )
        };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(seq)
    }

    fn recv(&self, timeout: Duration) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let mut pollfd = libc::pollfd {
                fd: self.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd is passed with its matching count.
            let ready = unsafe { libc::poll(&mut pollfd, 1, remaining.as_millis() as libc::c_int) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if ready == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "netlink reply timed out",
                ));
            }
            let mut buffer = [0_u8; 64 * 1024];
            // SAFETY: the buffer is mutable, correctly sized and `fd` is open.
            let len = unsafe {
                libc::recv(
                    self.fd,
                    buffer.as_mut_ptr() as *mut libc::c_void,
                    buffer.len(),
                    0,
                )
            };
            if len < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            return Ok(buffer[..len as usize].to_vec());
        }
    }

    fn collect(&mut self, seq: u32, mut on_message: impl FnMut(NlMessage<'_>)) -> io::Result<()> {
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let data = self.recv(remaining)?;
            for message in parse_messages(&data) {
                if message.seq != seq {
                    continue;
                }
                match message.kind {
                    NLMSG_DONE => return Ok(()),
                    NLMSG_ERROR => {
                        let code = if message.payload.len() >= 4 {
                            i32::from_ne_bytes(message.payload[..4].try_into().unwrap())
                        } else {
                            -1
                        };
                        if code == 0 {
                            return Ok(());
                        }
                        return Err(io::Error::from_raw_os_error(-code));
                    }
                    _ => on_message(message),
                }
            }
        }
    }
}

impl Drop for NetlinkSocket {
    fn drop(&mut self) {
        // SAFETY: the fd was created in `new` and is closed exactly once.
        unsafe {
            libc::close(self.fd);
        }
    }
}

fn interface_index(name: &str) -> io::Result<u32> {
    let name = CString::new(name).map_err(|_| io::Error::other("invalid interface name"))?;
    // SAFETY: `name` is NUL-terminated and `if_nametoindex` only reads it.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    if index == 0 {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("interface {name:?} not found"),
        ))
    } else {
        Ok(index)
    }
}

/// Bring `wlan0` up or down with an RTM_NEWLINK flags change.
pub fn set_link(name: &str, up: bool) -> io::Result<()> {
    let index = interface_index(name)?;
    let mut socket = NetlinkSocket::new()?;
    let seq = socket.send(
        RTM_NEWLINK,
        NLM_F_REQUEST | NLM_F_ACK,
        &ifinfomsg(index, if up { IFF_UP } else { 0 }, IFF_UP),
    )?;
    socket.collect(seq, |_| {})
}

pub fn link_is_up(name: &str) -> io::Result<bool> {
    let index = interface_index(name)?;
    let mut socket = NetlinkSocket::new()?;
    let seq = socket.send(RTM_GETLINK, NLM_F_REQUEST | NLM_F_DUMP, &dump_payload(0))?;
    let mut up = false;
    socket.collect(seq, |message| {
        if message.kind == RTM_NEWLINK {
            if let Some((found, flags)) = parse_link_flags(message.payload) {
                if found == index {
                    up = flags & IFF_UP != 0;
                }
            }
        }
    })?;
    Ok(up)
}

/// IPv4 address, MAC and default gateway for the Wi-Fi info screen.
pub fn interface_info(name: &str) -> io::Result<NetworkInfo> {
    let index = interface_index(name)?;
    let mut socket = NetlinkSocket::new()?;
    let mut info = NetworkInfo::default();

    let seq = socket.send(RTM_GETLINK, NLM_F_REQUEST | NLM_F_DUMP, &dump_payload(0))?;
    socket.collect(seq, |message| {
        if message.kind == RTM_NEWLINK {
            if let Some((found, mac)) = parse_link_mac(message.payload) {
                if found == index {
                    info.mac = mac;
                }
            }
        }
    })?;

    let seq = socket.send(
        RTM_GETADDR,
        NLM_F_REQUEST | NLM_F_DUMP,
        &dump_payload(AF_INET),
    )?;
    socket.collect(seq, |message| {
        if message.kind == RTM_NEWADDR {
            if let Some((found, address)) = parse_address(message.payload) {
                if found == index {
                    info.ip = address.to_string();
                }
            }
        }
    })?;

    let seq = socket.send(
        RTM_GETROUTE,
        NLM_F_REQUEST | NLM_F_DUMP,
        &dump_payload(AF_INET),
    )?;
    socket.collect(seq, |message| {
        if message.kind == RTM_NEWROUTE {
            if let Some(gateway) = parse_gateway(message.payload, index) {
                info.gateway = gateway.to_string();
            }
        }
    })?;

    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newlink_message_sets_iff_up_and_change_mask() {
        let message = link_message(4, true);
        let parsed = parse_messages(&message);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, RTM_NEWLINK);
        assert_eq!(parsed[0].flags, NLM_F_REQUEST | NLM_F_ACK);
        let (index, flags) = parse_link_flags(parsed[0].payload).unwrap();
        assert_eq!(index, 4);
        assert_eq!(flags, IFF_UP);
        let down = parse_link_flags(parse_messages(&link_message(4, false))[0].payload).unwrap();
        assert_eq!(down.1, 0);
    }

    #[test]
    fn dump_message_requests_route_table() {
        let mut message = Vec::new();
        append_message(
            &mut message,
            RTM_GETROUTE,
            NLM_F_REQUEST | NLM_F_DUMP,
            9,
            &dump_payload(AF_INET),
        );
        let parsed = parse_messages(&message);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, RTM_GETROUTE);
        assert_eq!(parsed[0].seq, 9);
        assert!(parsed[0].flags & NLM_F_DUMP != 0);
    }

    #[test]
    fn attributes_are_decoded_with_four_byte_alignment() {
        let mut bytes = vec![8, 0, IFLA_ADDRESS.to_le_bytes()[0], 0, 1, 2, 3, 4];
        bytes.extend_from_slice(&[4, 0, IFLA_ADDRESS.to_le_bytes()[0], 0]);
        let attrs = parse_attributes(&bytes);
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0].value, &[1, 2, 3, 4]);
        assert!(attrs[1].value.is_empty());
    }

    #[test]
    fn address_and_route_replies_are_parsed() {
        let mut address = vec![AF_INET, 24, 0, 0];
        address.extend_from_slice(&7_u32.to_ne_bytes());
        address.extend_from_slice(&[8, 0]);
        address.extend_from_slice(&IFA_ADDRESS.to_ne_bytes());
        address.extend_from_slice(&[10, 0, 0, 7]);
        assert_eq!(
            parse_address(&address),
            Some((7, Ipv4Addr::new(10, 0, 0, 7)))
        );

        let mut route = vec![AF_INET, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        route.extend_from_slice(&[8, 0]);
        route.extend_from_slice(&RTA_GATEWAY.to_ne_bytes());
        route.extend_from_slice(&[10, 0, 0, 1]);
        route.extend_from_slice(&[8, 0]);
        route.extend_from_slice(&RTA_OIF.to_ne_bytes());
        route.extend_from_slice(&7_u32.to_ne_bytes());
        assert_eq!(parse_gateway(&route, 7), Some(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(parse_gateway(&route, 9), None);
    }

    #[test]
    fn link_mac_is_read_from_ifla_address() {
        let mut link = ifinfomsg(7, IFF_UP, 0);
        link.extend_from_slice(&[10, 0]);
        link.extend_from_slice(&IFLA_ADDRESS.to_ne_bytes());
        link.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
        assert_eq!(
            parse_link_mac(&link),
            Some((7, "aa:bb:cc:dd:ee:ff".to_string()))
        );
    }
}
