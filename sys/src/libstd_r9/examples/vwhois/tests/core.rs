use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use r9_plumb::{Plumbmsg, pack, unpack};
use vwhois::{
    DEFAULT_DOMAIN, DEFAULT_FACE_DIR, FaceDict, build_plumb_message, build_plumb_message_wdir,
    digest_hex, format_print_line, parse_address, parse_args, parse_principal, run,
};

fn args(s: &[&str]) -> Vec<String> {
    s.iter().map(|a| a.to_string()).collect()
}

#[test]
fn parses_user_at_domain_and_bang_forms() {
    assert_eq!(parse_address("glenda").unwrap(), ("glenda".into(), DEFAULT_DOMAIN.into()));
    assert_eq!(
        parse_address("glenda@example.com").unwrap(),
        ("glenda".into(), "example.com".into())
    );
    assert_eq!(
        parse_address("example.com!glenda").unwrap(),
        ("glenda".into(), "example.com".into())
    );
    assert_eq!(
        parse_address("  plan9.bell-labs.com!glenda  ").unwrap(),
        ("glenda".into(), "plan9.bell-labs.com".into())
    );
    assert!(parse_address("").is_none());
    assert!(parse_address("   ").is_none());
    assert!(parse_address("@example.com").is_none());
    assert!(parse_address("user@").is_none());
    assert!(parse_address("!user").is_none());
    assert!(parse_address("domain!").is_none());
}

#[test]
fn face_dict_exact_wildcard_and_unknown_lookup() {
    let dict = FaceDict::parse(
        "# comment\n\
         \n\
         example.com/glenda  glenda.face\n\
         */bob               bob.face\n\
         unknown             unknown.face\n\
         #e/site/glenda      local.face\n",
    );
    assert_eq!(dict.lookup("glenda", "example.com"), Some("glenda.face"));
    assert_eq!(dict.lookup("bob", "any.example"), Some("bob.face"));
    assert_eq!(dict.lookup("nobody", "example.com"), Some("unknown.face"));
    assert_eq!(dict.lookup("glenda", "other.example"), Some("unknown.face"));
    assert_eq!(dict.lookup("glenda", DEFAULT_DOMAIN), Some("local.face"));

    let no_unknown = FaceDict::parse("example.com/glenda glenda.face\n*/bob bob.face\n");
    assert_eq!(no_unknown.lookup("nobody", "example.com"), None);
    assert_eq!(no_unknown.lookup("bob", "x"), Some("bob.face"));
    assert_eq!(no_unknown.lookup("alice", "x"), None);
}

#[test]
fn face_dict_parses_star_slash_star_and_resolves_paths() {
    let dict = FaceDict::parse("example.com/glenda /lib/face/glenda.face\n*/* unknown.face\n");
    assert_eq!(dict.lookup("glenda", "example.com"), Some("/lib/face/glenda.face"));
    assert_eq!(dict.lookup("anyone", "elsewhere"), Some("unknown.face"));
    assert_eq!(
        dict.face_path("anyone", "elsewhere", Path::new("/tmp/faces")).as_deref(),
        Some("/tmp/faces/unknown.face")
    );
    assert_eq!(
        dict.face_path("glenda", "example.com", Path::new("/tmp/faces")).as_deref(),
        Some("/lib/face/glenda.face")
    );
}

#[test]
fn blake3_digest_is_hex_of_address() {
    assert_eq!(
        digest_hex(b""),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    let msg = build_plumb_message("glenda@example.com");
    assert_eq!(msg.src, b"vwhois");
    assert_eq!(msg.dst, b"faces");
    assert_eq!(msg.r#type, b"seemail");
    assert_eq!(msg.lookup("mailtype"), Some(&b"new"[..]));
    assert_eq!(msg.lookup("sender"), Some(&b"glenda@example.com"[..]));
    assert_eq!(
        msg.lookup("digest").unwrap(),
        digest_hex(b"glenda@example.com").as_bytes()
    );
    assert_eq!(msg.data, b"glenda@example.com");

    let wire = pack(&msg);
    assert_eq!(unpack(&wire), Some(msg));
    let text = String::from_utf8(wire).unwrap();
    assert!(text.starts_with("vwhois\nfaces\n"));
    assert!(text.contains("\nseemail\nmailtype=new sender=glenda@example.com digest="));
}

#[test]
fn plumb_message_normalizes_bang_address() {
    let msg = build_plumb_message("example.com!glenda");
    assert_eq!(msg.data, b"glenda@example.com");
    assert_eq!(msg.lookup("sender"), Some(&b"glenda@example.com"[..]));
}

#[test]
fn cli_flags_print_and_face_dir() {
    let o = parse_args(&args(&["-p", "glenda"])).unwrap();
    assert!(o.print);
    assert_eq!(o.face_dir, DEFAULT_FACE_DIR);
    assert_eq!(o.addresses, ["glenda"]);

    let o = parse_args(&args(&["-d", "/tmp/faces", "-p", "a", "b@c"])).unwrap();
    assert!(o.print);
    assert_eq!(o.face_dir, "/tmp/faces");
    assert_eq!(o.addresses, ["a", "b@c"]);

    let o = parse_args(&args(&["-d/tmp/joined", "a"])).unwrap();
    assert!(!o.print);
    assert_eq!(o.face_dir, "/tmp/joined");

    let o = parse_args(&args(&["--", "-p"])).unwrap();
    assert!(!o.print);
    assert_eq!(o.addresses, ["-p"]);

    assert!(parse_args(&args(&[])).is_err());
    assert!(parse_args(&args(&["-d"])).is_err());
    assert!(parse_args(&args(&["-x", "a"])).is_err());
}

#[test]
fn adm_users_principal_lookup() {
    let adm = "0:glenda:secret:Glenda McGlashan:adm\n\
               1:ken:secret:Ken Thompson:sys\n";
    assert_eq!(parse_principal(adm, "glenda").as_deref(), Some("Glenda McGlashan"));
    assert_eq!(parse_principal(adm, "ken").as_deref(), Some("Ken Thompson"));
    assert_eq!(parse_principal(adm, "nobody"), None);
    assert_eq!(
        parse_principal("glenda Glenda McGlashan\n", "glenda").as_deref(),
        Some("Glenda McGlashan")
    );
}

#[test]
fn print_line_and_io_modes() {
    assert_eq!(
        format_print_line("glenda@example.com", Some("/lib/face/glenda.face"), Some("Glenda")),
        "glenda@example.com\t/lib/face/glenda.face\tGlenda\n"
    );
    assert_eq!(
        format_print_line("glenda@example.com", None, None),
        "glenda@example.com\t-\t-\n"
    );

    let dir = std::env::temp_dir().join(format!("r9-vwhois-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".dict"), "example.com/glenda glenda.face\nunknown unknown.face\n")
        .unwrap();
    let adm = dir.join("users");
    std::fs::write(&adm, "0:glenda::Glenda:adm\n").unwrap();

    let mut out = Vec::new();
    let mut never = || -> io::Result<Box<dyn Write>> {
        Err(io::Error::new(io::ErrorKind::NotFound, "no plumber"))
    };
    run(
        &args(&["-p", "-d", dir.to_str().unwrap(), "glenda@example.com", "nobody@example.com"]),
        "/w",
        &mut out,
        &mut never,
        &adm,
        &dir.join("dom"),
    )
    .unwrap();
    let got = String::from_utf8(out).unwrap();
    assert!(got.contains("glenda@example.com\t"), "{got}");
    assert!(got.contains("glenda.face\tGlenda\n"), "{got}");
    assert!(got.contains("nobody@example.com\t"), "{got}");
    assert!(got.contains("unknown.face\t-\n"), "{got}");

    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let sink = Arc::new(Mutex::new(Vec::new()));
    let file = sink.clone();
    let mut open = move || -> io::Result<Box<dyn Write>> {
        Ok(Box::new(Shared(file.clone())))
    };
    let mut out = Vec::new();
    run(
        &args(&["-d", dir.to_str().unwrap(), "glenda@example.com"]),
        "/w",
        &mut out,
        &mut open,
        &adm,
        &dir.join("dom"),
    )
    .unwrap();
    assert!(out.is_empty());
    let bytes = sink.lock().unwrap().clone();
    let msg: Plumbmsg = unpack(&bytes).unwrap();
    assert_eq!(msg, build_plumb_message_wdir("glenda@example.com", "/w"));
    let _ = std::fs::remove_dir_all(&dir);
}

