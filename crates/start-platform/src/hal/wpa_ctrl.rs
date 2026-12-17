//! Native `wpa_supplicant` control client.
//!
//! Talks to the control datagram socket with `std::os::unix::net::UnixDatagram`.
//! No `wpa_cli`, no shell pipelines and no fixed sleeps are used to wait for
//! scan/association events.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, Read};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::netlink;

pub const IFACE: &str = "wlan0";
pub const SOCKET_DIR: &str = "/tmp/wifi/sockets";
pub const SYSTEM_SOCKET_DIR: &str = "/var/run/wpa_supplicant";
const PID_FILE: &str = "/tmp/wifi/sockets/wpa_supplicant.pid";
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Cadencia del sondeo de `SCAN_RESULTS` mientras llega (o no) el evento.
const SCAN_POLL_INTERVAL: Duration = Duration::from_millis(250);
const SOCKET_START_TIMEOUT: Duration = Duration::from_secs(4);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const EVENT_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
const MONITOR_RETRY: Duration = Duration::from_millis(500);
/// Cadencia del sondeo de `STATUS` mientras se espera `COMPLETED`.
const CONNECT_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// NextUI H700's four directives, in the same order. Existing `network={}`
/// blocks are preserved verbatim by `merge_supplicant_config`.
pub const DEFAULT_CONFIG: &str = "ctrl_interface=/tmp/wifi/sockets\n\
                                   disable_scan_offload=1\n\
                                   update_config=1\n\
                                   wowlan_triggers=any\n";
const CONFIG_KEYS: [&str; 4] = [
    "ctrl_interface",
    "disable_scan_offload",
    "update_config",
    "wowlan_triggers",
];
static SUPPLICANT_PID: Mutex<Option<u32>> = Mutex::new(None);
static DHCP_PID: Mutex<Option<u32>> = Mutex::new(None);
static MONITOR_STARTED: AtomicBool = AtomicBool::new(false);
static CLIENT_SEQ: AtomicU32 = AtomicU32::new(0);

/// Minimal synchronous client for one `wpa_ctrl` datagram connection.
pub struct WpaCtrl {
    socket: UnixDatagram,
    attached: bool,
    /// Unsolicited `CTRL-EVENT-*` datagrams that arrived while waiting for a
    /// command reply. They are replayed instead of silently dropped.
    events: Mutex<VecDeque<String>>,
    replies: Mutex<VecDeque<String>>,
}

impl WpaCtrl {
    /// Open the first *responsive* control socket for `wlan0`. A stale file
    /// left by a dead daemon is not enough: native `PING` must answer `PONG`.
    pub fn open() -> io::Result<Self> {
        let mut last_error: Option<io::Error> = None;
        for path in socket_paths() {
            let result = Self::connect_socket(&path).and_then(|socket| {
                let mut ctrl = Self {
                    socket,
                    attached: false,
                    events: Mutex::new(VecDeque::new()),
                    replies: Mutex::new(VecDeque::new()),
                };
                ctrl.ping()?;
                Ok(ctrl)
            });
            match result {
                Ok(ctrl) => return Ok(ctrl),
                // Keep the error from the first (primary) path when the
                // fallback is merely absent; otherwise ENOENT from the
                // fallback masks a real PING failure on the live socket.
                Err(error) => {
                    let wrapped =
                        io::Error::new(error.kind(), format!("{}: {error}", path.display()));
                    let replace = last_error.as_ref().is_some_and(|previous| {
                        previous.kind() == io::ErrorKind::NotFound
                            && error.kind() != io::ErrorKind::NotFound
                    });
                    if last_error.is_none() || replace {
                        last_error = Some(wrapped);
                    }
                }
            }
        }
        Err(last_error.unwrap_or_else(|| io::Error::other("no wpa_supplicant control socket")))
    }

    /// Native equivalent of `wpa_cli ping`: proves the daemon behind the
    /// socket is alive, not merely that the file exists.
    pub fn ping(&mut self) -> io::Result<()> {
        let reply = self.request("PING")?;
        let first = reply.lines().next().unwrap_or("").trim();
        if first == "PONG" {
            Ok(())
        } else {
            Err(io::Error::other(format!("wpa_ctrl PING failed: {first}")))
        }
    }

    fn connect_socket(server: &Path) -> io::Result<UnixDatagram> {
        // wpa_cli binds an explicit *abstract* AF_UNIX address (sun_path[0]
        // = NUL, name after it). A Rust `Path` cannot express that: its
        // interior NUL is rejected, and an autobound `UnixDatagram::unbound()`
        // socket never receives PONG on the H700 kernel. Build the abstract
        // address with libc, then hand the fd back to std for I/O.
        let name = format!(
            "/tmp/start-ui-wpa-{}-{}",
            std::process::id(),
            CLIENT_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let bytes = name.as_bytes();
        if bytes.len() >= address.sun_path.len() {
            return Err(io::Error::other("wpa_ctrl client name too long"));
        }
        // `sun_path` is `[c_char; N]`; c_char is i8 on x86_64 and u8 on
        // aarch64, so copy the raw bytes rather than relying on signedness.
        address.sun_path[1..=bytes.len()].copy_from_slice(unsafe {
            std::slice::from_raw_parts(bytes.as_ptr() as *const libc::c_char, bytes.len())
        });
        let address_len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + 1 + bytes.len())
            as libc::socklen_t;

        // SAFETY: AF_UNIX + SOCK_DGRAM is the documented control socket pair;
        // the fd is wrapped with FromRawFd below or closed on failure.
        let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `address` is initialized and `address_len` matches its
        // abstract-name layout; the kernel copies exactly that many bytes.
        let bound = unsafe {
            libc::bind(
                fd,
                &address as *const libc::sockaddr_un as *const libc::sockaddr,
                address_len,
            )
        };
        if bound < 0 {
            let error = io::Error::last_os_error();
            unsafe {
                libc::close(fd);
            }
            return Err(error);
        }
        // SAFETY: fd is a valid, bound AF_UNIX SOCK_DGRAM socket owned by us.
        let socket = unsafe { UnixDatagram::from_raw_fd(fd) };
        socket.connect(server)?;
        socket.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
        socket.set_write_timeout(Some(RESPONSE_TIMEOUT))?;
        Ok(socket)
    }

    fn read_datagram(&self, timeout: Duration) -> io::Result<String> {
        // Re-arm on every read: `wait_event` shortens the deadline and must
        // never poison the next command with its residual 1 ms timeout.
        self.socket.set_read_timeout(Some(timeout))?;
        let mut buffer = [0_u8; 16 * 1024];
        let len = self.socket.recv(&mut buffer)?;
        Ok(String::from_utf8_lossy(&buffer[..len]).into_owned())
    }

    fn queue_datagram(&self, text: String) {
        if is_event(&text) {
            if let Ok(mut events) = self.events.lock() {
                events.push_back(text);
            }
        } else if let Ok(mut replies) = self.replies.lock() {
            replies.push_back(text);
        }
    }

    fn take_event(&self) -> Option<String> {
        self.events.lock().ok()?.pop_front()
    }

    fn take_reply(&self) -> Option<String> {
        self.replies.lock().ok()?.pop_front()
    }

    /// Raw request/response exchange. `CTRL-EVENT-*` datagrams are queued (not
    /// discarded) so a later `wait_event` still sees them, and both timeouts
    /// are re-armed on every call.
    pub fn request(&self, command: &str) -> io::Result<String> {
        self.socket.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
        self.socket.set_write_timeout(Some(RESPONSE_TIMEOUT))?;
        // A reply captured by `wait_event` belongs to an older command.
        while self.take_reply().is_some() {}
        self.socket.send(command.as_bytes())?;
        loop {
            let text = self.read_datagram(RESPONSE_TIMEOUT)?;
            if is_event(&text) {
                self.queue_datagram(text);
                continue;
            }
            return Ok(text);
        }
    }

    /// Send a command whose only successful answer is a single `OK`.
    pub fn command(&self, command: &str) -> io::Result<()> {
        let reply = self.request(command)?;
        let first = reply.lines().next().unwrap_or("").trim();
        if first == "OK" {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "wpa_ctrl {command} failed: {first}"
            )))
        }
    }

    /// Subscribe to events on this connection. Must be called before SCAN or
    /// network selection to avoid missing the matching event.
    pub fn attach(&mut self) -> io::Result<()> {
        if self.attached {
            return Ok(());
        }
        self.command("ATTACH")?;
        self.attached = true;
        Ok(())
    }

    pub fn detach(&mut self) {
        if self.attached {
            self.attached = false;
            let _ = self.command("DETACH");
        }
    }

    /// Return the next event from the internal queue or the socket. `None`
    /// means a clean timeout. Non-event datagrams are parked for `request`.
    pub fn next_event(&self, timeout: Duration) -> io::Result<Option<String>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = self.take_event() {
                return Ok(Some(event));
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(None);
            };
            let text = match self.read_datagram(remaining.max(Duration::from_millis(1))) {
                Ok(text) => text,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue
                }
                Err(error) => return Err(error),
            };
            self.queue_datagram(text);
        }
    }

    /// Wait until `marker` appears in an event, including events buffered
    /// earlier by `request`. Returns `false` only on a clean timeout.
    pub fn wait_event(&self, marker: &str, timeout: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(false);
            };
            let Some(event) = self.next_event(remaining)? else {
                return Ok(false);
            };
            if event.contains(marker) {
                return Ok(true);
            }
        }
    }

    /// Wait for `wpa_state=COMPLETED` until the caller's real deadline.
    ///
    /// The old fixed cap (10 × 500 ms, with no check after the last sleep)
    /// gave up at ≈4.5 s — before the RTW driver even finished its scan
    /// after a re-added network (~4.2 s of scan + auth/assoc/EAPOL), so the
    /// UI reported failure while the supplicant completed in the
    /// background. Now `STATUS` is polled every `CONNECT_POLL_INTERVAL`
    /// (events wake the slice early and relevant failure markers are
    /// recorded) until `timeout`, with a final check at the deadline. On
    /// expiry the error names the last `wpa_state` and the failure events
    /// seen (`WRONG_KEY`, `ASSOC-REJECT`, `TEMP-DISABLED`, `DISCONNECTED`).
    fn wait_for_completion(&self, timeout: Duration) -> io::Result<bool> {
        const FAILURE_EVENTS: [&str; 4] =
            ["WRONG_KEY", "ASSOC-REJECT", "TEMP-DISABLED", "DISCONNECTED"];
        let deadline = Instant::now() + timeout;
        let mut seen: Vec<&'static str> = Vec::new();
        loop {
            let status = self
                .status()
                .map_err(|error| io::Error::new(error.kind(), format!("status: {error}")))?;
            if status.wpa_state() == "COMPLETED" {
                return Ok(true);
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            match self.next_event(remaining.min(CONNECT_POLL_INTERVAL)) {
                Ok(Some(event)) => {
                    for marker in FAILURE_EVENTS {
                        if event.contains(marker) && !seen.contains(&marker) {
                            seen.push(marker);
                        }
                    }
                }
                Ok(None) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => {
                    return Err(io::Error::new(error.kind(), format!("event: {error}")));
                }
            }
        }
        // Final check exactly at the deadline: COMPLETED may have landed
        // during the last poll slice.
        let status = self
            .status()
            .map_err(|error| io::Error::new(error.kind(), format!("status: {error}")))?;
        let last_state = status.wpa_state().to_string();
        if last_state == "COMPLETED" {
            return Ok(true);
        }
        let events = if seen.is_empty() {
            "none".to_string()
        } else {
            seen.join(", ")
        };
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "connect: timed out after {timeout:?} without COMPLETED \
                 (wpa_state={last_state}); failure events seen: {events}"
            ),
        ))
    }

    /// Parse `STATUS` into a key/value map.
    pub fn status(&self) -> io::Result<Status> {
        Ok(parse_status(&self.request("STATUS")?))
    }

    /// Forma de autenticación que el AP anunció en sus flags de escaneo.
    fn psk_kind(flags: &str) -> PskKind {
        if !flags.contains("SAE") {
            PskKind::Classic
        } else if flags.contains("WPA2-PSK") || flags.contains("WPA-PSK") {
            PskKind::Transition
        } else {
            PskKind::SaeOnly
        }
    }

    /// Trigger a scan and collect results within `timeout`.
    ///
    /// NextUI parity: the `CTRL-EVENT-SCAN-RESULTS` event is only a wake-up
    /// hint. The authoritative path is polling `SCAN_RESULTS` (every
    /// `SCAN_POLL_INTERVAL` up to the deadline) and returning whatever the
    /// supplicant has cached, even if the event never arrives — on a cold
    /// RTW scan the event can be missed or slower than the wait, and the
    /// populated results must not be discarded. An empty result set after
    /// the whole window is an explicit error, never a silent empty list.
    /// Every failure names its stage (`attach`, `scan`, `event`,
    /// `scan_results`) so the UI log shows which step broke.
    pub fn scan(&mut self, timeout: Duration) -> io::Result<Vec<ScanResult>> {
        self.attach()
            .map_err(|error| io::Error::new(error.kind(), format!("attach: {error}")))?;
        // Snapshot of what the supplicant already knows *before* this scan:
        // returning that stale set untouched is how 5 GHz APs (scanned late
        // by the RTW, DFS channels last) used to vanish from the list.
        let before: std::collections::BTreeSet<(String, u32)> = self
            .request("SCAN_RESULTS")
            .map(|text| {
                parse_scan_results(&text)
                    .into_iter()
                    .map(|r| (r.bssid, r.frequency))
                    .collect()
            })
            .unwrap_or_default();
        let reply = self
            .request("SCAN")
            .map_err(|error| io::Error::new(error.kind(), format!("scan: {error}")))?;
        let first = reply.lines().next().unwrap_or("").trim();
        // `FAIL-BUSY` means a scan is already running; polling below still
        // collects its results, so it must not abort the collection.
        let fail_busy = first.contains("BUSY");
        if first.starts_with("FAIL") && !fail_busy {
            return Err(io::Error::other(format!("scan: SCAN failed: {first}")));
        }
        let deadline = Instant::now() + timeout;
        let mut event_seen = false;
        let mut last_set: Option<std::collections::BTreeSet<(String, u32)>> = None;
        let mut last_results: Vec<ScanResult> = Vec::new();
        let mut last_changed = false;
        loop {
            let remaining = deadline.checked_duration_since(Instant::now());
            let Some(remaining) = remaining.filter(|r| *r > Duration::ZERO) else {
                break;
            };
            match self.wait_event("CTRL-EVENT-SCAN-RESULTS", remaining.min(SCAN_POLL_INTERVAL)) {
                Ok(true) => event_seen = true,
                Ok(false) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => {
                    return Err(io::Error::new(error.kind(), format!("event: {error}")));
                }
            }
            let text = self
                .request("SCAN_RESULTS")
                .map_err(|error| io::Error::new(error.kind(), format!("scan_results: {error}")))?;
            let results = parse_scan_results(&text);
            if results.is_empty() {
                last_set = None;
                last_changed = false;
                last_results = results;
                if Instant::now() >= deadline {
                    break;
                }
                continue;
            }
            let set: std::collections::BTreeSet<(String, u32)> = results
                .iter()
                .map(|r| (r.bssid.clone(), r.frequency))
                .collect();
            let changed = set != before;
            last_changed = changed;
            // Fresh completion: the event fired for *this* scan and the
            // visible set differs from the pre-scan snapshot.
            if event_seen && (changed || fail_busy) {
                return Ok(results);
            }
            // No event (missed on cold RTW scans): accept once the changed
            // set survives two consecutive polls, i.e. the driver finished
            // sweeping the late 5 GHz / DFS channels and stopped mutating.
            if changed && last_set.as_ref() == Some(&set) {
                return Ok(results);
            }
            last_set = Some(set);
            last_results = results;
            if Instant::now() >= deadline {
                break;
            }
        }
        // Deadline fallback: only fresh evidence counts, never the snapshot.
        if !last_results.is_empty() && (event_seen || last_changed) {
            return Ok(last_results);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "scan: no fresh results after polling SCAN_RESULTS until the deadline \
             (CTRL-EVENT-SCAN-RESULTS not required)",
        ))
    }

    fn add_network(&self) -> io::Result<u32> {
        let reply = self.request("ADD_NETWORK")?;
        reply
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .and_then(|line| line.trim().parse().ok())
            .ok_or_else(|| io::Error::other(format!("ADD_NETWORK failed: {reply}")))
    }

    fn set_network(&self, id: u32, key: &str, value: &str) -> io::Result<()> {
        self.command(&format!("SET_NETWORK {id} {key} {value}"))
    }

    /// Replace only the saved networks with the same SSID, leaving all other
    /// credentials on the SD card untouched. `timeout` is the full
    /// association budget: expiry is an `Err` naming the last `wpa_state`
    /// and any failure events seen (see `wait_for_completion`).
    pub fn connect(
        ssid: &str,
        psk: Option<&str>,
        flags: &str,
        timeout: Duration,
    ) -> io::Result<bool> {
        let mut ctrl = Self::open()?;
        ctrl.attach()?;
        let outcome = ctrl.connect_inner(ssid, psk, flags, timeout);
        ctrl.detach();
        outcome
    }

    /// The `connect` sequence on an already attached client (testable
    /// against a fake supplicant without a real control socket). `flags`
    /// are the scan-result flags of the chosen AP (`[WPA2-PSK-CCMP]`,
    /// `[WPA2-PSK-CCMP+SAE]`, `[SAE-CCMP]`…): they select WPA2, WPA2/WPA3
    /// transition or SAE-only exactly as the AP advertised them.
    fn connect_inner(
        &self,
        ssid: &str,
        psk: Option<&str>,
        flags: &str,
        timeout: Duration,
    ) -> io::Result<bool> {
        let networks = parse_networks(&self.request("LIST_NETWORKS")?);
        for network in networks.iter().filter(|n| n.ssid == ssid) {
            self.command(&format!("REMOVE_NETWORK {}", network.id))?;
        }
        let id = self.add_network()?;
        self.set_network(id, "ssid", &quote_wpa_value(ssid))?;
        match psk {
            Some(password) => match Self::psk_kind(flags) {
                PskKind::SaeOnly => {
                    self.set_network(id, "sae_password", &quote_wpa_value(password))?;
                    self.set_network(id, "key_mgmt", "SAE")?;
                    self.set_network(id, "ieee80211w", "2")?;
                }
                PskKind::Transition => {
                    self.set_network(id, "psk", &quote_wpa_value(password))?;
                    self.set_network(id, "key_mgmt", "WPA-PSK SAE")?;
                    self.set_network(id, "ieee80211w", "1")?;
                }
                PskKind::Classic => {
                    self.set_network(id, "psk", &quote_wpa_value(password))?;
                }
            },
            None => self.set_network(id, "key_mgmt", "NONE")?,
        }
        self.command(&format!("ENABLE_NETWORK {id}"))?;
        self.command(&format!("SELECT_NETWORK {id}"))?;
        self.command("SAVE_CONFIG")?;
        self.wait_for_completion(timeout)
    }

    /// Removing a saved credential must not kick us off a *different* active
    /// network. `STATUS id` is authoritative; `LIST_NETWORKS [CURRENT]` is the
    /// fallback on older daemons.
    pub fn forget(ssid: &str) -> io::Result<()> {
        let ctrl = Self::open()?;
        let networks = parse_networks(&ctrl.request("LIST_NETWORKS")?);
        let status = ctrl.status().unwrap_or_default();
        let active_id = status.get("id").parse::<u32>().ok();
        let mut removed_active = false;
        for network in networks.iter().filter(|n| n.ssid == ssid) {
            if active_id == Some(network.id)
                || (active_id.is_none() && network.flags.contains("[CURRENT]"))
            {
                removed_active = true;
            }
            ctrl.command(&format!("REMOVE_NETWORK {}", network.id))?;
        }
        ctrl.command("SAVE_CONFIG")?;
        if removed_active {
            ctrl.disconnect()?;
        }
        Ok(())
    }

    pub fn disconnect(&self) -> io::Result<()> {
        self.command("DISCONNECT")
    }
}

impl Drop for WpaCtrl {
    fn drop(&mut self) {
        self.detach();
    }
}

fn socket_paths() -> Vec<PathBuf> {
    vec![
        Path::new(SOCKET_DIR).join(IFACE),
        Path::new(SYSTEM_SOCKET_DIR).join(IFACE),
    ]
}

/// wpa_ctrl event frames carry a severity prefix (`<3>CTRL-EVENT-...`).
fn is_event(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with('<') && trimmed.contains("CTRL-EVENT-")
}

/// Status reply, indexed by the keys used by the Wi-Fi UI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    fields: HashMap<String, String>,
}

impl Status {
    pub fn get(&self, key: &str) -> &str {
        self.fields.get(key).map(String::as_str).unwrap_or("")
    }

    pub fn ssid(&self) -> &str {
        self.get("ssid")
    }

    pub fn wpa_state(&self) -> &str {
        self.get("wpa_state")
    }

    pub fn ip_address(&self) -> &str {
        self.get("ip_address")
    }

    pub fn address(&self) -> &str {
        self.get("address")
    }
}

pub fn parse_status(text: &str) -> Status {
    let mut fields = HashMap::new();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            fields.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    Status { fields }
}

/// Autenticación según los flags anunciados por el AP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PskKind {
    /// WPA2-PSK / WPA-PSK clásico (o flags desconocidos): solo `psk`.
    Classic,
    /// WPA2+WPA3 transición: `psk` + `key_mgmt WPA-PSK SAE` + PMF opcional.
    Transition,
    /// WPA3-only:`sae_password` + `key_mgmt SAE` + PMF obligatorio.
    SaeOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub bssid: String,
    pub frequency: u32,
    pub signal: i32,
    pub flags: String,
    pub ssid: String,
}

pub fn parse_scan_results(text: &str) -> Vec<ScanResult> {
    let mut results = Vec::new();
    for line in text.lines() {
        let columns: Vec<&str> = line.trim_end().split('\t').collect();
        if columns.len() < 5 {
            continue;
        }
        let bssid = columns[0].trim();
        if bssid.eq_ignore_ascii_case("bssid") {
            continue;
        }
        let Some(frequency) = columns[1].trim().parse().ok() else {
            continue;
        };
        let signal = columns[2].trim().parse().unwrap_or(-90);
        let ssid = columns[4..].join("\t").trim().to_string();
        if ssid.is_empty() {
            continue;
        }
        results.push(ScanResult {
            bssid: bssid.to_string(),
            frequency,
            signal,
            flags: columns[3].to_string(),
            ssid,
        });
    }
    results
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub id: u32,
    pub ssid: String,
    pub bssid: String,
    pub flags: String,
}

pub fn parse_networks(text: &str) -> Vec<Network> {
    let mut networks = Vec::new();
    for line in text.lines() {
        let columns: Vec<&str> = line.trim_end().split('\t').collect();
        if columns.len() < 2 {
            continue;
        }
        let Ok(id) = columns[0].trim().parse() else {
            continue;
        };
        networks.push(Network {
            id,
            ssid: unquote_wpa_value(columns[1]),
            bssid: columns.get(2).unwrap_or(&"").trim().to_string(),
            flags: columns.get(3).unwrap_or(&"").trim().to_string(),
        });
    }
    networks
}

/// True when the running supplicant holds at least one configured network
/// (`LIST_NETWORKS` non-empty). Cheap guard first: without any socket file
/// there is no daemon to ask, so callers on the UI thread never block on a
/// PING timeout just to learn there is nothing saved.
pub fn has_configured_network() -> bool {
    if !socket_paths().iter().any(|path| path.exists()) {
        return false;
    }
    WpaCtrl::open()
        .and_then(|ctrl| ctrl.request("LIST_NETWORKS"))
        .map(|text| !parse_networks(&text).is_empty())
        .unwrap_or(false)
}

/// Quote an SSID or PSK exactly as `wpa_ctrl` expects it.
pub fn quote_wpa_value(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

fn unquote_wpa_value(value: &str) -> String {
    let trimmed = value.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(next) => out.push(next),
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn config_line(key: &str) -> &'static str {
    match key {
        "ctrl_interface" => "ctrl_interface=/tmp/wifi/sockets",
        "disable_scan_offload" => "disable_scan_offload=1",
        "update_config" => "update_config=1",
        "wowlan_triggers" => "wowlan_triggers=any",
        _ => "",
    }
}

/// Rewrites only the four top-level NextUI directives. Everything else —
/// including multi-line `network={...}` blocks, `driver_param` and saved
/// credentials — is copied byte for byte.
pub fn merge_supplicant_config(existing: &str) -> String {
    let mut body = String::new();
    let mut seen = [false; CONFIG_KEYS.len()];
    let mut in_network = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if in_network {
            body.push_str(line);
            body.push('\n');
            if trimmed.contains('}') {
                in_network = false;
            }
            continue;
        }
        if trimmed.starts_with("network") && trimmed.contains('=') {
            in_network = !trimmed.contains('}');
            body.push_str(line);
            body.push('\n');
            continue;
        }
        let key = trimmed.split('=').next().unwrap_or("").trim();
        if let Some(position) = CONFIG_KEYS.iter().position(|candidate| *candidate == key) {
            if !seen[position] {
                body.push_str(config_line(key));
                body.push('\n');
                seen[position] = true;
            }
            continue;
        }
        body.push_str(line);
        body.push('\n');
    }
    for (position, key) in CONFIG_KEYS.iter().enumerate() {
        if !seen[position] {
            body.push_str(config_line(key));
            body.push('\n');
        }
    }
    body
}

/// Atomic replace so a power loss cannot truncate saved networks.
pub fn write_supplicant_config(config: &Path) -> io::Result<()> {
    if let Some(parent) = config.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = fs::read_to_string(config).unwrap_or_default();
    let body = merge_supplicant_config(&existing);
    if existing == body {
        return Ok(());
    }
    let temporary = config.with_extension("conf.start-ui");
    fs::write(&temporary, body)?;
    fs::rename(&temporary, config)
}

fn remove_stale_sockets() {
    for path in socket_paths() {
        let _ = fs::remove_file(path);
    }
}

fn launch_supplicant(config: &Path, pid_file: bool) -> io::Result<()> {
    let mut command = Command::new("wpa_supplicant");
    command
        .args(["-B", "-i", IFACE, "-c"])
        .arg(config)
        .args(["-C", SOCKET_DIR]);
    if pid_file {
        command.args(["-P", PID_FILE]);
    }
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "wpa_supplicant exited with {status}"
        )))
    }
}

/// Start `wpa_supplicant` directly when no control socket responds. No
/// `wifi_init.sh`, no `wpa_cli`, no shell. `-P` gives us the exact daemon PID;
/// older daemons fall back to a `/proc` match restricted to our config.
pub fn ensure_supplicant(config: &Path) -> io::Result<()> {
    if control_socket_available() {
        start_monitor()?;
        return Ok(());
    }
    fs::create_dir_all(SOCKET_DIR)?;
    write_supplicant_config(config)?;
    remove_stale_sockets();
    if launch_supplicant(config, true).is_err() {
        launch_supplicant(config, false)?;
    }
    if wait_until(
        || Path::new(PID_FILE).is_file(),
        SOCKET_START_TIMEOUT,
        POLL_INTERVAL,
    ) {
        record_supplicant_pid(config);
    }
    if !wait_until(
        control_socket_available,
        SOCKET_START_TIMEOUT,
        POLL_INTERVAL,
    ) {
        let reason = if socket_paths().iter().any(|path| path.exists()) {
            "socket file present but PING failed"
        } else {
            "no socket file"
        };
        return Err(io::Error::other(format!(
            "wpa_supplicant control socket did not appear: {reason}"
        )));
    }
    start_monitor()
}

fn record_supplicant_pid(config: &Path) {
    let pid = fs::read_to_string(PID_FILE)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .or_else(|| {
            let path = config.to_string_lossy().into_owned();
            process_pids_all(&["wpa_supplicant", IFACE, &path])
                .into_iter()
                .next()
        });
    if let Some(pid) = pid {
        if let Ok(mut guard) = SUPPLICANT_PID.lock() {
            *guard = Some(pid);
        }
    }
}

fn control_socket_available() -> bool {
    WpaCtrl::open().is_ok()
}

/// Ask the daemon to exit through its control socket, then signal only the
/// exact PID recorded when *we* launched it. No `killall`, no `/proc` sweep
/// against other people's daemons.
pub fn terminate_supplicant() -> io::Result<()> {
    if let Ok(ctrl) = WpaCtrl::open() {
        // TERMINATE may close the socket before a reply arrives.
        let _ = ctrl.request("TERMINATE");
    }
    let pid = SUPPLICANT_PID
        .lock()
        .ok()
        .and_then(|mut guard| guard.take());
    if let Some(pid) = pid {
        if process_alive(pid) {
            // SAFETY: `pid` is the PID file value of our own wpa_supplicant.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
        if !wait_until(
            || !process_alive(pid),
            Duration::from_millis(500),
            POLL_INTERVAL,
        ) && process_alive(pid)
        {
            // SAFETY: same exact PID after TERMINATE was ignored.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
    let _ = fs::remove_file(PID_FILE);
    remove_stale_sockets();
    Ok(())
}

fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process still exists.
    if unsafe { libc::kill(pid as libc::pid_t, 0) } < 0 {
        return false;
    }
    let mut status = 0;
    // SAFETY: WNOHANG reaps our own child without blocking.
    let waited = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) };
    waited != pid as libc::pid_t
}

/// PIDs whose command line contains every required token. Used only as a
/// fallback for daemons started before `-P` PID files were supported.
fn process_pids_all(needles: &[&str]) -> Vec<u32> {
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(mut cmdline) = fs::File::open(entry.path().join("cmdline")) else {
            continue;
        };
        let mut bytes = Vec::new();
        if cmdline.read_to_end(&mut bytes).is_err() {
            continue;
        }
        let joined = String::from_utf8_lossy(&bytes).into_owned();
        if needles.iter().all(|needle| joined.contains(needle)) {
            pids.push(pid);
        }
    }
    pids
}

fn wait_until(mut condition: impl FnMut() -> bool, timeout: Duration, interval: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return condition();
        };
        std::thread::sleep(remaining.min(interval));
    }
}

/// `/proc/self/exe` is resolved by the *executing* process. If we handed that
/// literal string to `udhcpc`, its forked hook would resolve it to `udhcpc`
/// itself. Pinning our own PID gives the same binary with unambiguous intent.
fn hook_script() -> String {
    format!("/proc/{}/exe", std::process::id())
}

/// Persistent client: `-b` keeps renewing, and `-s` points BusyBox at the DHCP
/// hook dispatched at the very start of `main`. Never `-n -q` (one-shot).
pub fn start_dhcp() -> io::Result<()> {
    let mut guard = DHCP_PID
        .lock()
        .map_err(|_| io::Error::other("DHCP lock poisoned"))?;
    if guard.is_some_and(dhcp_alive)
        || !process_pids_all(&["udhcpc", IFACE, "-s", &hook_script()]).is_empty()
    {
        return Ok(());
    }
    // El stderr del cliente (y de su hook, que hereda el descriptor) va
    // al log de la consola: los fallos de DHCP quedan registrados en vez
    // de perderse en /dev/null. Fallback a null si no se puede abrir.
    let stderr = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/mnt/sdcard/logs/start-ui.log")
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    let child = Command::new("udhcpc")
        .args(["-i", IFACE, "-b", "-s"])
        .arg(hook_script())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()?;
    *guard = Some(child.id());
    Ok(())
}

/// Called on every `CTRL-EVENT-CONNECTED`: a new AP can mean a new subnet.
pub fn restart_dhcp() -> io::Result<()> {
    stop_dhcp();
    start_dhcp()
}

/// Stop only the `udhcpc` we started (plus hooks with our exact `-s` path).
pub fn stop_dhcp() {
    let script = hook_script();
    let mut pids = process_pids_all(&["udhcpc", IFACE, "-s", &script]);
    if let Ok(mut guard) = DHCP_PID.lock() {
        if let Some(pid) = *guard {
            if !pids.contains(&pid) {
                pids.push(pid);
            }
            *guard = None;
        }
    }
    for pid in &pids {
        // SAFETY: `pid` is our recorded child or an exact hook match.
        unsafe {
            libc::kill(*pid as libc::pid_t, libc::SIGTERM);
        }
    }
    if !wait_until(
        || pids.iter().all(|pid| !dhcp_alive(*pid)),
        Duration::from_millis(500),
        POLL_INTERVAL,
    ) {
        for pid in pids {
            // SAFETY: same verified PIDs; SIGKILL only reaches our own client.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

fn dhcp_alive(pid: u32) -> bool {
    process_alive(pid)
}

/// Native replacement for `wpa_cli -a /tmp/wifi/wpa_action.sh`. One attached
/// control socket owns DHCP and IP cleanup for the whole process lifetime.
pub fn start_monitor() -> io::Result<()> {
    if MONITOR_STARTED.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    std::thread::Builder::new()
        .name("start-ui-wifi-monitor".into())
        .spawn(monitor_loop)
        .map_err(|error| io::Error::other(format!("cannot start Wi-Fi monitor: {error}")))?;
    Ok(())
}

fn monitor_loop() {
    loop {
        let mut ctrl = match WpaCtrl::open().and_then(|mut ctrl| {
            ctrl.attach()?;
            Ok(ctrl)
        }) {
            Ok(ctrl) => ctrl,
            Err(_) => {
                std::thread::sleep(MONITOR_RETRY);
                continue;
            }
        };
        loop {
            match ctrl.next_event(EVENT_WAIT_TIMEOUT) {
                Ok(Some(event)) if event.contains("CTRL-EVENT-CONNECTED") => {
                    if let Err(error) = restart_dhcp() {
                        log::debug!("DHCP restart after CONNECTED failed: {error}");
                    }
                    // The worker thread may wait; the UI only loads an atomic.
                    let state = if wait_for_ip(EVENT_WAIT_TIMEOUT) {
                        start_core::WifiRadioState::Configured
                    } else {
                        start_core::WifiRadioState::Associated
                    };
                    super::publish_wifi_radio_state(state);
                }
                Ok(Some(event)) if event.contains("CTRL-EVENT-DISCONNECTED") => {
                    stop_dhcp();
                    if let Err(error) = netlink::clear_ipv4(IFACE) {
                        log::debug!("DHCP cleanup after DISCONNECTED failed: {error}");
                    }
                    // Link stays up: the radio is enabled but not associated.
                    super::publish_wifi_radio_state(start_core::WifiRadioState::Enabled);
                }
                Ok(Some(_)) => {}
                Ok(None) => continue,
                Err(error) => {
                    log::debug!("Wi-Fi monitor lost its control socket: {error}");
                    break;
                }
            }
        }
        ctrl.detach();
    }
}

/// Wait for DHCP to publish an address through Netlink.
pub fn wait_for_ip(timeout: Duration) -> bool {
    wait_until(
        || {
            netlink::interface_info(IFACE)
                .map(|info| !info.ip.is_empty())
                .unwrap_or(false)
        },
        timeout,
        POLL_INTERVAL,
    )
}

/// IP/MAC/gateway for the Wi-Fi info screen, read from RTM netlink dumps.
pub fn network_info() -> io::Result<netlink::NetworkInfo> {
    netlink::interface_info(IFACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_socket_client_connects_and_round_trips() {
        // Regression: building an abstract socket path with a leading NUL
        // made every `open()`/`PING` fail with "interior null bytes" even
        // though wpa_supplicant answered `wpa_cli ping`.
        let path = std::env::temp_dir().join(format!(
            "start-ui-wpa-ctrl-test-{}.sock",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let server = UnixDatagram::bind(&path).unwrap();
        let client = WpaCtrl::connect_socket(&path).unwrap();

        client.send(b"PING").unwrap();
        let mut request = [0_u8; 64];
        let (len, _) = server.recv_from(&mut request).unwrap();
        assert_eq!(&request[..len], b"PING");

        drop(client);
        drop(server);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn status_parses_key_value_lines() {
        let status = parse_status("wpa_state=COMPLETED\nssid=Café Wi-Fi\nip_address=10.0.0.7\n");
        assert_eq!(status.wpa_state(), "COMPLETED");
        assert_eq!(status.ssid(), "Café Wi-Fi");
        assert_eq!(status.ip_address(), "10.0.0.7");
        assert_eq!(status.address(), "");
    }

    #[test]
    fn scan_results_parse_columns_and_ignore_header() {
        let text = "bssid / frequency / signal level / flags / ssid\n\
                    00:11:22:33:44:55\t2412\t-55\t[WPA2-PSK-CCMP]\tHome\n\
                    00:11:22:33:44:66\t2462\t-80\t\tGuest Network\n\
                    malformed\tline\n";
        let results = parse_scan_results(text);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].ssid, "Home");
        assert_eq!(results[0].frequency, 2412);
        assert_eq!(results[0].signal, -55);
        assert!(results[0].flags.contains("WPA2"));
        assert_eq!(results[1].ssid, "Guest Network");
        assert!(!results[1].flags.contains("WPA"));
    }

    #[test]
    fn networks_parse_ids_and_unquote_ssids() {
        let text = "network id / ssid / bssid / flags\n\
                    0\t\"Home\"\t00:11:22:33:44:55\t[CURRENT]\n\
                    3\t\"Guest\\\"Room\"\t00:00:00:00:00:00\t\n";
        let networks = parse_networks(text);
        assert_eq!(networks.len(), 2);
        assert_eq!(networks[0].id, 0);
        assert_eq!(networks[0].ssid, "Home");
        assert_eq!(networks[1].id, 3);
        assert_eq!(networks[1].ssid, "Guest\"Room");
    }

    #[test]
    fn wpa_values_escape_backslash_quote_and_controls() {
        assert_eq!(quote_wpa_value("plain"), "\"plain\"");
        assert_eq!(quote_wpa_value("a\\b\"c\td"), "\"a\\\\b\\\"c\\td\"");
        assert_eq!(unquote_wpa_value("\"a\\\\b\\\"c\""), "a\\b\"c");
    }

    #[test]
    fn socket_paths_try_nextui_then_system_location() {
        let paths = socket_paths();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0], Path::new("/tmp/wifi/sockets/wlan0"));
        assert_eq!(paths[1], Path::new("/var/run/wpa_supplicant/wlan0"));
    }

    fn fake_ctrl() -> (WpaCtrl, UnixDatagram) {
        let (client, server) = UnixDatagram::pair().unwrap();
        client.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
        (
            WpaCtrl {
                socket: client,
                attached: false,
                events: Mutex::new(VecDeque::new()),
                replies: Mutex::new(VecDeque::new()),
            },
            server,
        )
    }

    #[test]
    fn event_received_before_the_reply_is_queued_not_discarded() {
        let (ctrl, server) = fake_ctrl();
        server.send(b"<3>CTRL-EVENT-SCAN-RESULTS ").unwrap();
        let responder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            server.send(b"bssid / frequency\n").unwrap();
        });
        let reply = ctrl.request("SCAN_RESULTS").unwrap();
        responder.join().unwrap();
        assert_eq!(reply, "bssid / frequency\n");
        assert!(ctrl
            .wait_event("CTRL-EVENT-SCAN-RESULTS", Duration::from_millis(10))
            .unwrap());
        assert!(ctrl.events.lock().unwrap().is_empty());
    }

    #[test]
    fn request_restores_the_timeout_after_a_short_wait() {
        let (ctrl, server) = fake_ctrl();
        assert!(!ctrl
            .wait_event("CTRL-EVENT-CONNECTED", Duration::from_millis(1))
            .unwrap());
        assert_eq!(
            ctrl.socket.read_timeout().unwrap(),
            Some(Duration::from_millis(1))
        );
        let responder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            server.send(b"PONG").unwrap();
        });
        assert_eq!(ctrl.request("PING").unwrap(), "PONG");
        responder.join().unwrap();
        assert_eq!(ctrl.socket.read_timeout().unwrap(), Some(RESPONSE_TIMEOUT));
        assert_eq!(ctrl.socket.write_timeout().unwrap(), Some(RESPONSE_TIMEOUT));
    }

    #[test]
    fn next_event_reports_a_clean_timeout() {
        let (ctrl, _server) = fake_ctrl();
        assert_eq!(ctrl.next_event(Duration::from_millis(1)).unwrap(), None);
    }

    const SCAN_HEADER: &str = "bssid / frequency / signal level / flags / ssid\n";
    const SCAN_POPULATED: &str = "00:11:22:33:44:55\t2412\t-55\t[WPA2-PSK-CCMP]\tHome\n";

    /// Fake supplicant: answers ATTACH/SCAN and serves `SCAN_RESULTS` from a
    /// queue (repeating the last reply once exhausted), never sending the
    /// `CTRL-EVENT-SCAN-RESULTS` event. Returns the client and its thread.
    fn scan_fake_ctrl(
        scan_reply: &'static str,
        results: Vec<&'static str>,
    ) -> (WpaCtrl, std::thread::JoinHandle<()>) {
        let (ctrl, server) = fake_ctrl();
        let responder = std::thread::spawn(move || {
            // Bounded reads: after the client drops, a datagram pair reports
            // EOF as Ok(0) instead of Err, which must end the loop, not spin.
            let _ = server.set_read_timeout(Some(Duration::from_millis(200)));
            let mut pending: std::collections::VecDeque<&'static str> =
                results.into_iter().collect();
            let mut last = "";
            loop {
                let mut buf = [0_u8; 1024];
                let len = match server.recv(&mut buf) {
                    Ok(0) => break,
                    Ok(len) => len,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                };
                let cmd = String::from_utf8_lossy(&buf[..len]).trim().to_string();
                let reply = match cmd.as_str() {
                    "ATTACH" => "OK",
                    "SCAN" => scan_reply,
                    "SCAN_RESULTS" => {
                        last = pending.pop_front().unwrap_or(last);
                        last
                    }
                    _ => "OK",
                };
                if server.send(reply.as_bytes()).is_err() {
                    break;
                }
                // The client's Drop sends DETACH: answer it, then exit.
                if cmd == "DETACH" {
                    break;
                }
            }
        });
        (ctrl, responder)
    }

    #[test]
    fn scan_returns_polled_results_without_any_event() {
        let (mut ctrl, responder) =
            scan_fake_ctrl("OK", vec![SCAN_HEADER, SCAN_HEADER, SCAN_POPULATED]);
        let results = ctrl.scan(Duration::from_secs(3)).unwrap();
        drop(ctrl);
        responder.join().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].ssid, "Home");
    }

    #[test]
    fn scan_tolerates_fail_busy_and_returns_polled_results() {
        let (mut ctrl, responder) = scan_fake_ctrl("FAIL-BUSY", vec![SCAN_HEADER, SCAN_POPULATED]);
        let results = ctrl.scan(Duration::from_secs(3)).unwrap();
        drop(ctrl);
        responder.join().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].ssid, "Home");
    }

    const SCAN_POPULATED_5G: &str = "66:77:88:99:aa:bb\t5180\t-60\t[WPA2-PSK-CCMP+SAE]\tHome5G\n";

    #[test]
    fn scan_does_not_return_stale_cache_before_fresh_results() {
        // La foto previa ya trae el AP de 2,4 GHz: devolverla tal cual
        // (comportamiento antiguo) escondería el AP de 5 GHz, que el RTW
        // encuentra más tarde en el barrido. Respuestas: foto=2,4 GHz,
        // primer sondeo=caché idéntica, después aparece el de 5 GHz.
        let (mut ctrl, responder) = scan_fake_ctrl(
            "OK",
            vec![
                SCAN_POPULATED,
                SCAN_POPULATED,
                SCAN_POPULATED_5G,
                SCAN_POPULATED_5G,
            ],
        );
        let results = ctrl.scan(Duration::from_secs(3)).unwrap();
        drop(ctrl);
        responder.join().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].ssid, "Home5G");
        assert_eq!(results[0].frequency, 5180);
    }

    #[test]
    fn scan_errors_explicitly_when_results_stay_empty() {
        let (mut ctrl, responder) = scan_fake_ctrl("OK", vec![SCAN_HEADER]);
        let error = ctrl.scan(Duration::from_millis(700)).unwrap_err();
        drop(ctrl);
        responder.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            error.to_string().contains("scan:"),
            "stage-tagged scan error: {error}"
        );
        assert!(error.to_string().contains("SCAN_RESULTS"));
    }

    /// Fake supplicant for `connect_inner`: empty `LIST_NETWORKS`, new id 0,
    /// `OK` for every `SET`/`ENABLE`/`SELECT`/`SAVE`, and `STATUS` answering
    /// `state_before_complete` until poll `complete_from_poll`, then
    /// `COMPLETED`. Optionally emits one failure event after `SELECT`.
    fn connect_fake_ctrl(
        state_before_complete: &'static str,
        complete_from_poll: u32,
        fail_event: Option<&'static str>,
    ) -> (
        WpaCtrl,
        std::thread::JoinHandle<()>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let (ctrl, server) = fake_ctrl();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sent_thread = sent.clone();
        let responder = std::thread::spawn(move || {
            let _ = server.set_read_timeout(Some(Duration::from_millis(200)));
            let mut polls: u32 = 0;
            loop {
                let mut buf = [0_u8; 1024];
                let len = match server.recv(&mut buf) {
                    Ok(0) => break,
                    Ok(len) => len,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                };
                let cmd = String::from_utf8_lossy(&buf[..len]).trim().to_string();
                sent_thread
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(cmd.clone());
                let reply: String = if cmd == "STATUS" {
                    polls += 1;
                    if polls >= complete_from_poll {
                        "wpa_state=COMPLETED\nssid=Home\n".to_string()
                    } else {
                        format!("wpa_state={state_before_complete}\nssid=Home\n")
                    }
                } else {
                    match cmd.as_str() {
                        "ATTACH" => "OK".to_string(),
                        "LIST_NETWORKS" => "network id / ssid / bssid / flags\n".to_string(),
                        "ADD_NETWORK" => "0".to_string(),
                        _ => "OK".to_string(),
                    }
                };
                if server.send(reply.as_bytes()).is_err() {
                    break;
                }
                if cmd.starts_with("SELECT_NETWORK") {
                    if let Some(event) = fail_event {
                        let _ = server.send(event.as_bytes());
                    }
                }
                if cmd == "DETACH" {
                    break;
                }
            }
        });
        (ctrl, responder, sent)
    }

    #[test]
    fn connect_succeeds_when_completed_arrives_after_the_old_45s_cap() {
        // Regression: association used to die at ~4.5 s (10 x 500 ms, no
        // final check) while the RTW scan alone takes ~4.2 s after the
        // network is re-added. At the 250 ms poll cadence, poll 25 lands
        // at ~6 s — inside the caller's 15 s budget, outside the old cap.
        let (mut ctrl, responder, _sent) = connect_fake_ctrl("SCANNING", 25, None);
        ctrl.attach().unwrap();
        let started = Instant::now();
        let connected = ctrl
            .connect_inner(
                "Home",
                Some("secret"),
                "[WPA2-PSK-CCMP]",
                Duration::from_secs(15),
            )
            .unwrap();
        drop(ctrl);
        responder.join().unwrap();
        assert!(connected);
        assert!(
            started.elapsed() >= Duration::from_secs(5),
            "completed only after several seconds of polling"
        );
    }

    #[test]
    fn connect_timeout_names_the_last_state_and_failure_events() {
        let (mut ctrl, responder, _sent) = connect_fake_ctrl(
            "ASSOCIATING",
            u32::MAX,
            Some("<3>CTRL-EVENT-SSID-TEMP-DISABLED ssid=Home reason=ASSOC-REJECT"),
        );
        ctrl.attach().unwrap();
        let error = ctrl
            .connect_inner(
                "Home",
                Some("secret"),
                "[WPA2-PSK-CCMP]",
                Duration::from_millis(900),
            )
            .unwrap_err();
        drop(ctrl);
        responder.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let text = error.to_string();
        assert!(text.contains("connect: timed out"), "error: {text}");
        assert!(text.contains("wpa_state=ASSOCIATING"), "error: {text}");
        assert!(text.contains("TEMP-DISABLED"), "error: {text}");
        assert!(!text.contains("secret"), "password must not leak: {text}");
    }

    /// Ejecuta `connect_inner` contra el fake registrador con
    /// `complete_from_poll = 1` y devuelve los comandos enviados.
    fn connect_and_record(flags: &str, password: Option<&str>) -> Vec<String> {
        let (mut ctrl, responder, sent) = connect_fake_ctrl("SCANNING", 1, None);
        ctrl.attach().unwrap();
        let connected = ctrl
            .connect_inner("Home", password, flags, Duration::from_secs(5))
            .unwrap();
        drop(ctrl);
        responder.join().unwrap();
        assert!(connected);
        let recorded = sent.lock().unwrap_or_else(|e| e.into_inner()).clone();
        recorded
    }

    #[test]
    fn connect_classic_wpa2_only_sets_psk() {
        let sent = connect_and_record("[WPA2-PSK-CCMP]", Some("secret"));
        let joined = sent.join("\n");
        assert!(joined.contains("SET_NETWORK 0 psk \"secret\""), "{joined}");
        assert!(!joined.contains("sae_password"), "{joined}");
        assert!(!joined.contains("key_mgmt"), "{joined}");
        assert!(!joined.contains("ieee80211w"), "{joined}");
    }

    #[test]
    fn connect_transition_sets_psk_sae_and_optional_pmf() {
        let sent = connect_and_record("[WPA2-PSK-CCMP+SAE]", Some("secret"));
        let joined = sent.join("\n");
        assert!(joined.contains("SET_NETWORK 0 psk \"secret\""), "{joined}");
        assert!(
            joined.contains("SET_NETWORK 0 key_mgmt WPA-PSK SAE"),
            "{joined}"
        );
        assert!(joined.contains("SET_NETWORK 0 ieee80211w 1"), "{joined}");
        assert!(!joined.contains("sae_password"), "{joined}");
    }

    #[test]
    fn connect_sae_only_sets_sae_password_and_mandatory_pmf() {
        let sent = connect_and_record("[SAE-CCMP]", Some("secret"));
        let joined = sent.join("\n");
        assert!(
            joined.contains("SET_NETWORK 0 sae_password \"secret\""),
            "{joined}"
        );
        assert!(joined.contains("SET_NETWORK 0 key_mgmt SAE"), "{joined}");
        assert!(joined.contains("SET_NETWORK 0 ieee80211w 2"), "{joined}");
        assert!(!joined.contains("SET_NETWORK 0 psk "), "{joined}");
    }

    #[test]
    fn events_are_recognised_with_severity_prefix() {
        assert!(is_event(
            "<3>CTRL-EVENT-CONNECTED - Connection to 00:11 completed"
        ));
        assert!(is_event("<2>CTRL-EVENT-DISCONNECTED bssid=00:11"));
        assert!(!is_event("OK"));
        assert!(!is_event("PONG"));
        assert!(!is_event("bssid / frequency / signal level"));
    }

    #[test]
    fn supplicant_config_keeps_networks_and_injects_nextui_directives() {
        let old = "ctrl_interface=/var/run/wpa_supplicant\n\
                   ap_scan=1\n\
                   network={\n\
                       ssid=\"LUKAS\"\n\
                       ctrl_interface=do-not-touch\n\
                       mesh_fwding=1\n\
                   }\n";
        let merged = merge_supplicant_config(old);
        assert_eq!(
            merged.lines().next(),
            Some("ctrl_interface=/tmp/wifi/sockets")
        );
        for directive in DEFAULT_CONFIG.lines() {
            assert!(
                merged.lines().any(|line| line == directive),
                "missing {directive}"
            );
        }
        assert!(merged.ends_with("wowlan_triggers=any\n"));
        assert!(merged.contains("ap_scan=1"));
        assert!(merged.contains("ssid=\"LUKAS\""));
        assert!(merged.contains("ctrl_interface=do-not-touch"));
        assert!(merged.contains("mesh_fwding=1"));
        assert_eq!(merged.matches("ctrl_interface=").count(), 2);
        assert_eq!(merge_supplicant_config(""), DEFAULT_CONFIG);
        assert_eq!(merge_supplicant_config(DEFAULT_CONFIG), DEFAULT_CONFIG);
    }

    #[test]
    fn dhcp_hook_points_at_this_binary_not_at_udhcpc() {
        let script = hook_script();
        assert!(script.starts_with("/proc/"));
        assert!(script.ends_with("/exe"));
        assert_ne!(script, "/proc/self/exe");
    }
}
