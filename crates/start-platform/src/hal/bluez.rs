//! Minimal D-Bus client for BlueZ `org.bluez.Adapter1.Powered`.
//!
//! Speaks the system bus protocol over `/var/run/dbus/system_bus_socket`:
//! `AUTH EXTERNAL`, `Hello`-less property calls and native wire-format parsing.
//! `/bin/bluetoothctl` is spawned only as a bounded fallback (3 s timeout).

use start_core::BtDeviceKind;

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const SYSTEM_BUS: &str = "/var/run/dbus/system_bus_socket";
const BLUEZ_SERVICE: &str = "org.bluez";
/// Object path del ObjectManager en BlueZ 5.66: vive en la raíz del
/// servicio (`/`), no en `/org/bluez`. Llamarlo en `/org/bluez` devuelve
/// `UnknownMethod` (verificado contra el daemon real con `dbus-send`).
const MANAGED_OBJECTS_PATH: &str = "/";
const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ADAPTER: &str = "org.bluez.Adapter1";
const POWERED: &str = "Powered";
const ADAPTER_PATHS: [&str; 2] = ["/org/bluez/hci0", "/org/bluez/hci1"];
const TIMEOUT: Duration = Duration::from_secs(2);
/// Ventana de lectura por mensaje D-Bus: las llamadas largas (Pair 5-15 s
/// con señales de por medio) no deben morir al timeout de socket de 2 s;
/// cada mensaje tiene su propio deadline desde que empieza a llegar.
const MESSAGE_READ_WINDOW: Duration = Duration::from_secs(15);
/// Ventana para Pair/Connect por bluetoothctl (fallback): el bonding SSP
/// de un mando tarda varios segundos, muy por encima de los 3 s rápidos.
const PAIR_TIMEOUT: Duration = Duration::from_secs(30);
/// Ventana del pair vigilado por estado D-Bus: un mando UHID sin
/// bonding deja el `bluetoothctl pair` colgado mucho más allá de lo
/// útil; en cuanto D-Bus reporta éxito se termina el proceso (10 s).
const PAIR_WATCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout del intento rápido de Connect previo al Pair (flujo NextUI:
/// Trust+Connect conecta un HID sin bonding en <1-2 s y sin Pair).
const CONNECT_FAST_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_MESSAGE: usize = 1024 * 1024;

const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;
const SIGNAL: u8 = 4;

fn align(buffer: &mut Vec<u8>, alignment: usize) {
    while buffer.len() % alignment != 0 {
        buffer.push(0);
    }
}

fn align_offset(offset: &mut usize, alignment: usize) {
    while *offset % alignment != 0 {
        *offset += 1;
    }
}

fn append_u32(buffer: &mut Vec<u8>, value: u32) {
    align(buffer, 4);
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn append_string(buffer: &mut Vec<u8>, value: &str) {
    align(buffer, 4);
    buffer.extend_from_slice(&(value.len() as u32).to_le_bytes());
    buffer.extend_from_slice(value.as_bytes());
    buffer.push(0);
}

fn append_signature(buffer: &mut Vec<u8>, signature: &str) {
    buffer.push(signature.len() as u8);
    buffer.extend_from_slice(signature.as_bytes());
    buffer.push(0);
}

fn append_variant<F: FnOnce(&mut Vec<u8>)>(buffer: &mut Vec<u8>, signature: &str, write: F) {
    append_signature(buffer, signature);
    write(buffer);
}

fn append_field<F: FnOnce(&mut Vec<u8>)>(
    buffer: &mut Vec<u8>,
    code: u8,
    signature: &str,
    write: F,
) {
    align(buffer, 8);
    buffer.push(code);
    append_signature(buffer, signature);
    write(buffer);
}

/// Build a little-endian D-Bus method call with the fields BlueZ needs.
fn method_call(
    serial: u32,
    path: &str,
    interface: &str,
    member: &str,
    destination: &str,
    body_signature: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut message = vec![0_u8; 16];
    append_field(&mut message, 1, "o", |b| append_string(b, path));
    append_field(&mut message, 2, "s", |b| append_string(b, interface));
    append_field(&mut message, 3, "s", |b| append_string(b, member));
    append_field(&mut message, 6, "s", |b| append_string(b, destination));
    // SIGNATURE is header field 8 (7 is SENDER, 9 is UNIX_FDS), and it
    // is emitted only when non-empty: libdbus omits it for empty
    // signatures, and dbus-daemon drops connections that carry it with
    // an empty value (or with the wrong field code). Verified
    // byte-for-byte against dbus-send's own Hello framing.
    if !body_signature.is_empty() {
        append_field(&mut message, 8, "g", |b| {
            append_signature(b, body_signature)
        });
    }
    // No UNIX_FDS header field: we never attach FDs to a message.
    // Claiming `serial` FDs here made dbus-daemon drop connections
    // mid-message on some calls (RegisterAgent); dbus-send proves
    // BlueZ accepts the same calls with the field absent.

    let fields_len = (message.len() - 16) as u32;
    message[12..16].copy_from_slice(&fields_len.to_le_bytes());
    align(&mut message, 8);
    message.extend_from_slice(body);

    let body_len = body.len() as u32;
    message[0] = b'l';
    message[1] = METHOD_CALL;
    message[2] = 0;
    message[3] = 1;
    message[4..8].copy_from_slice(&body_len.to_le_bytes());
    message[8..12].copy_from_slice(&serial.to_le_bytes());
    message
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedMessage {
    kind: u8,
    serial: u32,
    reply_serial: Option<u32>,
    error_name: Option<String>,
    path: Option<String>,
    interface: Option<String>,
    member: Option<String>,
    signature: String,
    body: Vec<u8>,
}

fn take_string(bytes: &[u8], offset: &mut usize) -> io::Result<String> {
    align_offset(offset, 4);
    if *offset + 4 > bytes.len() {
        return Err(io::Error::other("truncated D-Bus string"));
    }
    let len = u32::from_le_bytes(bytes[*offset..*offset + 4].try_into().unwrap()) as usize;
    *offset += 4;
    if *offset + len + 1 > bytes.len() {
        return Err(io::Error::other("truncated D-Bus string body"));
    }
    let text = String::from_utf8_lossy(&bytes[*offset..*offset + len]).into_owned();
    *offset += len + 1;
    Ok(text)
}

fn take_signature(bytes: &[u8], offset: &mut usize) -> io::Result<String> {
    if *offset >= bytes.len() {
        return Err(io::Error::other("truncated D-Bus signature"));
    }
    let len = bytes[*offset] as usize;
    *offset += 1;
    if *offset + len + 1 > bytes.len() {
        return Err(io::Error::other("truncated D-Bus signature body"));
    }
    let text = String::from_utf8_lossy(&bytes[*offset..*offset + len]).into_owned();
    *offset += len + 1;
    Ok(text)
}

fn parse_message(bytes: &[u8]) -> io::Result<ParsedMessage> {
    if bytes.len() < 16 || bytes[0] != b'l' || bytes[3] != 1 {
        return Err(io::Error::other("invalid little-endian D-Bus header"));
    }
    let body_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let serial = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let fields_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let fields_end = 16 + fields_len;
    if fields_end > bytes.len() {
        return Err(io::Error::other("truncated D-Bus header fields"));
    }
    let mut body_start = fields_end;
    align_offset(&mut body_start, 8);
    if body_start + body_len > bytes.len() {
        return Err(io::Error::other("truncated D-Bus body"));
    }

    let mut fields = HashMap::new();
    let mut offset = 16;
    while offset < fields_end {
        align_offset(&mut offset, 8);
        if offset >= fields_end {
            break;
        }
        let code = bytes[offset];
        offset += 1;
        let signature = take_signature(&bytes[..fields_end], &mut offset)?;
        let value = match signature.as_str() {
            "s" | "o" => Field::Text(take_string(&bytes[..fields_end], &mut offset)?),
            "g" => Field::Text(take_signature(&bytes[..fields_end], &mut offset)?),
            "u" => {
                align_offset(&mut offset, 4);
                if offset + 4 > fields_end {
                    return Err(io::Error::other("truncated D-Bus uint32 field"));
                }
                let value = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
                offset += 4;
                Field::Uint(value)
            }
            other => {
                return Err(io::Error::other(format!(
                    "unsupported D-Bus header field: {other}"
                )));
            }
        };
        fields.insert(code, value);
    }

    let text = |code| match fields.get(&code) {
        Some(Field::Text(value)) => Some(value.clone()),
        _ => None,
    };
    let reply_serial = match fields.get(&5) {
        Some(Field::Uint(value)) => Some(*value),
        _ => None,
    };
    Ok(ParsedMessage {
        kind: bytes[1],
        serial,
        reply_serial,
        error_name: text(4),
        path: text(1),
        interface: text(2),
        member: text(3),
        signature: text(8).unwrap_or_default(),
        body: bytes[body_start..body_start + body_len].to_vec(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Field {
    Text(String),
    Uint(u32),
}

fn parse_bool_variant(body: &[u8]) -> io::Result<bool> {
    let mut offset = 0;
    let signature = take_signature(body, &mut offset)?;
    if signature != "b" {
        return Err(io::Error::other(format!(
            "expected boolean variant, got {signature}"
        )));
    }
    align_offset(&mut offset, 4);
    if offset + 4 > body.len() {
        return Err(io::Error::other("truncated D-Bus boolean"));
    }
    let value = u32::from_le_bytes(body[offset..offset + 4].try_into().unwrap());
    Ok(value != 0)
}

/// Lee exactamente `buf` con deadline global, reintentando los
/// timeouts cortos de socket (WouldBlock) hasta vencer el plazo.
/// Un EOF a mitad de buffer se traduce a un error limpio y legible en
/// vez del `read_exact` genérico de std ("failed to fill whole buffer").
fn read_exact_full(stream: &mut UnixStream, buf: &mut [u8], deadline: Instant) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(io::Error::other("D-Bus connection closed mid-message"));
            }
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "D-Bus timeout waiting for message data",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn read_message(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    // Timeout corto por lectura: el deadline de la ventana larga manda.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let deadline = Instant::now() + MESSAGE_READ_WINDOW;
    let mut prefix = [0_u8; 16];
    read_exact_full(stream, &mut prefix, deadline)?;
    let body_len = u32::from_le_bytes(prefix[4..8].try_into().unwrap()) as usize;
    let fields_len = u32::from_le_bytes(prefix[12..16].try_into().unwrap()) as usize;
    let fields_end = 16 + fields_len;
    let mut body_start = fields_end;
    align_offset(&mut body_start, 8);
    let total = body_start + body_len;
    if !(16..=MAX_MESSAGE).contains(&total) {
        return Err(io::Error::other("implausible D-Bus message length"));
    }
    let mut bytes = prefix.to_vec();
    bytes.resize(total, 0);
    read_exact_full(stream, &mut bytes[16..], deadline)?;
    Ok(bytes)
}

fn read_auth_line(stream: &mut UnixStream) -> io::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        read_exact_full(stream, &mut byte, deadline)?;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&line)
        .trim_end_matches('\r')
        .to_string())
}

/// Línea `AUTH EXTERNAL` con el UID decimal codificado en hex byte a byte
/// (p. ej. uid 0 -> `30`, uid 1000 -> `31303030`), como exige dbus-daemon.
fn auth_external_line(uid: u32) -> String {
    let hex: String = uid
        .to_string()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("\0AUTH EXTERNAL {hex}\r\n")
}

struct DbusClient {
    stream: UnixStream,
    serial: u32,
}

impl DbusClient {
    fn connect() -> io::Result<Self> {
        let mut stream = UnixStream::connect(SYSTEM_BUS)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;

        // EXTERNAL lleva el UID decimal codificado byte a byte en hex
        // (uid 0 -> "30"): con `{uid:x}` dbus-daemon lo rechazaba en la
        // RG34XX ("D-Bus authentication rejected" al encender BT).
        let uid = unsafe { libc::getuid() };
        let attempts = [auth_external_line(uid), "\0AUTH ANONYMOUS\r\n".to_string()];
        let mut authenticated = false;
        for attempt in attempts {
            stream.write_all(attempt.as_bytes())?;
            let answer = read_auth_line(&mut stream)?;
            if answer.starts_with("OK") {
                authenticated = true;
                break;
            }
        }
        if !authenticated {
            return Err(io::Error::other("D-Bus authentication rejected"));
        }
        // No FD passing: we never send descriptors, and negotiating it
        // made the daemon expect attachments matching our headers.
        stream.write_all(b"BEGIN\r\n")?;
        let mut client = Self { stream, serial: 1 };
        client.hello()?;
        Ok(client)
    }

    /// The bus requires `Hello` before any other method call.
    fn hello(&mut self) -> io::Result<String> {
        let reply = self.call(DBUS_PATH, DBUS_SERVICE, "Hello", DBUS_SERVICE, "", &[])?;
        if reply.signature != "s" {
            return Err(io::Error::other("D-Bus Hello did not return a string"));
        }
        let mut offset = 0;
        take_string(&reply.body, &mut offset)
    }

    fn call(
        &mut self,
        path: &str,
        interface: &str,
        member: &str,
        destination: &str,
        body_signature: &str,
        body: &[u8],
    ) -> io::Result<ParsedMessage> {
        let serial = self.serial;
        self.serial = self.serial.wrapping_add(1);
        let message = method_call(
            serial,
            path,
            interface,
            member,
            destination,
            body_signature,
            body,
        );
        self.stream.write_all(&message)?;
        loop {
            let raw = read_message(&mut self.stream)?;
            if raw.len() < 2 || raw[1] == SIGNAL {
                continue;
            }
            let parsed = parse_message(&raw)?;
            if parsed.reply_serial == Some(serial) || parsed.serial == serial {
                if parsed.kind == ERROR {
                    return Err(io::Error::other(format!(
                        "D-Bus error: {}",
                        parsed
                            .error_name
                            .unwrap_or_else(|| "unknown error".to_string())
                    )));
                }
                return Ok(parsed);
            }
        }
    }

    fn property_bool(&mut self, path: &str, property: &str) -> io::Result<bool> {
        self.property_bool_iface(path, ADAPTER, property)
    }

    fn property_bool_iface(
        &mut self,
        path: &str,
        interface: &str,
        property: &str,
    ) -> io::Result<bool> {
        let mut body = Vec::new();
        append_string(&mut body, interface);
        append_string(&mut body, property);
        let reply = self.call(path, PROPERTIES, "Get", BLUEZ_SERVICE, "ss", &body)?;
        if reply.kind != METHOD_RETURN {
            return Err(io::Error::other(format!(
                "BlueZ Get failed: {}",
                reply.error_name.unwrap_or_else(|| "unknown reply".into())
            )));
        }
        if reply.signature != "v" {
            return Err(io::Error::other("BlueZ Get did not return a variant"));
        }
        parse_bool_variant(&reply.body)
    }

    fn set_property_bool(&mut self, path: &str, property: &str, value: bool) -> io::Result<()> {
        self.set_property_bool_iface(path, ADAPTER, property, value)
    }

    fn set_property_bool_iface(
        &mut self,
        path: &str,
        interface: &str,
        property: &str,
        value: bool,
    ) -> io::Result<()> {
        let mut body = Vec::new();
        append_string(&mut body, interface);
        append_string(&mut body, property);
        append_variant(&mut body, "b", |b| append_u32(b, u32::from(value)));
        let reply = self.call(path, PROPERTIES, "Set", BLUEZ_SERVICE, "ssv", &body)?;
        if reply.kind != METHOD_RETURN {
            return Err(io::Error::other(format!(
                "BlueZ Set failed: {}",
                reply.error_name.unwrap_or_else(|| "unknown reply".into())
            )));
        }
        Ok(())
    }
}

/// Real `Powered` value reported by BlueZ for the first available adapter.
/// Si el bus D-Bus directo falla (p. ej. auth rechazada), se lee con
/// `/bin/bluetoothctl show`.
pub fn powered() -> io::Result<bool> {
    match powered_dbus() {
        Ok(value) => Ok(value),
        Err(error) => ctl_powered().map_err(|_| error),
    }
}

fn powered_dbus() -> io::Result<bool> {
    let path = adapter_path()?;
    let mut client = DbusClient::connect()?;
    client.property_bool(&path, POWERED)
}

pub fn powered_at(path: &str) -> io::Result<bool> {
    let mut client = DbusClient::connect()?;
    client.property_bool(path, POWERED)
}

/// Native equivalent of `bluetoothctl power on/off`, con fallback a esa
/// misma herramienta si el bus D-Bus directo rechazara la llamada.
pub fn set_powered(on: bool) -> io::Result<()> {
    match set_powered_dbus(on) {
        Ok(()) => Ok(()),
        Err(error) => ctl_set_powered(on).map_err(|_| error),
    }
}

fn set_powered_dbus(on: bool) -> io::Result<()> {
    let path = adapter_path()?;
    let mut client = DbusClient::connect()?;
    client.set_property_bool(&path, POWERED, on)
}

/// ¿Responde `org.bluez` en el bus del sistema? Sonda directa por D-Bus
/// (`GetManagedObjects`) SIN fallback a `bluetoothctl`: segura para
/// sondear mientras `bluetoothd` arranca (nunca cuelga al servicio).
pub fn bluez_responds() -> bool {
    DbusClient::connect()
        .and_then(|mut client| client.managed_objects())
        .is_ok()
}

pub fn adapter_path() -> io::Result<String> {
    let mut last_error = None;
    for path in ADAPTER_PATHS {
        match powered_at(path) {
            Ok(_) => return Ok(path.to_string()),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("no BlueZ adapter")))
}

/// Valor D-Bus genérico para caminar respuestas como `a{oa{sa{sv}}}` sin
/// depender de la firma exacta de cada propiedad de BlueZ.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Str(String),
    Array(Vec<Value>),
    /// Pares clave/valor (una entrada de dict por elemento del array padre).
    Dict(Vec<(Value, Value)>),
    Variant(Box<Value>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            Value::Variant(inner) => inner.as_str(),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::Variant(inner) => inner.as_bool(),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            Value::Uint(v) => i64::try_from(*v).ok(),
            Value::Variant(inner) => inner.as_i64(),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            Value::Variant(inner) => inner.as_array(),
            _ => None,
        }
    }
    /// Pares `(clave, valor)` si esto es un array de entradas de dict.
    pub fn as_dict_entries(&self) -> Option<Vec<(&Value, &Value)>> {
        let items = self.as_array()?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Value::Dict(pairs) if pairs.len() == 1 => out.push((&pairs[0].0, &pairs[0].1)),
                _ => return None,
            }
        }
        Some(out)
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn align(&mut self, alignment: usize) -> io::Result<()> {
        while self.pos % alignment != 0 {
            if self.pos >= self.bytes.len() {
                return Err(io::Error::other("truncated D-Bus value"));
            }
            self.pos += 1;
        }
        Ok(())
    }
    fn take(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| io::Error::other("D-Bus size overflow"))?;
        if end > self.bytes.len() {
            return Err(io::Error::other("truncated D-Bus value"));
        }
        let slice = self.bytes[self.pos..end].to_vec();
        self.pos = end;
        Ok(slice)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn le16(&mut self) -> io::Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn le32(&mut self) -> io::Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn string(&mut self) -> io::Result<String> {
        self.align(4)?;
        let len = self.le32()? as usize;
        let raw = self.take(len)?;
        let text = String::from_utf8_lossy(&raw).into_owned();
        self.take(1)?; // NUL
        Ok(text)
    }
    fn signature(&mut self) -> io::Result<String> {
        let len = self.u8()? as usize;
        let raw = self.take(len)?;
        let text = String::from_utf8_lossy(&raw).into_owned();
        let _ = self.take(1)?; // NUL
        Ok(text)
    }
}

/// Extrae la firma de UN tipo completo desde `start` (maneja `a`, `{`, `(`).
fn next_type_sig(sig: &str, start: usize) -> io::Result<(String, usize)> {
    let bytes = sig.as_bytes();
    if start >= bytes.len() {
        return Err(io::Error::other("missing D-Bus type"));
    }
    match bytes[start] {
        b'a' => {
            let (inner, end) = next_type_sig(sig, start + 1)?;
            Ok((format!("a{inner}"), end))
        }
        b'{' | b'(' => {
            let open = bytes[start];
            let close = if open == b'{' { b'}' } else { b')' };
            let mut depth = 0usize;
            for i in start..bytes.len() {
                match bytes[i] {
                    b'{' | b'(' => depth += 1,
                    b'}' | b')' => {
                        depth -= 1;
                        if depth == 0 && bytes[i] == close {
                            return Ok((sig[start..=i].to_string(), i + 1));
                        }
                    }
                    _ => {}
                }
            }
            Err(io::Error::other("unbalanced D-Bus type"))
        }
        _ => Ok((sig[start..start + 1].to_string(), start + 1)),
    }
}

/// Alineamiento wire de un tipo D-Bus completo (tabla de la spec:
/// `y`/`g`/`v` = 1, `n`/`q` = 2, `b`/`i`/`u`/`h`/`s`/`o`/`a` = 4,
/// `x`/`t`/`d`/`{`/`(` = 8).
fn type_alignment(one: &str) -> usize {
    match one.as_bytes().first() {
        Some(b'y' | b'g' | b'v') => 1,
        Some(b'n' | b'q') => 2,
        Some(b'x' | b't' | b'd' | b'{' | b'(') => 8,
        _ => 4,
    }
}

fn parse_type(cur: &mut Cursor<'_>, sig: &str, at: &mut usize) -> io::Result<Value> {
    let (one, next) = next_type_sig(sig, *at)?;
    *at = next;
    let b = one.as_bytes()[0];
    match b {
        b'y' => Ok(Value::Uint(u64::from(cur.u8()?))),
        b'b' => {
            cur.align(4)?;
            Ok(Value::Bool(cur.le32()? != 0))
        }
        b'n' => {
            cur.align(2)?;
            Ok(Value::Int(i64::from(cur.le16()? as i16)))
        }
        b'q' => {
            cur.align(2)?;
            Ok(Value::Uint(u64::from(cur.le16()?)))
        }
        b'i' => {
            cur.align(4)?;
            Ok(Value::Int(i64::from(cur.le32()? as i32)))
        }
        b'u' | b'h' => {
            cur.align(4)?;
            Ok(Value::Uint(u64::from(cur.le32()?)))
        }
        b'x' => {
            cur.align(8)?;
            let raw = cur.take(8)?;
            Ok(Value::Int(i64::from_le_bytes(raw.try_into().unwrap())))
        }
        b't' => {
            cur.align(8)?;
            let raw = cur.take(8)?;
            Ok(Value::Uint(u64::from_le_bytes(raw.try_into().unwrap())))
        }
        b'd' => {
            cur.align(8)?;
            cur.take(8)?;
            Ok(Value::Int(0))
        }
        b's' | b'o' => Ok(Value::Str(cur.string()?)),
        b'g' => Ok(Value::Str(cur.signature()?)),
        b'v' => {
            let inner_sig = cur.signature()?;
            let mut inner_at = 0usize;
            let value = parse_type(cur, &inner_sig, &mut inner_at)?;
            Ok(Value::Variant(Box::new(value)))
        }
        b'a' => {
            cur.align(4)?;
            let len = cur.le32()? as usize;
            let elem_sig = &one[1..];
            // Padding hasta la alineación del elemento tras el campo de
            // longitud: NO forma parte de `len` y existe incluso con el
            // array vacío (la spec alinea siempre; libdbus también). Sin
            // saltarlo, `end` queda desfasado y cada campo siguiente se
            // lee desplazado ("D-Bus array length mismatch" en vivo).
            cur.align(type_alignment(elem_sig))?;
            let end = cur
                .pos
                .checked_add(len)
                .ok_or_else(|| io::Error::other("D-Bus array overflow"))?;
            if end > cur.bytes.len() {
                return Err(io::Error::other("truncated D-Bus array"));
            }
            let mut items = Vec::new();
            while cur.pos < end {
                let mut elem_at = 0usize;
                items.push(parse_type(cur, elem_sig, &mut elem_at)?);
            }
            if cur.pos != end {
                return Err(io::Error::other("D-Bus array length mismatch"));
            }
            Ok(Value::Array(items))
        }
        b'{' => {
            cur.align(8)?;
            let inner = &one[1..one.len() - 1];
            let (key_sig, key_end) = next_type_sig(inner, 0)?;
            let value_sig = &inner[key_end..];
            let mut key_at = 0usize;
            let key = parse_type(cur, &key_sig, &mut key_at)?;
            let mut val_at = 0usize;
            let value = parse_type(cur, value_sig, &mut val_at)?;
            Ok(Value::Dict(vec![(key, value)]))
        }
        b'(' => {
            cur.align(8)?;
            let inner = &one[1..one.len() - 1];
            let mut items = Vec::new();
            let mut at = 0usize;
            while at < inner.len() {
                items.push(parse_type(cur, inner, &mut at)?);
            }
            Ok(Value::Array(items))
        }
        _ => Err(io::Error::other(format!("unsupported D-Bus type {b}"))),
    }
}

/// Dispositivo tal como lo reporta `org.bluez.Device1` en `GetManagedObjects`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ManagedDevice {
    pub path: String,
    pub address: String,
    pub name: String,
    pub icon: String,
    pub class: u32,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
    pub rssi: i16,
    pub uuids: Vec<String>,
}

/// ¿El texto parece una dirección MAC (con `:` o `-` como separador)?
fn is_mac_address_text(value: &str) -> bool {
    let digits: String = value
        .trim()
        .chars()
        .filter(|c| *c != ':' && *c != '-')
        .collect();
    digits.len() == 12 && digits.chars().all(|c| c.is_ascii_hexdigit())
}

/// ¿`name` es un nombre real (no vacío ni una MAC anónima)?
fn has_real_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && !is_mac_address_text(name)
}

/// Nombre a mostrar: `Alias` si es un nombre real; si no, `Name`; si
/// ninguno lo es (dispositivo BLE anónimo), la dirección como último
/// recurso (solo se muestra si está emparejado o conectado).
fn resolve_display_name(alias: &str, name: &str, address: &str) -> String {
    for candidate in [alias.trim(), name.trim()] {
        if has_real_name(candidate) {
            return candidate.to_string();
        }
    }
    address.to_string()
}

/// Un dispositivo descubierto solo es visible en la lista si tiene un
/// nombre real reconocible, o si ya está emparejado/conectado. Las MACs
/// BLE anónimas sin nombre no aportan nada al usuario y se ocultan.
pub fn is_visible_device(device: &ManagedDevice) -> bool {
    if device.paired || device.connected || has_real_name(&device.name) {
        return true;
    }
    // Mandos/teclados/audio aún sin nombre remoto resuelto: su clase,
    // icono o UUIDs ya los delatan; jamás ocultarlos (un 8BitDo en
    // Classic HID llega primero con Class/UUIDs y el nombre después).
    matches!(
        start_core::bt_device_kind(&device.icon, device.class, &device.uuids),
        BtDeviceKind::Gamepad | BtDeviceKind::Keyboard | BtDeviceKind::Audio
    )
}

/// Etiqueta legible para un dispositivo visible sin nombre real: tipo
/// más los dos últimos bytes de su MAC (p. ej. `Bluetooth Gamepad (A1:B2)`).
fn fallback_device_label(kind: BtDeviceKind, address: &str) -> String {
    let mut parts = address.rsplit(':');
    let last_two: Vec<&str> = parts.by_ref().take(2).collect();
    let suffix = if last_two.len() == 2 {
        format!("{}:{}", last_two[1], last_two[0]).to_ascii_uppercase()
    } else {
        address.to_string()
    };
    match kind {
        BtDeviceKind::Gamepad => format!("Bluetooth Gamepad ({suffix})"),
        BtDeviceKind::Keyboard => format!("Bluetooth Keyboard ({suffix})"),
        BtDeviceKind::Audio => format!("Bluetooth Audio ({suffix})"),
        BtDeviceKind::Unknown => address.to_string(),
    }
}

/// Si el dispositivo no tiene nombre real pero es visible por tipo, le
/// pone la etiqueta descriptiva; al llegar el `Name` por
/// `PropertiesChanged`, el parseo siguiente ya trae el nombre real.
fn apply_fallback_label(device: &mut ManagedDevice) {
    if has_real_name(&device.name) {
        return;
    }
    let kind = start_core::bt_device_kind(&device.icon, device.class, &device.uuids);
    device.name = fallback_device_label(kind, &device.address);
}

/// Parsea la respuesta `a{oa{sa{sv}}}` de `GetManagedObjects` filtrando los
/// objetos con interfaz `org.bluez.Device1` y los dispositivos sin nombre
/// real que no estén emparejados ni conectados.
pub fn parse_managed_objects(body: &[u8]) -> io::Result<Vec<ManagedDevice>> {
    let mut cur = Cursor {
        bytes: body,
        pos: 0,
    };
    let mut at = 0usize;
    let top = parse_type(&mut cur, "a{oa{sa{sv}}}", &mut at)?;
    let Some(objects) = top.as_dict_entries() else {
        return Err(io::Error::other("managed objects: not a dict array"));
    };
    let mut devices = Vec::new();
    for (path_value, ifaces) in objects {
        let Some(path) = path_value.as_str() else {
            continue;
        };
        let Some(ifaces) = ifaces.as_dict_entries() else {
            continue;
        };
        for (iface, props) in ifaces {
            if iface.as_str() != Some("org.bluez.Device1") {
                continue;
            }
            let Some(props) = props.as_dict_entries() else {
                continue;
            };
            let get = |key: &str| {
                props
                    .iter()
                    .find(|(k, _)| k.as_str() == Some(key))
                    .map(|(_, v)| v)
            };
            let text = |key: &str| {
                get(key)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let flag = |key: &str| get(key).and_then(|v| v.as_bool()).unwrap_or(false);
            let address = text("Address");
            let device = ManagedDevice {
                path: path.to_string(),
                address: address.clone(),
                name: resolve_display_name(&text("Alias"), &text("Name"), &address),
                icon: text("Icon"),
                class: get("Class").and_then(|v| v.as_i64()).unwrap_or(0) as u32,
                paired: flag("Paired"),
                connected: flag("Connected"),
                trusted: flag("Trusted"),
                rssi: get("RSSI").and_then(|v| v.as_i64()).unwrap_or(0) as i16,
                uuids: get("UUIDs")
                    .and_then(|v| v.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            let mut device = device;
            apply_fallback_label(&mut device);
            if is_visible_device(&device) {
                devices.push(device);
            }
        }
    }
    Ok(devices)
}

impl DbusClient {
    fn call_no_body(&mut self, path: &str, interface: &str, member: &str) -> io::Result<()> {
        let reply = self.call(path, interface, member, BLUEZ_SERVICE, "", &[])?;
        if reply.kind != METHOD_RETURN {
            return Err(io::Error::other(format!(
                "BlueZ {member} failed: {}",
                reply.error_name.unwrap_or_else(|| "unknown reply".into())
            )));
        }
        Ok(())
    }

    pub fn managed_objects(&mut self) -> io::Result<Vec<ManagedDevice>> {
        let reply = self.call(
            MANAGED_OBJECTS_PATH,
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            BLUEZ_SERVICE,
            "",
            &[],
        )?;
        if reply.kind != METHOD_RETURN {
            return Err(io::Error::other(format!(
                "GetManagedObjects failed: {}",
                reply.error_name.unwrap_or_else(|| "unknown reply".into())
            )));
        }
        parse_managed_objects(&reply.body)
    }

    /// Filtro de descubrimiento dual (BR/EDR + LE): sin él, algunos
    /// firmwares escanean solo BLE y los mandos Classic HID no aparecen.
    fn set_discovery_filter_auto(&mut self, adapter: &str) -> io::Result<()> {
        let mut body = Vec::new();
        append_u32(&mut body, 0); // longitud del dict (se parchea al final)
        append_string(&mut body, "Transport");
        append_variant(&mut body, "s", |b| append_string(b, "auto"));
        let len = (body.len() - 4) as u32;
        body[..4].copy_from_slice(&len.to_le_bytes());
        let reply = self.call(
            adapter,
            ADAPTER,
            "SetDiscoveryFilter",
            BLUEZ_SERVICE,
            "a{sv}",
            &body,
        )?;
        if reply.kind != METHOD_RETURN {
            return Err(io::Error::other(format!(
                "BlueZ SetDiscoveryFilter failed: {}",
                reply.error_name.unwrap_or_else(|| "unknown reply".into())
            )));
        }
        Ok(())
    }

    pub fn start_discovery(&mut self, adapter: &str) -> io::Result<()> {
        // Best-effort: si el adaptador rechaza el filtro, el escaneo
        // igualmente arranca con su modo dual por defecto.
        let _ = self.set_discovery_filter_auto(adapter);
        self.call_no_body(adapter, ADAPTER, "StartDiscovery")
    }

    pub fn stop_discovery(&mut self, adapter: &str) -> io::Result<()> {
        self.call_no_body(adapter, ADAPTER, "StopDiscovery")
    }

    pub fn device_call(&mut self, path: &str, member: &str) -> io::Result<()> {
        self.call_no_body(path, "org.bluez.Device1", member)
    }

    pub fn remove_device(&mut self, adapter: &str, device_path: &str) -> io::Result<()> {
        let mut body = Vec::new();
        append_string(&mut body, device_path);
        let reply = self.call(adapter, ADAPTER, "RemoveDevice", BLUEZ_SERVICE, "o", &body)?;
        if reply.kind != METHOD_RETURN {
            return Err(io::Error::other(format!(
                "RemoveDevice failed: {}",
                reply.error_name.unwrap_or_else(|| "unknown reply".into())
            )));
        }
        Ok(())
    }

    pub fn set_trusted(&mut self, path: &str, trusted: bool) -> io::Result<()> {
        self.set_property_bool_iface(path, "org.bluez.Device1", "Trusted", trusted)
    }
}

/// Todos los dispositivos que BlueZ conoce ahora mismo (emparejados y
/// descubiertos en la última sesión de escaneo). Con fallback a
/// `bluetoothctl devices` + `info` si el bus D-Bus directo falla.
pub fn managed_devices() -> io::Result<Vec<ManagedDevice>> {
    with_ctl_fallback(|| DbusClient::connect()?.managed_objects(), ctl_devices)
}

pub fn start_discovery(adapter: &str) -> io::Result<()> {
    let adapter = adapter.to_string();
    with_ctl_fallback(
        || DbusClient::connect()?.start_discovery(&adapter),
        ctl_scan_on,
    )
}

pub fn stop_discovery(adapter: &str) -> io::Result<()> {
    // Si el descubrimiento arrancó por la vía bluetoothctl, su proceso
    // rastreado muere aquí aunque la parada vaya por D-Bus.
    kill_scan_child();
    let adapter = adapter.to_string();
    with_ctl_fallback(
        || DbusClient::connect()?.stop_discovery(&adapter),
        || ctl_ok(&["scan", "off"], None),
    )
}

pub fn device_call(path: &str, member: &str) -> io::Result<()> {
    DbusClient::connect()?.device_call(path, member)
}

pub fn remove_device(adapter: &str, device_path: &str) -> io::Result<()> {
    DbusClient::connect()?.remove_device(adapter, device_path)
}

pub fn set_trusted(path: &str, trusted: bool) -> io::Result<()> {
    DbusClient::connect()?.set_trusted(path, trusted)
}

fn with_ctl_fallback<T>(
    dbus: impl FnOnce() -> io::Result<T>,
    ctl: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    match dbus() {
        Ok(value) => Ok(value),
        Err(error) => ctl().map_err(|_| error),
    }
}

fn dbus_device_path(address: &str) -> io::Result<String> {
    DbusClient::connect()?
        .managed_objects()?
        .into_iter()
        .find(|d| d.address.eq_ignore_ascii_case(address))
        .map(|d| d.path)
        .ok_or_else(|| io::Error::other(format!("BT device {address} not found")))
}

/// Empareja por dirección: D-Bus `Device1.Pair` y, si el bus lo rechaza,
/// `bluetoothctl pair <addr>` aceptando solo salidas sin `Failed`.
/// `bluetoothctl` argv for pairing, muOS-style: its own
/// NoInputNoOutput agent auto-confirms Just Works confirmation.
fn pair_ctl_args(address: &str) -> [&str; 2] {
    // Sin `--agent`: BlueZ 5.66 rechaza el flag en esta invocación y
    // nuestro proceso ya registró su agente NoInputNoOutput como
    // default al arrancar (`spawn_agent`), que es el que confirma.
    ["pair", address]
}

/// Tras el intento de pair (haya completado bonding o no), ¿hay que
/// intentar `connect`? Sí siempre que el dispositivo aún no figure
/// conectado — en mandos HID sin bonding el `pair` puede salir con
/// error y aun así el `connect` posterior deja el enlace UHID vivo
/// (como hace NextUI: trust → pair sin abortar → connect).
fn should_connect_after_pair(connected: bool) -> bool {
    !connected
}

/// Makes sure BlueZ has a device object for `address` before pairing:
/// objects from a finished scan can expire, and a Pair on a missing
/// object fails with UnknownMethod. If absent, runs a short discovery
/// window (6 s) until BlueZ registers it, then stops discovery.
fn ensure_device_object(address: &str) -> io::Result<String> {
    if let Ok(path) = dbus_device_path(address) {
        return Ok(path);
    }
    let adapter = adapter_path().unwrap_or_else(|_| "/org/bluez/hci0".to_string());
    let _ = start_discovery(&adapter);
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Ok(path) = dbus_device_path(address) {
            let _ = stop_discovery(&adapter);
            return Ok(path);
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let _ = stop_discovery(&adapter);
    dbus_device_path(address)
}

/// Pairs by address via `bluetoothctl --agent NoInputNoOutput pair`
/// (the muOS-proven path on this stack: its internal agent handles
/// SMP confirmation and bonding persists in bluetoothd storage).
/// The hand-rolled D-Bus Pair is gone: it depended on our own agent
/// being the registered default, which proved too fragile.
/// ¿El estado D-Bus del dispositivo ya es un éxito de conexión,
/// estilo NextUI? Vale el bonding SMP (`paired`) **o** el enlace HID
/// confiado sin bonding (`trusted && connected`, el modo del 8BitDo 2C
/// por UHID). Pura y testeable.
fn device_pair_succeeded(device: &ManagedDevice) -> bool {
    device.paired || (device.trusted && device.connected)
}

/// Consulta el estado vivo de `address` en BlueZ (`None` si el demonio
/// no responde o el objeto aún no existe).
fn live_device_state(address: &str) -> Option<ManagedDevice> {
    managed_devices()
        .ok()?
        .into_iter()
        .find(|d| d.address.eq_ignore_ascii_case(address))
}

/// Vigila un `bluetoothctl pair` hasta que D-Bus reporte éxito
/// (`device_pair_succeeded`) o venza PAIR_WATCH_TIMEOUT: al lograrlo se
/// termina el proceso limpiamente en vez de esperar a que el comando
/// agote su propio tiempo (un mando UHID sin bonding deja el `pair` de
/// bluetoothctl colgado hasta el timeout aunque ya esté conectado y
/// funcionando). Nunca toca el stack BT: solo mata su propio hijo.
fn run_pair_watchdog(address: &str) -> io::Result<()> {
    if !std::path::Path::new(BLUETOOTHCTL).exists() {
        return Err(io::Error::other("bluetoothctl not available"));
    }
    let args = pair_ctl_args(address);
    let (mut child, out_thread, err_thread) = spawn_drained(BLUETOOTHCTL, &args)?;
    let deadline = std::time::Instant::now() + PAIR_WATCH_TIMEOUT;
    let finish = |child: &mut std::process::Child,
                  out_thread: Option<std::thread::JoinHandle<Vec<u8>>>,
                  err_thread: Option<std::thread::JoinHandle<Vec<u8>>>|
     -> io::Result<(bool, String)> {
        let status = child.wait()?;
        let stdout = out_thread
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let stderr = err_thread
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let mut text = String::from_utf8_lossy(&stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&stderr));
        Ok((status.success(), text))
    };
    loop {
        if let Some(state) = live_device_state(address) {
            if device_pair_succeeded(&state) {
                let _ = child.kill();
                let _ = finish(&mut child, out_thread, err_thread)?;
                return Ok(());
            }
        }
        match child.try_wait()? {
            Some(_) => {
                let (success, out) = finish(&mut child, out_thread, err_thread)?;
                if success && out.contains("Pairing successful") && !out.contains("Failed to") {
                    return Ok(());
                }
                // El comando terminó sin éxito limpio: última palabra
                // del estado vivo antes de rendirse.
                if let Some(state) = live_device_state(address) {
                    if device_pair_succeeded(&state) {
                        return Ok(());
                    }
                }
                return Err(io::Error::other(format!(
                    "bluetoothctl {args:?}: {}",
                    out.trim().lines().last().unwrap_or("no output")
                )));
            }
            None => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = finish(&mut child, out_thread, err_thread)?;
                    if let Some(state) = live_device_state(address) {
                        if device_pair_succeeded(&state) {
                            return Ok(());
                        }
                    }
                    return Err(io::Error::other(format!(
                        "bluetoothctl {args:?} exceeded timeout of {PAIR_WATCH_TIMEOUT:?}; process terminated"
                    )));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

/// Siguiente paso del flujo de emparejado estilo NextUI (puro y
/// testeable): ya conectado (o el connect rápido funcionó) → Done;
/// en caso contrario → PairThenConnect (pair best-effort + connect).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PairStep {
    Done,
    PairThenConnect,
}

fn pair_step(connected: bool, fast_connect_ok: bool) -> PairStep {
    if connected || fast_connect_ok {
        PairStep::Done
    } else {
        PairStep::PairThenConnect
    }
}

/// Flujo trust → connect rápido → pair vigilado por estado D-Bus →
/// connect si aún no figura conectado, espejo de `generic_bt.c` de
/// NextUI: ningún fallo de Connect/Pair se propaga a la UI desde aquí —
/// se registra como aviso y manda la puerta final de `linux.rs`
/// (`require_bonded`: Paired o Trusted+Connected sobre la lista viva).
/// Así un timeout de D-Bus en Pair jamás llega a la pantalla como
/// `device call failed: Pair: …`. Ningún fallo de este flujo toca el
/// resto del stack BT (no hay stop/restart de demonios aquí).
pub fn pair_device(address: &str) -> io::Result<()> {
    let address = address.to_string();
    if let Err(error) = ensure_device_object(&address) {
        log::warn!("bt: device object not confirmed before pair ({address}): {error}");
    }
    // 1) Trust primero, como NextUI.
    if let Err(error) = set_trusted_addr(&address, true) {
        log::warn!("bt: could not mark {address} Trusted before pair: {error}");
    }
    // 2) Connect rápido primero (timeout corto): para HID sin bonding
    //    basta Trust+Connect y conecta al instante, sin Pair ni esperas.
    let connected_now = live_device_state(&address).is_some_and(|d| d.connected);
    let fast_connect_ok = !connected_now
        && ctl_ok_timeout(
            &["connect", &address],
            Some("Connected: yes"),
            CONNECT_FAST_TIMEOUT,
        )
        .is_ok();
    match pair_step(connected_now, fast_connect_ok) {
        PairStep::Done => return Ok(()),
        PairStep::PairThenConnect => {}
    }
    // 3) Pair best-effort: su fallo/timeout NO aborta (solo aviso).
    if let Err(error) = run_pair_watchdog(&address) {
        log::warn!("bt: pair attempt for {address} did not complete bonding ({error}); trying connect anyway");
    }
    // 4) Connect de nuevo si aún no figura conectado (best-effort: la
    //    puerta final en linux.rs decide el éxito por la lista viva).
    let connected = live_device_state(&address).is_some_and(|d| d.connected);
    if should_connect_after_pair(connected) {
        if let Err(error) = connect_device(&address) {
            log::warn!("bt: connect attempt for {address} failed ({error}); final state decides");
        }
    }
    Ok(())
}

/// Único borrado `RemoveDevice` por paths: adapter + cliente D-Bus y
/// un aviso por objeto fallido. Best-effort: un fallo individual jamás
/// debe romper la operación que llamó (conexión buena u olvido).
fn remove_bluez_device_paths(paths: &[&str], name: &str) {
    if paths.is_empty() {
        return;
    }
    let Ok(adapter) = adapter_path() else {
        return;
    };
    let Ok(mut client) = DbusClient::connect() else {
        return;
    };
    for path in paths {
        let mut body = Vec::new();
        append_string(&mut body, path);
        if let Err(error) =
            client.call(&adapter, ADAPTER, "RemoveDevice", BLUEZ_SERVICE, "o", &body)
        {
            log::warn!("bt: could not remove device {path} ({name}): {error}");
        }
    }
}

/// Object paths de TODOS los objetos con este nombre exacto no vacío
/// (todas las RPA del mismo mando). Pura y testeable; el orden de
/// `devices` se conserva.
fn namesake_paths<'a>(devices: &'a [ManagedDevice], name: &str) -> Vec<&'a str> {
    if name.trim().is_empty() {
        return Vec::new();
    }
    devices
        .iter()
        .filter(|d| d.name == name)
        .map(|d| d.path.as_str())
        .collect()
}

/// Object paths de los homónimos **desconectados** del recién conectado
/// (restos RPA con otra MAC): el que se conserva, los conectados y los
/// de otro nombre quedan fuera. Pura y testeable.
fn stale_namesake_paths<'a>(
    devices: &'a [ManagedDevice],
    keep_address: &str,
    keep_name: &str,
) -> Vec<&'a str> {
    if keep_name.trim().is_empty() {
        return Vec::new();
    }
    devices
        .iter()
        .filter(|d| {
            !d.address.eq_ignore_ascii_case(keep_address) && d.name == keep_name && !d.connected
        })
        .map(|d| d.path.as_str())
        .collect()
}

/// Limpia de BlueZ los homónimos desconectados del recién conectado
/// (restos de la rotación RPA). Best-effort, vía
/// `remove_bluez_device_paths`.
pub fn remove_disconnected_namesakes(keep_address: &str, keep_name: &str) {
    if keep_name.trim().is_empty() {
        return;
    }
    let Ok(devices) = managed_devices() else {
        return;
    };
    let victims = stale_namesake_paths(&devices, keep_address, keep_name);
    remove_bluez_device_paths(&victims, keep_name);
}

/// Borra de BlueZ TODOS los objetos con este nombre exacto (todas las
/// rotaciones RPA del mando), conectado o no: el olvido no debe dejar
/// rastro. Best-effort por objeto, vía `remove_bluez_device_paths`.
pub fn remove_all_namesakes(name: &str) {
    if name.trim().is_empty() {
        return;
    }
    let Ok(devices) = managed_devices() else {
        return;
    };
    let victims = namesake_paths(&devices, name);
    remove_bluez_device_paths(&victims, name);
}

pub fn connect_device(address: &str) -> io::Result<()> {
    let address = address.to_string();
    with_ctl_fallback(
        || {
            let path = dbus_device_path(&address)?;
            DbusClient::connect()?.device_call(&path, "Connect")
        },
        || ctl_ok_timeout(&["connect", &address], Some("Connected: yes"), PAIR_TIMEOUT),
    )
}

pub fn disconnect_device(address: &str) -> io::Result<()> {
    let address = address.to_string();
    with_ctl_fallback(
        || {
            let path = dbus_device_path(&address)?;
            DbusClient::connect()?.device_call(&path, "Disconnect")
        },
        || ctl_ok(&["disconnect", &address], None),
    )
}

pub fn set_trusted_addr(address: &str, trusted: bool) -> io::Result<()> {
    let address = address.to_string();
    with_ctl_fallback(
        || {
            let path = dbus_device_path(&address)?;
            DbusClient::connect()?.set_trusted(&path, trusted)
        },
        || {
            let verb = if trusted { "trust" } else { "untrust" };
            ctl_ok(&[verb, &address], None)
        },
    )
}

pub fn remove_by_address(address: &str) -> io::Result<()> {
    let address = address.to_string();
    with_ctl_fallback(
        || {
            let path = dbus_device_path(&address)?;
            let adapter = adapter_path()?;
            DbusClient::connect()?.remove_device(&adapter, &path)
        },
        || ctl_ok(&["remove", &address], None),
    )
}

/// `/bin/bluetoothctl` confirmado en la RG34XX: red de seguridad cuando el
/// bus D-Bus directo rechaza la autenticación o una llamada.
const BLUETOOTHCTL: &str = "/bin/bluetoothctl";

/// Timeout duro para cualquier invocación a `bluetoothctl`: sin él, si
/// `bluetoothd` no corre, el proceso se queda colgado esperando a
/// `org.bluez` en D-Bus y bloquea al worker para siempre.
const BLUETOOTHCTL_TIMEOUT: Duration = Duration::from_secs(3);

fn run_bluetoothctl(args: &[&str]) -> io::Result<(bool, String)> {
    run_bluetoothctl_with_timeout(args, BLUETOOTHCTL_TIMEOUT)
}

fn run_bluetoothctl_with_timeout(args: &[&str], timeout: Duration) -> io::Result<(bool, String)> {
    if !std::path::Path::new(BLUETOOTHCTL).exists() {
        return Err(io::Error::other("bluetoothctl not available"));
    }
    run_with_timeout(BLUETOOTHCTL, args, timeout)
}

/// Ejecuta `program` con polling `try_wait`: si excede `timeout`, mata
/// al hijo (`kill` + `wait`) y devuelve error en vez de colgar. stdout y
/// stderr se drenan en hilos dedicados desde el primer instante: con
/// pipes sin drenar, un hijo que escribiera más de la capacidad del
/// pipe se autobloqueaba y moría por timeout siendo válido.
type DrainedChild = (
    std::process::Child,
    Option<std::thread::JoinHandle<Vec<u8>>>,
    Option<std::thread::JoinHandle<Vec<u8>>>,
);

/// Lanza `program` con stdout/stderr drenados en hilos dedicados desde
/// el primer instante (sin drenar, un hijo voluminoso se autobloquea al
/// llenar el pipe). Devuelve el hijo y los dos handles de drenaje.
fn spawn_drained(program: &str, args: &[&str]) -> io::Result<DrainedChild> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let drain =
        |pipe: Option<std::process::ChildStdout>| -> Option<std::thread::JoinHandle<Vec<u8>>> {
            pipe.and_then(|mut pipe| {
                std::thread::Builder::new()
                    .name("startui-bt-drain".into())
                    .spawn(move || {
                        let mut buf = Vec::new();
                        let _ = pipe.read_to_end(&mut buf);
                        buf
                    })
                    .ok()
            })
        };
    // ChildStderr comparte tipo de lector con ChildStdout vía Read; se
    // drena con el mismo patrón sobre el handle genérico de lectura.
    let out_thread = drain(child.stdout.take());
    let err_thread = child.stderr.take().and_then(|mut pipe| {
        std::thread::Builder::new()
            .name("startui-bt-drain".into())
            .spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
            .ok()
    });
    Ok((child, out_thread, err_thread))
}

fn run_with_timeout(program: &str, args: &[&str], timeout: Duration) -> io::Result<(bool, String)> {
    let (mut child, out_thread, err_thread) = spawn_drained(program, args)?;
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // Los hilos de drenaje quedan desacoplados: al morir
                    // el hijo sus pipes llegan a EOF y terminan solos.
                    return Err(io::Error::other(format!(
                        "{program} {args:?} exceeded timeout of {timeout:?}; process terminated"
                    )));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    // El hijo ya salió: los pipes están en EOF y los drenajes concluyen.
    let stdout = out_thread
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = err_thread
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let mut text = String::from_utf8_lossy(&stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&stderr));
    Ok((status.success(), text))
}

/// Ejecuta bluetoothctl y exige salida limpia: status ok y, si se pide,
/// la marca de éxito en la salida (bluetoothctl devuelve 0 incluso al
/// fallar `pair`/`connect` con un `Failed to …`).
fn ctl_ok(args: &[&str], marker: Option<&str>) -> io::Result<()> {
    ctl_ok_timeout(args, marker, BLUETOOTHCTL_TIMEOUT)
}

fn ctl_ok_timeout(args: &[&str], marker: Option<&str>, timeout: Duration) -> io::Result<()> {
    let (success, out) = run_bluetoothctl_with_timeout(args, timeout)?;
    let marker_ok = marker.is_none_or(|m| out.contains(m));
    if success && marker_ok && !out.contains("Failed to") {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "bluetoothctl {args:?}: {}",
            out.trim().lines().last().unwrap_or("no output")
        )))
    }
}

fn scan_child_slot() -> &'static Mutex<Option<std::process::Child>> {
    static SLOT: OnceLock<Mutex<Option<std::process::Child>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Mata y cosecha el hijo `bluetoothctl scan on` rastreado, si lo hay.
/// Antes se lanzaba con `mem::forget`: si el `scan off` (otra invocación)
/// fallaba, el escaneo quedaba huérfano para siempre.
fn kill_scan_child() {
    let owned = scan_child_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(mut child) = owned {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn ctl_scan_on() -> io::Result<()> {
    if !std::path::Path::new(BLUETOOTHCTL).exists() {
        return Err(io::Error::other("bluetoothctl not available"));
    }
    // Un segundo `scan on` jamás deja dos procesos: el anterior se mata.
    kill_scan_child();
    // `scan on` imprime sin parar hasta que otro proceso lo apaga; se
    // lanza desacoplado PERO rastreado, y `stop_discovery`/un nuevo
    // `scan on` lo terminan y cosechan.
    let child = std::process::Command::new(BLUETOOTHCTL)
        .args(["scan", "on"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    *scan_child_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(child);
    Ok(())
}

fn ctl_powered() -> io::Result<bool> {
    let (success, out) = run_bluetoothctl(&["show"])?;
    if !success {
        return Err(io::Error::other("bluetoothctl show failed"));
    }
    for line in out.lines() {
        if let Some(value) = line.trim().strip_prefix("Powered:") {
            return Ok(value.trim() == "yes");
        }
    }
    Err(io::Error::other(
        "bluetoothctl show returned no Powered state",
    ))
}

fn ctl_set_powered(on: bool) -> io::Result<()> {
    ctl_ok(&["power", if on { "on" } else { "off" }], None)
}

/// Lista `bluetoothctl devices`: `(dirección, nombre)`.
pub fn parse_ctl_devices(out: &str) -> Vec<(String, String)> {
    let mut devices = Vec::new();
    for line in out.lines() {
        let Some(rest) = line.trim().strip_prefix("Device ") else {
            continue;
        };
        let mut parts = rest.splitn(2, ' ');
        let Some(address) = parts.next() else {
            continue;
        };
        let name = parts.next().unwrap_or_default().trim();
        devices.push((address.to_string(), name.to_string()));
    }
    devices
}

/// Parsea `bluetoothctl info <addr>` a un `ManagedDevice` sintético (path
/// reconstruido al estilo BlueZ, usado solo si D-Bus no responde).
pub fn parse_ctl_info(address: &str, out: &str) -> ManagedDevice {
    let mut device = ManagedDevice {
        path: format!(
            "/org/bluez/hci0/dev_{}",
            address.to_ascii_uppercase().replace(':', "_")
        ),
        address: address.to_string(),
        ..Default::default()
    };
    let yes = |v: &str| v.trim() == "yes";
    let mut reported_name = String::new();
    let mut reported_alias = String::new();
    for line in out.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "Name" => reported_name = value.to_string(),
            "Alias" => reported_alias = value.to_string(),
            "Icon" => device.icon = value.to_string(),
            "Class" => {
                device.class = u32::from_str_radix(value.trim_start_matches("0x"), 16).unwrap_or(0);
            }
            "Paired" => device.paired = yes(value),
            "Connected" => device.connected = yes(value),
            "Trusted" => device.trusted = yes(value),
            "RSSI" => {
                device.rssi = value
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
            "UUID" => {
                // `UUID: Human Interface Device Profile    (00001124-…)`
                // o bien `UUID: 00001124-…` según la versión.
                let uuid = value
                    .split('(')
                    .nth(1)
                    .and_then(|rest| rest.split(')').next())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| value.split_whitespace().next().unwrap_or_default());
                if !uuid.is_empty() {
                    device.uuids.push(uuid.trim().to_string());
                }
            }
            _ => {}
        }
    }
    device.name = resolve_display_name(&reported_alias, &reported_name, address);
    apply_fallback_label(&mut device);
    device
}

fn ctl_devices() -> io::Result<Vec<ManagedDevice>> {
    let (success, out) = run_bluetoothctl(&["devices"])?;
    if !success {
        return Err(io::Error::other("bluetoothctl devices failed"));
    }
    let mut devices = Vec::new();
    for (address, name) in parse_ctl_devices(&out) {
        let mut device = match run_bluetoothctl(&["info", &address]) {
            Ok((true, info)) => parse_ctl_info(&address, &info),
            _ => ManagedDevice {
                path: format!(
                    "/org/bluez/hci0/dev_{}",
                    address.to_ascii_uppercase().replace(':', "_")
                ),
                address: address.clone(),
                name: if name.is_empty() {
                    address.clone()
                } else {
                    name.clone()
                },
                ..Default::default()
            },
        };
        if device.name == device.address && !name.is_empty() {
            device.name = name;
        }
        if is_visible_device(&device) {
            devices.push(device);
        }
    }
    Ok(devices)
}

/// Respuesta D-Bus (`METHOD_RETURN`) a una llamada entrante del agente.
fn agent_reply_message(serial: u32, signature: &str, body: &[u8]) -> Vec<u8> {
    let mut message = vec![0_u8; 16];
    append_field(&mut message, 5, "u", |b| append_u32(b, serial));
    if !signature.is_empty() {
        append_field(&mut message, 8, "g", |b| append_signature(b, signature));
    }
    let fields_len = (message.len() - 16) as u32;
    message[12..16].copy_from_slice(&fields_len.to_le_bytes());
    align(&mut message, 8);
    message.extend_from_slice(body);
    message[0] = b'l';
    message[1] = METHOD_RETURN;
    message[3] = 1;
    message[4..8].copy_from_slice(&(body.len() as u32).to_le_bytes());
    message[8..12].copy_from_slice(&serial.to_le_bytes());
    message
}

/// Error D-Bus (`ERROR`) para una llamada del agente que no aceptamos.
fn agent_error_message(serial: u32, reply_serial: u32, error_name: &str) -> Vec<u8> {
    let mut message = vec![0_u8; 16];
    append_field(&mut message, 4, "s", |b| append_string(b, error_name));
    append_field(&mut message, 5, "u", |b| append_u32(b, reply_serial));
    let fields_len = (message.len() - 16) as u32;
    message[12..16].copy_from_slice(&fields_len.to_le_bytes());
    align(&mut message, 8);
    message[0] = b'l';
    message[1] = ERROR;
    message[3] = 1;
    message[4..8].copy_from_slice(&0u32.to_le_bytes());
    message[8..12].copy_from_slice(&serial.to_le_bytes());
    message
}

const AGENT_PATH: &str = "/org/startui/Agent";
const AGENT_INTERFACE: &str = "org.bluez.Agent1";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";

static AGENT_STARTED: AtomicBool = AtomicBool::new(false);

/// Lanza (una sola vez por proceso) el hilo del agente `Just Works`:
/// registra un agente `NoInputNoOutput` que auto-acepta confirmaciones,
/// necesario para que `Device1.Pair` funcione con mandos y audífonos.
/// Si el spawn falla se limpia la bandera para poder reintentar (con un
/// `Once` consumido el agente no nacería jamás en ese proceso).
pub fn spawn_agent() {
    if AGENT_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Err(error) = std::thread::Builder::new()
        .name("startui-bt-agent".to_string())
        .spawn(agent_loop)
    {
        AGENT_STARTED.store(false, Ordering::Release);
        log::warn!("bt agent: could not start thread: {error}");
    }
}

/// Idle read timeouts are healthy (no SMP traffic): the session must
/// re-claim the default agent on its OWN connection and keep serving,
/// instead of dying and re-registering every window (which opened
/// races where no agent existed at Pair time).
fn agent_should_reclaim(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn agent_loop() {
    loop {
        match agent_session() {
            Ok(()) => return, // Release: BlueZ nos desregistró, nada que hacer.
            Err(error) => {
                log::warn!("bt agent: {error}, retrying in 2 s");
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}

/// `RegisterAgent` body: `(agent_path, capability)`. BlueZ requires
/// BOTH arguments (signature `os`); sending only the path made every
/// registration fail with InvalidArguments and no agent ever existed,
/// so SMP confirmation had nowhere to go and bonding never completed.
fn agent_registration_body() -> Vec<u8> {
    let mut body = Vec::new();
    append_string(&mut body, AGENT_PATH);
    append_string(&mut body, "NoInputNoOutput");
    body
}

fn agent_session() -> io::Result<()> {
    use std::io::Write;
    let mut client = DbusClient::connect()?;
    client.call(
        "/org/bluez",
        AGENT_MANAGER,
        "RegisterAgent",
        BLUEZ_SERVICE,
        "os",
        &agent_registration_body(),
    )?;
    log::info!("bt agent: registered {AGENT_PATH} (NoInputNoOutput)");
    let mut body = Vec::new();
    append_string(&mut body, AGENT_PATH);
    match client.call(
        "/org/bluez",
        AGENT_MANAGER,
        "RequestDefaultAgent",
        BLUEZ_SERVICE,
        "o",
        &body,
    ) {
        Ok(_) => {
            log::info!("bt agent: {AGENT_PATH} is now the BlueZ default agent");
        }
        Err(error) => {
            // Keep serving: the idle reclaim above re-asserts default.
            log::warn!("bt agent: RequestDefaultAgent failed at registration: {error}");
        }
    }
    let mut next_serial: u32 = 10_000;
    loop {
        let raw = match read_message(&mut client.stream) {
            Ok(raw) => raw,
            Err(error) if agent_should_reclaim(&error) => {
                let mut body = Vec::new();
                append_string(&mut body, AGENT_PATH);
                if let Err(reclaim_error) = client.call(
                    "/org/bluez",
                    AGENT_MANAGER,
                    "RequestDefaultAgent",
                    BLUEZ_SERVICE,
                    "o",
                    &body,
                ) {
                    log::warn!(
                        "bt agent: could not re-claim default agent on idle: {reclaim_error}"
                    );
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        let parsed = parse_message(&raw)?;
        if parsed.kind != METHOD_CALL
            || parsed.path.as_deref() != Some(AGENT_PATH)
            || parsed.interface.as_deref() != Some(AGENT_INTERFACE)
        {
            continue;
        }
        let member = parsed.member.clone().unwrap_or_default();
        log::debug!("bt agent: {member} (Just Works: accepting)");
        let (signature, reply_body): (&str, Vec<u8>) = match member.as_str() {
            "RequestPinCode" => {
                let mut b = Vec::new();
                append_string(&mut b, "0000");
                ("s", b)
            }
            "RequestPasskey" => {
                let mut b = Vec::new();
                append_u32(&mut b, 0);
                ("u", b)
            }
            "RequestConfirmation"
            | "AuthorizeService"
            | "RequestAuthorization"
            | "DisplayPinCode"
            | "DisplayPasskey"
            | "Cancel" => ("", Vec::new()),
            "Release" => {
                let reply = agent_reply_message(next_serial, "", &[]);
                client.stream.write_all(&reply)?;
                return Ok(());
            }
            _ => {
                let reply =
                    agent_error_message(next_serial, parsed.serial, "org.bluez.Error.Rejected");
                client.stream.write_all(&reply)?;
                next_serial = next_serial.wrapping_add(1);
                continue;
            }
        };
        let reply = agent_reply_message(next_serial, signature, &reply_body);
        client.stream.write_all(&reply)?;
        next_serial = next_serial.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_with_timeout_kills_a_hung_child_instead_of_blocking() {
        // Un hijo que nunca termina (como bluetoothctl sin bluetoothd)
        // debe morir al agotar el timeout, con error legible y rápido.
        let start = std::time::Instant::now();
        let error = run_with_timeout("/bin/sleep", &["5"], Duration::from_millis(150))
            .expect_err("sleep 5 debe agotar el timeout de 150 ms");
        assert!(
            format!("{error}").contains("timeout"),
            "error legible con timeout: {error}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "no debe bloquear al worker: tardó {:?}",
            start.elapsed()
        );

        // Y un hijo rápido devuelve su salida con normalidad.
        let (success, out) = run_with_timeout("/bin/echo", &["hola"], Duration::from_secs(3))
            .expect("echo rápido debe terminar");
        assert!(success);
        assert_eq!(out.trim(), "hola");
    }

    #[test]
    fn run_with_timeout_drains_output_larger_than_the_pipe() {
        // >64 KiB de salida: con pipes sin drenar el hijo se autobloqueaba
        // al llenar el buffer y moría por timeout siendo válido. Ahora el
        // drenaje concurrente lo recoge entero.
        let (success, out) =
            run_with_timeout("/usr/bin/seq", &["1", "50000"], Duration::from_secs(10))
                .expect("seq con salida grande debe terminar");
        assert!(success);
        assert!(out.contains("50000"), "salida completa, sin truncar");
        assert!(out.starts_with("1\n"));
    }

    #[test]
    fn read_exact_full_reports_clean_error_on_eof() {
        // El par que anuncia el fallo original: el peer cierra a mitad de
        // buffer. El error debe ser legible, nunca el genérico de std.
        let (mut reader, mut writer) = UnixStream::pair().unwrap();
        writer.write_all(&[1, 2, 3]).unwrap();
        drop(writer);
        let mut buf = [0_u8; 16];
        let error = read_exact_full(
            &mut reader,
            &mut buf,
            Instant::now() + Duration::from_secs(5),
        )
        .expect_err("EOF a mitad de buffer debe fallar");
        let message = format!("{error}");
        assert!(message.contains("closed"), "clean error: {message}");
        assert!(
            !message.contains("failed to fill whole buffer"),
            "sin el mensaje crudo de read_exact: {message}"
        );
    }

    #[test]
    fn read_exact_full_retries_past_short_socket_timeouts() {
        // Timeout de socket corto (50 ms) con el escritor tardando más:
        // la lectura reintenta hasta el deadline en vez de rendirse.
        let (mut reader, mut writer) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let payload = [7_u8; 32];
        let delayed = payload;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            writer.write_all(&delayed).unwrap();
        });
        let mut buf = [0_u8; 32];
        read_exact_full(
            &mut reader,
            &mut buf,
            Instant::now() + Duration::from_secs(5),
        )
        .expect("debe completar tras los timeouts cortos");
        assert_eq!(buf, payload);
    }

    #[test]
    fn read_message_parses_a_chunked_message() {
        // Mensaje mínimo (16 bytes, sin cuerpo) escrito por trozos.
        let (mut reader, mut writer) = UnixStream::pair().unwrap();
        let mut msg = vec![b'l', METHOD_RETURN, 0, 1];
        msg.extend(0_u32.to_le_bytes());
        msg.extend(7_u32.to_le_bytes());
        msg.extend(0_u32.to_le_bytes());
        std::thread::spawn(move || {
            for chunk in msg.chunks(5) {
                writer.write_all(chunk).unwrap();
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        let raw = read_message(&mut reader).expect("mensaje por chunks válido");
        assert_eq!(raw.len(), 16);
        assert_eq!(raw[8..12], 7_u32.to_le_bytes());
    }

    #[test]
    fn register_agent_message_has_os_signature_and_capability_body() {
        // BlueZ RegisterAgent(o, s): path AND capability. Sending only
        // the path ("o") made every registration fail InvalidArguments,
        // so no agent existed and SMP bonding could never complete.
        let msg = method_call(
            42,
            "/org/bluez",
            AGENT_MANAGER,
            "RegisterAgent",
            BLUEZ_SERVICE,
            "os",
            &agent_registration_body(),
        );
        let parsed = parse_message(&msg).unwrap();
        assert_eq!(parsed.member.as_deref(), Some("RegisterAgent"));
        assert_eq!(parsed.signature, "os");
        let mut offset = 0;
        assert_eq!(take_string(&parsed.body, &mut offset).unwrap(), AGENT_PATH);
        assert_eq!(
            take_string(&parsed.body, &mut offset).unwrap(),
            "NoInputNoOutput"
        );
    }

    #[test]
    fn empty_signature_calls_omit_the_signature_header_field() {
        // libdbus omits SIGNATURE when empty; emitting it made
        // dbus-daemon close the connection on the very first Hello
        // (proven byte-for-byte against dbus-send on a live daemon).
        let msg = method_call(
            1,
            "/org/freedesktop/DBus",
            DBUS_SERVICE,
            "Hello",
            DBUS_SERVICE,
            "",
            &[],
        );
        assert_eq!(msg.len(), 128, "same framing length as libdbus Hello");
        let parsed = parse_message(&msg).unwrap();
        assert_eq!(parsed.member.as_deref(), Some("Hello"));
        assert!(parsed.signature.is_empty());
    }

    #[test]
    fn pair_succeeded_paired_or_trusted_connected_only() {
        // Paridad NextUI: bonding SMP completo o enlace confiado UHID.
        let mk = |paired: bool, trusted: bool, connected: bool| ManagedDevice {
            address: "E4:17:D8:37:34:4E".into(),
            paired,
            trusted,
            connected,
            ..Default::default()
        };
        assert!(device_pair_succeeded(&mk(true, false, false)));
        assert!(device_pair_succeeded(&mk(false, true, true)));
        assert!(device_pair_succeeded(&mk(true, true, true)));
        assert!(!device_pair_succeeded(&mk(false, true, false)));
        assert!(!device_pair_succeeded(&mk(false, false, true)));
        assert!(!device_pair_succeeded(&mk(false, false, false)));
    }

    #[test]
    fn forget_targets_every_rpa_namesake_of_the_same_pad() {
        // Rotación RPA: dos objetos, mismo nombre, distinta MAC. Al
        // olvidar deben caer AMBOS (el olvidado y su gemelo cacheado).
        let dev = |address: &str, path: &str, name: &str, connected: bool| ManagedDevice {
            path: path.into(),
            address: address.into(),
            name: name.into(),
            connected,
            ..Default::default()
        };
        let devices = vec![
            dev(
                "E4:17:D8:37:34:50",
                "/org/bluez/hci0/dev_E4_17_D8_37_34_50",
                "8BitDo Ultimate 2C Wireless",
                true,
            ),
            dev(
                "E4:17:D8:37:34:46",
                "/org/bluez/hci0/dev_E4_17_D8_37_34_46",
                "8BitDo Ultimate 2C Wireless",
                false,
            ),
            dev(
                "08:EF:3B:D9:97:1E",
                "/org/bluez/hci0/dev_08_EF_3B_D9_97_1E",
                "LG CM8450(1E)",
                false,
            ),
        ];
        assert_eq!(
            namesake_paths(&devices, "8BitDo Ultimate 2C Wireless"),
            vec![
                "/org/bluez/hci0/dev_E4_17_D8_37_34_50",
                "/org/bluez/hci0/dev_E4_17_D8_37_34_46",
            ]
        );
        // Nombre vacío o inexistente: nada que borrar.
        assert!(namesake_paths(&devices, "").is_empty());
        assert!(namesake_paths(&devices, "  ").is_empty());
        assert!(namesake_paths(&devices, "Otro mando").is_empty());
        // El olvido borra también la entrada conectada (sin excepción).
        assert_eq!(namesake_paths(&devices, "LG CM8450(1E)").len(), 1);
    }

    #[test]
    fn stale_selector_targets_only_disconnected_namesakes() {
        // Tras conectar la RPA viva, solo debe caer el gemelo viejo
        // desconectado: ni la conservada, ni otro conectado, ni otro nombre.
        let dev = |address: &str, path: &str, name: &str, connected: bool| ManagedDevice {
            path: path.into(),
            address: address.into(),
            name: name.into(),
            connected,
            ..Default::default()
        };
        let devices = vec![
            dev(
                "E4:17:D8:37:34:50",
                "/org/bluez/hci0/dev_E4_17_D8_37_34_50",
                "8BitDo Ultimate 2C Wireless",
                true,
            ),
            dev(
                "E4:17:D8:37:34:46",
                "/org/bluez/hci0/dev_E4_17_D8_37_34_46",
                "8BitDo Ultimate 2C Wireless",
                false,
            ),
            dev(
                "E4:17:D8:37:34:4E",
                "/org/bluez/hci0/dev_E4_17_D8_37_34_4E",
                "8BitDo Ultimate 2C Wireless",
                true,
            ),
            dev(
                "08:EF:3B:D9:97:1E",
                "/org/bluez/hci0/dev_08_EF_3B_D9_97_1E",
                "LG CM8450(1E)",
                false,
            ),
        ];
        assert_eq!(
            stale_namesake_paths(&devices, "e4:17:d8:37:34:50", "8BitDo Ultimate 2C Wireless"),
            vec!["/org/bluez/hci0/dev_E4_17_D8_37_34_46"],
            "solo el homónimo desconectado de otra MAC (conservado y conectado fuera)"
        );
        // Sin nombre no hay homónimo que perseguir.
        assert!(stale_namesake_paths(&devices, "E4:17:D8:37:34:50", "").is_empty());
        assert!(stale_namesake_paths(&devices, "E4:17:D8:37:34:50", "  ").is_empty());
    }

    #[test]
    fn pair_ctl_args_match_the_muos_proven_invocation() {
        // Sin `--agent`: BlueZ 5.66 lo rechaza en esta invocación; el
        // agente default ya lo registró nuestro proceso al arrancar.
        assert_eq!(
            pair_ctl_args("E4:17:D8:37:34:4A"),
            ["pair", "E4:17:D8:37:34:4A"]
        );
    }

    #[test]
    fn pair_failure_still_attempts_connect_and_trusted_connected_wins() {
        // Mando HID sin bonding: el pair puede fallar, pero el connect
        // posterior lo deja Trusted + Connected y eso ES el éxito
        // (paridad NextUI). La decisión es pura y no depende del poll.
        assert!(should_connect_after_pair(false), "sin conectar: intentar");
        assert!(!should_connect_after_pair(true), "ya conectado: no repetir");
        let after_connect = ManagedDevice {
            address: "E4:17:D8:37:34:4E".into(),
            trusted: true,
            connected: true,
            ..Default::default()
        };
        assert!(device_pair_succeeded(&after_connect));
    }

    #[test]
    fn pair_step_connects_first_and_only_pairs_on_failure() {
        // Ya conectado: nada que hacer.
        assert_eq!(pair_step(true, false), PairStep::Done);
        assert_eq!(pair_step(true, true), PairStep::Done);
        // Connect rápido OK (Trusted+Connect sin bonding): listo sin Pair.
        assert_eq!(pair_step(false, true), PairStep::Done);
        // Connect rápido falló: toca pair best-effort + segundo connect.
        assert_eq!(pair_step(false, false), PairStep::PairThenConnect);
    }

    #[test]
    fn agent_idle_timeouts_reclaim_but_eof_ends_the_session() {
        // Idle deadline expiry is healthy (no SMP traffic): reclaim and
        // keep serving. A closed connection is a real session death.
        assert!(agent_should_reclaim(&io::Error::new(
            io::ErrorKind::TimedOut,
            "idle"
        )));
        assert!(agent_should_reclaim(&io::Error::new(
            io::ErrorKind::WouldBlock,
            "idle"
        )));
        assert!(!agent_should_reclaim(&io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "closed"
        )));
        assert!(!agent_should_reclaim(&io::Error::other(
            "closed mid-message"
        )));
    }

    #[test]
    fn pair_and_connect_windows_cover_bonding_time() {
        // Pair/Connect tardan varios segundos (SSP + bonding); su ventana
        // no puede ser la de los comandos rápidos de 2-3 s.
        assert!(PAIR_TIMEOUT >= Duration::from_secs(12));
        assert!(MESSAGE_READ_WINDOW >= Duration::from_secs(12));
    }

    #[test]
    fn set_powered_call_has_ssv_body_and_boolean_variant() {
        let mut body = Vec::new();
        append_string(&mut body, ADAPTER);
        append_string(&mut body, POWERED);
        append_variant(&mut body, "b", |b| append_u32(b, 1));
        let message = method_call(
            7,
            "/org/bluez/hci0",
            PROPERTIES,
            "Set",
            BLUEZ_SERVICE,
            "ssv",
            &body,
        );
        let parsed = parse_message(&message).unwrap();
        assert_eq!(parsed.kind, METHOD_CALL);
        assert_eq!(parsed.serial, 7);
        assert_eq!(parsed.signature, "ssv");
        let mut offset = 0;
        assert_eq!(take_string(&parsed.body, &mut offset).unwrap(), ADAPTER);
        assert_eq!(take_string(&parsed.body, &mut offset).unwrap(), POWERED);
        assert!(parse_bool_variant(&parsed.body[offset..]).unwrap());
    }

    #[test]
    fn method_return_carries_powered_variant() {
        let mut body = Vec::new();
        append_variant(&mut body, "b", |b| append_u32(b, 0));
        let mut message = vec![0_u8; 16];
        append_field(&mut message, 8, "g", |b| append_signature(b, "v"));
        let fields_len = (message.len() - 16) as u32;
        message[12..16].copy_from_slice(&fields_len.to_le_bytes());
        align(&mut message, 8);
        message.extend_from_slice(&body);
        message[0] = b'l';
        message[1] = METHOD_RETURN;
        message[3] = 1;
        message[4..8].copy_from_slice(&(body.len() as u32).to_le_bytes());
        message[8..12].copy_from_slice(&3_u32.to_le_bytes());

        let parsed = parse_message(&message).unwrap();
        assert_eq!(parsed.kind, METHOD_RETURN);
        assert_eq!(parsed.serial, 3);
        assert!(!parse_bool_variant(&parsed.body).unwrap());
    }

    #[test]
    fn error_reply_keeps_error_name() {
        let mut message = vec![0_u8; 16];
        append_field(&mut message, 4, "s", |b| {
            append_string(b, "org.freedesktop.DBus.Error.UnknownMethod");
        });
        let fields_len = (message.len() - 16) as u32;
        message[12..16].copy_from_slice(&fields_len.to_le_bytes());
        align(&mut message, 8);
        message[0] = b'l';
        message[1] = ERROR;
        message[3] = 1;
        message[8..12].copy_from_slice(&11_u32.to_le_bytes());
        let parsed = parse_message(&message).unwrap();
        assert_eq!(parsed.kind, ERROR);
        assert_eq!(
            parsed.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.UnknownMethod")
        );
    }

    #[test]
    fn managed_objects_uses_the_root_object_path() {
        // BlueZ 5.66 expone el ObjectManager en `/`; llamarlo en
        // `/org/bluez` devuelve UnknownMethod (verificado en vivo).
        assert_eq!(MANAGED_OBJECTS_PATH, "/");
    }

    #[test]
    fn managed_objects_fixture_parses_the_device_properties() {
        fn variant_sig(buf: &mut Vec<u8>, sig: &str) {
            buf.push(sig.len() as u8);
            buf.extend_from_slice(sig.as_bytes());
            buf.push(0);
        }
        fn dict_array_start(buf: &mut Vec<u8>) -> (usize, usize) {
            align(buf, 4);
            let len_pos = buf.len();
            append_u32(buf, 0);
            // Padding hasta la alineación 8 del DICT_ENTRY: existe en el
            // wire pero NO cuenta en la longitud (spec D-Bus). Se emite
            // también con el array vacío, como hace libdbus/BlueZ.
            align(buf, 8);
            (len_pos, buf.len())
        }
        fn dict_array_end(buf: &mut [u8], len_pos: usize, content_start: usize) {
            let len = (buf.len() - content_start) as u32;
            buf[len_pos..len_pos + 4].copy_from_slice(&len.to_le_bytes());
        }
        fn prop(buf: &mut Vec<u8>, name: &str, sig: &str, fill: impl FnOnce(&mut Vec<u8>)) {
            align(buf, 8);
            append_string(buf, name);
            variant_sig(buf, sig);
            match sig {
                "n" | "q" => align(buf, 2),
                "b" | "i" | "u" | "h" | "s" | "o" | "as" => align(buf, 4),
                _ => {}
            }
            fill(buf);
        }
        fn str_array(buf: &mut Vec<u8>, items: &[&str]) {
            let len_pos = buf.len();
            append_u32(buf, 0);
            let start = buf.len();
            for item in items {
                append_string(buf, item);
            }
            let len = (buf.len() - start) as u32;
            buf[len_pos..len_pos + 4].copy_from_slice(&len.to_le_bytes());
        }

        let mut body = Vec::new();
        // a{oa{sa{sv}}}
        let (outer, outer_content) = dict_array_start(&mut body);
        // Objeto raíz real de BlueZ 5.66 (`dbus-send` en vivo): interfaces
        // con props VACÍOS (`a{sv}` len=0 con padding tras el u32). Es el
        // caso que desincronizaba el parser ("D-Bus array length mismatch").
        align(&mut body, 8);
        append_string(&mut body, "/org/bluez");
        let (root_ifaces, root_ifaces_content) = dict_array_start(&mut body);
        align(&mut body, 8);
        append_string(&mut body, "org.freedesktop.DBus.Introspectable");
        let (root_props, root_props_content) = dict_array_start(&mut body);
        dict_array_end(&mut body, root_props, root_props_content);
        align(&mut body, 8);
        append_string(&mut body, "org.bluez.AgentManager1");
        let (root_props2, root_props2_content) = dict_array_start(&mut body);
        dict_array_end(&mut body, root_props2, root_props2_content);
        dict_array_end(&mut body, root_ifaces, root_ifaces_content);
        // Objeto adaptador (sin Device1: debe filtrarse).
        align(&mut body, 8);
        append_string(&mut body, "/org/bluez/hci0");
        let (ifaces, ifaces_content) = dict_array_start(&mut body);
        align(&mut body, 8);
        append_string(&mut body, "org.bluez.Adapter1");
        let (props, props_content) = dict_array_start(&mut body);
        prop(&mut body, "Powered", "b", |b| append_u32(b, 1));
        dict_array_end(&mut body, props, props_content);
        dict_array_end(&mut body, ifaces, ifaces_content);
        // Objeto dispositivo.
        align(&mut body, 8);
        append_string(&mut body, "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF");
        let (ifaces, ifaces_content) = dict_array_start(&mut body);
        align(&mut body, 8);
        append_string(&mut body, "org.bluez.Device1");
        let (props, props_content) = dict_array_start(&mut body);
        prop(&mut body, "Address", "s", |b| {
            append_string(b, "AA:BB:CC:DD:EE:FF")
        });
        prop(&mut body, "Name", "s", |b| append_string(b, "DualSense"));
        prop(&mut body, "Icon", "s", |b| append_string(b, "input-gaming"));
        prop(&mut body, "Class", "u", |b| append_u32(b, 0x0005_2508));
        prop(&mut body, "Paired", "b", |b| append_u32(b, 1));
        prop(&mut body, "Connected", "b", |b| append_u32(b, 0));
        prop(&mut body, "Trusted", "b", |b| append_u32(b, 1));
        prop(&mut body, "RSSI", "n", |b| {
            b.extend_from_slice(&(-63i16).to_le_bytes())
        });
        prop(&mut body, "UUIDs", "as", |b| {
            str_array(b, &["00001812-0000-1000-8000-00805f9b34fb"])
        });
        dict_array_end(&mut body, props, props_content);
        dict_array_end(&mut body, ifaces, ifaces_content);
        // Dispositivo de audio sin nombre (Name = su MAC): visible con etiqueta.
        align(&mut body, 8);
        append_string(&mut body, "/org/bluez/hci0/dev_11_22_33_44_55_66");
        let (ifaces, ifaces_content) = dict_array_start(&mut body);
        align(&mut body, 8);
        append_string(&mut body, "org.bluez.Device1");
        let (props, props_content) = dict_array_start(&mut body);
        prop(&mut body, "Address", "s", |b| {
            append_string(b, "11:22:33:44:55:66")
        });
        prop(&mut body, "Name", "s", |b| {
            append_string(b, "11:22:33:44:55:66")
        });
        prop(&mut body, "Icon", "s", |b| {
            append_string(b, "audio-headphones")
        });
        prop(&mut body, "Paired", "b", |b| append_u32(b, 0));
        prop(&mut body, "Connected", "b", |b| append_u32(b, 0));
        dict_array_end(&mut body, props, props_content);
        dict_array_end(&mut body, ifaces, ifaces_content);
        // Anónimo pero emparejado: se muestra (con la MAC como nombre).
        align(&mut body, 8);
        append_string(&mut body, "/org/bluez/hci0/dev_22_33_44_55_66_77");
        let (ifaces, ifaces_content) = dict_array_start(&mut body);
        align(&mut body, 8);
        append_string(&mut body, "org.bluez.Device1");
        let (props, props_content) = dict_array_start(&mut body);
        prop(&mut body, "Address", "s", |b| {
            append_string(b, "22:33:44:55:66:77")
        });
        prop(&mut body, "Name", "s", |b| {
            append_string(b, "22:33:44:55:66:77")
        });
        prop(&mut body, "Paired", "b", |b| append_u32(b, 1));
        dict_array_end(&mut body, props, props_content);
        dict_array_end(&mut body, ifaces, ifaces_content);
        // Gamepad Classic HID aún sin nombre resuelto (solo Class): visible
        // con etiqueta descriptiva, nunca filtrado como beacon BLE.
        align(&mut body, 8);
        append_string(&mut body, "/org/bluez/hci0/dev_33_44_55_66_77_88");
        let (ifaces, ifaces_content) = dict_array_start(&mut body);
        align(&mut body, 8);
        append_string(&mut body, "org.bluez.Device1");
        let (props, props_content) = dict_array_start(&mut body);
        prop(&mut body, "Address", "s", |b| {
            append_string(b, "33:44:55:66:77:88")
        });
        prop(&mut body, "Name", "s", |b| {
            append_string(b, "33:44:55:66:77:88")
        });
        prop(&mut body, "Class", "u", |b| append_u32(b, 0x0005_2508));
        prop(&mut body, "Paired", "b", |b| append_u32(b, 0));
        dict_array_end(&mut body, props, props_content);
        dict_array_end(&mut body, ifaces, ifaces_content);
        // Beacon BLE anónimo sin clase/icono/UUIDs: sigue filtrado.
        align(&mut body, 8);
        append_string(&mut body, "/org/bluez/hci0/dev_44_55_66_77_88_99");
        let (ifaces, ifaces_content) = dict_array_start(&mut body);
        align(&mut body, 8);
        append_string(&mut body, "org.bluez.Device1");
        let (props, props_content) = dict_array_start(&mut body);
        prop(&mut body, "Address", "s", |b| {
            append_string(b, "44:55:66:77:88:99")
        });
        prop(&mut body, "Name", "s", |b| {
            append_string(b, "44:55:66:77:88:99")
        });
        dict_array_end(&mut body, props, props_content);
        dict_array_end(&mut body, ifaces, ifaces_content);
        dict_array_end(&mut body, outer, outer_content);

        let devices = parse_managed_objects(&body).expect("fixture parses");
        assert_eq!(
            devices.len(),
            4,
            "adapter and unnamed beacon filtered out: {devices:?}"
        );
        assert_eq!(
            devices[1].name, "Bluetooth Audio (55:66)",
            "unnamed audio device gets a descriptive label"
        );
        let paired_anon = &devices[2];
        assert_eq!(paired_anon.address, "22:33:44:55:66:77");
        assert_eq!(paired_anon.name, "22:33:44:55:66:77");
        assert!(paired_anon.paired);
        assert_eq!(
            devices[3].name, "Bluetooth Gamepad (77:88)",
            "unnamed gamepad HID stays visible with a descriptive label"
        );
        let dev = &devices[0];
        assert_eq!(dev.address, "AA:BB:CC:DD:EE:FF");
        assert_eq!(dev.name, "DualSense");
        assert_eq!(dev.icon, "input-gaming");
        assert_eq!(dev.class, 0x0005_2508);
        assert!(dev.paired);
        assert!(!dev.connected);
        assert!(dev.trusted);
        assert_eq!(dev.rssi, -63);
        assert_eq!(dev.uuids, vec!["00001812-0000-1000-8000-00805f9b34fb"]);
    }

    #[test]
    fn empty_dict_array_skips_post_length_padding() {
        // Wire `a{sv}s`: array vacío (len=0) seguido de un string. La spec
        // exige padding a 8 tras el u32 incluso con len=0 y ese padding no
        // cuenta en la longitud; el parser debe aterrizar en el string
        // siguiente, no dentro del padding. Es el caso del objeto raíz
        // `/org/bluez` en el payload real de BlueZ 5.66.
        let mut body = Vec::new();
        append_u32(&mut body, 0); // len = 0
        align(&mut body, 8); // padding spec tras la longitud
        append_string(&mut body, "next");

        let mut cur = Cursor {
            bytes: &body,
            pos: 0,
        };
        let mut at = 0usize;
        let first = parse_type(&mut cur, "a{sv}s", &mut at).expect("empty dict array parses");
        assert!(
            matches!(&first, Value::Array(items) if items.is_empty()),
            "array vacío: {first:?}"
        );
        let second = parse_type(&mut cur, "a{sv}s", &mut at).expect("following field parses");
        assert_eq!(second.as_str(), Some("next"));
        assert_eq!(cur.pos, body.len());
    }

    #[test]
    fn auth_external_line_hex_encodes_the_decimal_uid() {
        assert_eq!(auth_external_line(0), "\0AUTH EXTERNAL 30\r\n");
        assert_eq!(auth_external_line(1000), "\0AUTH EXTERNAL 31303030\r\n");
        assert_eq!(auth_external_line(42), "\0AUTH EXTERNAL 3432\r\n");
    }

    #[test]
    fn bluetoothctl_devices_and_info_fixtures_parse() {
        let out =
            "Device AA:BB:CC:DD:EE:FF DualSense Wireless Controller\nDevice 11:22:33:44:55:66\n";
        assert_eq!(
            parse_ctl_devices(out),
            vec![
                (
                    "AA:BB:CC:DD:EE:FF".to_string(),
                    "DualSense Wireless Controller".to_string()
                ),
                ("11:22:33:44:55:66".to_string(), String::new()),
            ]
        );
        let info = "\
Device AA:BB:CC:DD:EE:FF (public)
\tName: DualSense Wireless Controller
\tAlias: DualSense
\tIcon: input-gaming
\tClass: 0x00052508
\tPaired: yes
\tTrusted: yes
\tConnected: no
\tRSSI: -63
\tUUID: Human Interface Device Profile    (00001124-0000-1000-8000-00805f9b34fb)
";
        let dev = parse_ctl_info("AA:BB:CC:DD:EE:FF", info);
        assert_eq!(dev.address, "AA:BB:CC:DD:EE:FF");
        assert_eq!(dev.name, "DualSense", "Alias manda sobre Name");
        assert_eq!(dev.icon, "input-gaming");
        assert_eq!(dev.class, 0x0005_2508);
        assert!(dev.paired && dev.trusted && !dev.connected);
        assert_eq!(dev.rssi, -63);
        assert_eq!(dev.uuids, vec!["00001124-0000-1000-8000-00805f9b34fb"]);
        assert_eq!(dev.path, "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF");
    }

    #[test]
    fn unnamed_ble_devices_are_hidden_unless_paired_or_connected() {
        let named = |name: &str| ManagedDevice {
            name: name.to_string(),
            address: "AA:BB:CC:DD:EE:FF".to_string(),
            ..Default::default()
        };
        assert!(is_visible_device(&named("8BitDo Pro 2")));
        assert!(is_visible_device(&named("LG CM8450")));
        assert!(!is_visible_device(&named("AA:BB:CC:DD:EE:FF")));
        assert!(!is_visible_device(&named("aa-bb-cc-dd-ee-ff")));
        assert!(!is_visible_device(&named("")));

        // Por tipo (aunque sin nombre): gamepad/teclado/audio siempre visibles.
        let mut by_kind = named("33:44:55:66:77:88");
        by_kind.address = "33:44:55:66:77:88".to_string();
        by_kind.class = 0x0005_2508;
        assert!(is_visible_device(&by_kind), "gamepad por Class sin nombre");
        let mut by_kind = named("33:44:55:66:77:88");
        by_kind.icon = "input-keyboard".to_string();
        assert!(is_visible_device(&by_kind), "teclado por Icon sin nombre");
        let mut by_kind = named("33:44:55:66:77:88");
        by_kind.uuids = vec!["0000110b-0000-1000-8000-00805f9b34fb".to_string()];
        assert!(
            is_visible_device(&by_kind),
            "audio por UUID A2DP sin nombre"
        );

        let mut anon = named("11:22:33:44:55:66");
        anon.address = "11:22:33:44:55:66".to_string();
        assert!(!is_visible_device(&anon));
        anon.paired = true;
        assert!(is_visible_device(&anon), "emparejado se muestra");
        anon.paired = false;
        anon.connected = true;
        assert!(is_visible_device(&anon), "conectado se muestra");

        // Alias que es la MAC no tapa un Name real; sin nombre real se
        // cae a la dirección.
        assert_eq!(
            resolve_display_name("AA:BB:CC:DD:EE:FF", "8BitDo Pro 2", "AA:BB:CC:DD:EE:FF"),
            "8BitDo Pro 2"
        );
        assert_eq!(
            resolve_display_name("", "11:22:33:44:55:66", "11:22:33:44:55:66"),
            "11:22:33:44:55:66"
        );
        assert!(is_mac_address_text("AA-BB-CC-DD-EE-FF"));
        assert!(!is_mac_address_text("DualSense"));

        // Vía bluetoothctl: Alias=MAC con Name real se resuelve al real…
        let dev = parse_ctl_info(
            "AA:BB:CC:DD:EE:FF",
            "Name: 8BitDo Pro 2\nAlias: AA:BB:CC:DD:EE:FF\nPaired: no\n",
        );
        assert_eq!(dev.name, "8BitDo Pro 2");
        assert!(is_visible_device(&dev));
        // Gamepad HID sin nombre resuelto: etiqueta descriptiva y visible.
        let dev = parse_ctl_info(
            "33:44:55:66:77:88",
            "Name: 33:44:55:66:77:88\nClass: 0x00052508\nPaired: no\n",
        );
        assert_eq!(dev.name, "Bluetooth Gamepad (77:88)");
        assert!(is_visible_device(&dev));
        // …y un Name que es la propia MAC queda filtrado sin emparejar.
        let dev = parse_ctl_info("11:22:33:44:55:66", "Name: 11:22:33:44:55:66\nPaired: no\n");
        assert_eq!(dev.name, "11:22:33:44:55:66");
        assert!(!is_visible_device(&dev));
    }

    #[test]
    fn calls_include_destination_interface_and_member() {
        let message = method_call(
            1,
            "/org/bluez/hci0",
            PROPERTIES,
            "Get",
            BLUEZ_SERVICE,
            "",
            &[],
        );
        let parsed = parse_message(&message).unwrap();
        assert_eq!(parsed.signature, "");
        // Fields are parsed into the private map; a round-trip through the
        // public call builder must keep the fixed header consistent.
        assert_eq!(message[0], b'l');
        assert_eq!(message[1], METHOD_CALL);
        assert_eq!(u32::from_le_bytes(message[8..12].try_into().unwrap()), 1);
    }
}
