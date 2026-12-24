//! Host tests for the Mali-G610 Panthor CSF driver core.

use std::vec;
use std::vec::Vec;

use super::mali::*;

fn hex_to_bytes(hex: &str) -> [u8; 32] {
    let bytes = hex.as_bytes();
    assert_eq!(bytes.len(), 64);
    let mut out = [0u8; 32];
    for (i, chunk) in bytes.chunks_exact(2).enumerate() {
        let hi = (chunk[0] as char).to_digit(16).expect("hex") as u8;
        let lo = (chunk[1] as char).to_digit(16).expect("hex") as u8;
        out[i] = (hi << 4) | lo;
    }
    out
}

fn hex_string(bytes: &[u8]) -> String {
    let mut s = String::new();
    for &b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn push_le32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn build_csf_firmware() -> Vec<u8> {
    let mut buf = vec![0u8; MALI_CSF_FIRMWARE_SIZE];
    let total_size = buf.len() as u32;
    let mut header = Vec::new();
    push_le32(&mut header, CSF_FW_BINARY_HEADER_MAGIC);
    header.push(2); // minor
    header.push(0); // major
    header.extend_from_slice(&0u16.to_le_bytes());
    push_le32(&mut header, 0xdead_beef); // version hash
    push_le32(&mut header, 0);
    push_le32(&mut header, total_size);
    assert_eq!(header.len(), CSF_FW_HEADER_SIZE);

    let mut body = Vec::new();
    let code_offset = 0x100u32;
    let code_len = 0x1000u32;
    // IFACE entry: code section at VA 0.
    let entry_start = body.len();
    let payload_len = 20 + b"code".len();
    let entry_size = (4 + payload_len).div_ceil(4) * 4;
    push_le32(&mut body, CSF_FW_BINARY_ENTRY_TYPE_IFACE | ((entry_size as u32) << 8));
    push_le32(&mut body, CSF_FW_BINARY_IFACE_ENTRY_RD | CSF_FW_BINARY_IFACE_ENTRY_EX);
    push_le32(&mut body, 0);
    push_le32(&mut body, code_len);
    push_le32(&mut body, code_offset);
    push_le32(&mut body, code_offset + code_len);
    body.extend_from_slice(b"code");
    body.resize(entry_start + entry_size, 0);
    assert_eq!(body.len() - entry_start, entry_size);

    // IFACE entry: shared interface region at 0x0400_0000.
    let shared_va = CSF_MCU_SHARED_REGION_START;
    let shared_len = 0x10000u32;
    let shared_data_len = 0x100u32;
    let shared_data_offset = 0x2000u32;
    let entry_start = body.len();
    let payload_len = 20 + b"shared".len();
    let entry_size = (4 + payload_len).div_ceil(4) * 4;
    push_le32(&mut body, CSF_FW_BINARY_ENTRY_TYPE_IFACE | ((entry_size as u32) << 8));
    push_le32(
        &mut body,
        CSF_FW_BINARY_IFACE_ENTRY_RD
            | CSF_FW_BINARY_IFACE_ENTRY_WR
            | CSF_FW_BINARY_IFACE_ENTRY_SHARED
            | CSF_FW_BINARY_IFACE_ENTRY_ZERO,
    );
    push_le32(&mut body, shared_va);
    push_le32(&mut body, shared_va + shared_len);
    push_le32(&mut body, shared_data_offset);
    push_le32(&mut body, shared_data_offset + shared_data_len);
    body.extend_from_slice(b"shared");
    body.resize(entry_start + entry_size, 0);
    assert_eq!(body.len() - entry_start, entry_size);

    let total_used = header.len() + body.len();
    assert!(total_used <= buf.len());
    header[16..20].copy_from_slice(&(total_used as u32).to_le_bytes());
    buf[..header.len()].copy_from_slice(&header);
    buf[header.len()..header.len() + body.len()].copy_from_slice(&body);
    buf[code_offset as usize..code_offset as usize + 4].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    buf[shared_data_offset as usize..shared_data_offset as usize + 4].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
    buf
}

#[test]
fn firmware_constants_match_pinned_sha256_file() {
    assert_eq!(MALI_CSF_FIRMWARE_PATH, "arm/mali/arch10.8/mali_csffw.bin");
    assert_eq!(MALI_CSF_FIRMWARE_SIZE, 282_624);
    assert_eq!(
        MALI_CSF_FIRMWARE_SHA256_HEX,
        "a27847ea11f8efb3136340c3ba8aab413ae25145eeb4a7f64ff5edd829a2405b"
    );
    let pinned = include_str!("../../../firmware/mali/mali_csffw.sha256");
    let mut words = pinned.split_ascii_whitespace();
    assert_eq!(words.next(), Some(MALI_CSF_FIRMWARE_SHA256_HEX));
    assert!(words.next().expect("sha file path").ends_with("firmware/mali/mali_csffw.bin"));
    assert_eq!(hex_to_bytes(MALI_CSF_FIRMWARE_SHA256_HEX), MALI_CSF_FIRMWARE_SHA256);
    assert_eq!(hex_string(&MALI_CSF_FIRMWARE_SHA256), MALI_CSF_FIRMWARE_SHA256_HEX);
}

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(
        hex_string(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex_string(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex_string(&sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let long = vec![b'a'; 1_000_000];
    assert_eq!(
        hex_string(&sha256(&long)),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
    let mut hasher = Sha256::new();
    hasher.update(b"ab");
    hasher.update(b"c");
    assert_eq!(hasher.finish(), sha256(b"abc"));
}

#[test]
fn missing_and_truncated_firmware_fail_cleanly() {
    assert_eq!(validate_csf_firmware(&[]).unwrap_err(), ERR_FW_MISSING);
    let short = vec![0u8; 100];
    assert_eq!(validate_csf_firmware(&short).unwrap_err(), ERR_FW_TRUNCATED);
    let mut one_short = build_csf_firmware();
    one_short.pop();
    assert_eq!(validate_csf_firmware(&one_short).unwrap_err(), ERR_FW_TRUNCATED);
    let mut one_long = build_csf_firmware();
    one_long.push(0);
    assert_eq!(validate_csf_firmware(&one_long).unwrap_err(), ERR_FW_SIZE);
}

#[test]
fn built_firmware_is_hash_mismatch_against_pinned_digest() {
    let image = build_csf_firmware();
    assert_eq!(validate_csf_firmware(&image).unwrap_err(), ERR_FW_HASH_MISMATCH);
    let digest = sha256(&image);
    let parsed = validate_csf_firmware_with_digest(&image, &digest).expect("parse synthetic");
    assert_eq!(parsed.sections.len(), 2);
    assert_eq!(parsed.header.major, 0);
    assert_eq!(parsed.header.minor, 2);
    assert_eq!(parsed.header.version_hash, 0xdead_beef);
    assert_eq!(parsed.sections[0].va_start, 0);
    assert_eq!(parsed.sections[0].va_end, 0x1000);
    assert!(parsed.sections[0].flags & CSF_FW_BINARY_IFACE_ENTRY_EX != 0);
    assert_eq!(parsed.sections[0].data.len(), 0x1000);
    assert_eq!(&parsed.sections[0].data[..4], &[0x11, 0x22, 0x33, 0x44]);
    assert_eq!(parsed.shared().va_start, CSF_MCU_SHARED_REGION_START);
    assert_eq!(parsed.shared().va_end, CSF_MCU_SHARED_REGION_START + 0x10000);
    assert!(parsed.shared().is_shared());
    assert_eq!(parsed.shared().data.len(), 0x100);
    assert_eq!(&parsed.shared().data[..4], &[0xaa, 0xbb, 0xcc, 0xdd]);
    assert_eq!(parsed.sections[0].name, b"code");
    assert_eq!(parsed.shared().name, b"shared");
}

#[test]
fn firmware_format_errors_fail_cleanly() {
    let mut bad_magic = build_csf_firmware();
    bad_magic[0..4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    assert_eq!(parse_csf_firmware(&bad_magic).unwrap_err(), ERR_FW_MAGIC);

    let mut bad_major = build_csf_firmware();
    bad_major[5] = 1;
    assert_eq!(parse_csf_firmware(&bad_major).unwrap_err(), ERR_FW_HEADER_VERSION);

    let mut bad_va = build_csf_firmware();
    // first entry starts after the 20-byte header: ehdr(4), flags(4), va_start(4)
    let va_off = CSF_FW_HEADER_SIZE + 8;
    bad_va[va_off..va_off + 4].copy_from_slice(&0x100u32.to_le_bytes());
    assert_eq!(parse_csf_firmware(&bad_va).unwrap_err(), ERR_FW_ALIGN);

    let mut bad_type = build_csf_firmware();
    let ehdr = CSF_FW_BINARY_ENTRY_TYPE_IFACE | ((4u32 + 20 + 4) << 8);
    let _ = ehdr;
    // clobber the first entry type to unsupported non-optional type 0x42 while keeping sizes
    let first_ehdr = u32::from_le_bytes(
        bad_type[CSF_FW_HEADER_SIZE..CSF_FW_HEADER_SIZE + 4].try_into().unwrap(),
    );
    let new_ehdr = (first_ehdr & !0xff) | 0x42;
    bad_type[CSF_FW_HEADER_SIZE..CSF_FW_HEADER_SIZE + 4].copy_from_slice(&new_ehdr.to_le_bytes());
    assert_eq!(parse_csf_firmware(&bad_type).unwrap_err(), ERR_FW_ENTRY_TYPE);

    let mut no_shared = build_csf_firmware();
    // Find second entry and remove its shared flag.
    let first_size =
        (u32::from_le_bytes(no_shared[CSF_FW_HEADER_SIZE..CSF_FW_HEADER_SIZE + 4].try_into().unwrap())
            >> 8)
            & 0xff;
    let second = CSF_FW_HEADER_SIZE + first_size as usize;
    let flags = u32::from_le_bytes(no_shared[second + 4..second + 8].try_into().unwrap());
    no_shared[second + 4..second + 8]
        .copy_from_slice(&(flags & !CSF_FW_BINARY_IFACE_ENTRY_SHARED).to_le_bytes());
    assert_eq!(parse_csf_firmware(&no_shared).unwrap_err(), ERR_FW_SHARED);

    let mut bad_shared = build_csf_firmware();
    bad_shared[CSF_FW_HEADER_SIZE..CSF_FW_HEADER_SIZE + 4]
        .copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    assert_eq!(parse_csf_firmware(&bad_shared).unwrap_err(), ERR_FW_CORRUPT);
}
