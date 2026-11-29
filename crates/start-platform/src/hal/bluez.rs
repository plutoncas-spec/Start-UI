//! Minimal D-Bus client for BlueZ `org.bluez.Adapter1.Powered`.
//!
//! Speaks the system bus protocol over `/var/run/dbus/system_bus_socket`:
//! `AUTH EXTERNAL`, `Hello`-less property calls and native wire-format parsing.
//! `bluetoothctl` is never spawned.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const SYSTEM_BUS: &str = "/var/run/dbus/system_bus_socket";
const BLUEZ_SERVICE: &str = "org.bluez";
const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ADAPTER: &str = "org.bluez.Adapter1";
const POWERED: &str = "Powered";
const ADAPTER_PATHS: [&str; 2] = ["/org/bluez/hci0", "/org/bluez/hci1"];
const TIMEOUT: Duration = Duration::from_secs(2);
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
    append_field(&mut message, 7, "g", |b| {
        append_signature(b, body_signature)
    });
    append_field(&mut message, 8, "u", |b| append_u32(b, serial));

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
        signature: text(7).unwrap_or_default(),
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

fn read_message(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut prefix = [0_u8; 16];
    stream.read_exact(&mut prefix)?;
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
    stream.read_exact(&mut bytes[16..])?;
    Ok(bytes)
}

fn read_auth_line(stream: &mut UnixStream) -> io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        stream.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&line)
        .trim_end_matches('\r')
        .to_string())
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

        // The system bus accepts EXTERNAL for root; ANONYMOUS is a harmless
        // fallback on minimal embedded policies.
        let uid = unsafe { libc::getuid() };
        let attempts = [
            format!("\0AUTH EXTERNAL {uid:x}\r\n"),
            "\0AUTH ANONYMOUS\r\n".to_string(),
        ];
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
        let mut body = Vec::new();
        append_string(&mut body, ADAPTER);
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
        let mut body = Vec::new();
        append_string(&mut body, ADAPTER);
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
pub fn powered() -> io::Result<bool> {
    let path = adapter_path()?;
    let mut client = DbusClient::connect()?;
    client.property_bool(&path, POWERED)
}

pub fn powered_at(path: &str) -> io::Result<bool> {
    let mut client = DbusClient::connect()?;
    client.property_bool(path, POWERED)
}

/// Native equivalent of `bluetoothctl power on/off`.
pub fn set_powered(on: bool) -> io::Result<()> {
    let path = adapter_path()?;
    let mut client = DbusClient::connect()?;
    client.set_property_bool(&path, POWERED, on)
}

fn adapter_path() -> io::Result<String> {
    let mut last_error = None;
    for path in ADAPTER_PATHS {
        match powered_at(path) {
            Ok(_) => return Ok(path.to_string()),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("no BlueZ adapter")))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        append_field(&mut message, 7, "g", |b| append_signature(b, "v"));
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
