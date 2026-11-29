//! Native `wpa_supplicant` control client.
//!
//! Talks to the control datagram socket with `std::os::unix::net::UnixDatagram`.
//! No `wpa_cli`, no shell pipelines and no fixed sleeps are used to wait for
//! scan/association events.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::netlink;

pub const IFACE: &str = "wlan0";
pub const SOCKET_DIR: &str = "/tmp/wifi/sockets";
pub const SYSTEM_SOCKET_DIR: &str = "/var/run/wpa_supplicant";
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
const SOCKET_START_TIMEOUT: Duration = Duration::from_secs(4);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const DEFAULT_CONFIG: &str = "ctrl_interface=/tmp/wifi/sockets\nupdate_config=1\n";
static CLIENT_SEQ: AtomicU32 = AtomicU32::new(0);
static DHCP_PID: Mutex<Option<u32>> = Mutex::new(None);

/// Minimal synchronous client for one `wpa_ctrl` datagram connection.
pub struct WpaCtrl {
    socket: UnixDatagram,
    attached: bool,
}

impl WpaCtrl {
    /// Open the first available control socket for `wlan0`.
    pub fn open() -> io::Result<Self> {
        let mut last_error = None;
        for path in socket_paths() {
            match Self::connect_socket(&path) {
                Ok(socket) => {
                    return Ok(Self {
                        socket,
                        attached: false,
                    });
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| io::Error::other("no wpa_supplicant control socket")))
    }

    fn connect_socket(server: &Path) -> io::Result<UnixDatagram> {
        // Linux abstract addresses need no filesystem cleanup and are unique
        // even when several Start-UI processes run in a test session.
        let name = format!(
            "\0start-ui-wpa-{}-{}",
            std::process::id(),
            CLIENT_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let local = Path::new(std::ffi::OsStr::from_bytes(name.as_bytes()));
        let socket = UnixDatagram::bind(local)?;
        socket.connect(server)?;
        socket.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
        socket.set_write_timeout(Some(RESPONSE_TIMEOUT))?;
        Ok(socket)
    }

    /// Raw request/response exchange. Event datagrams are skipped so a command
    /// reply is never mistaken for an unsolicited `CTRL-EVENT-*`.
    pub fn request(&self, command: &str) -> io::Result<String> {
        self.socket.send(command.as_bytes())?;
        let mut buffer = [0_u8; 16 * 1024];
        loop {
            let len = self.socket.recv(&mut buffer)?;
            let text = String::from_utf8_lossy(&buffer[..len]).into_owned();
            if text.starts_with('<') && text.contains("CTRL-EVENT-") {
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

    /// Wait until `marker` appears in an event. Returns `false` only on a clean
    /// timeout; read deadlines are recomputed from a single `Instant`.
    pub fn wait_event(&self, marker: &str, timeout: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + timeout;
        let mut buffer = [0_u8; 16 * 1024];
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(false);
            };
            self.socket
                .set_read_timeout(Some(remaining.max(Duration::from_millis(1))))?;
            match self.socket.recv(&mut buffer) {
                Ok(len) => {
                    let text = String::from_utf8_lossy(&buffer[..len]);
                    if text.contains(marker) {
                        return Ok(true);
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Parse `STATUS` into a key/value map.
    pub fn status(&self) -> io::Result<Status> {
        Ok(parse_status(&self.request("STATUS")?))
    }

    /// Trigger a scan and wait for the kernel/driver completion event.
    pub fn scan(&mut self, timeout: Duration) -> io::Result<Vec<ScanResult>> {
        self.attach()?;
        let reply = self.request("SCAN")?;
        let first = reply.lines().next().unwrap_or("").trim();
        // `FAIL-BUSY` means a scan is already running; its event is still
        // expected, so it must not abort the wait.
        if first.starts_with("FAIL") && !first.contains("BUSY") {
            return Err(io::Error::other(format!("SCAN failed: {first}")));
        }
        let _ = self.wait_event("CTRL-EVENT-SCAN-RESULTS", timeout)?;
        Ok(parse_scan_results(&self.request("SCAN_RESULTS")?))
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
    /// credentials on the SD card untouched.
    pub fn connect(ssid: &str, psk: Option<&str>, timeout: Duration) -> io::Result<bool> {
        let mut ctrl = Self::open()?;
        ctrl.attach()?;
        let outcome = (|| {
            let networks = parse_networks(&ctrl.request("LIST_NETWORKS")?);
            for network in networks.iter().filter(|n| n.ssid == ssid) {
                ctrl.command(&format!("REMOVE_NETWORK {}", network.id))?;
            }
            let id = ctrl.add_network()?;
            ctrl.set_network(id, "ssid", &quote_wpa_value(ssid))?;
            match psk {
                Some(password) => {
                    ctrl.set_network(id, "psk", &quote_wpa_value(password))?;
                }
                None => ctrl.set_network(id, "key_mgmt", "NONE")?,
            }
            ctrl.command(&format!("ENABLE_NETWORK {id}"))?;
            ctrl.command(&format!("SELECT_NETWORK {id}"))?;
            ctrl.command("SAVE_CONFIG")?;
            ctrl.wait_event("CTRL-EVENT-CONNECTED", timeout)
        })();
        ctrl.detach();
        outcome
    }

    pub fn forget(ssid: &str) -> io::Result<()> {
        let ctrl = Self::open()?;
        let networks = parse_networks(&ctrl.request("LIST_NETWORKS")?);
        for network in networks.iter().filter(|n| n.ssid == ssid) {
            ctrl.command(&format!("REMOVE_NETWORK {}", network.id))?;
        }
        ctrl.command("SAVE_CONFIG")?;
        ctrl.disconnect()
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

/// Start `wpa_supplicant` directly when no control socket is responding.
/// `wifi_init.sh` is never invoked.
pub fn ensure_supplicant(config: &Path) -> io::Result<()> {
    if control_socket_available() {
        return Ok(());
    }
    fs::create_dir_all(SOCKET_DIR)?;
    if !config.is_file() {
        if let Some(parent) = config.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(config, DEFAULT_CONFIG)?;
    }
    if !supplicant_running() {
        let status = Command::new("wpa_supplicant")
            .args(["-B", "-i", IFACE, "-c"])
            .arg(config)
            .args(["-p", SOCKET_DIR])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "wpa_supplicant exited with {status}"
            )));
        }
    }
    if wait_until(
        control_socket_available,
        SOCKET_START_TIMEOUT,
        POLL_INTERVAL,
    ) {
        Ok(())
    } else {
        Err(io::Error::other(
            "wpa_supplicant control socket did not appear",
        ))
    }
}

fn control_socket_available() -> bool {
    WpaCtrl::open().is_ok()
}

/// Ask the daemon to exit through its control socket; only if it ignores the
/// request do we signal the exact PIDs found in `/proc`. No `killall`.
pub fn terminate_supplicant() -> io::Result<()> {
    if let Ok(ctrl) = WpaCtrl::open() {
        let _ = ctrl.request("TERMINATE");
    }
    if !wait_until(
        || !supplicant_running(),
        Duration::from_secs(1),
        POLL_INTERVAL,
    ) {
        for pid in supplicant_pids() {
            // SAFETY: `pid` came from /proc and is only used as a signal target.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }
    Ok(())
}

fn supplicant_running() -> bool {
    !supplicant_pids().is_empty()
}

fn supplicant_pids() -> Vec<u32> {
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
        let args: Vec<&[u8]> = bytes
            .split(|b| *b == 0)
            .filter(|arg| !arg.is_empty())
            .collect();
        let is_supplicant = args.iter().any(|arg| {
            let arg = String::from_utf8_lossy(arg);
            arg.contains("wpa_supplicant")
        });
        let targets_iface = args
            .iter()
            .any(|arg| String::from_utf8_lossy(arg).contains(IFACE));
        if is_supplicant && targets_iface {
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

/// Obtain a lease with BusyBox `udhcpc` only when Wi-Fi is actually enabled.
/// The exact child PID is tracked so it can be stopped without `killall`.
pub fn start_dhcp() -> io::Result<()> {
    let mut guard = DHCP_PID
        .lock()
        .map_err(|_| io::Error::other("DHCP lock poisoned"))?;
    if guard.is_some_and(dhcp_alive) {
        return Ok(());
    }
    let child = Command::new("udhcpc")
        .args(["-i", IFACE, "-n", "-q"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    *guard = Some(child.id());
    Ok(())
}

pub fn stop_dhcp() {
    let Ok(mut guard) = DHCP_PID.lock() else {
        return;
    };
    if let Some(pid) = *guard {
        // SAFETY: `pid` was recorded from our own child process.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        let _ = wait_until(|| !dhcp_alive(pid), Duration::from_secs(1), POLL_INTERVAL);
        *guard = None;
    }
}

fn dhcp_alive(pid: u32) -> bool {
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
}
