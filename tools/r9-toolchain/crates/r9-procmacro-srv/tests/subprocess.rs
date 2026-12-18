#![forbid(unsafe_code)]

use r9_procmacro_srv::client::Client;
use r9_procmacro_srv::demo::{ATTR_NAME, DEMO_IMPLEMENTATION, DERIVE_NAME, FN_LIKE_NAME};
use r9_procmacro_srv::error::{ErrorCode, RpcError};
use r9_procmacro_srv::protocol::{MacroInfo, MacroKind, PROTOCOL_VERSION, Request, Response};

const DEMO_BIN: &str = env!("CARGO_BIN_EXE_demo-macro");

#[test]
fn crate_manifest_has_no_dependencies() {
    const MANIFEST: &str = include_str!("../Cargo.toml");
    assert!(!MANIFEST.contains("[dependencies]"));
    assert!(!MANIFEST.contains("libloading"));
}

#[test]
fn subprocess_pipe_bridge_expands_derive_and_attr_without_dlopen()
-> Result<(), Box<dyn std::error::Error>> {
    let mut client = Client::spawn(DEMO_BIN)?;

    let version = client.version_check()?;
    assert_eq!(version.protocol, PROTOCOL_VERSION);
    assert_eq!(version.implementation, DEMO_IMPLEMENTATION);

    let macros = client.list_macros()?;
    assert_eq!(
        macros,
        vec![
            MacroInfo { name: String::from(DERIVE_NAME), kind: MacroKind::Derive },
            MacroInfo { name: String::from(ATTR_NAME), kind: MacroKind::Attribute },
            MacroInfo { name: String::from(FN_LIKE_NAME), kind: MacroKind::FunctionLike },
        ]
    );

    let derived = client.expand_derive(DERIVE_NAME, "struct Pair { a: u8, b: u8 }")?;
    assert_eq!(
        derived,
        "struct Pair { a: u8, b: u8 }\n\
         impl DemoDebug for Pair { fn demo_debug(&self) -> &'static str { \"Pair\" } }\n"
    );

    let attributed = client.expand_attr(ATTR_NAME, "kind = \"pipe\"", "pub fn run() {}")?;
    assert_eq!(attributed, "// demo_attr(kind = \"pipe\")\npub fn run() {}\n");

    let fn_like = client.expand_fn_like(FN_LIKE_NAME, "proc-macro")?;
    assert_eq!(fn_like, "PROC-MACRO");

    match client.expand_derive("NoSuchMacro", "struct X;") {
        Err(RpcError::Remote { code, message }) => {
            assert_eq!(code, ErrorCode::UnknownMacro);
            assert!(message.contains("NoSuchMacro"));
        }
        other => panic!("expected remote unknown-macro error, got {other:?}"),
    }

    match client.expand_fn_like(FN_LIKE_NAME, "") {
        Err(RpcError::Remote { code, message }) => {
            assert_eq!(code, ErrorCode::InvalidInput);
            assert!(message.contains("input"));
        }
        other => panic!("expected remote invalid-input error, got {other:?}"),
    }

    let mismatch = client.connection().request(&Request::VersionCheck { protocol: 7 })?;
    match mismatch {
        Response::Error { code, message } => {
            assert_eq!(code, ErrorCode::UnsupportedProtocol);
            assert!(message.contains('7'));
        }
        other => panic!("expected unsupported-protocol response, got {other:?}"),
    }

    let status = client.shutdown_and_wait()?;
    assert!(status.success(), "demo-macro exited with {status:?}");
    Ok(())
}
