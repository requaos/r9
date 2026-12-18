//! Pure URL parsing, baseurl resolution and injection bounds.

#![forbid(unsafe_code)]

use webfs::http::{decode_chunked, validate_header_name, validate_header_value};
use webfs::url::{Url, validate_url_text};

#[test]
fn parses_a_full_http_url_into_its_components() {
    let url = Url::parse("http://host:8080/a/b?q=1#f").unwrap();
    assert_eq!(url.scheme, "http");
    assert_eq!(url.host, "host");
    assert_eq!(url.port, Some(8080));
    assert_eq!(url.port_string(), "8080");
    assert_eq!(url.path, "/a/b");
    assert_eq!(url.query.as_deref(), Some("q=1"));
    assert_eq!(url.fragment.as_deref(), Some("f"));
    assert_eq!(url.canonical(), "http://host:8080/a/b?q=1#f");
    assert_eq!(url.request_target(), "/a/b?q=1");
    assert_eq!(url.host_header(), "host:8080");
}

#[test]
fn defaults_path_and_ports() {
    let url = Url::parse("http://example.com").unwrap();
    assert_eq!(url.path, "/");
    assert_eq!(url.port, None);
    assert_eq!(url.port_or_default(), 80);
    assert_eq!(url.port_string(), "80");
    assert_eq!(url.host_header(), "example.com");
    assert_eq!(url.request_target(), "/");

    let secure = Url::parse("https://example.com:8443/x").unwrap();
    assert_eq!(secure.port_or_default(), 8443);
    assert_eq!(secure.port_string(), "8443");
    assert_eq!(Url::parse("https://example.com/x").unwrap().port_or_default(), 443);
}

#[test]
fn resolves_relative_references_against_a_base() {
    let base = Url::parse("http://host:8080/a/b?q=1#f").unwrap();
    let cases = [
        ("c", "http://host:8080/a/c"),
        ("../z", "http://host:8080/z"),
        ("/x?y=2", "http://host:8080/x?y=2"),
        ("?k=v", "http://host:8080/a/b?k=v"),
        ("#g", "http://host:8080/a/b?q=1#g"),
        ("//other:99/p", "http://other:99/p"),
        ("https://x/y", "https://x/y"),
    ];
    for (reference, expected) in cases {
        let resolved = Url::resolve(&base, reference).unwrap();
        assert_eq!(resolved.canonical(), expected, "reference {reference:?}");
    }
}

#[test]
fn rejects_crlf_and_out_of_bounds_urls() {
    assert!(Url::parse("http://host/a\r\nX-Injected: 1").is_err());
    assert!(Url::resolve(&Url::parse("http://host/base").unwrap(), "/a\nb").is_err());
    assert!(validate_url_text("http://host/a\rb").is_err());
    assert!(validate_url_text("http://host/a b").is_err());
    let long = format!("http://host/{}", "a".repeat(9000));
    assert!(Url::parse(&long).is_err());
    assert!(Url::parse("http://host:99999/").is_err());
    assert!(Url::parse("http:///path").is_err());
    assert!(Url::parse("ftp://host/file").is_err());
}

#[test]
fn rejects_header_injection_and_enforces_bounds() {
    assert!(validate_header_name("X-Test").is_ok());
    assert!(validate_header_name("Bad Name").is_err());
    assert!(validate_header_name("X-Test:").is_err());
    assert!(validate_header_name("X\r\nY").is_err());
    assert!(validate_header_value("a normal value").is_ok());
    assert!(validate_header_value("value\r\nX: injected").is_err());
    assert!(validate_header_value("value\nX: injected").is_err());
    assert!(validate_header_value(&"v".repeat(9000)).is_err());
}

#[test]
fn decodes_chunked_bodies_strictly() {
    let (body, used) = decode_chunked(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n").unwrap();
    assert_eq!(body, b"hello world");
    assert_eq!(used, 26);
    let (body, used) = decode_chunked(b"4;ext=1\r\nwiki\r\n0\r\n\r\n").unwrap();
    assert_eq!(body, b"wiki");
    assert_eq!(used, 20);
    assert!(decode_chunked(b"5\r\nhel").is_err());
    assert!(decode_chunked(b"zz\r\n").is_err());
    assert!(decode_chunked(b"1\r\naXY").is_err());
}
