//! Contract A (devether Wi-Fi) and Contract B (factotum Wi-Fi credential)
//! wire formats.  Every spelling is exact; parsers are strict about
//! canonical escapes and reject control bytes.

use std::fmt;

use r9_cmdlib::{quote, tokenize};

use crate::secret::SecretString;

pub const MAX_ETHERS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireError(pub String);

impl WireError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WireError {}

type WireResult<T> = Result<T, WireError>;

fn err<T>(message: impl Into<String>) -> WireResult<T> {
    Err(WireError::new(message))
}

// ---------------------------------------------------------------------------
// Contract A escaping: uppercase %HH for '%', bytes <= 0x20 and 0x7F.
// ---------------------------------------------------------------------------

pub fn escape_wifi_value(value: &str) -> String {
    let mut out = Vec::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte == b'%' || byte <= 0x20 || byte == 0x7f {
            out.push(b'%');
            out.push(hex_upper(byte >> 4) as u8);
            out.push(hex_upper(byte & 0x0f) as u8);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).expect("escaped UTF-8 stays valid UTF-8")
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        _ => (b'A' + (nibble - 10)) as char,
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn needs_wifi_escape(byte: u8) -> bool {
    byte == b'%' || byte <= 0x20 || byte == 0x7f
}

/// Decode a Contract A escaped value.  Only escapes of bytes that need
/// escaping are accepted, with uppercase hex digits; a raw control byte or
/// raw `%` is rejected.
pub fn unescape_wifi_value(text: &str) -> WireResult<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'%' {
            if i + 2 >= bytes.len() {
                return err("truncated percent escape");
            }
            let Some(hi) = hex_value(bytes[i + 1]) else {
                return err("non-canonical percent escape");
            };
            let Some(lo) = hex_value(bytes[i + 2]) else {
                return err("non-canonical percent escape");
            };
            let decoded = (hi << 4) | lo;
            if !needs_wifi_escape(decoded) {
                return err("percent escape of a literal byte");
            }
            out.push(decoded);
            i += 3;
        } else {
            if byte <= 0x20 || byte == 0x7f {
                return err("raw control byte in escaped value");
            }
            out.push(byte);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| WireError::new("escaped value is not valid UTF-8"))
}

// ---------------------------------------------------------------------------
// Contract A: wifistatus
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum WifiSecurity {
    Open,
    Wpa2,
    Wpa3,
}

impl WifiSecurity {
    pub fn parse(text: &str) -> WireResult<Self> {
        match text {
            "open" => Ok(Self::Open),
            "wpa2" => Ok(Self::Wpa2),
            "wpa3" => Ok(Self::Wpa3),
            other => err(format!("bad security {other:?}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Wpa2 => "wpa2",
            Self::Wpa3 => "wpa3",
        }
    }

    pub fn is_secured(self) -> bool {
        !matches!(self, Self::Open)
    }
}

impl fmt::Display for WifiSecurity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum WifiState {
    Disconnected,
    Scanning,
    Associating,
    Connected,
}

impl WifiState {
    pub fn parse(text: &str) -> WireResult<Self> {
        match text {
            "disconnected" => Ok(Self::Disconnected),
            "scanning" => Ok(Self::Scanning),
            "associating" => Ok(Self::Associating),
            "connected" => Ok(Self::Connected),
            other => err(format!("bad wifi state {other:?}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Scanning => "scanning",
            Self::Associating => "associating",
            Self::Connected => "connected",
        }
    }
}

impl fmt::Display for WifiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiStatus {
    pub state: WifiState,
    pub essid: String,
    pub bssid: String,
    pub rssi: i32,
    pub channel: u32,
    pub security: WifiSecurity,
    pub link_up: bool,
}

impl Default for WifiStatus {
    fn default() -> Self {
        Self {
            state: WifiState::Disconnected,
            essid: String::new(),
            bssid: String::new(),
            rssi: 0,
            channel: 0,
            security: WifiSecurity::Open,
            link_up: false,
        }
    }
}

const WIFI_STATUS_KEYS: [&str; 7] =
    ["state", "essid", "bssid", "rssi", "channel", "security", "link"];

fn validate_bssid(text: &str) -> WireResult<()> {
    if text.is_empty() {
        return Ok(());
    }
    let bytes = text.as_bytes();
    if bytes.len() != 17 {
        return err("bad bssid length");
    }
    for (i, &b) in bytes.iter().enumerate() {
        if i % 3 == 2 {
            if b != b':' {
                return err("bad bssid separator");
            }
        } else if !(b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return err("bad bssid digit");
        }
    }
    Ok(())
}

pub fn parse_wifi_status(text: &str) -> WireResult<WifiStatus> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines: Vec<&str> = body.split('\n').collect();
    if lines.len() != 7 {
        return err(format!("wifistatus has {} lines, expected 7", lines.len()));
    }
    let mut values: Vec<&str> = Vec::with_capacity(7);
    for (line, expected) in lines.iter().zip(WIFI_STATUS_KEYS.iter()) {
        let Some((key, value)) = line.split_once('=') else {
            return err(format!("wifistatus line missing '=': {line:?}"));
        };
        if key != *expected {
            return err(format!("wifistatus key {key:?}, expected {expected:?}"));
        }
        values.push(value);
    }
    let state = WifiState::parse(values[0])?;
    let essid = unescape_wifi_value(values[1])?;
    let bssid = values[2].to_string();
    validate_bssid(&bssid)?;
    let rssi: i32 = values[3].parse().map_err(|_| WireError::new("bad wifistatus rssi"))?;
    let channel: u32 = values[4].parse().map_err(|_| WireError::new("bad wifistatus channel"))?;
    let security = WifiSecurity::parse(values[5])?;
    let link_up = match values[6] {
        "up" => true,
        "down" => false,
        other => return err(format!("bad wifistatus link {other:?}")),
    };
    Ok(WifiStatus { state, essid, bssid, rssi, channel, security, link_up })
}

pub fn format_wifi_status(status: &WifiStatus) -> String {
    format!(
        "state={}\nessid={}\nbssid={}\nrssi={}\nchannel={}\nsecurity={}\nlink={}\n",
        status.state.as_str(),
        escape_wifi_value(&status.essid),
        status.bssid,
        status.rssi,
        status.channel,
        status.security.as_str(),
        if status.link_up { "up" } else { "down" },
    )
}

// ---------------------------------------------------------------------------
// Contract A: wifiscan
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanEntry {
    pub essid: String,
    pub bssid: String,
    pub rssi: i32,
    pub channel: u32,
    pub security: WifiSecurity,
    pub connected: bool,
}

pub fn parse_wifi_scan(text: &str) -> WireResult<Vec<ScanEntry>> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for line in body.split('\n') {
        if line.is_empty() {
            return err("empty wifiscan line");
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 6 {
            return err(format!("wifiscan line has {} fields, expected 6", fields.len()));
        }
        let essid = unescape_wifi_value(fields[0])?;
        let bssid = fields[1].to_string();
        validate_bssid(&bssid)?;
        let rssi: i32 = fields[2].parse().map_err(|_| WireError::new("bad wifiscan rssi"))?;
        let channel: u32 = fields[3].parse().map_err(|_| WireError::new("bad wifiscan channel"))?;
        let security = WifiSecurity::parse(fields[4])?;
        let connected = match fields[5] {
            "0" => false,
            "1" => true,
            other => return err(format!("bad wifiscan connected flag {other:?}")),
        };
        entries.push(ScanEntry { essid, bssid, rssi, channel, security, connected });
    }
    Ok(entries)
}

pub fn format_wifi_scan(entries: &[ScanEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        out.push_str(&escape_wifi_value(&entry.essid));
        out.push('\t');
        out.push_str(&entry.bssid);
        out.push('\t');
        out.push_str(&entry.rssi.to_string());
        out.push('\t');
        out.push_str(&entry.channel.to_string());
        out.push('\t');
        out.push_str(entry.security.as_str());
        out.push('\t');
        out.push(if entry.connected { '1' } else { '0' });
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Contract A: wifictl verbs
// ---------------------------------------------------------------------------

pub fn format_wifictl_scan() -> String {
    "scan\n".to_string()
}

pub fn format_wifictl_disconnect() -> String {
    "disconnect\n".to_string()
}

pub fn format_wifictl_connect(
    essid: &str,
    security: WifiSecurity,
    psk: Option<&str>,
) -> WireResult<String> {
    if essid.is_empty() {
        return err("empty essid");
    }
    let mut line =
        format!("connect essid={} security={}", escape_wifi_value(essid), security.as_str());
    match (security, psk) {
        (WifiSecurity::Open, None) => {}
        (WifiSecurity::Open, Some(_)) => {
            return err("open network must not carry a psk");
        }
        (_, Some("")) => {
            return err("empty psk");
        }
        (_, Some(secret)) => {
            line.push_str(" psk=");
            line.push_str(&escape_wifi_value(secret));
        }
        (_, None) => {
            return err("secured network requires a psk");
        }
    }
    line.push('\n');
    Ok(line)
}

// ---------------------------------------------------------------------------
// Contract B: factotum Wi-Fi credential tuple
// ---------------------------------------------------------------------------

/// Validate an SSID or secret for a factotum Wi-Fi tuple: non-empty and no
/// byte < 0x20 or 0x7F (which includes LF, CR and NUL).
pub fn validate_wifi_credential_value(value: &str, what: &str) -> WireResult<()> {
    if value.is_empty() {
        return err(format!("empty {what}"));
    }
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return err(format!("control byte in {what}"));
    }
    Ok(())
}

pub fn format_key_ctl_line(essid: &str, secret: &str) -> WireResult<String> {
    validate_wifi_credential_value(essid, "essid")?;
    validate_wifi_credential_value(secret, "password")?;
    Ok(format!(
        "key proto=pass service=wifi essid={} user=wifi !password={}\n",
        quote(essid),
        quote(secret)
    ))
}

/// The masked listing line factotum emits on `/mnt/factotum/ctl`.
pub fn format_ctl_list_line(essid: &str) -> WireResult<String> {
    validate_wifi_credential_value(essid, "essid")?;
    Ok(format!("key proto=pass service=wifi essid={} user=wifi !password?\n", quote(essid)))
}

pub fn format_delkey_ctl_line(essid: &str) -> WireResult<String> {
    validate_wifi_credential_value(essid, "essid")?;
    Ok(format!("delkey proto=pass service=wifi essid={}\n", quote(essid)))
}

pub fn format_rpc_start(essid: &str) -> WireResult<String> {
    validate_wifi_credential_value(essid, "essid")?;
    Ok(format!("start proto=pass service=wifi essid={} user=wifi", quote(essid)))
}

pub fn format_rpc_read() -> &'static str {
    "read"
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtlKey {
    /// Public `name=value` attributes in line order.
    pub public: Vec<(String, String)>,
    /// Private attribute names with the listing's trailing `?` stripped
    /// (for example `!password`).
    pub private_masked: Vec<String>,
}

impl CtlKey {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.public.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    pub fn has_private_masked(&self, name: &str) -> bool {
        self.private_masked.iter().any(|n| n == name)
    }

    pub fn is_wifi_pass(&self) -> bool {
        self.get("proto") == Some("pass")
            && self.get("service") == Some("wifi")
            && self.get("essid").is_some_and(|essid| !essid.is_empty())
            && self.has_private_masked("!password")
    }

    pub fn wifi_essid(&self) -> Option<&str> {
        if self.is_wifi_pass() { self.get("essid") } else { None }
    }
}

/// Parse one `/mnt/factotum/ctl` key line using Plan 9 tokenization.
pub fn parse_ctl_line(line: &str) -> Option<CtlKey> {
    let line = line.trim_end_matches(['\r', '\n']);
    let words = tokenize(line).ok()?;
    let mut words_iter = words.iter();
    if words_iter.next()? != "key" {
        return None;
    }
    let mut public = Vec::new();
    let mut private_masked = Vec::new();
    for word in words_iter {
        if let Some((name, value)) = word.split_once('=') {
            if name.is_empty() {
                return None;
            }
            public.push((name.to_string(), value.to_string()));
        } else if let Some(name) = word.strip_suffix('?') {
            if name.is_empty() {
                return None;
            }
            private_masked.push(name.to_string());
        } else {
            return None;
        }
    }
    Some(CtlKey { public, private_masked })
}

pub fn parse_ctl_keys(text: &str) -> Vec<CtlKey> {
    text.lines().filter_map(parse_ctl_line).collect()
}

/// Saved Wi-Fi SSIDs present in `/mnt/factotum/ctl`, in line order with
/// duplicates collapsed; values are never exposed from private attributes.
pub fn parse_saved_essids(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for key in parse_ctl_keys(text) {
        if let Some(essid) = key.wifi_essid() {
            let essid = essid.to_string();
            if !out.contains(&essid) {
                out.push(essid);
            }
        }
    }
    out
}

/// Parse the `ok` reply to `start ...`; error/needkey replies come back as
/// `Err` with the server's message preserved.
pub fn parse_rpc_start_reply(text: &str) -> Result<(), String> {
    let line = clean_rpc_line(text);
    if line == "ok" {
        return Ok(());
    }
    if line.starts_with("error ") || line.starts_with("needkey ") || line.starts_with("phase ") {
        return Err(line.to_string());
    }
    Err(format!("unexpected factotum reply: {line}"))
}

/// Parse the reply to `read`:
///   ok wifi <quoted-secret>          (pass.c format)
///   ok user=<quoted-user> <secret>   (accepted alternate spelling)
pub fn parse_rpc_read_reply(text: &str) -> Result<SecretString, String> {
    let line = clean_rpc_line(text);
    if line.starts_with("error ") || line.starts_with("needkey ") || line.starts_with("phase ") {
        return Err(line.to_string());
    }
    let Some(rest) = line.strip_prefix("ok") else {
        return Err(format!("unexpected factotum reply: {line}"));
    };
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return Err(format!("unexpected factotum reply: {line}"));
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    if rest.is_empty() {
        return Err("factotum read reply has no secret".to_string());
    }
    let mut words = tokenize(rest).map_err(|e| format!("factotum reply tokenize: {e}"))?;
    let secret = match words.as_slice() {
        [_first, second, ..] => secret_or_error(second),
        [_only] => Err("factotum read reply missing secret word".to_string()),
        [] => Err("factotum read reply is empty".to_string()),
    };
    for word in &mut words {
        crate::secret::zeroize_string(word);
    }
    secret.map(SecretString::from_string)
}

fn secret_or_error(secret: &str) -> Result<String, String> {
    if secret.is_empty() {
        return Err("factotum read reply has empty secret".to_string());
    }
    Ok(secret.to_string())
}

fn clean_rpc_line(text: &str) -> &str {
    text.trim_end_matches(['\0', '\r', '\n'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_round_trip_includes_specials_and_unicode() {
        for value in [
            "plain",
            "my net",
            "100%",
            "quote'here",
            "Caf\u{00e9} \u{2603}",
            "tab\there",
            "line\nbreak",
            "del\u{7f}",
            "a b%c'd",
        ] {
            let escaped = escape_wifi_value(value);
            assert_eq!(unescape_wifi_value(&escaped).unwrap(), value, "{value:?}");
        }
        assert_eq!(escape_wifi_value("Caf\u{00e9} Net"), "Caf\u{00e9}%20Net");
        assert_eq!(escape_wifi_value("a%b"), "a%25b");
        assert!(unescape_wifi_value("%41").is_err());
        assert!(unescape_wifi_value("%2f").is_err());
        assert!(unescape_wifi_value("%").is_err());
        assert!(unescape_wifi_value("bad\nvalue").is_err());
        assert!(unescape_wifi_value("%FF").is_err());
    }
}
