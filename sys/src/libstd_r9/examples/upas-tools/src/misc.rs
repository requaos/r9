//! `upas/unesc` (RFC 2047-style `=?...?=` escapes) and `upas/vf` (wrapping
//! suspect executable attachments).

use upas::{ContentType, Message};

/// Interpret `=?charset?encoding?text?=` escapes, as `upas/unesc` does.
pub fn unescape(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut at = 0;
    while at < input.len() {
        if input[at] != b'=' {
            out.push(input[at]);
            at += 1;
            continue;
        }
        if input.get(at + 1) != Some(&b'?') {
            out.push(b'=');
            at += 1;
            if let Some(&next) = input.get(at) {
                out.push(next);
                at += 1;
            }
            continue;
        }
        at += 2;
        while at < input.len() && input[at] != b'?' {
            at += 1;
        }
        if at < input.len() {
            at += 1;
        }
        while at < input.len() && input[at] != b'?' {
            at += 1;
        }
        if at < input.len() {
            at += 1;
        }
        while at < input.len() && input[at] != b'?' {
            if input[at] == b'='
                && at + 2 < input.len()
                && let (Some(high), Some(low)) = (hex(input[at + 1]), hex(input[at + 2]))
            {
                out.push((high << 4) | low);
                at += 3;
                continue;
            }
            out.push(input[at]);
            at += 1;
        }
        if at < input.len() {
            at += 1;
        }
        if input.get(at) == Some(&b'=') {
            at += 1;
        }
    }
    out
}

fn hex(byte: u8) -> Option<u8> {
    Some(match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => return None,
    })
}

/// What `vf` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VfReport {
    /// The sanitised message.
    pub message: Vec<u8>,
    /// Names of the attachments that were wrapped.
    pub wrapped: Vec<String>,
}

/// Whether a file name has an executable extension.
pub fn dangerous_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let extension = lower.rsplit_once('.').map(|(_, extension)| extension).unwrap_or("");
    matches!(
        extension,
        "exe"
            | "scr"
            | "bat"
            | "cmd"
            | "com"
            | "pif"
            | "vbs"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "msi"
            | "msp"
            | "mst"
            | "cpl"
            | "hta"
            | "jar"
            | "reg"
            | "lnk"
    )
}

/// Whether a content type names executable content.
pub fn dangerous_type(content_type: &ContentType) -> bool {
    let full = content_type.full_type();
    matches!(
        full.as_str(),
        "application/x-msdownload"
            | "application/x-dosexec"
            | "application/x-msdos-program"
            | "application/vnd.microsoft.portable-executable"
            | "application/x-executable"
    )
}

fn filename_of(message: &Message) -> Option<String> {
    if let Some(disposition) = message.header_value("Content-Disposition") {
        let lower = disposition.to_ascii_lowercase();
        if let Some(at) = lower.find("filename=") {
            let value = disposition[at + "filename=".len()..].trim_start();
            let parsed = if let Some(rest) = value.strip_prefix('"') {
                match rest.find('"') {
                    Some(end) => &rest[..end],
                    None => rest,
                }
            } else {
                value.split(';').next().unwrap_or(value).trim()
            };
            if !parsed.is_empty() {
                return Some(parsed.to_owned());
            }
        }
    }
    message.content_type().param("name").map(str::to_owned)
}

/// Scan a message and wrap every suspect attachment, or refuse it when
/// `reject` is set.
pub fn sanitize(raw: &[u8], reject: bool) -> Result<VfReport, String> {
    let message = Message::parse(raw);
    let parts = message.parts();
    if parts.is_empty() {
        if suspect(&message) {
            if reject {
                return Err(String::from("executable attachment refused"));
            }
            let name = filename_of(&message).unwrap_or_else(|| String::from("file"));
            return Ok(VfReport { message: wrap_single(raw, &name), wrapped: vec![name] });
        }
        return Ok(VfReport { message: raw.to_vec(), wrapped: Vec::new() });
    }
    let dangers: Vec<bool> = parts.iter().map(suspect).collect();
    if !dangers.iter().any(|danger| *danger) {
        return Ok(VfReport { message: raw.to_vec(), wrapped: Vec::new() });
    }
    if reject {
        return Err(String::from("executable attachment refused"));
    }
    let mut wrapped = Vec::new();
    let mut rebuilt = Vec::new();
    let boundary = "r9-vf-boundary";
    for (part, dangerous) in parts.iter().zip(dangers) {
        if dangerous {
            let name = filename_of(part).unwrap_or_else(|| String::from("file"));
            wrapped.push(name.clone());
            rebuilt.push(warning_part(&name));
            rebuilt.push(sanitised_part(part, &name));
        } else {
            rebuilt.push(part.raw());
        }
    }
    let mut out = Vec::new();
    for header in &message.headers {
        if header.name.eq_ignore_ascii_case("content-type")
            || header.name.eq_ignore_ascii_case("content-transfer-encoding")
            || header.name.eq_ignore_ascii_case("mime-version")
        {
            continue;
        }
        out.extend_from_slice(format!("{}: {}\r\n", header.name, header.value).as_bytes());
    }
    out.extend_from_slice(b"MIME-Version: 1.0\r\n");
    out.extend_from_slice(
        format!("Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n").as_bytes(),
    );
    for part in rebuilt {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        out.extend_from_slice(&part);
        if !part.ends_with(b"\n") {
            out.extend_from_slice(b"\r\n");
        }
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(VfReport { message: out, wrapped })
}

fn suspect(message: &Message) -> bool {
    let name_bad = filename_of(message).is_some_and(|name| dangerous_name(&name));
    name_bad || dangerous_type(&message.content_type())
}

fn wrap_single(raw: &[u8], name: &str) -> Vec<u8> {
    let message = Message::parse(raw);
    let boundary = "r9-vf-boundary";
    let mut out = Vec::new();
    for header in &message.headers {
        if header.name.eq_ignore_ascii_case("content-type")
            || header.name.eq_ignore_ascii_case("content-transfer-encoding")
            || header.name.eq_ignore_ascii_case("mime-version")
        {
            continue;
        }
        out.extend_from_slice(format!("{}: {}\r\n", header.name, header.value).as_bytes());
    }
    out.extend_from_slice(b"MIME-Version: 1.0\r\n");
    out.extend_from_slice(
        format!("Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n").as_bytes(),
    );
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(&warning_part(name));
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(&sanitised_part(&message, name));
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

fn warning_part(name: &str) -> Vec<u8> {
    let text = format!(
        "from postmaster@r9:\nThe attachment {name} was wrapped because executable content\ncannot be proven harmless.  Its content headers were changed.\n"
    );
    format!(
        "Content-Type: text/plain; charset=us-ascii\r\nContent-Transfer-Encoding: 7bit\r\n\r\n{text}"
    )
    .into_bytes()
}

fn sanitised_part(part: &Message, name: &str) -> Vec<u8> {
    let clean_name: String = name
        .chars()
        .filter(|&ch| ch != '\r' && ch != '\n' && ch != '"')
        .collect();
    let safe_name = format!("{clean_name}.suspect");
    let encoding = part.transfer_encoding();
    let mut out = Vec::new();
    for header in &part.headers {
        if header.name.to_ascii_lowercase().starts_with("content-") {
            continue;
        }
        out.extend_from_slice(format!("{}: {}\r\n", header.name, header.value).as_bytes());
    }
    out.extend_from_slice(b"Content-Type: application/octet-stream\r\n");
    out.extend_from_slice(
        format!("Content-Disposition: attachment; filename=\"{safe_name}\"\r\n").as_bytes(),
    );
    if encoding != "7bit" {
        out.extend_from_slice(format!("Content-Transfer-Encoding: {encoding}\r\n").as_bytes());
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&part.body);
    if !out.ends_with(b"\n") {
        out.extend_from_slice(b"\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marshal::{Attachment, MessageBuilder};

    #[test]
    fn unescape_reads_the_plan9_escape_shape() {
        assert_eq!(unescape(b"plain text"), b"plain text");
        assert_eq!(unescape(b"=?utf-8?q?caf=C3=A9?="), "café".as_bytes());
        assert_eq!(unescape(b"a=?foo?bar?hello world?=b"), b"ahello worldb");
        assert_eq!(unescape(b"x=yz"), b"x=yz");
        assert_eq!(unescape(b"end="), b"end=");
        assert_eq!(unescape(b"="), b"=");
    }

    #[test]
    fn dangerous_names_and_types_are_known() {
        assert!(dangerous_name("setup.exe"));
        assert!(dangerous_name("A.SCR"));
        assert!(!dangerous_name("notes.txt"));
        assert!(dangerous_type(&ContentType::parse("application/x-msdownload")));
        assert!(!dangerous_type(&ContentType::parse("text/plain")));
    }

    #[test]
    fn clean_messages_pass_through() {
        let raw = MessageBuilder::new("a@b")
            .to("c@d")
            .subject("clean")
            .attach(Attachment::typed("notes.txt", "text/plain", b"hello".to_vec()))
            .build();
        let report = sanitize(&raw, false).unwrap();
        assert_eq!(report.message, raw);
        assert!(report.wrapped.is_empty());
    }

    #[test]
    fn executable_attachments_are_wrapped() {
        let raw = MessageBuilder::new("a@b")
            .to("c@d")
            .subject("virus")
            .attach(Attachment::typed(
                "setup.exe",
                "application/x-msdownload",
                b"MZ payload".to_vec(),
            ))
            .build();
        let report = sanitize(&raw, false).unwrap();
        assert_eq!(report.wrapped, vec![String::from("setup.exe")]);
        let parsed = Message::parse(&report.message);
        assert!(parsed.content_type().is_multipart());
        let parts = parsed.parts();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].content_type().full_type(), "text/plain");
        assert!(String::from_utf8_lossy(&parts[1].body).contains("setup.exe"));
        assert_eq!(parts[2].content_type().full_type(), "application/octet-stream");
        assert!(
            parts[2].header_value("Content-Disposition").unwrap().contains("setup.exe.suspect")
        );
        assert_eq!(parts[2].decoded_body(), b"MZ payload");
        assert!(sanitize(&raw, true).is_err());
    }

    #[test]
    fn a_single_dangerous_part_is_wrapped() {
        let raw = b"From: a@b\r\nSubject: x\r\nContent-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"run.bat\"\r\n\r\npayload\r\n";
        let report = sanitize(raw, false).unwrap();
        assert_eq!(report.wrapped, vec![String::from("run.bat")]);
        let parsed = Message::parse(&report.message);
        assert_eq!(parsed.parts().len(), 2);
    }

    #[test]
    fn vf_catches_filename_with_trailing_disposition_parameters() {
        let raw = b"From: a@b\r\nSubject: x\r\nContent-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"malware.exe\"; size=42\r\n\r\nMZ\r\n";
        let report = sanitize(raw, false).unwrap();
        assert_eq!(report.wrapped, vec![String::from("malware.exe")]);
        assert!(sanitize(raw, true).is_err());
    }
}
