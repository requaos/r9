//! `upas/marshal`: build RFC 5322 messages with MIME attachments through
//! [`mail_builder`].

use std::sync::atomic::{AtomicU64, Ordering};

use mail_builder::MessageBuilder as Builder;
use mail_builder::headers::address::Address;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::raw::Raw;
use mail_builder::headers::text::Text;
use mail_builder::mime::{BodyPart, MimePart};

use crate::util::{now_unix, shell_quote};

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
        let message_id = self.message_id.clone().unwrap_or_else(|| {
            format!("{:x}.{}.{}@{}", date, std::process::id(), next_sequence(), self.host)
        });
        let mut builder = Builder::new()
            .from(parse_address(&self.from))
            .subject(Text::new(sanitize(&self.subject)))
            .date(Date::new(date))
            .message_id(MessageId::new(sanitize(&trim_angles(&message_id))));
        if !self.to.is_empty() {
            builder = builder.to(address_list(&self.to));
        }
        if !self.cc.is_empty() {
            builder = builder.cc(address_list(&self.cc));
        }
        for (name, value) in &self.extra_headers {
            builder = builder.header(sanitize(name), Raw::new(sanitize(value)));
        }
        let body = MimePart::new(
            ContentType::new("text/plain").attribute("charset", "utf-8"),
            BodyPart::Binary(self.body.clone().into()),
        )
        .transfer_encoding("8bit");
        if self.attachments.is_empty() {
            builder = builder.body(body);
        } else {
            let boundary = self
                .boundary
                .as_deref()
                .map(|b| sanitize(b).replace('"', ""))
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| format!("r9-{:x}-{}", date, next_sequence()));
            let mut parts = vec![body];
            for attachment in &self.attachments {
                let filename = sanitize(&attachment.filename);
                let part = MimePart::new(
                    ContentType::new(sanitize(&attachment.content_type)),
                    BodyPart::Binary(attachment.data.clone().into()),
                )
                .attachment(filename);
                parts.push(part);
            }
            builder = builder.body(MimePart::new(
                ContentType::new("multipart/mixed").attribute("boundary", boundary),
                parts,
            ));
        }
        let mut out = Vec::new();
        builder.serialize(&mut out);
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

fn trim_angles(value: &str) -> String {
    value.trim().trim_start_matches('<').trim_end_matches('>').to_owned()
}

fn parse_address(value: &str) -> Address<'static> {
    let value = sanitize(value);
    if let (Some(open), Some(close)) = (value.rfind('<'), value.rfind('>'))
        && open < close
    {
        let address = value[open + 1..close].trim();
        if !address.is_empty() {
            let name = value[..open].trim().trim_matches('"');
            return if name.is_empty() {
                Address::new_address(None::<String>, address.to_owned())
            } else {
                Address::new_address(Some(name.to_owned()), address.to_owned())
            };
        }
    }
    Address::new_address(None::<String>, value)
}

fn address_list(values: &[String]) -> Address<'static> {
    Address::new_list(values.iter().map(|value| parse_address(value)).collect())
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
            .body(b"line one\r\nline two\r\n".to_vec())
            .build();
        let message = crate::mail::parse(&raw).unwrap();
        assert_eq!(message.subject(), Some("hello"));
        assert_eq!(message.from().unwrap().first().unwrap().address(), Some("alice@example.com"));
        assert_eq!(message.to().unwrap().first().unwrap().address(), Some("bob@example.com"));
        assert_eq!(message.cc().unwrap().first().unwrap().address(), Some("carol@example.com"));
        assert_eq!(message.body_text(0).as_deref(), Some("line one\r\nline two\r\n"));
        assert!(message.date().is_some());
        assert!(message.message_id().unwrap().ends_with("@r9"));
    }

    #[test]
    fn attachments_are_multipart_base64() {
        use mail_parser::MimeHeaders;
        let raw = MessageBuilder::new("a@b")
            .to("c@d")
            .subject("with attachment")
            .body(b"the body\n".to_vec())
            .attach(Attachment::typed("notes.txt", "text/plain", b"hello attachment\n".to_vec()))
            .build();
        let message = crate::mail::parse(&raw).unwrap();
        assert_eq_parts(&message);
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("Content-Disposition: attachment"));
        assert!(text.contains("filename=\"notes.txt\""));
        let attachment = message.attachments().next().unwrap();
        assert_eq!(attachment.attachment_name(), Some("notes.txt"));
        assert_eq!(attachment.contents(), b"hello attachment\n");
    }

    fn assert_eq_parts(message: &mail_parser::Message<'_>) {
        assert_eq!(message.text_body_count(), 1);
        assert_eq!(message.body_text(0).as_deref(), Some("the body\n"));
        assert_eq!(message.attachment_count(), 1);
    }

    #[test]
    fn utf8_subjects_are_rfc2047_and_round_trip() {
        let subject = "héllo wörld — 日本語 🚙";
        let raw = MessageBuilder::new("a@b").to("c@d").subject(subject).body(Vec::new()).build();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("=?utf-8?"), "{text}");
        assert_eq!(crate::mail::subject(&raw).as_deref(), Some(subject));
    }

    #[test]
    fn nested_multipart_attachments_round_trip() {
        use mail_parser::MimeHeaders;
        let raw = MessageBuilder::new("a@b")
            .to("c@d")
            .subject("nested")
            .body(b"outer body\n".to_vec())
            .attach(Attachment::typed("one.txt", "text/plain", b"first\n".to_vec()))
            .attach(Attachment::typed(
                "two.bin",
                "application/octet-stream",
                (0..=255u8).collect::<Vec<_>>(),
            ))
            .build();
        let message = crate::mail::parse(&raw).unwrap();
        assert_eq!(message.body_text(0).as_deref(), Some("outer body\n"));
        let attachments: Vec<_> = message
            .attachments()
            .map(|part| {
                (part.attachment_name().unwrap_or_default().to_owned(), part.contents().to_vec())
            })
            .collect();
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0].0, "one.txt");
        assert_eq!(attachments[0].1, b"first\n");
        assert_eq!(attachments[1].0, "two.bin");
        assert_eq!(attachments[1].1, (0..=255u8).collect::<Vec<_>>());
    }

    #[test]
    fn non_ascii_headers_are_rfc2047_and_injection_is_stripped() {
        let raw =
            MessageBuilder::new("a@b").to("c@d").subject("héllo wörld").body(Vec::new()).build();
        assert!(crate::mail::header_present(&raw, "Subject"));
        assert_eq!(crate::mail::subject(&raw).as_deref(), Some("héllo wörld"));
        let raw =
            MessageBuilder::new("a@b\r\nBcc: evil@example.com").to("c@d").body(Vec::new()).build();
        let message = crate::mail::parse(&raw).unwrap();
        assert!(message.header("Bcc").is_none());
        assert!(crate::mail::from(&raw).unwrap().contains("Bcc: evil@example.com"));

        // Message-ID and custom boundary must also strip CRLF injection.
        let mut inj = MessageBuilder::new("a@b")
            .to("c@d")
            .attach(Attachment::typed("x.txt", "text/plain", b"x".to_vec()));
        inj.message_id = Some(String::from("id@r9>\r\nBcc: evil@example.com"));
        inj.boundary = Some(String::from("b\"\r\nX-Injected: yes"));
        let raw = inj.build();
        let parsed = crate::mail::parse(&raw).unwrap();
        assert!(parsed.header("Bcc").is_none(), "CRLF in message_id injected Bcc");
        assert!(parsed.header("X-Injected").is_none(), "CRLF in boundary injected header");
    }

    #[test]
    fn a_custom_boundary_is_used() {
        let mut builder = MessageBuilder::new("a@b").to("c@d").attach(Attachment::typed(
            "x.txt",
            "text/plain",
            b"x".to_vec(),
        ));
        builder.boundary = Some(String::from("r9-test-boundary"));
        let raw = builder.build();
        assert!(String::from_utf8_lossy(&raw).contains("boundary=\"r9-test-boundary\""));
        assert_eq!(crate::mail::parse(&raw).unwrap().attachment_count(), 1);
    }

    #[test]
    fn types_are_guessed_from_names() {
        assert_eq!(guess_type("x.txt"), "text/plain");
        assert_eq!(guess_type("X.PNG"), "image/png");
        assert_eq!(guess_type("noext"), "application/octet-stream");
    }
}
