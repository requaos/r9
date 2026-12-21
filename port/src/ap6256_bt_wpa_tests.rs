//! AP6256 Bluetooth H4 HCI + WPA2-PSK 4-way handshake known-answer tests.

use std::collections::VecDeque;

use crate::ap6256_bt_wpa::bt::{
    AdStructure, BCM_OP_DOWNLOAD_MINIDRIVER, BCM_OP_LAUNCH_RAM, BCM_OP_UPDATE_UART_BAUD,
    BCM_OP_WRITE_RAM, BtUart, H4_COMMAND, HCD_STREAM_MAX_BUFFER, HCI_EVENT_COMMAND_COMPLETE,
    HCI_EVENT_COMMAND_STATUS, HCI_EVENT_DISCONNECTION_COMPLETE, HCI_EVENT_LE_META,
    HCI_OP_LE_SET_SCAN_ENABLE, HCI_OP_LE_SET_SCAN_PARAMS, HCI_OP_READ_BD_ADDR,
    HCI_OP_READ_LOCAL_VERSION, HCI_OP_RESET, HcdRecord, HcdStream, HciController, HciEvent,
    LE_META_ADVERTISING_REPORT, LeAdvertisingReport, LeScanParams, LocalVersion, build_h4_acl,
    build_h4_command, build_h4_event, download_minidriver_command, launch_ram_command,
    le_set_scan_enable, le_set_scan_params, parse_ad_structures, parse_h4_event, parse_hcd,
    parse_le_advertising_reports, read_bd_addr_command, read_local_version_command, reset_command,
    update_uart_baud_command, write_ram_command,
};
use crate::ap6256_bt_wpa::wpa2::{
    Aes128, ETHERTYPE_EAPOL, EapolKeyFrame, InstalledKeys, KEY_DESCRIPTOR_RSN, KEY_INFO_ACK,
    KEY_INFO_MIC, KEY_INFO_PAIRWISE, KEY_INFO_VERSION_CCMP, PMK_LEN, Ptk, RSN_IE_CCMP_PSK,
    Wpa2Supplicant, aes_key_unwrap, aes_key_wrap, aes128_decrypt_block, aes128_encrypt_block,
    build_gtk_kde, compute_eapol_mic, derive_pmk, derive_ptk, parse_eapol_key,
    parse_eapol_key_from_ethernet, parse_gtk_kde, pbkdf2_hmac_sha1, prf_384,
};

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex length");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

const fn ramp(start: u8) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = start + i as u8;
        i += 1;
    }
    out
}

const AA: [u8; 6] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55];
const SPA: [u8; 6] = [0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB];
const ANONCE: [u8; 32] = ramp(0x00);
const SNONCE: [u8; 32] = ramp(0x20);

const PMK_HEX: &str = "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e";
const PTK_HEX: &str = "85c98eca56145629359ac8830bb66a59c5562d473fddcb4eee9ce4de54e1cb1a12cdd4448325c84079abcd76b1b89f8f";
const KCK_HEX: &str = "85c98eca56145629359ac8830bb66a59";
const KEK_HEX: &str = "c5562d473fddcb4eee9ce4de54e1cb1a";
const TK_HEX: &str = "12cdd4448325c84079abcd76b1b89f8f";
const GTK_HEX: &str = "101112131415161718191a1b1c1d1e1f";
const WRAPPED_GTK_KDE_HEX: &str =
    "abdae8a40a141d0cd4877b7f9b2df7464aedcdad13eb252580d5245c9be310b3";
const MSG2_MIC_HEX: &str = "4ff404ada53f32210f99d81034faeba8";
const MSG4_MIC_HEX: &str = "95f7cb061ee901a1751988e463f0dc54";

const MSG1_HEX: &str = "0203005f02008a00100000000000000001000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";
const MSG2_HEX: &str = "0203007502010a00100000000000000001202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f00000000000000000000000000000000000000000000000000000000000000004ff404ada53f32210f99d81034faeba8001630140100000fac040100000fac040100000fac020000";
const MSG3_HEX: &str = "0203007f0213ca00100000000000000002000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f000000000000000000000000000000000000000000000000000000000000000047292a558393a70349cffc86ae9937b90020abdae8a40a141d0cd4877b7f9b2df7464aedcdad13eb252580d5245c9be310b3";
const MSG4_HEX: &str = "0203005f02030a001000000000000000020000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000095f7cb061ee901a1751988e463f0dc540000";

struct MockBtUart {
    tx: Vec<u8>,
    rx: VecDeque<u8>,
    delays: Vec<u32>,
    auto_complete: bool,
    next_return_params: VecDeque<Vec<u8>>,
    commands: Vec<(u16, Vec<u8>)>,
    read_attempts: usize,
}

impl MockBtUart {
    fn new() -> Self {
        Self {
            tx: Vec::new(),
            rx: VecDeque::new(),
            delays: Vec::new(),
            auto_complete: false,
            next_return_params: VecDeque::new(),
            commands: Vec::new(),
            read_attempts: 0,
        }
    }

    fn auto_complete() -> Self {
        let mut mock = Self::new();
        mock.auto_complete = true;
        mock
    }

    fn push_rx(&mut self, bytes: &[u8]) {
        self.rx.extend(bytes.iter().copied());
    }

    fn queue_return_params(&mut self, params: Vec<u8>) {
        self.next_return_params.push_back(params);
    }
}

impl BtUart for MockBtUart {
    fn write_bytes(&mut self, data: &[u8]) -> crate::Result<()> {
        self.tx.extend_from_slice(data);
        if data.len() < 4 || data[0] != H4_COMMAND {
            return Err("bad command frame");
        }
        let plen = data[3] as usize;
        if data.len() != 4 + plen {
            return Err("bad command length");
        }
        let opcode = u16::from_le_bytes([data[1], data[2]]);
        self.commands.push((opcode, data[4..].to_vec()));
        if self.auto_complete {
            let ret = self.next_return_params.pop_front().unwrap_or_else(|| vec![0x00]);
            let mut params = vec![0x01, data[1], data[2]];
            params.extend_from_slice(&ret);
            let frame = build_h4_event(HCI_EVENT_COMMAND_COMPLETE, &params)?;
            self.rx.extend(frame);
        }
        Ok(())
    }

    fn read_byte(&mut self) -> Option<u8> {
        self.read_attempts += 1;
        self.rx.pop_front()
    }

    fn delay_us(&mut self, us: u32) {
        self.delays.push(us);
    }
}

#[test]
fn bt_h4_framing_command_acl_event() {
    assert_eq!(hex_encode(&build_h4_command(HCI_OP_RESET, &[]).unwrap()), "01030c00");
    assert_eq!(hex_encode(&build_h4_command(HCI_OP_READ_BD_ADDR, &[]).unwrap()), "01091000");
    assert_eq!(hex_encode(&build_h4_command(0xFC4C, &[1, 2, 3]).unwrap()), "014cfc03010203");
    assert_eq!(hex_encode(&reset_command().unwrap()), "01030c00");
    assert_eq!(hex_encode(&read_local_version_command().unwrap()), "01011000");
    assert_eq!(hex_encode(&read_bd_addr_command().unwrap()), "01091000");
    assert_eq!(hex_encode(&download_minidriver_command().unwrap()), "012efc00");
    assert_eq!(hex_encode(&update_uart_baud_command(3_000_000).unwrap()), "0118fc04c0c62d00");
    assert_eq!(
        hex_encode(&write_ram_command(0x0020_0000, &[0xAA, 0x55]).unwrap()),
        "014cfc0600002000aa55"
    );
    assert_eq!(hex_encode(&launch_ram_command(0x0020_0002).unwrap()), "014efc0402002000");
    assert!(build_h4_command(HCI_OP_RESET, &[0u8; 256]).is_err());
    assert!(write_ram_command(0, &[0u8; 252]).is_err());
    assert_eq!(hex_encode(&build_h4_acl(0x0ABC, 2, 1, &[0xDE, 0xAD]).unwrap()), "02bc6a0200dead");
    assert!(build_h4_acl(0x1000, 0, 0, &[]).is_err());
}

#[test]
fn bt_parse_event_command_complete() {
    let frame = build_h4_event(HCI_EVENT_COMMAND_COMPLETE, &[0x01, 0x03, 0x0C, 0x00]).unwrap();
    assert_eq!(hex_encode(&frame), "040e0401030c00");
    assert_eq!(
        parse_h4_event(&frame).unwrap(),
        HciEvent::CommandComplete {
            num_commands: 1,
            opcode: HCI_OP_RESET,
            return_params: vec![0x00],
        }
    );
}

#[test]
fn bt_parse_event_command_status_le_meta_other() {
    let status = build_h4_event(HCI_EVENT_COMMAND_STATUS, &[0x00, 0x01, 0x03, 0x0C]).unwrap();
    assert_eq!(
        parse_h4_event(&status).unwrap(),
        HciEvent::CommandStatus { status: 0, num_commands: 1, opcode: HCI_OP_RESET }
    );
    let le_meta =
        build_h4_event(HCI_EVENT_LE_META, &[LE_META_ADVERTISING_REPORT, 0x01, 0x02]).unwrap();
    assert_eq!(
        parse_h4_event(&le_meta).unwrap(),
        HciEvent::LeMeta { subevent: 0x02, data: vec![0x01, 0x02] }
    );
    let other = build_h4_event(HCI_EVENT_DISCONNECTION_COMPLETE, &[0x00, 0x0D, 0x00]).unwrap();
    assert_eq!(
        parse_h4_event(&other).unwrap(),
        HciEvent::Other { event_code: 0x05, params: vec![0x00, 0x0D, 0x00] }
    );
}

#[test]
fn bt_parse_event_rejects_malformed() {
    assert!(parse_h4_event(&[]).is_err());
    assert!(parse_h4_event(&[0x01, 0x0E, 0x00]).is_err());
    assert!(parse_h4_event(&[0x04, 0x0E, 0x04, 0x01, 0x03, 0x0C]).is_err());
    assert!(parse_h4_event(&[0x04, 0x0E, 0x00]).is_err());
    assert!(parse_h4_event(&[0x04, 0x0F, 0x03, 0x00, 0x01, 0x03]).is_err());
    assert!(parse_h4_event(&[0x04, 0x3E, 0x00]).is_err());
    assert!(build_h4_event(0x0E, &[0u8; 256]).is_err());
}

#[test]
fn bt_hci_update_uart_baud_and_reset() {
    let mut ctrl = HciController::new(MockBtUart::auto_complete());
    ctrl.update_uart_baud(3_000_000).unwrap();
    assert_eq!(hex_encode(&ctrl.uart().tx), "0118fc04c0c62d00");
    ctrl.reset().unwrap();
    assert_eq!(ctrl.uart().tx, hex_decode("0118fc04c0c62d0001030c00"));
    assert_eq!(
        ctrl.uart().commands,
        vec![(BCM_OP_UPDATE_UART_BAUD, vec![0xC0, 0xC6, 0x2D, 0x00]), (HCI_OP_RESET, vec![]),]
    );
    assert!(ctrl.uart().delays.is_empty());
}

#[test]
fn bt_hci_read_bd_addr_and_local_version() {
    let mut mock = MockBtUart::auto_complete();
    mock.queue_return_params(vec![0x00, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]);
    mock.queue_return_params(vec![0x00, 0x09, 0x34, 0x12, 0x09, 0x0F, 0x00, 0x33, 0x22]);
    let mut ctrl = HciController::new(mock);
    assert_eq!(ctrl.read_bd_addr().unwrap(), [0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
    let version = ctrl.read_local_version().unwrap();
    assert_eq!(
        version,
        LocalVersion {
            hci_version: 0x09,
            hci_revision: 0x1234,
            lmp_version: 0x09,
            manufacturer: 0x000F,
            lmp_subversion: 0x2233,
        }
    );
    assert_eq!(hex_encode(&ctrl.uart().tx), "0109100001011000");
    assert_eq!(ctrl.uart().commands[0].0, HCI_OP_READ_BD_ADDR);
    assert_eq!(ctrl.uart().commands[1].0, HCI_OP_READ_LOCAL_VERSION);
}

#[test]
fn bt_hci_timeout_is_bounded() {
    let mut ctrl = HciController::new(MockBtUart::new());
    ctrl.max_empty_polls = 5;
    ctrl.poll_delay_us = 7;
    assert!(ctrl.reset().is_err());
    let uart = ctrl.uart();
    assert_eq!(uart.delays, vec![7; 5]);
    assert_eq!(uart.read_attempts, 6);
    assert_eq!(hex_encode(&uart.tx), "01030c00");
}

#[test]
fn bt_hci_command_status_and_error_paths() {
    let mut ctrl = HciController::new(MockBtUart::new());
    let status_ok = build_h4_event(HCI_EVENT_COMMAND_STATUS, &[0x00, 0x01, 0x03, 0x0C]).unwrap();
    let complete_ok =
        build_h4_event(HCI_EVENT_COMMAND_COMPLETE, &[0x01, 0x03, 0x0C, 0x00]).unwrap();
    ctrl.uart_mut().push_rx(&status_ok);
    ctrl.uart_mut().push_rx(&complete_ok);
    ctrl.reset().unwrap();

    let status_err = build_h4_event(HCI_EVENT_COMMAND_STATUS, &[0x01, 0x01, 0x03, 0x0C]).unwrap();
    ctrl.uart_mut().push_rx(&status_err);
    assert!(ctrl.reset().is_err());

    let complete_err =
        build_h4_event(HCI_EVENT_COMMAND_COMPLETE, &[0x01, 0x03, 0x0C, 0x01]).unwrap();
    ctrl.uart_mut().push_rx(&complete_err);
    assert!(ctrl.reset().is_err());

    let wrong_op = build_h4_event(HCI_EVENT_COMMAND_COMPLETE, &[0x01, 0x09, 0x10, 0x00]).unwrap();
    ctrl.uart_mut().push_rx(&wrong_op);
    ctrl.uart_mut().push_rx(&complete_ok);
    ctrl.reset().unwrap();

    ctrl.uart_mut().push_rx(&[0x02, 0x00, 0x00, 0x00]);
    assert!(ctrl.reset().is_err());
}

#[test]
fn bt_hcd_parse_records() {
    let mut data = Vec::new();
    data.extend_from_slice(&[0x4C, 0xFC, 0x06, 0x00, 0x00, 0x20, 0x00, 0x41, 0x42]);
    data.extend_from_slice(&[0x2E, 0xFC, 0x00]);
    let records = parse_hcd(&data).unwrap();
    assert_eq!(
        records,
        vec![
            HcdRecord { opcode: 0xFC4C, payload: vec![0x00, 0x00, 0x20, 0x00, 0x41, 0x42] },
            HcdRecord { opcode: 0xFC2E, payload: vec![] },
        ]
    );
    assert!(parse_hcd(&[]).unwrap().is_empty());
    assert!(parse_hcd(&[0x4C, 0xFC]).is_err());
    assert!(parse_hcd(&[0x4C, 0xFC, 0x04, 0x00, 0x00]).is_err());
}

#[test]
fn bt_hcd_stream_chunked_and_bounded() {
    let mut data = Vec::new();
    data.extend_from_slice(&[0x4C, 0xFC, 0x02, 0xAA, 0xBB]);
    data.extend_from_slice(&[0x4E, 0xFC, 0x04, 0x10, 0x00, 0x20, 0x00]);
    data.extend_from_slice(&[0x2E, 0xFC, 0x00]);
    let mut stream = HcdStream::new();
    let mut records = Vec::new();
    for byte in &data {
        stream.feed(&[*byte]).unwrap();
        while let Some(record) = stream.next_record().unwrap() {
            records.push(record);
        }
    }
    assert_eq!(stream.pending_len(), 0);
    assert_eq!(
        records,
        vec![
            HcdRecord { opcode: 0xFC4C, payload: vec![0xAA, 0xBB] },
            HcdRecord { opcode: 0xFC4E, payload: vec![0x10, 0x00, 0x20, 0x00] },
            HcdRecord { opcode: 0xFC2E, payload: vec![] },
        ]
    );
    let mut partial = HcdStream::new();
    partial.feed(&[0x4C, 0xFC, 0x02, 0xAA]).unwrap();
    assert_eq!(partial.next_record().unwrap(), None);
    assert_eq!(partial.pending_len(), 4);
    let mut full = HcdStream::new();
    full.feed(&vec![0u8; HCD_STREAM_MAX_BUFFER]).unwrap();
    assert!(full.feed(&[0x00]).is_err());
}

#[test]
fn bt_patchram_download_sequence() {
    let mut hcd = Vec::new();
    hcd.extend_from_slice(&[0x4C, 0xFC, 0x06, 0x00, 0x00, 0x20, 0x00, b'A', b'B']);
    hcd.extend_from_slice(&[0x4C, 0xFC, 0x06, 0x02, 0x00, 0x20, 0x00, b'C', b'D']);
    let mut ctrl = HciController::new(MockBtUart::auto_complete());
    let launch = ctrl.download_patchram(&hcd).unwrap();
    assert_eq!(launch, 0x0020_0004);
    let expected = hex_decode(
        "012efc00\
         014cfc06000020004142\
         014cfc06020020004344\
         014efc0404002000",
    );
    assert_eq!(ctrl.uart().tx, expected);
    let ops: Vec<u16> = ctrl.uart().commands.iter().map(|(op, _)| *op).collect();
    assert_eq!(
        ops,
        vec![BCM_OP_DOWNLOAD_MINIDRIVER, BCM_OP_WRITE_RAM, BCM_OP_WRITE_RAM, BCM_OP_LAUNCH_RAM,]
    );
    assert!(ctrl.download_patchram(&[]).is_err());
}

#[test]
fn bt_patchram_write_ram_chunking() {
    let addr = 0x0000_1000u32;
    let data: Vec<u8> = (0..251).map(|i| (i & 0xFF) as u8).collect();
    let mut hcd = vec![0x4C, 0xFC, (4 + data.len()) as u8];
    hcd.extend_from_slice(&addr.to_le_bytes());
    hcd.extend_from_slice(&data);
    let mut ctrl = HciController::new(MockBtUart::auto_complete());
    ctrl.write_ram_chunk = 100;
    let launch = ctrl.download_patchram(&hcd).unwrap();
    assert_eq!(launch, addr + 251);
    let commands = &ctrl.uart().commands;
    assert_eq!(commands.len(), 5);
    assert_eq!(commands[0].0, BCM_OP_DOWNLOAD_MINIDRIVER);
    assert_eq!(commands[1].0, BCM_OP_WRITE_RAM);
    assert_eq!(commands[1].1.len(), 104);
    assert_eq!(commands[1].1[..4], addr.to_le_bytes());
    assert_eq!(&commands[1].1[4..], &data[..100]);
    assert_eq!(commands[2].0, BCM_OP_WRITE_RAM);
    assert_eq!(commands[2].1.len(), 104);
    assert_eq!(commands[2].1[..4], (addr + 100).to_le_bytes());
    assert_eq!(&commands[2].1[4..], &data[100..200]);
    assert_eq!(commands[3].0, BCM_OP_WRITE_RAM);
    assert_eq!(commands[3].1.len(), 55);
    assert_eq!(commands[3].1[..4], (addr + 200).to_le_bytes());
    assert_eq!(&commands[3].1[4..], &data[200..]);
    assert_eq!(commands[4].0, BCM_OP_LAUNCH_RAM);
    assert_eq!(commands[4].1, (addr + 251).to_le_bytes().to_vec());
}

#[test]
fn bt_le_scan_commands() {
    let params = LeScanParams {
        scan_type: 0x01,
        scan_interval: 0x0010,
        scan_window: 0x0010,
        own_address_type: 0x00,
        filter_policy: 0x00,
    };
    assert_eq!(hex_encode(&le_set_scan_params(&params).unwrap()), "010b200701100010000000");
    assert_eq!(hex_encode(&le_set_scan_enable(true, false).unwrap()), "010c20020100");
    let mut ctrl = HciController::new(MockBtUart::auto_complete());
    ctrl.set_le_scan_params(&params).unwrap();
    ctrl.set_le_scan_enable(true, true).unwrap();
    assert_eq!(
        ctrl.uart().commands,
        vec![
            (HCI_OP_LE_SET_SCAN_PARAMS, vec![0x01, 0x10, 0x00, 0x10, 0x00, 0x00, 0x00]),
            (HCI_OP_LE_SET_SCAN_ENABLE, vec![0x01, 0x01]),
        ]
    );
}

#[test]
fn bt_le_advertising_report_multi_ad() {
    let adv_data = [0x02, 0x01, 0x06, 0x07, 0x09, b'A', b'P', b'6', b'2', b'5', b'6'];
    let ads = parse_ad_structures(&adv_data).unwrap();
    assert_eq!(
        ads,
        vec![
            AdStructure { ad_type: 0x01, data: vec![0x06] },
            AdStructure { ad_type: 0x09, data: b"AP6256".to_vec() },
        ]
    );

    let mut report_payload = vec![0x02u8];
    report_payload.extend_from_slice(&[
        0x00,
        0x01,
        0x06,
        0x05,
        0x04,
        0x03,
        0x02,
        0x01,
        adv_data.len() as u8,
    ]);
    report_payload.extend_from_slice(&adv_data);
    report_payload.push(0xC4);
    report_payload.extend_from_slice(&[0x04, 0x00, 0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA, 0x00, 0x80]);

    let reports = parse_le_advertising_reports(&report_payload).unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(
        reports[0],
        LeAdvertisingReport {
            event_type: 0x00,
            address_type: 0x01,
            address: [0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
            data: adv_data.to_vec(),
            rssi: -60,
        }
    );
    assert_eq!(
        reports[1],
        LeAdvertisingReport {
            event_type: 0x04,
            address_type: 0x00,
            address: [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
            data: vec![],
            rssi: -128,
        }
    );

    let mut event_params = vec![LE_META_ADVERTISING_REPORT];
    event_params.extend_from_slice(&report_payload);
    let frame = build_h4_event(HCI_EVENT_LE_META, &event_params).unwrap();
    assert_eq!(
        parse_h4_event(&frame).unwrap(),
        HciEvent::LeMeta { subevent: LE_META_ADVERTISING_REPORT, data: report_payload }
    );

    let other = build_h4_event(HCI_EVENT_DISCONNECTION_COMPLETE, &[0x00, 0x00, 0x00]).unwrap();
    let mut ctrl = HciController::new(MockBtUart::new());
    ctrl.uart_mut().push_rx(&other);
    ctrl.uart_mut().push_rx(&frame);
    assert_eq!(ctrl.read_le_advertising_reports().unwrap(), reports);
}

#[test]
fn bt_le_advertising_report_bounds() {
    assert!(parse_le_advertising_reports(&[]).is_err());
    assert!(parse_le_advertising_reports(&[0x01, 0x00]).is_err());
    assert!(
        parse_le_advertising_reports(&[0x01, 0x00, 0x00, 1, 2, 3, 4, 5, 6, 0x04, 0xAA, 0xBB, 0xC0])
            .is_err()
    );
    assert!(
        parse_le_advertising_reports(&[0x01, 0x00, 0x00, 1, 2, 3, 4, 5, 6, 0x00, 0xC0, 0x00])
            .is_err()
    );
    assert_eq!(parse_le_advertising_reports(&[0x00]).unwrap(), vec![]);
    assert_eq!(parse_ad_structures(&[0x02, 0x01, 0x06, 0x00]).unwrap().len(), 1);
    assert!(parse_ad_structures(&[0x05, 0x09, 0x41]).is_err());
}

#[test]
fn wpa2_aes128_fips197_vectors() {
    let key: [u8; 16] = hex_decode("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
    let pt: [u8; 16] = hex_decode("00112233445566778899aabbccddeeff").try_into().unwrap();
    let ct = aes128_encrypt_block(&key, &pt);
    assert_eq!(hex_encode(&ct), "69c4e0d86a7b0430d8cdb78070b4c55a");
    assert_eq!(aes128_decrypt_block(&key, &ct), pt);
    let aes = Aes128::new(&key);
    assert_eq!(aes.encrypt_block(&pt), ct);
    assert_eq!(aes.decrypt_block(&ct), pt);

    let key_b: [u8; 16] = hex_decode("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
    let pt_b: [u8; 16] = hex_decode("3243f6a8885a308d313198a2e0370734").try_into().unwrap();
    let ct_b = aes128_encrypt_block(&key_b, &pt_b);
    assert_eq!(hex_encode(&ct_b), "3925841d02dc09fbdc118597196a0b32");
    assert_eq!(aes128_decrypt_block(&key_b, &ct_b), pt_b);
}

#[test]
fn wpa2_aes_key_wrap_rfc3394_vector() {
    let kek: [u8; 16] = hex_decode("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
    let key_data = hex_decode("00112233445566778899aabbccddeeff");
    let wrapped = aes_key_wrap(&kek, &key_data).unwrap();
    assert_eq!(hex_encode(&wrapped), "1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
    assert_eq!(aes_key_unwrap(&kek, &wrapped).unwrap(), key_data);

    let mut tampered = wrapped.clone();
    tampered[23] ^= 0x01;
    assert!(aes_key_unwrap(&kek, &tampered).is_err());
    let wrong_kek: [u8; 16] = hex_decode("101112131415161718191a1b1c1d1e1f").try_into().unwrap();
    assert!(aes_key_unwrap(&wrong_kek, &wrapped).is_err());
    assert!(aes_key_wrap(&kek, &[0u8; 8]).is_err());
    assert!(aes_key_wrap(&kek, &[0u8; 15]).is_err());
    assert!(aes_key_unwrap(&kek, &[0u8; 16]).is_err());
    assert!(aes_key_unwrap(&kek, &[0u8; 23]).is_err());

    let long = vec![0x5Au8; 24];
    let wrapped_long = aes_key_wrap(&kek, &long).unwrap();
    assert_eq!(wrapped_long.len(), 32);
    assert_eq!(aes_key_unwrap(&kek, &wrapped_long).unwrap(), long);
}

#[test]
fn wpa2_pbkdf2_rfc6070_vectors() {
    assert_eq!(
        hex_encode(&pbkdf2_hmac_sha1(b"password", b"salt", 1, 20).unwrap()),
        "0c60c80f961f0e71f3a9b524af6012062fe037a6"
    );
    assert_eq!(
        hex_encode(&pbkdf2_hmac_sha1(b"password", b"salt", 2, 20).unwrap()),
        "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957"
    );
    assert_eq!(
        hex_encode(&pbkdf2_hmac_sha1(b"password", b"salt", 4096, 20).unwrap()),
        "4b007901b765489abead49d926f721d065a429c1"
    );
    assert!(pbkdf2_hmac_sha1(b"password", b"salt", 0, 20).is_err());
    assert!(pbkdf2_hmac_sha1(b"password", b"salt", 1, 0).is_err());
}

#[test]
fn wpa2_pmk_ieee80211i_vector() {
    // IEEE 802.11i-2004 Annex H.4 PMK vector: passphrase "password", SSID "IEEE", 4096 rounds.
    let pmk = derive_pmk(b"password", b"IEEE");
    assert_eq!(pmk.len(), PMK_LEN);
    assert_eq!(hex_encode(&pmk), PMK_HEX);
    assert!(Wpa2Supplicant::new(b"", b"password", [0; 6], [0; 6], [0; 32]).is_err());
    assert!(Wpa2Supplicant::new(&[b's'; 33], b"password", [0; 6], [0; 6], [0; 32]).is_err());
    assert!(Wpa2Supplicant::new(b"IEEE", b"1234567", [0; 6], [0; 6], [0; 32]).is_err());
    assert!(Wpa2Supplicant::new(b"IEEE", &[b'x'; 64], [0; 6], [0; 6], [0; 32]).is_err());
    let supp = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE).unwrap();
    assert_eq!(hex_encode(supp.pmk()), PMK_HEX);
    assert_eq!(supp.ssid(), b"IEEE");
    assert_eq!(supp.rsn_ie(), &RSN_IE_CCMP_PSK);
    assert!(supp.ptk().is_none());
}

#[test]
fn wpa2_prf384_ptk_vector() {
    let pmk: [u8; 32] = hex_decode(PMK_HEX).try_into().unwrap();
    let ptk: Ptk = derive_ptk(&pmk, &AA, &SPA, &ANONCE, &SNONCE);
    assert_eq!(hex_encode(&ptk.kck), KCK_HEX);
    assert_eq!(hex_encode(&ptk.kek), KEK_HEX);
    assert_eq!(hex_encode(&ptk.tk), TK_HEX);
    assert_eq!(
        format!("{}{}{}", hex_encode(&ptk.kck), hex_encode(&ptk.kek), hex_encode(&ptk.tk)),
        PTK_HEX
    );

    let mut data = Vec::new();
    data.extend_from_slice(&AA);
    data.extend_from_slice(&SPA);
    data.extend_from_slice(&ANONCE);
    data.extend_from_slice(&SNONCE);
    assert_eq!(hex_encode(&prf_384(&pmk, b"Pairwise key expansion", &data)), PTK_HEX);

    let swapped = derive_ptk(&pmk, &SPA, &AA, &SNONCE, &ANONCE);
    assert_eq!(swapped, ptk);
}

#[test]
fn wpa2_eapol_key_frame_roundtrip_and_eth() {
    let msg1_bytes = hex_decode(MSG1_HEX);
    assert_eq!(msg1_bytes.len(), 99);
    let msg1 = parse_eapol_key(&msg1_bytes).unwrap();
    assert_eq!(msg1.descriptor_type, KEY_DESCRIPTOR_RSN);
    assert_eq!(msg1.key_info, KEY_INFO_ACK | KEY_INFO_PAIRWISE | KEY_INFO_VERSION_CCMP);
    assert_eq!(msg1.key_length, 16);
    assert_eq!(msg1.replay_counter, [0, 0, 0, 0, 0, 0, 0, 1]);
    assert_eq!(msg1.key_nonce, ANONCE);
    assert_eq!(msg1.key_mic, [0u8; 16]);
    assert!(msg1.key_data.is_empty());
    assert_eq!(msg1.to_eapol_bytes().unwrap(), msg1_bytes);

    let mut eth = vec![0u8; 12];
    eth.extend_from_slice(&ETHERTYPE_EAPOL.to_be_bytes());
    eth.extend_from_slice(&msg1_bytes);
    assert_eq!(parse_eapol_key_from_ethernet(&eth).unwrap(), msg1);
    let mut bad_eth = eth.clone();
    bad_eth[12] = 0x08;
    bad_eth[13] = 0x00;
    assert!(parse_eapol_key_from_ethernet(&bad_eth).is_err());
    assert!(parse_eapol_key(&msg1_bytes[..20]).is_err());
    assert!(parse_eapol_key(&msg1_bytes[..4]).is_err());

    let mut bad_type = msg1_bytes.clone();
    bad_type[1] = 0x00;
    assert!(parse_eapol_key(&bad_type).is_err());
    let mut short_body = msg1_bytes.clone();
    short_body[2] = 0x00;
    short_body[3] = 0x20;
    assert!(parse_eapol_key(&short_body).is_err());

    let mut overrun = msg1;
    overrun.key_data = vec![0u8; 8];
    let mut overrun_bytes = overrun.to_eapol_bytes().unwrap();
    let len_pos = overrun_bytes.len() - 8 - 2;
    overrun_bytes[len_pos] = 0x00;
    overrun_bytes[len_pos + 1] = 0x20;
    assert!(parse_eapol_key(&overrun_bytes).is_err());
}

#[test]
fn wpa2_msg1_to_msg2_matches_pinned_vector() {
    let msg1_bytes = hex_decode(MSG1_HEX);
    let mut supp = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE).unwrap();
    let msg2_bytes = supp.handle_msg1_bytes(&msg1_bytes).unwrap();
    assert_eq!(hex_encode(&msg2_bytes), MSG2_HEX);

    let msg2: EapolKeyFrame = parse_eapol_key(&msg2_bytes).unwrap();
    assert_eq!(msg2.descriptor_type, KEY_DESCRIPTOR_RSN);
    assert_eq!(msg2.key_info, 0x010A);
    assert_eq!(msg2.key_length, 16);
    assert_eq!(msg2.replay_counter, [0, 0, 0, 0, 0, 0, 0, 1]);
    assert_eq!(msg2.key_nonce, SNONCE);
    assert_eq!(msg2.key_data, RSN_IE_CCMP_PSK.to_vec());
    assert_eq!(msg2.key_data.len(), 22);
    assert_eq!(hex_encode(&msg2.key_mic), MSG2_MIC_HEX);

    let kck: [u8; 16] = hex_decode(KCK_HEX).try_into().unwrap();
    let mut zeroed = msg2.clone();
    zeroed.key_mic = [0u8; 16];
    assert_eq!(
        hex_encode(&compute_eapol_mic(&kck, &zeroed.to_eapol_bytes().unwrap())),
        MSG2_MIC_HEX
    );
    assert_eq!(msg2.compute_mic(&kck).unwrap(), msg2.key_mic);
    assert!(msg2.verify_mic(&kck).unwrap());
    assert!(!msg2.verify_mic(&[0u8; 16]).unwrap());
    assert_eq!(hex_encode(supp.pmk()), PMK_HEX);
    assert_eq!(supp.ptk().unwrap().kck, kck);
    assert_eq!(supp.anonce().unwrap(), &ANONCE);

    let mut custom = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE)
        .unwrap()
        .with_rsn_ie(&[0x30, 0x00, 0xAA, 0xBB]);
    let msg2_custom = custom.handle_msg1(&parse_eapol_key(&msg1_bytes).unwrap()).unwrap();
    assert_eq!(msg2_custom.key_data, vec![0x30, 0x00, 0xAA, 0xBB]);
    assert!(msg2_custom.verify_mic(&kck).unwrap());

    let mut bad = parse_eapol_key(&msg1_bytes).unwrap();
    bad.descriptor_type = 1;
    assert!(supp.handle_msg1(&bad).is_err());
    let mut bad = parse_eapol_key(&msg1_bytes).unwrap();
    bad.key_info = 0x008B;
    assert!(supp.handle_msg1(&bad).is_err());
    let mut bad = parse_eapol_key(&msg1_bytes).unwrap();
    bad.key_info |= KEY_INFO_MIC;
    assert!(supp.handle_msg1(&bad).is_err());
}

#[test]
fn wpa2_msg3_to_msg4_and_installed_keys() {
    let mut supp = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE).unwrap();
    supp.handle_msg1_bytes(&hex_decode(MSG1_HEX)).unwrap();
    let msg3_bytes = hex_decode(MSG3_HEX);
    let (msg4_bytes, keys) = supp.handle_msg3_bytes(&msg3_bytes).unwrap();
    assert_eq!(hex_encode(&msg4_bytes), MSG4_HEX);

    let msg4 = parse_eapol_key(&msg4_bytes).unwrap();
    assert_eq!(msg4.key_info, 0x030A);
    assert_eq!(msg4.key_length, 16);
    assert_eq!(msg4.replay_counter, [0, 0, 0, 0, 0, 0, 0, 2]);
    assert_eq!(msg4.key_nonce, [0u8; 32]);
    assert!(msg4.key_data.is_empty());
    assert_eq!(hex_encode(&msg4.key_mic), MSG4_MIC_HEX);
    let kck: [u8; 16] = hex_decode(KCK_HEX).try_into().unwrap();
    assert!(msg4.verify_mic(&kck).unwrap());

    let gtk: [u8; 16] = hex_decode(GTK_HEX).try_into().unwrap();
    let kek: [u8; 16] = hex_decode(KEK_HEX).try_into().unwrap();
    let wrapped_kde = hex_decode(WRAPPED_GTK_KDE_HEX);
    assert_eq!(aes_key_wrap(&kek, &build_gtk_kde(2, &gtk)).unwrap(), wrapped_kde);
    let tk: [u8; 16] = hex_decode(TK_HEX).try_into().unwrap();
    assert_eq!(keys, InstalledKeys { ptk_tk: tk, gtk: Some((gtk, 2)) });
    assert_eq!(supp.replay_counter(), &[0, 0, 0, 0, 0, 0, 0, 2]);

    assert!(supp.handle_msg3(&parse_eapol_key(&msg3_bytes).unwrap()).is_err());
}

#[test]
fn wpa2_msg3_tampered_mic_rejected() {
    let kck: [u8; 16] = hex_decode(KCK_HEX).try_into().unwrap();
    let msg3 = parse_eapol_key(&hex_decode(MSG3_HEX)).unwrap();
    let mut supp = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE).unwrap();
    supp.handle_msg1_bytes(&hex_decode(MSG1_HEX)).unwrap();

    let mut bad_mic = msg3.clone();
    bad_mic.key_mic[0] ^= 0x01;
    assert_eq!(supp.handle_msg3(&bad_mic).unwrap_err(), "invalid key mic");

    let mut bad_data = msg3.clone();
    bad_data.key_data[0] ^= 0x80;
    bad_data.set_mic(&kck).unwrap();
    assert!(supp.handle_msg3(&bad_data).is_err());

    let mut bad_data2 = msg3;
    bad_data2.key_data[0] ^= 0x80;
    assert_eq!(supp.handle_msg3(&bad_data2).unwrap_err(), "invalid key mic");
}

#[test]
fn wpa2_msg3_wrong_replay_counter_rejected() {
    let kck: [u8; 16] = hex_decode(KCK_HEX).try_into().unwrap();
    let msg3 = parse_eapol_key(&hex_decode(MSG3_HEX)).unwrap();
    let mut supp = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE).unwrap();
    supp.handle_msg1_bytes(&hex_decode(MSG1_HEX)).unwrap();

    let mut same = msg3.clone();
    same.replay_counter = [0, 0, 0, 0, 0, 0, 0, 1];
    same.set_mic(&kck).unwrap();
    assert_eq!(supp.handle_msg3(&same).unwrap_err(), "replay counter mismatch");

    let mut older = msg3;
    older.replay_counter = [0; 8];
    older.set_mic(&kck).unwrap();
    assert_eq!(supp.handle_msg3(&older).unwrap_err(), "replay counter mismatch");
}

#[test]
fn wpa2_msg3_missing_gtk_kde_rejected() {
    let kck: [u8; 16] = hex_decode(KCK_HEX).try_into().unwrap();
    let kek: [u8; 16] = hex_decode(KEK_HEX).try_into().unwrap();
    let msg3 = parse_eapol_key(&hex_decode(MSG3_HEX)).unwrap();
    let mut supp = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE).unwrap();
    supp.handle_msg1_bytes(&hex_decode(MSG1_HEX)).unwrap();

    let other_kde = hex_decode("dd0e000fac0200000000000000000000");
    assert_eq!(other_kde.len(), 16);
    let mut no_gtk = msg3.clone();
    no_gtk.key_data = aes_key_wrap(&kek, &other_kde).unwrap();
    no_gtk.set_mic(&kck).unwrap();
    assert_eq!(supp.handle_msg3(&no_gtk).unwrap_err(), "missing gtk kde");

    let mut plain = msg3.clone();
    plain.key_info &= !0x1000;
    plain.set_mic(&kck).unwrap();
    assert_eq!(supp.handle_msg3(&plain).unwrap_err(), "message 3 key data not encrypted");

    let mut short = msg3;
    short.key_data = vec![0u8; 16];
    short.set_mic(&kck).unwrap();
    assert!(supp.handle_msg3(&short).is_err());
}

#[test]
fn wpa2_msg3_before_msg1_rejected() {
    let msg3 = parse_eapol_key(&hex_decode(MSG3_HEX)).unwrap();
    let mut supp = Wpa2Supplicant::new(b"IEEE", b"password", SPA, AA, SNONCE).unwrap();
    assert_eq!(supp.handle_msg3(&msg3).unwrap_err(), "message 1 not processed");
}

#[test]
fn wpa2_gtk_kde_parse_and_build() {
    let gtk: [u8; 16] = hex_decode(GTK_HEX).try_into().unwrap();
    let kde = build_gtk_kde(2, &gtk);
    assert_eq!(hex_encode(&kde), "dd16000fac010200101112131415161718191a1b1c1d1e1f");
    assert_eq!(parse_gtk_kde(&kde).unwrap(), Some((gtk, 2)));
    assert_eq!(parse_gtk_kde(&build_gtk_kde(0xFE, &gtk)).unwrap().unwrap().1, 2);

    let mut combined = hex_decode("dd04000fac02");
    combined.extend_from_slice(&kde);
    combined.extend_from_slice(&[0x00, 0x00, 0xDD, 0x00]);
    assert_eq!(parse_gtk_kde(&combined).unwrap(), Some((gtk, 2)));

    assert!(parse_gtk_kde(&[0xDD, 0x16, 0x00, 0x0F]).is_err());
    assert!(parse_gtk_kde(&[0x01]).is_err());
    assert!(parse_gtk_kde(&hex_decode("dd0a000fac01020011223344")).is_err());
    assert_eq!(parse_gtk_kde(&[]).unwrap(), None);
}

#[test]
fn wpa2_pmk_from_psk_hex_and_supplicant_from_pmk() {
    use crate::ap6256_bt_wpa::wpa2::{decode_psk_hex, pmk_from_psk};
    assert_eq!(pmk_from_psk(b"IEEE", b"password").unwrap(), decode_psk_hex(PMK_HEX.as_bytes()).unwrap());
    let pmk: [u8; 32] = decode_psk_hex(PMK_HEX.as_bytes()).unwrap();
    assert_eq!(hex_encode(&pmk), PMK_HEX);
    assert!(decode_psk_hex(b"00ff").is_none());
    assert!(decode_psk_hex(&[b'z'; 64]).is_none());
    assert!(pmk_from_psk(b"IEEE", PMK_HEX.as_bytes()).unwrap() == pmk);
    assert!(pmk_from_psk(b"", PMK_HEX.as_bytes()).is_err());
    assert!(pmk_from_psk(b"IEEE", b"1234567").is_err());
    assert!(pmk_from_psk(&[b's'; 33], b"password").is_err());

    let mut supp = Wpa2Supplicant::from_pmk(b"IEEE", pmk, SPA, AA, SNONCE).unwrap();
    assert!(Wpa2Supplicant::from_pmk(b"", pmk, SPA, AA, SNONCE).is_err());
    assert_eq!(supp.pmk(), &pmk);
    assert_eq!(hex_encode(&supp.handle_msg1_bytes(&hex_decode(MSG1_HEX)).unwrap()), MSG2_HEX);
    let (msg4, keys) = supp.handle_msg3_bytes(&hex_decode(MSG3_HEX)).unwrap();
    assert_eq!(hex_encode(&msg4), MSG4_HEX);
    assert_eq!(hex_encode(&keys.ptk_tk), TK_HEX);
}
