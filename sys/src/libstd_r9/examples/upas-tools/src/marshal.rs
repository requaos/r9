//! `upas/marshal`: build RFC 5322 messages with MIME attachments.

use std::sync::atomic::{AtomicU64, Ordering};

use upas::rfc5322::encode_base64;

use crate::util::{format_rfc5322_date, now_unix, shell_quote};

/// One attachment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// The file name shown to the recipient.
    pub filename: String,
    /// The MIME type.
    pub content_type: String,
    /// The raw bytes.
    pub data: Vec<u8>,
}

impl Attachment {
    /// An attachment whose type is guessed from its name.
    pub fn new(filename: impl Into<String>, data: Vec<u8>) -> Self {
        let filename = filename.into();
        let content_type = guess_type(&filename).to_owned();
        Self { filename, content_type, data }
    }

    /// An attachment with an explicit type.
    pub fn typed(
        filename: impl Into<String>,
        content_type: impl Into<String>,
        data: Vec<u8>,
    ) -> Self {
        Self { filename: filename.into(), content_type: content_type.into(), data }
    }
}

/// A message under construction.
#[derive(Clone, Debug, Default)]
pub struct MessageBuilder {
    /// The `From` value.
    pub from: String,
    /// The `To` values.
    pub to: Vec<String>,
    /// The `Cc` values.
    pub cc: Vec<String>,
    /// The `Bcc` values; they are not written as a header.
    pub bcc: Vec<String>,
    /// The `Subject`.
    pub subject: String,
    /// The `Date`, Unix seconds; defaults to now.
    pub date: Option<i64>,
    /// The `Message-ID`; defaults to a generated one.
    pub message_id: Option<String>,
    /// Extra headers, written in order before MIME headers.
    pub extra_headers: Vec<(String, String)>,
    /// The text body.
    pub body: Vec<u8>,
    /// Attachments.
    pub attachments: Vec<Attachment>,
    /// The multipart boundary; defaults to a generated one.
    pub boundary: Option<String>,
    /// The composing host, used in `Message-ID`.
    pub host: String,
}

impl MessageBuilder {
    /// An empty message from `from`.
    pub fn new(from: impl Into<String>) -> Self {
        Self {
            from: from.into(),
            host: String::from("r9"),
            date: Some(now_unix()),
            ..Self::default()
        }
    }

    /// Add a `To` recipient.
    pub fn to(mut self, address: impl Into<String>) -> Self {
        self.to.push(address.into());
        self
    }

    /// Add a `Cc` recipient.
    pub fn cc(mut self, address: impl Into<String>) -> Self {
        self.cc.push(address.into());
        self
    }

    /// Add a `Bcc` recipient.
    pub fn bcc(mut self, address: impl Into<String>) -> Self {
        self.bcc.push(address.into());
        self
    }

    /// Set the subject.
    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = subject.into();
        self
    }

    /// Set the body.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// Add an attachment.
    pub fn attach(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// The complete message, with CRLF line endings.
    pub fn build(&self) -> Vec<u8> {
        let date = self.date.unwrap_or_else(now_unix);
        let boundary =
            self.boundary.clone().unwrap_or_else(|| format!("r9-{:x}-{}", date, next_sequence()));
        let message_id = self.message_id.clone().unwrap_or_else(|| {
            format!("<{:x}.{}.{}@{}>", date, std::process::id(), next_sequence(), self.host)
        });
        let mut out = Vec::new();
        push_header(&mut out, "From", &self.from);
        if !self.to.is_empty() {
            push_header(&mut out, "To", &self.to.join(", "));
        }
        if !self.cc.is_empty() {
            push_header(&mut out, "Cc", &self.cc.join(", "));
        }
        push_header(&mut out, "Subject", &self.subject);
        push_header(&mut out, "Date", &format_rfc5322_date(date));
        push_header(&mut out, "Message-ID", &message_id);
        for (name, value) in &self.extra_headers {
            push_header(&mut out, name, value);
        }
        push_header(&mut out, "MIME-Version", "1.0");
        if self.attachments.is_empty() {
            push_header(&mut out, "Content-Type", "text/plain; charset=utf-8");
            push_header(&mut out, "Content-Transfer-Encoding", "8bit");
            out.extend_from_slice(b"\r\n");
            push_crlf(&mut out, &self.body);
            return out;
        }
        push_header(&mut out, "Content-Type", &format!("multipart/mixed; boundary=\"{boundary}\""));
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        out.extend_from_slice(b"Content-Type: text/plain; charset=utf-8\r\n");
        out.extend_from_slice(b"Content-Transfer-Encoding: 8bit\r\n\r\n");
        push_crlf(&mut out, &self.body);
        for attachment in &self.attachments {
            out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            out.extend_from_slice(
                format!(
                    "Content-Type: {}; name=\"{}\"\r\n",
                    attachment.content_type,
                    sanitize(&attachment.filename)
                )
                .as_bytes(),
            );
            out.extend_from_slice(b"Content-Transfer-Encoding: base64\r\n");
            out.extend_from_slice(
                format!(
                    "Content-Disposition: attachment; filename=\"{}\"\r\n\r\n",
                    sanitize(&attachment.filename)
                )
                .as_bytes(),
            );
            let encoded = encode_base64(&attachment.data);
            for line in encoded.as_bytes().chunks(76) {
                out.extend_from_slice(line);
                out.extend_from_slice(b"\r\n");
            }
        }
        out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        out
    }

    /// The message as text, lossily.
    pub fn build_text(&self) -> String {
        String::from_utf8_lossy(&self.build()).into_owned()
    }

    /// A `mail`-like command line for a sender, used by `nedmail`'s reply.
    pub fn command_hint(&self) -> String {
        format!("upas-tools marshal -f {} -t {}", shell_quote(&self.from), quote_all(&self.to))
    }
}

fn quote_all(values: &[String]) -> String {
    values.iter().map(|value| shell_quote(value)).collect::<Vec<_>>().join(" ")
}

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn next_sequence() -> u64 {
    SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

fn sanitize(value: &str) -> String {
    value.chars().map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch }).collect()
}

fn push_header(out: &mut Vec<u8>, name: &str, value: &str) {
    let value = sanitize(value);
    let line = format!("{name}: {value}");
    if line.len() <= 78 && value.is_ascii() {
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
        return;
    }
    if !value.is_ascii() {
        let encoded = encode_rfc2047(&value);
        out.extend_from_slice(format!("{name}: {encoded}\r\n").as_bytes());
        return;
    }
    out.extend_from_slice(format!("{name}: ").as_bytes());
    let mut column = name.len() + 2;
    let mut first = true;
    for word in value.split_whitespace() {
        let width = word.chars().count();
        if !first {
            if column + 1 + width > 76 {
                out.extend_from_slice(b"\r\n\t");
                column = 8;
            } else {
                out.push(b' ');
                column += 1;
            }
        }
        out.extend_from_slice(word.as_bytes());
        column += width;
        first = false;
    }
    out.extend_from_slice(b"\r\n");
}

fn encode_rfc2047(value: &str) -> String {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in value.chars() {
        let encoded = encode_q_char(ch);
        if current.len() + encoded.len() > 40 {
            words.push(std::mem::take(&mut current));
        }
        current.push_str(&encoded);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words.into_iter().map(|word| format!("=?utf-8?q?{word}?=")).collect::<Vec<_>>().join(" ")
}

fn encode_q_char(ch: char) -> String {
    if ch.is_ascii_alphanumeric() || b"!*+-/".contains(&(ch as u8)) {
        ch.to_string()
    } else if ch == ' ' {
        String::from("_")
    } else {
        let mut buffer = [0u8; 4];
        ch.encode_utf8(&mut buffer).bytes().map(|byte| format!("={byte:02X}")).collect()
    }
}

fn push_crlf(out: &mut Vec<u8>, body: &[u8]) {
    for line in body.split(|&byte| byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    if body.ends_with(b"\n") {
        out.truncate(out.len().saturating_sub(2));
    }
}

/// Guess a MIME type from a file name.
pub fn guess_type(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    match lower.rsplit_once('.').map(|(_, extension)| extension) {
        Some("txt" | "text" | "log") => "text/plain",
        Some("html" | "htm") => "text/html",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("zip") => "application/zip",
        Some("gz" | "tgz") => "application/gzip",
        Some("tar") => "application/x-tar",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_message_parses_back() {
        let raw = MessageBuilder::new("Alice <alice@example.com>")
            .to("Bob <bob@example.com>")
            .cc("carol@example.com")
            .subject("hello")
            .body(b"line one\nline two\n".to_vec())
            .build();
        let message = upas::Message::parse(&raw);
        assert_eq!(message.subject().as_deref(), Some("hello"));
        assert_eq!(message.from_addresses()[0].address, "alice@example.com");
        assert_eq!(message.to_addresses()[0].address, "bob@example.com");
        assert_eq!(message.cc_addresses()[0].address, "carol@example.com");
        assert_eq!(message.body, b"line one\r\nline two\r\n");
        assert!(message.header_value("Date").is_some());
        assert!(message.header_value("Message-ID").unwrap().ends_with('>'));
    }

    #[test]
    fn attachments_are_multipart_base64() {
        let raw = MessageBuilder::new("a@b")
            .to("c@d")
            .subject("with attachment")
            .body(b"the body\n".to_vec())
            .attach(Attachment::typed("notes.txt", "text/plain", b"hello attachment\n".to_vec()))
            .build();
        let message = upas::Message::parse(&raw);
        assert!(message.content_type().is_multipart());
        let parts = message.parts();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].decoded_body(), b"the body");
        assert_eq!(parts[1].decoded_body(), b"hello attachment\n");
        assert_eq!(parts[1].content_type().full_type(), "text/plain");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("Content-Disposition: attachment; filename=\"notes.txt\""));
    }

    #[test]
    fn non_ascii_headers_are_rfc2047_and_injection_is_stripped() {
        let raw =
            MessageBuilder::new("a@b").to("c@d").subject("héllo wörld").body(Vec::new()).build();
        let message = upas::Message::parse(&raw);
        assert!(message.header_value("Subject").unwrap().starts_with("=?utf-8?q?"));
        let raw =
            MessageBuilder::new("a@b\r\nBcc: evil@example.com").to("c@d").body(Vec::new()).build();
        let message = upas::Message::parse(&raw);
        assert!(message.header_value("Bcc").is_none());
        assert!(message.header_value("From").unwrap().contains("Bcc: evil@example.com"));
    }

    #[test]
    fn types_are_guessed_from_names() {
        assert_eq!(guess_type("x.txt"), "text/plain");
        assert_eq!(guess_type("X.PNG"), "image/png");
        assert_eq!(guess_type("noext"), "application/octet-stream");
    }
}
