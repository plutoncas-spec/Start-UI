//! Minimal RTM Netlink client for the `wlan0` interface.
//!
//! Uses `NETLINK_ROUTE` directly: `RTM_NEWLINK` to raise/lower the interface,
//! `RTM_GETLINK` for MAC/flags, `RTM_GETADDR` for the IPv4 address and
//! `RTM_GETROUTE` for the default gateway. No `ifconfig` or `ip ... | awk`.
//! It also hosts the in-process `udhcpc` hook: BusyBox execs this same binary
//! with `bound`/`renew`/`deconfig` and exports the lease as environment vars.

use std::ffi::CString;
use std::fs;
use std::io;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// Netlink *protocol* (`socket()`'s third argument).
const NETLINK_ROUTE: libc::c_int = 0;
/// Netlink *address family* (`socket()`'s domain and `sockaddr_nl.nl_family`).
/// Using `NETLINK_ROUTE` here makes `socket()` fail with `EAFNOSUPPORT`.
const NETLINK_FAMILY: libc::c_int = libc::AF_NETLINK;
const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const RTM_DELROUTE: u16 = 25;
const RTM_GETROUTE: u16 = 26;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 0x01;
const NLM_F_ACK: u16 = 0x04;
const NLM_F_CREATE: u16 = 0x400;
const NLM_F_REPLACE: u16 = 0x100;
const NLM_F_DUMP: u16 = 0x300;
const IFLA_ADDRESS: u16 = 1;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_BROADCAST: u16 = 3;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const IFF_UP: u32 = 0x01;
const AF_INET: u8 = 2;
const RT_TABLE_MAIN: u8 = 254;
const RTN_UNICAST: u8 = 1;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
const INTERFACE_ATTEMPTS: u32 = 100;
const INTERFACE_INTERVAL: Duration = Duration::from_millis(250);
/// The 8821cs SDIO firmware can lag the `RTM_NEWLINK` ACK by a few hundred
/// milliseconds after `rfkill` unblock; give it a short bounded window.
const LINK_UP_TIMEOUT: Duration = Duration::from_millis(800);
const LINK_UP_INTERVAL: Duration = Duration::from_millis(50);
const DEFAULT_WLAN: &str = "wlan0";
const RESOLV_RUN_DIR: &str = "/run";
const RESOLV_CONF: &str = "/run/resolv.conf";

#[repr(C)]
struct SockaddrNl {
    nl_family: libc::sa_family_t,
    nl_pad: u16,
    nl_pid: u32,
    nl_groups: u32,
}

/// `sockaddr_nl.nl_family` is an *address family* (`AF_NETLINK`), not the
/// netlink protocol (`NETLINK_ROUTE`). Passing the protocol here makes
/// `bind()` fail with `EAFNOSUPPORT` — on the H700 that surfaces as
/// `cannot raise wlan0: Address family not supported by protocol`.
fn netlink_address() -> SockaddrNl {
    SockaddrNl {
        nl_family: NETLINK_FAMILY as libc::sa_family_t,
        nl_pad: 0,
        nl_pid: 0, // kernel assigns a port id
        nl_groups: 0,
    }
}

/// Add stage context without losing the original `ErrorKind`.
fn context(error: io::Error, stage: &str) -> io::Error {
    io::Error::new(error.kind(), format!("{stage}: {error}"))
}

/// Change only `IFF_UP`; every other flag read from `RTM_GETLINK` is kept.
fn with_up_flag(current: u32, up: bool) -> u32 {
    if up {
        current | IFF_UP
    } else {
        current & !IFF_UP
    }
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

fn append_attr(buffer: &mut Vec<u8>, kind: u16, value: &[u8]) {
    let len = (4 + value.len()) as u16;
    buffer.extend_from_slice(&len.to_ne_bytes());
    buffer.extend_from_slice(&kind.to_ne_bytes());
    buffer.extend_from_slice(value);
    while buffer.len() % 4 != 0 {
        buffer.push(0);
    }
}

/// `struct ifaddrmsg`: family, prefix, flags, scope and interface index.
fn ifaddrmsg(prefix: u8, index: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(8);
    payload.push(AF_INET);
    payload.push(prefix);
    payload.push(0); // flags
    payload.push(0); // scope (global)
    payload.extend_from_slice(&index.to_ne_bytes());
    payload
}

/// `struct rtmsg`: default unicast route in the main table.
fn rtmsg() -> Vec<u8> {
    vec![
        AF_INET, // family
        0,       // destination length: 0.0.0.0/0
        0,       // source length
        0,       // tos
        RT_TABLE_MAIN,
        3, // protocol: static
        0, // scope: universe
        RTN_UNICAST,
        0,
        0,
        0,
        0, // flags
    ]
}

/// For `RTM_DELROUTE` the kernel must match any existing default route: type,
/// protocol and scope stay unspecified (`ip route del default dev wlan0`).
fn rtmsg_for_delete() -> Vec<u8> {
    vec![AF_INET, 0, 0, 0, RT_TABLE_MAIN, 0, 0, 0, 0, 0, 0, 0]
}

/// Convert a dotted netmask such as `255.255.255.0` into a prefix length.
fn prefix_from_mask(mask: &str) -> Option<u8> {
    let address: Ipv4Addr = mask.parse().ok()?;
    let inverted = !u32::from(address);
    // A valid contiguous mask becomes `2^n - 1` after inversion.
    if inverted & (inverted.wrapping_add(1)) != 0 {
        return None;
    }
    Some(32 - inverted.count_ones() as u8)
}

/// Primer IPv4 de un valor de entorno tipo lista (routers de BusyBox:
/// uno o varios separados por espacio, posiblemente con espacios
/// finales). Mismo criterio de troceo que `parse_dns_servers`.
fn parse_first_ipv4(text: &str) -> Option<Ipv4Addr> {
    text.split_whitespace().next()?.parse().ok()
}

fn parse_dns_servers(text: &str) -> Vec<Ipv4Addr> {
    text.split_whitespace()
        .filter_map(|entry| entry.parse().ok())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DhcpHookEvent {
    Bound,
    Renew,
    Deconfig,
    Leasefail,
    Nak,
}

/// BusyBox `udhcpc` invokes its `-s` script with the event as `$1`; our script
/// is the same executable, so this dispatch must run before argument parsing.
pub fn dhcp_hook_event(args: &[String]) -> Option<DhcpHookEvent> {
    let event = args.get(1)?;
    match event.as_str() {
        "bound" => Some(DhcpHookEvent::Bound),
        "renew" => Some(DhcpHookEvent::Renew),
        "deconfig" => Some(DhcpHookEvent::Deconfig),
        "leasefail" => Some(DhcpHookEvent::Leasefail),
        "nak" => Some(DhcpHookEvent::Nak),
        _ => None,
    }
}

fn hook_interface() -> String {
    std::env::var("interface").unwrap_or_else(|_| DEFAULT_WLAN.to_string())
}

fn ignore_missing(error: io::Error) -> io::Result<()> {
    match error.raw_os_error() {
        Some(libc::ENOENT | libc::ESRCH | libc::EADDRNOTAVAIL | libc::ENODEV) => Ok(()),
        _ => Err(error),
    }
}

fn resolv_conf_contents(servers: &[Ipv4Addr]) -> String {
    let mut body = String::new();
    for server in servers {
        body.push_str(&format!("nameserver {server}\n"));
    }
    body
}

fn write_resolv_conf(servers: &[Ipv4Addr]) -> io::Result<()> {
    fs::create_dir_all(RESOLV_RUN_DIR)?;
    fs::write(RESOLV_CONF, resolv_conf_contents(servers))
}

fn ipv4_addresses(index: u32) -> io::Result<Vec<(Ipv4Addr, u8)>> {
    let mut socket = NetlinkSocket::new()?;
    let seq = socket.send(
        RTM_GETADDR,
        NLM_F_REQUEST | NLM_F_DUMP,
        &dump_payload(AF_INET),
    )?;
    let mut addresses = Vec::new();
    socket.collect(seq, |message| {
        if message.kind == RTM_NEWADDR {
            if let Some((found, address, prefix)) = parse_address(message.payload) {
                if found == index && !addresses.iter().any(|(current, _)| *current == address) {
                    addresses.push((address, prefix));
                }
            }
        }
    })?;
    Ok(addresses)
}

fn delete_address(index: u32, address: Ipv4Addr, prefix: u8) -> io::Result<()> {
    let mut payload = ifaddrmsg(prefix, index);
    append_attr(&mut payload, IFA_ADDRESS, &address.octets());
    append_attr(&mut payload, IFA_LOCAL, &address.octets());
    let mut socket = NetlinkSocket::new()?;
    let seq = socket.send(RTM_DELADDR, NLM_F_REQUEST | NLM_F_ACK, &payload)?;
    socket.collect(seq, |_| {})
}

fn add_address(index: u32, address: Ipv4Addr, prefix: u8) -> io::Result<()> {
    let mut payload = ifaddrmsg(prefix, index);
    let mask = u32::MAX << (32 - prefix.min(32) as u32);
    let broadcast = Ipv4Addr::from(u32::from(address) | !mask);
    append_attr(&mut payload, IFA_LOCAL, &address.octets());
    append_attr(&mut payload, IFA_ADDRESS, &address.octets());
    append_attr(&mut payload, IFA_BROADCAST, &broadcast.octets());
    let mut socket = NetlinkSocket::new()?;
    let seq = socket.send(RTM_NEWADDR, NLM_F_REQUEST | NLM_F_ACK, &payload)?;
    socket.collect(seq, |_| {})
}

fn route_payload(index: u32, gateway: Option<Ipv4Addr>, delete: bool) -> Vec<u8> {
    let mut payload = if delete { rtmsg_for_delete() } else { rtmsg() };
    if let Some(gateway) = gateway {
        append_attr(&mut payload, RTA_GATEWAY, &gateway.octets());
    }
    append_attr(&mut payload, RTA_OIF, &index.to_ne_bytes());
    payload
}

fn delete_default_route(index: u32) -> io::Result<()> {
    let payload = route_payload(index, None, true);
    let mut socket = NetlinkSocket::new()?;
    let seq = socket.send(RTM_DELROUTE, NLM_F_REQUEST | NLM_F_ACK, &payload)?;
    socket.collect(seq, |_| {}).or_else(ignore_missing)
}

fn add_default_route(index: u32, gateway: Ipv4Addr) -> io::Result<()> {
    let payload = route_payload(index, Some(gateway), false);
    let mut socket = NetlinkSocket::new()?;
    let seq = socket.send(
        RTM_NEWROUTE,
        NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
        &payload,
    )?;
    socket.collect(seq, |_| {})
}

/// Apply the exact state BusyBox exports to `bound`/`renew`, replacing the
/// previous IPv4 address and default route. No `ifconfig`, `ip` or `.sh` call.
pub fn apply_ipv4(
    interface: &str,
    address: Ipv4Addr,
    prefix: u8,
    gateway: Option<Ipv4Addr>,
    dns: &[Ipv4Addr],
) -> io::Result<()> {
    let index = interface_index(interface)?;
    for (current, current_prefix) in ipv4_addresses(index)? {
        delete_address(index, current, current_prefix)?;
    }
    let _ = delete_default_route(index);
    add_address(index, address, prefix)?;
    // DNS antes que la ruta: si la ruta fallara, los nombres quedan
    // publicados igualmente; ambos resultados se intentan siempre.
    let resolv_result = write_resolv_conf(dns);
    // Índice recién resuelto justo antes de enrutar (el driver puede
    // recrear la interfaz entre la adición de la dirección y la ruta).
    let route_index = interface_index(interface).unwrap_or(index);
    let route_result = match gateway {
        Some(gateway) => add_default_route(route_index, gateway),
        None => Ok(()),
    };
    resolv_result?;
    route_result
}

/// Remove the IPv4 address, default route and DNS entries on `deconfig`.
pub fn clear_ipv4(interface: &str) -> io::Result<()> {
    let index = interface_index(interface)?;
    for (address, prefix) in ipv4_addresses(index)? {
        delete_address(index, address, prefix)?;
    }
    let _ = delete_default_route(index);
    write_resolv_conf(&[])
}

/// Entry point called at the very start of `main` by `udhcpc -s /proc/self/exe`.
/// Returns `true` when the process was a DHCP hook and must exit immediately.
pub fn handle_dhcp_hook() -> bool {
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let Some(event) = dhcp_hook_event(&args) else {
        return false;
    };
    let result = match event {
        DhcpHookEvent::Bound | DhcpHookEvent::Renew => {
            let interface = hook_interface();
            let address = std::env::var("ip")
                .ok()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| io::Error::other("udhcpc hook: missing or invalid ip"));
            match address {
                Ok(address) => {
                    let prefix = std::env::var("subnet")
                        .ok()
                        .and_then(|value| prefix_from_mask(&value))
                        .unwrap_or(24);
                    let gateway = std::env::var("router")
                        .ok()
                        .and_then(|value| parse_first_ipv4(&value));
                    let dns = std::env::var("dns")
                        .map(|value| parse_dns_servers(&value))
                        .unwrap_or_default();
                    apply_ipv4(&interface, address, prefix, gateway, &dns)
                }
                Err(error) => Err(error),
            }
        }
        DhcpHookEvent::Deconfig | DhcpHookEvent::Leasefail | DhcpHookEvent::Nak => {
            clear_ipv4(&hook_interface())
        }
    };
    if let Err(error) = result {
        eprintln!("start-ui dhcp hook: {error}");
    }
    true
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

fn parse_address(payload: &[u8]) -> Option<(u32, Ipv4Addr, u8)> {
    if payload.len() < 8 || payload[0] != AF_INET {
        return None;
    }
    let index = u32::from_ne_bytes(payload[4..8].try_into().ok()?);
    let prefix = payload[1];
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
        prefix,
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
        // First argument is the address *family* (AF_NETLINK); the third is the
        // netlink *protocol* (NETLINK_ROUTE). Swapping them made `socket()`
        // fail with EAFNOSUPPORT on the H700 — this was the OSD error.
        let fd = unsafe {
            libc::socket(
                NETLINK_FAMILY,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                NETLINK_ROUTE,
            )
        };
        if fd < 0 {
            return Err(context(io::Error::last_os_error(), "socket()"));
        }
        let address = netlink_address();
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
            let error = context(io::Error::last_os_error(), "bind()");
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

/// NextUI waits up to 100 × 250 ms for `/sys/class/net/wlan0` before touching
/// the link. H700's driver is loaded by BaseOS, but the PHY may appear late.
pub fn wait_for_interface(name: &str) -> io::Result<()> {
    wait_for_interface_with(name, INTERFACE_ATTEMPTS, INTERFACE_INTERVAL)
}

fn wait_for_interface_with(name: &str, attempts: u32, interval: Duration) -> io::Result<()> {
    for _ in 0..attempts {
        if interface_index(name).is_ok() {
            return Ok(());
        }
        std::thread::sleep(interval);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("interface {name:?} did not appear"),
    ))
}

/// Bring `wlan0` up or down with an RTM_NEWLINK flags change.
pub fn set_link(name: &str, up: bool) -> io::Result<()> {
    let index = interface_index(name).map_err(|e| context(e, "index"))?;
    let mut socket = NetlinkSocket::new().map_err(|e| context(e, "socket"))?;

    // RTM_NEWLINK replaces the flag bits named by `ifi_change`. Read the
    // current flags first so BROADCAST/MULTICAST and friends survive instead
    // of being clobbered by a bare `IFF_UP` payload.
    let seq = socket
        .send(RTM_GETLINK, NLM_F_REQUEST | NLM_F_DUMP, &dump_payload(0))
        .map_err(|e| context(e, "GETLINK send"))?;
    let mut current = None;
    socket
        .collect(seq, |message| {
            if message.kind == RTM_NEWLINK {
                if let Some((found, flags)) = parse_link_flags(message.payload) {
                    if found == index {
                        current = Some(flags);
                    }
                }
            }
        })
        .map_err(|e| context(e, "GETLINK collect"))?;

    let seq = socket
        .send(
            RTM_NEWLINK,
            NLM_F_REQUEST | NLM_F_ACK,
            &ifinfomsg(index, with_up_flag(current.unwrap_or(0), up), IFF_UP),
        )
        .map_err(|e| context(e, "NEWLINK send"))?;
    socket
        .collect(seq, |_| {})
        .map_err(|e| context(e, "NEWLINK collect"))?;

    // On the H700 the 8821cs firmware can finish SDIO init slightly after
    // the netlink ACK. Poll briefly instead of trusting the ACK alone; a
    // bounded failure is still reported so the retry loop can reconcile.
    if up {
        let deadline = Instant::now() + LINK_UP_TIMEOUT;
        loop {
            if link_is_up(name).map_err(|e| context(e, "verify"))? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{name:?} did not become UP"),
                ));
            }
            std::thread::sleep(LINK_UP_INTERVAL);
        }
    }
    Ok(())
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
            if let Some((found, address, _)) = parse_address(message.payload) {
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
    fn bind_address_uses_af_netlink_not_the_route_protocol() {
        let address = netlink_address();
        assert_eq!(address.nl_family, NETLINK_FAMILY as libc::sa_family_t);
        assert_eq!(address.nl_family, libc::AF_NETLINK as libc::sa_family_t);
        // This was the device bug: NETLINK_ROUTE (0) is the socket protocol,
        // not an address family. Using it in socket()/bind() fails with
        // EAFNOSUPPORT, which surfaced on the H700 as "cannot raise wlan0".
        assert_ne!(address.nl_family, NETLINK_ROUTE as libc::sa_family_t);
        assert_eq!(address.nl_pid, 0);
        assert_eq!(address.nl_groups, 0);
    }

    #[test]
    fn link_change_keeps_every_flag_except_iff_up() {
        let other = 0x2 | 0x1000; // IFF_BROADCAST | IFF_MULTICAST
        let current = IFF_UP | other;
        assert_eq!(with_up_flag(current, true), current);
        assert_eq!(with_up_flag(current, false), other);
        assert_eq!(with_up_flag(other, true), current);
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
            Some((7, Ipv4Addr::new(10, 0, 0, 7), 24))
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

    #[test]
    fn dhcp_hook_dispatches_only_busybox_events() {
        let event = |name: &str| vec!["/proc/self/exe".to_string(), name.to_string()];
        assert_eq!(dhcp_hook_event(&event("bound")), Some(DhcpHookEvent::Bound));
        assert_eq!(dhcp_hook_event(&event("renew")), Some(DhcpHookEvent::Renew));
        assert_eq!(
            dhcp_hook_event(&event("deconfig")),
            Some(DhcpHookEvent::Deconfig)
        );
        assert_eq!(
            dhcp_hook_event(&event("leasefail")),
            Some(DhcpHookEvent::Leasefail)
        );
        assert_eq!(dhcp_hook_event(&event("nak")), Some(DhcpHookEvent::Nak));
        assert_eq!(dhcp_hook_event(&event("unknown")), None);
        assert_eq!(dhcp_hook_event(&[]), None);
        assert_eq!(
            dhcp_hook_event(&["/proc/self/exe".to_string(), "--device".to_string()]),
            None
        );
    }

    #[test]
    fn route_messages_use_main_table_254() {
        // El kernel del H700 rechaza la tabla 0 (UNSPEC) al crear la
        // ruta por defecto: alta y borrado deben usar la 254 (main).
        assert_eq!(RT_TABLE_MAIN, 254);
        assert_eq!(rtmsg()[4], 254);
        assert_eq!(rtmsg_for_delete()[4], 254);
    }

    #[test]
    fn parse_first_ipv4_tolerates_lists_and_spaces() {
        assert_eq!(
            parse_first_ipv4("192.168.0.1"),
            Some(Ipv4Addr::new(192, 168, 0, 1))
        );
        assert_eq!(
            parse_first_ipv4("192.168.0.1 192.168.0.254"),
            Some(Ipv4Addr::new(192, 168, 0, 1)),
            "múltiples routers: vale el primero"
        );
        assert_eq!(
            parse_first_ipv4("192.168.0.1 "),
            Some(Ipv4Addr::new(192, 168, 0, 1)),
            "espacio final tolerado"
        );
        assert_eq!(parse_first_ipv4(""), None);
        assert_eq!(parse_first_ipv4("   "), None);
        assert_eq!(parse_first_ipv4("no-es-ip"), None);
    }

    #[test]
    fn dhcp_lease_values_are_parsed_without_shell() {
        assert_eq!(prefix_from_mask("255.255.255.0"), Some(24));
        assert_eq!(prefix_from_mask("255.255.0.0"), Some(16));
        assert_eq!(prefix_from_mask("255.0.255.0"), None);
        assert_eq!(prefix_from_mask("garbage"), None);
        assert_eq!(
            parse_dns_servers("192.168.0.1 1.1.1.1 invalid"),
            vec![Ipv4Addr::new(192, 168, 0, 1), Ipv4Addr::new(1, 1, 1, 1)]
        );
        assert_eq!(
            resolv_conf_contents(&[Ipv4Addr::new(192, 168, 0, 1), Ipv4Addr::new(1, 1, 1, 1)]),
            "nameserver 192.168.0.1\nnameserver 1.1.1.1\n"
        );
        assert_eq!(resolv_conf_contents(&[]), "");
    }

    #[test]
    fn address_and_route_changes_use_netlink_messages() {
        assert_eq!(rtmsg_for_delete()[0], AF_INET);
        // Todo a cero salvo la tabla principal (254) en el byte 4.
        assert!(rtmsg_for_delete()[1..4].iter().all(|byte| *byte == 0));
        assert_eq!(rtmsg_for_delete()[4], RT_TABLE_MAIN);
        assert!(rtmsg_for_delete()[5..].iter().all(|byte| *byte == 0));

        let mut address = ifaddrmsg(24, 7);
        append_attr(&mut address, IFA_LOCAL, &[192, 168, 0, 22]);
        let mut address_message = Vec::new();
        append_message(
            &mut address_message,
            RTM_NEWADDR,
            NLM_F_REQUEST | NLM_F_ACK,
            2,
            &address,
        );
        let messages = parse_messages(&address_message);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].kind, RTM_NEWADDR);

        let mut route = rtmsg();
        append_attr(&mut route, RTA_GATEWAY, &[192, 168, 0, 1]);
        append_attr(&mut route, RTA_OIF, &7_u32.to_ne_bytes());
        let mut message = Vec::new();
        append_message(
            &mut message,
            RTM_NEWROUTE,
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
            3,
            &route,
        );
        let parsed = parse_messages(&message);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, RTM_NEWROUTE);
        assert!(parsed[0].flags & NLM_F_CREATE != 0);
        assert!(parsed[0].flags & NLM_F_REPLACE != 0);

        // ABI real de rtnetlink (linux/rtnetlink.h): RTA_OIF=4 con el
        // ifindex en u32 y RTA_GATEWAY=5 con los 4 octetos. Con los
        // valores desplazados el kernel interpretaba la IP como
        // ifindex y devolvía ENODEV al crear la ruta por defecto.
        let payload = route_payload(7, Some(Ipv4Addr::new(192, 168, 0, 1)), false);
        let attrs = parse_attributes(&payload[12..]);
        let oif = attrs
            .iter()
            .find(|attr| attr.kind == 4)
            .expect("attr RTA_OIF (4) presente");
        assert_eq!(oif.value, &7_u32.to_ne_bytes(), "OIF lleva el ifindex");
        let gateway = attrs
            .iter()
            .find(|attr| attr.kind == 5)
            .expect("attr RTA_GATEWAY (5) presente");
        assert_eq!(gateway.value, &[192, 168, 0, 1]);
    }

    #[test]
    fn interface_wait_gives_up_after_the_configured_attempts() {
        assert!(
            wait_for_interface_with("start-ui-does-not-exist", 2, Duration::from_millis(1))
                .is_err()
        );
    }
}
