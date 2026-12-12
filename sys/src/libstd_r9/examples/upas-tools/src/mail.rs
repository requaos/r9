//! Message inspection through [`mail_parser`]: RFC 2047 header decoding,
//! nested multipart walking and transfer decoding.

use mail_parser::{Addr, Address, HeaderValue, Message, MessageParser};

/// Parse a message, or answer `None` for input the parser rejects.
pub fn parse(raw: &[u8]) -> Option<Message<'_>> {
    MessageParser::default().parse(raw)
}

/// The decoded `Subject`.
pub fn subject(raw: &[u8]) -> Option<String> {
    parse(raw)?.subject().map(str::to_owned)
}

/// The decoded `From` addresses as display text.
pub fn from(raw: &[u8]) -> Option<String> {
    parse(raw)?.from().map(address_text)
}

/// The decoded `Date`.
pub fn date(raw: &[u8]) -> Option<mail_parser::DateTime> {
    parse(raw)?.date().copied()
}

/// The `Message-ID` without its angle brackets.
pub fn message_id(raw: &[u8]) -> Option<String> {
    parse(raw)?.message_id().map(str::to_owned)
}

/// Whether a header field is present.
pub fn header_present(raw: &[u8], name: &str) -> bool {
    parse(raw).is_some_and(|message| message.header(name).is_some())
}

/// One decoded header value, or `None` when the field is absent.
pub fn header(raw: &[u8], name: &str) -> Option<String> {
    let message = parse(raw)?;
    let header = message.header(name)?;
    Some(match header {
        HeaderValue::DateTime(_) | HeaderValue::Received(_) => {
            message.header_raw(name).unwrap_or_default().trim().to_owned()
        }
        other => header_value_text(other),
    })
}

/// Every header as `name: value`, decoded and unfolded.
pub fn headers_text(raw: &[u8]) -> String {
    let Some(message) = parse(raw) else {
        return String::new();
    };
    message
        .headers()
        .iter()
        .map(|header| {
            let value = match &header.value {
                HeaderValue::DateTime(_) | HeaderValue::Received(_) => {
                    message.header_raw(header.name.as_str()).unwrap_or_default().trim().to_owned()
                }
                other => header_value_text(other),
            };
            format!("{}: {value}", header.name.as_str())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The first `text/plain` body, decoded.
pub fn body_text(raw: &[u8]) -> String {
    let Some(message) = parse(raw) else {
        return String::new();
    };
    message.body_text(0).map(|text| text.into_owned()).unwrap_or_default()
}

/// Render an address list.
pub fn address_text(address: &Address<'_>) -> String {
    address.iter().map(addr_text).collect::<Vec<_>>().join(", ")
}

fn addr_text(addr: &Addr<'_>) -> String {
    match (addr.name(), addr.address()) {
        (Some(name), Some(address)) => format!("{name} <{address}>"),
        (Some(name), None) => name.to_owned(),
        (None, Some(address)) => address.to_owned(),
        (None, None) => String::new(),
    }
}

fn header_value_text(value: &HeaderValue<'_>) -> String {
    match value {
        HeaderValue::Address(address) => address_text(address),
        HeaderValue::Text(text) => text.to_string(),
        HeaderValue::TextList(list) => list.join(", "),
        HeaderValue::DateTime(date) => format!(
            "{:02}-{:02}-{:04} {:02}:{:02}:{:02}",
            date.day, date.month, date.year, date.hour, date.minute, date.second
        ),
        HeaderValue::ContentType(content_type) => {
            let mut out = content_type.c_type.to_string();
            if let Some(subtype) = &content_type.c_subtype {
                out.push('/');
                out.push_str(subtype);
            }
            if let Some(attributes) = &content_type.attributes {
                for attribute in attributes {
                    out.push_str(&format!("; {}={}", attribute.name, attribute.value));
                }
            }
            out
        }
        HeaderValue::Received(_) | HeaderValue::Empty => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc2047_subjects_and_addresses_decode() {
        let raw = b"From: =?utf-8?q?Glenda_the_Gopher?= <glenda@example.com>\r\n\
Subject: =?utf-8?B?Y2Fmw6kgYXUgbGFpdA==?=\r\n\
Date: Mon, 2 Jan 2006 15:04:05 -0700\r\n\
Message-ID: <id@example.com>\r\n\r\nbody\r\n";
        assert_eq!(subject(raw).as_deref(), Some("café au lait"));
        assert_eq!(from(raw).as_deref(), Some("Glenda the Gopher <glenda@example.com>"));
        assert_eq!(date(raw).unwrap().year, 2006);
        assert_eq!(message_id(raw).as_deref(), Some("id@example.com"));
        assert!(header_present(raw, "From"));
        assert!(!header_present(raw, "Bcc"));
        assert!(headers_text(raw).contains("café au lait"));
    }

    #[test]
    fn bodies_decode_through_nested_multiparts() {
        let raw = b"From: a@b\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\r\n\
--outer\r\n\
Content-Type: multipart/alternative; boundary=\"inner\"\r\n\r\n\
--inner\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
aMOpbGxv\r\n\
--inner--\r\n\
--outer--\r\n";
        assert_eq!(body_text(raw), "héllo");
    }

    #[test]
    fn malformed_input_is_total() {
        assert_eq!(subject(b"not a message"), None);
        assert_eq!(body_text(b""), "");
        let _ = headers_text(b"\xff");
    }
}
