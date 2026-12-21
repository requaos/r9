//! AP6256 Bluetooth 5.0 H4 HCI (with BCM4345C5 PatchRAM) and WPA2-PSK
//! (CCMP) 4-way EAPOL handshake.

pub mod bt {
    use alloc::vec::Vec;

    pub const H4_COMMAND: u8 = 0x01;
    pub const H4_ACL: u8 = 0x02;
    pub const H4_SCO: u8 = 0x03;
    pub const H4_EVENT: u8 = 0x04;

    pub const HCI_EVENT_DISCONNECTION_COMPLETE: u8 = 0x05;
    pub const HCI_EVENT_COMMAND_COMPLETE: u8 = 0x0E;
    pub const HCI_EVENT_COMMAND_STATUS: u8 = 0x0F;
    pub const HCI_EVENT_LE_META: u8 = 0x3E;
    pub const LE_META_ADVERTISING_REPORT: u8 = 0x02;

    pub const HCI_OP_RESET: u16 = 0x0C03;
    pub const HCI_OP_READ_LOCAL_VERSION: u16 = 0x1001;
    pub const HCI_OP_READ_BD_ADDR: u16 = 0x1009;
    pub const HCI_OP_LE_SET_SCAN_PARAMS: u16 = 0x200B;
    pub const HCI_OP_LE_SET_SCAN_ENABLE: u16 = 0x200C;
    pub const BCM_OP_UPDATE_UART_BAUD: u16 = 0xFC18;
    pub const BCM_OP_DOWNLOAD_MINIDRIVER: u16 = 0xFC2E;
    pub const BCM_OP_WRITE_RAM: u16 = 0xFC4C;
    pub const BCM_OP_LAUNCH_RAM: u16 = 0xFC4E;

    pub const HCI_MAX_PARAM_LEN: usize = 255;
    pub const BCM_WRITE_RAM_MAX_CHUNK: usize = HCI_MAX_PARAM_LEN - 4;
    pub const HCD_STREAM_MAX_BUFFER: usize = 4096;

    pub trait BtUart {
        fn write_bytes(&mut self, data: &[u8]) -> crate::Result<()>;
        fn read_byte(&mut self) -> Option<u8>;
        fn delay_us(&mut self, us: u32);
    }

    pub fn build_h4_command(opcode: u16, params: &[u8]) -> crate::Result<Vec<u8>> {
        if params.len() > HCI_MAX_PARAM_LEN {
            return Err("hci command params too long");
        }
        let mut out = Vec::with_capacity(4 + params.len());
        out.push(H4_COMMAND);
        out.extend_from_slice(&opcode.to_le_bytes());
        out.push(params.len() as u8);
        out.extend_from_slice(params);
        Ok(out)
    }

    pub fn build_h4_acl(
        handle: u16,
        pb_flag: u8,
        bc_flag: u8,
        payload: &[u8],
    ) -> crate::Result<Vec<u8>> {
        if handle > 0x0FFF {
            return Err("acl handle out of range");
        }
        if payload.len() > u16::MAX as usize {
            return Err("acl payload too long");
        }
        let header =
            handle | ((u16::from(pb_flag & 0x03)) << 12) | ((u16::from(bc_flag & 0x03)) << 14);
        let mut out = Vec::with_capacity(5 + payload.len());
        out.push(H4_ACL);
        out.extend_from_slice(&header.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        out.extend_from_slice(payload);
        Ok(out)
    }

    pub fn build_h4_event(event_code: u8, params: &[u8]) -> crate::Result<Vec<u8>> {
        if params.len() > HCI_MAX_PARAM_LEN {
            return Err("hci event params too long");
        }
        let mut out = Vec::with_capacity(3 + params.len());
        out.push(H4_EVENT);
        out.push(event_code);
        out.push(params.len() as u8);
        out.extend_from_slice(params);
        Ok(out)
    }

    pub fn reset_command() -> crate::Result<Vec<u8>> {
        build_h4_command(HCI_OP_RESET, &[])
    }

    pub fn read_local_version_command() -> crate::Result<Vec<u8>> {
        build_h4_command(HCI_OP_READ_LOCAL_VERSION, &[])
    }

    pub fn read_bd_addr_command() -> crate::Result<Vec<u8>> {
        build_h4_command(HCI_OP_READ_BD_ADDR, &[])
    }

    pub fn update_uart_baud_command(baud: u32) -> crate::Result<Vec<u8>> {
        build_h4_command(BCM_OP_UPDATE_UART_BAUD, &baud.to_le_bytes())
    }

    pub fn download_minidriver_command() -> crate::Result<Vec<u8>> {
        build_h4_command(BCM_OP_DOWNLOAD_MINIDRIVER, &[])
    }

    pub fn write_ram_command(addr: u32, data: &[u8]) -> crate::Result<Vec<u8>> {
        if data.len() > BCM_WRITE_RAM_MAX_CHUNK {
            return Err("write_ram data too long");
        }
        let mut params = Vec::with_capacity(4 + data.len());
        params.extend_from_slice(&addr.to_le_bytes());
        params.extend_from_slice(data);
        build_h4_command(BCM_OP_WRITE_RAM, &params)
    }

    pub fn launch_ram_command(addr: u32) -> crate::Result<Vec<u8>> {
        build_h4_command(BCM_OP_LAUNCH_RAM, &addr.to_le_bytes())
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum HciEvent {
        CommandComplete { num_commands: u8, opcode: u16, return_params: Vec<u8> },
        CommandStatus { status: u8, num_commands: u8, opcode: u16 },
        LeMeta { subevent: u8, data: Vec<u8> },
        Other { event_code: u8, params: Vec<u8> },
    }

    pub fn parse_h4_event(frame: &[u8]) -> crate::Result<HciEvent> {
        if frame.len() < 3 {
            return Err("short h4 event frame");
        }
        if frame[0] != H4_EVENT {
            return Err("not an h4 event");
        }
        let event_code = frame[1];
        let params_len = frame[2] as usize;
        if frame.len() != 3 + params_len {
            return Err("h4 event length mismatch");
        }
        let params = &frame[3..];
        match event_code {
            HCI_EVENT_COMMAND_COMPLETE => {
                if params.len() < 3 {
                    return Err("short command complete");
                }
                let num_commands = params[0];
                let opcode = u16::from_le_bytes([params[1], params[2]]);
                Ok(HciEvent::CommandComplete {
                    num_commands,
                    opcode,
                    return_params: params[3..].to_vec(),
                })
            }
            HCI_EVENT_COMMAND_STATUS => {
                if params.len() != 4 {
                    return Err("bad command status length");
                }
                Ok(HciEvent::CommandStatus {
                    status: params[0],
                    num_commands: params[1],
                    opcode: u16::from_le_bytes([params[2], params[3]]),
                })
            }
            HCI_EVENT_LE_META => {
                if params.is_empty() {
                    return Err("short le meta event");
                }
                Ok(HciEvent::LeMeta { subevent: params[0], data: params[1..].to_vec() })
            }
            _ => Ok(HciEvent::Other { event_code, params: params.to_vec() }),
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct HcdRecord {
        pub opcode: u16,
        pub payload: Vec<u8>,
    }

    pub fn parse_hcd(data: &[u8]) -> crate::Result<Vec<HcdRecord>> {
        let mut records = Vec::new();
        let mut pos = 0usize;
        while pos < data.len() {
            if data.len() - pos < 3 {
                return Err("truncated hcd record header");
            }
            let opcode = u16::from_le_bytes([data[pos], data[pos + 1]]);
            let len = data[pos + 2] as usize;
            let start = pos + 3;
            let end = start.checked_add(len).ok_or("hcd record length overflow")?;
            if end > data.len() {
                return Err("truncated hcd record payload");
            }
            records.push(HcdRecord { opcode, payload: data[start..end].to_vec() });
            pos = end;
        }
        Ok(records)
    }

    #[derive(Debug, Clone)]
    pub struct HcdStream {
        buf: Vec<u8>,
    }

    impl Default for HcdStream {
        fn default() -> Self {
            Self::new()
        }
    }

    impl HcdStream {
        pub fn new() -> Self {
            Self { buf: Vec::new() }
        }

        pub fn feed(&mut self, chunk: &[u8]) -> crate::Result<()> {
            if self.buf.len() + chunk.len() > HCD_STREAM_MAX_BUFFER {
                return Err("hcd stream buffer overflow");
            }
            self.buf.extend_from_slice(chunk);
            Ok(())
        }

        pub fn pending_len(&self) -> usize {
            self.buf.len()
        }

        pub fn next_record(&mut self) -> crate::Result<Option<HcdRecord>> {
            if self.buf.len() < 3 {
                return Ok(None);
            }
            let len = self.buf[2] as usize;
            if self.buf.len() < 3 + len {
                return Ok(None);
            }
            let opcode = u16::from_le_bytes([self.buf[0], self.buf[1]]);
            let payload = self.buf[3..3 + len].to_vec();
            self.buf.drain(..3 + len);
            Ok(Some(HcdRecord { opcode, payload }))
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AdStructure {
        pub ad_type: u8,
        pub data: Vec<u8>,
    }

    pub fn parse_ad_structures(data: &[u8]) -> crate::Result<Vec<AdStructure>> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < data.len() {
            let len = data[pos] as usize;
            if len == 0 {
                break;
            }
            let start = pos + 1;
            let end = start + len;
            if end > data.len() {
                return Err("truncated ad structure");
            }
            out.push(AdStructure { ad_type: data[start], data: data[start + 1..end].to_vec() });
            pos = end;
        }
        Ok(out)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct LeScanParams {
        pub scan_type: u8,
        pub scan_interval: u16,
        pub scan_window: u16,
        pub own_address_type: u8,
        pub filter_policy: u8,
    }

    pub fn encode_le_scan_params(params: &LeScanParams) -> [u8; 7] {
        let mut p = [0u8; 7];
        p[0] = params.scan_type;
        p[1..3].copy_from_slice(&params.scan_interval.to_le_bytes());
        p[3..5].copy_from_slice(&params.scan_window.to_le_bytes());
        p[5] = params.own_address_type;
        p[6] = params.filter_policy;
        p
    }

    pub fn le_set_scan_params(params: &LeScanParams) -> crate::Result<Vec<u8>> {
        build_h4_command(HCI_OP_LE_SET_SCAN_PARAMS, &encode_le_scan_params(params))
    }

    pub fn le_set_scan_enable(enable: bool, filter_duplicates: bool) -> crate::Result<Vec<u8>> {
        build_h4_command(
            HCI_OP_LE_SET_SCAN_ENABLE,
            &[u8::from(enable), u8::from(filter_duplicates)],
        )
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct LeAdvertisingReport {
        pub event_type: u8,
        pub address_type: u8,
        /// Bluetooth address in display order (MSB first).
        pub address: [u8; 6],
        pub data: Vec<u8>,
        pub rssi: i8,
    }

    pub fn parse_le_advertising_reports(payload: &[u8]) -> crate::Result<Vec<LeAdvertisingReport>> {
        if payload.is_empty() {
            return Err("empty le advertising report payload");
        }
        let count = payload[0] as usize;
        let mut pos = 1usize;
        let mut reports = Vec::with_capacity(count);
        for _ in 0..count {
            if payload.len() - pos < 9 {
                return Err("truncated le advertising report");
            }
            let event_type = payload[pos];
            let address_type = payload[pos + 1];
            let mut address = [0u8; 6];
            for (dst, src) in address.iter_mut().zip(payload[pos + 2..pos + 8].iter().rev()) {
                *dst = *src;
            }
            let data_len = payload[pos + 8] as usize;
            let data_start = pos + 9;
            let data_end =
                data_start.checked_add(data_len).ok_or("advertising data length overflow")?;
            if data_end >= payload.len() {
                return Err("truncated le advertising report data");
            }
            let data = payload[data_start..data_end].to_vec();
            let rssi_byte = payload[data_end];
            reports.push(LeAdvertisingReport {
                event_type,
                address_type,
                address,
                data,
                rssi: rssi_byte as i8,
            });
            pos = data_end + 1;
        }
        if pos != payload.len() {
            return Err("trailing bytes in le advertising report");
        }
        Ok(reports)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct LocalVersion {
        pub hci_version: u8,
        pub hci_revision: u16,
        pub lmp_version: u8,
        pub manufacturer: u16,
        pub lmp_subversion: u16,
    }

    pub struct HciController<U: BtUart> {
        uart: U,
        pub max_empty_polls: usize,
        pub poll_delay_us: u32,
        pub max_events_per_command: usize,
        pub write_ram_chunk: usize,
    }

    fn decode_le_u32(bytes: &[u8]) -> crate::Result<u32> {
        if bytes.len() < 4 {
            return Err("short le u32");
        }
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    impl<U: BtUart> HciController<U> {
        pub fn new(uart: U) -> Self {
            Self {
                uart,
                max_empty_polls: 10_000,
                poll_delay_us: 10,
                max_events_per_command: 8,
                write_ram_chunk: BCM_WRITE_RAM_MAX_CHUNK,
            }
        }

        pub fn uart(&self) -> &U {
            &self.uart
        }

        pub fn uart_mut(&mut self) -> &mut U {
            &mut self.uart
        }

        pub fn into_uart(self) -> U {
            self.uart
        }

        fn read_byte_bounded(&mut self, empty_polls: &mut usize) -> crate::Result<u8> {
            loop {
                if let Some(b) = self.uart.read_byte() {
                    return Ok(b);
                }
                if *empty_polls >= self.max_empty_polls {
                    return Err("hci uart timeout");
                }
                *empty_polls += 1;
                self.uart.delay_us(self.poll_delay_us);
            }
        }

        pub fn read_h4_event(&mut self) -> crate::Result<HciEvent> {
            let mut empty_polls = 0usize;
            let ptype = self.read_byte_bounded(&mut empty_polls)?;
            if ptype != H4_EVENT {
                return Err("expected h4 event packet");
            }
            let event_code = self.read_byte_bounded(&mut empty_polls)?;
            let param_len = self.read_byte_bounded(&mut empty_polls)? as usize;
            let mut frame = Vec::with_capacity(3 + param_len);
            frame.push(ptype);
            frame.push(event_code);
            frame.push(param_len as u8);
            for _ in 0..param_len {
                frame.push(self.read_byte_bounded(&mut empty_polls)?);
            }
            parse_h4_event(&frame)
        }

        pub fn send_command(&mut self, opcode: u16, params: &[u8]) -> crate::Result<()> {
            let frame = build_h4_command(opcode, params)?;
            self.uart.write_bytes(&frame)
        }

        pub fn execute_command(&mut self, opcode: u16, params: &[u8]) -> crate::Result<Vec<u8>> {
            self.send_command(opcode, params)?;
            self.wait_command_complete(opcode)
        }

        pub fn wait_command_complete(&mut self, expected_opcode: u16) -> crate::Result<Vec<u8>> {
            for _ in 0..self.max_events_per_command {
                match self.read_h4_event()? {
                    HciEvent::CommandComplete { opcode, return_params, .. } => {
                        if opcode != expected_opcode {
                            continue;
                        }
                        let status =
                            *return_params.first().ok_or("command complete without status")?;
                        if status != 0 {
                            return Err("hci command failed");
                        }
                        return Ok(return_params[1..].to_vec());
                    }
                    HciEvent::CommandStatus { status, .. } => {
                        if status != 0 {
                            return Err("hci command status error");
                        }
                    }
                    _ => {}
                }
            }
            Err("hci command event limit reached")
        }

        pub fn reset(&mut self) -> crate::Result<()> {
            self.execute_command(HCI_OP_RESET, &[]).map(|_| ())
        }

        pub fn read_local_version(&mut self) -> crate::Result<LocalVersion> {
            let r = self.execute_command(HCI_OP_READ_LOCAL_VERSION, &[])?;
            if r.len() < 8 {
                return Err("short read_local_version response");
            }
            Ok(LocalVersion {
                hci_version: r[0],
                hci_revision: u16::from_le_bytes([r[1], r[2]]),
                lmp_version: r[3],
                manufacturer: u16::from_le_bytes([r[4], r[5]]),
                lmp_subversion: u16::from_le_bytes([r[6], r[7]]),
            })
        }

        pub fn read_bd_addr(&mut self) -> crate::Result<[u8; 6]> {
            let r = self.execute_command(HCI_OP_READ_BD_ADDR, &[])?;
            if r.len() != 6 {
                return Err("bad read_bd_addr response");
            }
            let mut addr = [0u8; 6];
            for (dst, src) in addr.iter_mut().zip(r.iter().rev()) {
                *dst = *src;
            }
            Ok(addr)
        }

        pub fn update_uart_baud(&mut self, baud: u32) -> crate::Result<()> {
            self.execute_command(BCM_OP_UPDATE_UART_BAUD, &baud.to_le_bytes()).map(|_| ())
        }

        pub fn download_minidriver(&mut self) -> crate::Result<()> {
            self.execute_command(BCM_OP_DOWNLOAD_MINIDRIVER, &[]).map(|_| ())
        }

        pub fn write_ram(&mut self, addr: u32, data: &[u8]) -> crate::Result<()> {
            if data.len() > BCM_WRITE_RAM_MAX_CHUNK {
                return Err("write_ram data too long");
            }
            let mut params = Vec::with_capacity(4 + data.len());
            params.extend_from_slice(&addr.to_le_bytes());
            params.extend_from_slice(data);
            self.execute_command(BCM_OP_WRITE_RAM, &params).map(|_| ())
        }

        pub fn launch_ram(&mut self, addr: u32) -> crate::Result<()> {
            self.execute_command(BCM_OP_LAUNCH_RAM, &addr.to_le_bytes()).map(|_| ())
        }

        pub fn download_patchram(&mut self, hcd: &[u8]) -> crate::Result<u32> {
            let records = parse_hcd(hcd)?;
            if records.is_empty() {
                return Err("empty hcd image");
            }
            self.download_minidriver()?;
            let chunk_limit = if self.write_ram_chunk == 0 {
                BCM_WRITE_RAM_MAX_CHUNK
            } else {
                core::cmp::min(self.write_ram_chunk, BCM_WRITE_RAM_MAX_CHUNK)
            };
            let mut launch_addr: Option<u32> = None;
            for record in &records {
                match record.opcode {
                    BCM_OP_WRITE_RAM => {
                        let base = decode_le_u32(&record.payload)?;
                        let data = &record.payload[4..];
                        let mut offset = 0usize;
                        while offset < data.len() {
                            let end = core::cmp::min(offset + chunk_limit, data.len());
                            let addr = base
                                .checked_add(offset as u32)
                                .ok_or("write_ram address overflow")?;
                            self.write_ram(addr, &data[offset..end])?;
                            offset = end;
                        }
                        launch_addr = Some(
                            base.checked_add(data.len() as u32)
                                .ok_or("write_ram address overflow")?,
                        );
                    }
                    BCM_OP_LAUNCH_RAM => {
                        launch_addr = Some(decode_le_u32(&record.payload)?);
                    }
                    _ => {
                        self.execute_command(record.opcode, &record.payload)?;
                    }
                }
            }
            let addr = launch_addr.ok_or("hcd image has no write_ram record")?;
            self.launch_ram(addr)?;
            Ok(addr)
        }

        pub fn set_le_scan_params(&mut self, params: &LeScanParams) -> crate::Result<()> {
            self.execute_command(HCI_OP_LE_SET_SCAN_PARAMS, &encode_le_scan_params(params))
                .map(|_| ())
        }

        pub fn set_le_scan_enable(
            &mut self,
            enable: bool,
            filter_duplicates: bool,
        ) -> crate::Result<()> {
            self.execute_command(
                HCI_OP_LE_SET_SCAN_ENABLE,
                &[u8::from(enable), u8::from(filter_duplicates)],
            )
            .map(|_| ())
        }

        pub fn read_le_advertising_reports(&mut self) -> crate::Result<Vec<LeAdvertisingReport>> {
            for _ in 0..self.max_events_per_command {
                match self.read_h4_event()? {
                    HciEvent::LeMeta { subevent, data }
                        if subevent == LE_META_ADVERTISING_REPORT =>
                    {
                        return parse_le_advertising_reports(&data);
                    }
                    _ => {}
                }
            }
            Err("no le advertising report event")
        }
    }
}

pub mod wpa2 {
    use alloc::vec::Vec;

    use crate::hmacsha1::hmac_sha1;

    pub const PMK_LEN: usize = 32;
    pub const PTK_LEN: usize = 48;
    pub const EAPOL_VERSION_2004: u8 = 2;
    pub const EAPOL_TYPE_EAPOL_KEY: u8 = 3;
    pub const ETHERTYPE_EAPOL: u16 = 0x888E;
    pub const KEY_DESCRIPTOR_RSN: u8 = 2;
    pub const KEY_INFO_VERSION_MASK: u16 = 0x0007;
    pub const KEY_INFO_VERSION_CCMP: u16 = 0x0002;
    pub const KEY_INFO_PAIRWISE: u16 = 0x0008;
    pub const KEY_INFO_INSTALL: u16 = 0x0040;
    pub const KEY_INFO_ACK: u16 = 0x0080;
    pub const KEY_INFO_MIC: u16 = 0x0100;
    pub const KEY_INFO_SECURE: u16 = 0x0200;
    pub const KEY_INFO_ERROR: u16 = 0x0400;
    pub const KEY_INFO_REQUEST: u16 = 0x0800;
    pub const KEY_INFO_ENCRYPTED_KEY_DATA: u16 = 0x1000;

    pub const RSN_IE_CCMP_PSK: [u8; 22] = [
        0x30, 0x14, 0x01, 0x00, 0x00, 0x0F, 0xAC, 0x04, 0x01, 0x00, 0x00, 0x0F, 0xAC, 0x04, 0x01,
        0x00, 0x00, 0x0F, 0xAC, 0x02, 0x00, 0x00,
    ];

    const SBOX: [u8; 256] = [
        0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab,
        0x76, 0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4,
        0x72, 0xc0, 0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71,
        0xd8, 0x31, 0x15, 0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2,
        0xeb, 0x27, 0xb2, 0x75, 0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6,
        0xb3, 0x29, 0xe3, 0x2f, 0x84, 0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb,
        0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf, 0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45,
        0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8, 0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5,
        0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2, 0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44,
        0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73, 0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a,
        0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb, 0xe0, 0x32, 0x3a, 0x0a, 0x49,
        0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79, 0xe7, 0xc8, 0x37, 0x6d,
        0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08, 0xba, 0x78, 0x25,
        0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a, 0x70, 0x3e,
        0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e, 0xe1,
        0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
        0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb,
        0x16,
    ];

    const fn invert_sbox(sbox: &[u8; 256]) -> [u8; 256] {
        let mut inv = [0u8; 256];
        let mut i = 0;
        while i < 256 {
            inv[sbox[i] as usize] = i as u8;
            i += 1;
        }
        inv
    }

    const INV_SBOX: [u8; 256] = invert_sbox(&SBOX);
    const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1B, 0x36];

    fn xtime(x: u8) -> u8 {
        (x << 1) ^ if x & 0x80 != 0 { 0x1B } else { 0 }
    }

    fn gmul(mut a: u8, mut b: u8) -> u8 {
        let mut p = 0u8;
        for _ in 0..8 {
            if b & 1 != 0 {
                p ^= a;
            }
            let hi = a & 0x80;
            a <<= 1;
            if hi != 0 {
                a ^= 0x1B;
            }
            b >>= 1;
        }
        p
    }

    fn add_round_key(s: &mut [u8; 16], rk: &[u8; 16]) {
        for (b, k) in s.iter_mut().zip(rk.iter()) {
            *b ^= *k;
        }
    }

    fn sub_bytes(s: &mut [u8; 16]) {
        for b in s.iter_mut() {
            *b = SBOX[*b as usize];
        }
    }

    fn inv_sub_bytes(s: &mut [u8; 16]) {
        for b in s.iter_mut() {
            *b = INV_SBOX[*b as usize];
        }
    }

    fn shift_rows(s: &mut [u8; 16]) {
        let t = s[1];
        s[1] = s[5];
        s[5] = s[9];
        s[9] = s[13];
        s[13] = t;
        s.swap(2, 10);
        s.swap(6, 14);
        let t = s[15];
        s[15] = s[11];
        s[11] = s[7];
        s[7] = s[3];
        s[3] = t;
    }

    fn inv_shift_rows(s: &mut [u8; 16]) {
        let t = s[13];
        s[13] = s[9];
        s[9] = s[5];
        s[5] = s[1];
        s[1] = t;
        s.swap(2, 10);
        s.swap(6, 14);
        let t = s[3];
        s[3] = s[7];
        s[7] = s[11];
        s[11] = s[15];
        s[15] = t;
    }

    fn mix_columns(s: &mut [u8; 16]) {
        for col in s.chunks_exact_mut(4) {
            let a0 = col[0];
            let a1 = col[1];
            let a2 = col[2];
            let a3 = col[3];
            col[0] = xtime(a0) ^ (xtime(a1) ^ a1) ^ a2 ^ a3;
            col[1] = a0 ^ xtime(a1) ^ (xtime(a2) ^ a2) ^ a3;
            col[2] = a0 ^ a1 ^ xtime(a2) ^ (xtime(a3) ^ a3);
            col[3] = (xtime(a0) ^ a0) ^ a1 ^ a2 ^ xtime(a3);
        }
    }

    fn inv_mix_columns(s: &mut [u8; 16]) {
        for col in s.chunks_exact_mut(4) {
            let a0 = col[0];
            let a1 = col[1];
            let a2 = col[2];
            let a3 = col[3];
            col[0] = gmul(a0, 14) ^ gmul(a1, 11) ^ gmul(a2, 13) ^ gmul(a3, 9);
            col[1] = gmul(a0, 9) ^ gmul(a1, 14) ^ gmul(a2, 11) ^ gmul(a3, 13);
            col[2] = gmul(a0, 13) ^ gmul(a1, 9) ^ gmul(a2, 14) ^ gmul(a3, 11);
            col[3] = gmul(a0, 11) ^ gmul(a1, 13) ^ gmul(a2, 9) ^ gmul(a3, 14);
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Aes128 {
        round_keys: [[u8; 16]; 11],
    }

    impl Aes128 {
        pub fn new(key: &[u8; 16]) -> Self {
            let mut w = [[0u8; 4]; 44];
            for (i, chunk) in key.chunks_exact(4).enumerate() {
                w[i].copy_from_slice(chunk);
            }
            for i in 4..44 {
                let mut temp = w[i - 1];
                if i.is_multiple_of(4) {
                    temp = [temp[1], temp[2], temp[3], temp[0]];
                    for b in &mut temp {
                        *b = SBOX[*b as usize];
                    }
                    temp[0] ^= RCON[i / 4 - 1];
                }
                for (k, tb) in temp.iter().enumerate() {
                    w[i][k] = w[i - 4][k] ^ tb;
                }
            }
            let mut round_keys = [[0u8; 16]; 11];
            for (r, rk) in round_keys.iter_mut().enumerate() {
                for c in 0..4 {
                    rk[c * 4..c * 4 + 4].copy_from_slice(&w[r * 4 + c]);
                }
            }
            Self { round_keys }
        }

        pub fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
            let mut s = *block;
            add_round_key(&mut s, &self.round_keys[0]);
            for rk in &self.round_keys[1..10] {
                sub_bytes(&mut s);
                shift_rows(&mut s);
                mix_columns(&mut s);
                add_round_key(&mut s, rk);
            }
            sub_bytes(&mut s);
            shift_rows(&mut s);
            add_round_key(&mut s, &self.round_keys[10]);
            s
        }

        pub fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
            let mut s = *block;
            add_round_key(&mut s, &self.round_keys[10]);
            for rk in self.round_keys[1..10].iter().rev() {
                inv_shift_rows(&mut s);
                inv_sub_bytes(&mut s);
                add_round_key(&mut s, rk);
                inv_mix_columns(&mut s);
            }
            inv_shift_rows(&mut s);
            inv_sub_bytes(&mut s);
            add_round_key(&mut s, &self.round_keys[0]);
            s
        }
    }

    pub fn aes128_encrypt_block(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
        Aes128::new(key).encrypt_block(block)
    }

    pub fn aes128_decrypt_block(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
        Aes128::new(key).decrypt_block(block)
    }

    fn load_u64_be(b: &[u8]) -> u64 {
        u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    }

    pub fn aes_key_wrap(kek: &[u8; 16], plaintext: &[u8]) -> crate::Result<Vec<u8>> {
        if plaintext.len() < 16 || !plaintext.len().is_multiple_of(8) {
            return Err("invalid aes key wrap plaintext length");
        }
        let n = plaintext.len() / 8;
        let aes = Aes128::new(kek);
        let mut a = [0xA6u8; 8];
        let mut r: Vec<[u8; 8]> = Vec::with_capacity(n);
        for chunk in plaintext.chunks_exact(8) {
            let mut block = [0u8; 8];
            block.copy_from_slice(chunk);
            r.push(block);
        }
        for j in 0..6u64 {
            for (i, block_r) in r.iter_mut().enumerate() {
                let mut block = [0u8; 16];
                block[..8].copy_from_slice(&a);
                block[8..].copy_from_slice(block_r);
                let enc = aes.encrypt_block(&block);
                let t = n as u64 * j + i as u64 + 1;
                a = (load_u64_be(&enc[..8]) ^ t).to_be_bytes();
                block_r.copy_from_slice(&enc[8..]);
            }
        }
        let mut out = Vec::with_capacity((n + 1) * 8);
        out.extend_from_slice(&a);
        for block_r in &r {
            out.extend_from_slice(block_r);
        }
        Ok(out)
    }

    pub fn aes_key_unwrap(kek: &[u8; 16], ciphertext: &[u8]) -> crate::Result<Vec<u8>> {
        if ciphertext.len() < 24 || !ciphertext.len().is_multiple_of(8) {
            return Err("invalid aes key wrap ciphertext length");
        }
        let n = ciphertext.len() / 8 - 1;
        let aes = Aes128::new(kek);
        let mut a = [0u8; 8];
        a.copy_from_slice(&ciphertext[..8]);
        let mut r: Vec<[u8; 8]> = Vec::with_capacity(n);
        for chunk in ciphertext[8..].chunks_exact(8) {
            let mut block = [0u8; 8];
            block.copy_from_slice(chunk);
            r.push(block);
        }
        for j in (0..6u64).rev() {
            for (i, block_r) in r.iter_mut().enumerate().rev() {
                let t = n as u64 * j + i as u64 + 1;
                let mut block = [0u8; 16];
                block[..8].copy_from_slice(&(load_u64_be(&a) ^ t).to_be_bytes());
                block[8..].copy_from_slice(block_r);
                let dec = aes.decrypt_block(&block);
                a.copy_from_slice(&dec[..8]);
                block_r.copy_from_slice(&dec[8..]);
            }
        }
        if a != [0xA6u8; 8] {
            return Err("aes key unwrap integrity check failed");
        }
        let mut out = Vec::with_capacity(n * 8);
        for block_r in &r {
            out.extend_from_slice(block_r);
        }
        Ok(out)
    }

    fn pbkdf2_hmac_sha1_into(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
        if iterations == 0 || out.is_empty() {
            return;
        }
        let mut block_index = 1u32;
        let mut offset = 0usize;
        while offset < out.len() {
            let mut msg = Vec::with_capacity(salt.len() + 4);
            msg.extend_from_slice(salt);
            msg.extend_from_slice(&block_index.to_be_bytes());
            let mut u = hmac_sha1(&msg, password);
            let mut t = u;
            for _ in 1..iterations {
                u = hmac_sha1(&u, password);
                for (tb, ub) in t.iter_mut().zip(u.iter()) {
                    *tb ^= *ub;
                }
            }
            let take = core::cmp::min(t.len(), out.len() - offset);
            out[offset..offset + take].copy_from_slice(&t[..take]);
            offset += take;
            block_index = block_index.wrapping_add(1);
        }
    }

    pub fn pbkdf2_hmac_sha1(
        password: &[u8],
        salt: &[u8],
        iterations: u32,
        dk_len: usize,
    ) -> crate::Result<Vec<u8>> {
        if iterations == 0 {
            return Err("pbkdf2 iterations must be positive");
        }
        if dk_len == 0 || dk_len > 1024 {
            return Err("invalid pbkdf2 output length");
        }
        let mut out = alloc::vec![0u8; dk_len];
        pbkdf2_hmac_sha1_into(password, salt, iterations, &mut out);
        Ok(out)
    }

    pub fn derive_pmk(passphrase: &[u8], ssid: &[u8]) -> [u8; PMK_LEN] {
        let mut pmk = [0u8; PMK_LEN];
        pbkdf2_hmac_sha1_into(passphrase, ssid, 4096, &mut pmk);
        pmk
    }

    /// Decode a 64-hex-digit raw PSK into its 32-byte PMK.
    pub fn decode_psk_hex(psk: &[u8]) -> Option<[u8; PMK_LEN]> {
        if psk.len() != PMK_LEN * 2 {
            return None;
        }
        let mut out = [0u8; PMK_LEN];
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = (psk[2 * i] as char).to_digit(16)?;
            let lo = (psk[2 * i + 1] as char).to_digit(16)?;
            *slot = ((hi << 4) | lo) as u8;
        }
        Some(out)
    }

    /// Derive the PMK for a WPA2-PSK credential: either a 64-hex-digit
    /// raw PSK or an 8..=63-byte passphrase hashed with the SSID.
    pub fn pmk_from_psk(ssid: &[u8], psk: &[u8]) -> crate::Result<[u8; PMK_LEN]> {
        if ssid.is_empty() || ssid.len() > 32 {
            return Err("invalid ssid length");
        }
        if let Some(pmk) = decode_psk_hex(psk) {
            return Ok(pmk);
        }
        if psk.len() < 8 || psk.len() > 63 {
            return Err("invalid passphrase length");
        }
        Ok(derive_pmk(psk, ssid))
    }

    pub fn prf_384(key: &[u8; 32], label: &[u8], data: &[u8]) -> [u8; PTK_LEN] {
        let mut out = [0u8; PTK_LEN];
        let mut pos = 0usize;
        let mut counter = 0u8;
        while pos < PTK_LEN {
            let mut msg = Vec::with_capacity(label.len() + 1 + data.len() + 1);
            msg.extend_from_slice(label);
            msg.push(0);
            msg.extend_from_slice(data);
            msg.push(counter);
            let hash = hmac_sha1(&msg, key);
            let take = core::cmp::min(hash.len(), PTK_LEN - pos);
            out[pos..pos + take].copy_from_slice(&hash[..take]);
            pos += take;
            counter = counter.wrapping_add(1);
        }
        out
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Ptk {
        pub kck: [u8; 16],
        pub kek: [u8; 16],
        pub tk: [u8; 16],
    }

    pub fn derive_ptk(
        pmk: &[u8; 32],
        aa: &[u8; 6],
        spa: &[u8; 6],
        anonce: &[u8; 32],
        snonce: &[u8; 32],
    ) -> Ptk {
        let (addr_lo, addr_hi) = if aa <= spa { (aa, spa) } else { (spa, aa) };
        let (nonce_lo, nonce_hi) =
            if anonce <= snonce { (anonce, snonce) } else { (snonce, anonce) };
        let mut data = [0u8; 76];
        data[..6].copy_from_slice(addr_lo);
        data[6..12].copy_from_slice(addr_hi);
        data[12..44].copy_from_slice(nonce_lo);
        data[44..76].copy_from_slice(nonce_hi);
        let ptk = prf_384(pmk, b"Pairwise key expansion", &data);
        let mut kck = [0u8; 16];
        let mut kek = [0u8; 16];
        let mut tk = [0u8; 16];
        kck.copy_from_slice(&ptk[..16]);
        kek.copy_from_slice(&ptk[16..32]);
        tk.copy_from_slice(&ptk[32..48]);
        Ptk { kck, kek, tk }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct EapolKeyFrame {
        pub descriptor_type: u8,
        pub key_info: u16,
        pub key_length: u16,
        pub replay_counter: [u8; 8],
        pub key_nonce: [u8; 32],
        pub key_iv: [u8; 16],
        pub key_rsc: [u8; 8],
        pub key_id: [u8; 8],
        pub key_mic: [u8; 16],
        pub key_data: Vec<u8>,
    }

    impl EapolKeyFrame {
        pub fn to_eapol_bytes(&self) -> crate::Result<Vec<u8>> {
            if self.key_data.len() > u16::MAX as usize - 95 {
                return Err("eapol key data too long");
            }
            let body_len = 95 + self.key_data.len();
            let mut out = Vec::with_capacity(4 + body_len);
            out.push(EAPOL_VERSION_2004);
            out.push(EAPOL_TYPE_EAPOL_KEY);
            out.extend_from_slice(&(body_len as u16).to_be_bytes());
            out.push(self.descriptor_type);
            out.extend_from_slice(&self.key_info.to_be_bytes());
            out.extend_from_slice(&self.key_length.to_be_bytes());
            out.extend_from_slice(&self.replay_counter);
            out.extend_from_slice(&self.key_nonce);
            out.extend_from_slice(&self.key_iv);
            out.extend_from_slice(&self.key_rsc);
            out.extend_from_slice(&self.key_id);
            out.extend_from_slice(&self.key_mic);
            out.extend_from_slice(&(self.key_data.len() as u16).to_be_bytes());
            out.extend_from_slice(&self.key_data);
            Ok(out)
        }

        pub fn compute_mic(&self, kck: &[u8; 16]) -> crate::Result<[u8; 16]> {
            let mut zeroed = self.clone();
            zeroed.key_mic = [0u8; 16];
            let bytes = zeroed.to_eapol_bytes()?;
            Ok(compute_eapol_mic(kck, &bytes))
        }

        pub fn verify_mic(&self, kck: &[u8; 16]) -> crate::Result<bool> {
            let expected = self.compute_mic(kck)?;
            Ok(constant_time_eq(&expected, &self.key_mic))
        }

        pub fn set_mic(&mut self, kck: &[u8; 16]) -> crate::Result<()> {
            self.key_mic = self.compute_mic(kck)?;
            Ok(())
        }
    }

    pub fn parse_eapol_key(frame: &[u8]) -> crate::Result<EapolKeyFrame> {
        if frame.len() < 4 {
            return Err("short eapol header");
        }
        if frame[0] != EAPOL_VERSION_2004 && frame[0] != 1 {
            return Err("unsupported eapol version");
        }
        if frame[1] != EAPOL_TYPE_EAPOL_KEY {
            return Err("not an eapol-key frame");
        }
        let body_len = u16::from_be_bytes([frame[2], frame[3]]) as usize;
        if body_len < 95 {
            return Err("short eapol-key body");
        }
        if frame.len() < 4 + body_len {
            return Err("truncated eapol-key body");
        }
        let body = &frame[4..4 + body_len];
        let descriptor_type = body[0];
        let key_info = u16::from_be_bytes([body[1], body[2]]);
        let key_length = u16::from_be_bytes([body[3], body[4]]);
        let mut replay_counter = [0u8; 8];
        replay_counter.copy_from_slice(&body[5..13]);
        let mut key_nonce = [0u8; 32];
        key_nonce.copy_from_slice(&body[13..45]);
        let mut key_iv = [0u8; 16];
        key_iv.copy_from_slice(&body[45..61]);
        let mut key_rsc = [0u8; 8];
        key_rsc.copy_from_slice(&body[61..69]);
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&body[69..77]);
        let mut key_mic = [0u8; 16];
        key_mic.copy_from_slice(&body[77..93]);
        let key_data_len = u16::from_be_bytes([body[93], body[94]]) as usize;
        if 95 + key_data_len > body_len {
            return Err("eapol-key data length exceeds body");
        }
        let key_data = body[95..95 + key_data_len].to_vec();
        Ok(EapolKeyFrame {
            descriptor_type,
            key_info,
            key_length,
            replay_counter,
            key_nonce,
            key_iv,
            key_rsc,
            key_id,
            key_mic,
            key_data,
        })
    }

    pub fn parse_eapol_key_from_ethernet(frame: &[u8]) -> crate::Result<EapolKeyFrame> {
        if frame.len() < 18 {
            return Err("short ethernet frame");
        }
        let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
        if ethertype != ETHERTYPE_EAPOL {
            return Err("not an eapol ethertype");
        }
        parse_eapol_key(&frame[14..])
    }

    pub fn compute_eapol_mic(kck: &[u8; 16], eapol_frame_zero_mic: &[u8]) -> [u8; 16] {
        let digest = hmac_sha1(eapol_frame_zero_mic, kck);
        let mut mic = [0u8; 16];
        mic.copy_from_slice(&digest[..16]);
        mic
    }

    fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }

    pub fn build_gtk_kde(key_id: u8, gtk: &[u8; 16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&[0xDD, 0x16, 0x00, 0x0F, 0xAC, 0x01, key_id & 0x03, 0x00]);
        out.extend_from_slice(gtk);
        out
    }

    pub fn parse_gtk_kde(data: &[u8]) -> crate::Result<Option<([u8; 16], u8)>> {
        let mut gtk = None;
        let mut pos = 0usize;
        while pos < data.len() {
            let tag = data[pos];
            if tag == 0x00 {
                pos += 1;
                continue;
            }
            if tag != 0xDD {
                return Err("unsupported key data element");
            }
            if data.len() - pos < 2 {
                return Err("truncated key data element");
            }
            let len = data[pos + 1] as usize;
            if len == 0 {
                pos += 2;
                continue;
            }
            let start = pos + 2;
            let end = start.checked_add(len).ok_or("key data element length overflow")?;
            if end > data.len() {
                return Err("truncated key data element");
            }
            let body = &data[start..end];
            if body.len() >= 4 && body[..3] == [0x00, 0x0F, 0xAC] && body[3] == 0x01 {
                if body.len() < 22 {
                    return Err("truncated gtk kde");
                }
                let key_id = body[4] & 0x03;
                let mut key = [0u8; 16];
                key.copy_from_slice(&body[6..22]);
                gtk = Some((key, key_id));
            }
            pos = end;
        }
        Ok(gtk)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct InstalledKeys {
        pub ptk_tk: [u8; 16],
        pub gtk: Option<([u8; 16], u8)>,
    }

    pub struct Wpa2Supplicant {
        ssid: Vec<u8>,
        spa: [u8; 6],
        aa: [u8; 6],
        snonce: [u8; 32],
        rsn_ie: Vec<u8>,
        pmk: [u8; 32],
        ptk: Option<Ptk>,
        anonce: Option<[u8; 32]>,
        replay_counter: [u8; 8],
    }

    impl Wpa2Supplicant {
        pub fn new(
            ssid: &[u8],
            passphrase: &[u8],
            spa: [u8; 6],
            aa: [u8; 6],
            snonce: [u8; 32],
        ) -> crate::Result<Self> {
            if ssid.is_empty() || ssid.len() > 32 {
                return Err("invalid ssid length");
            }
            if passphrase.len() < 8 || passphrase.len() > 63 {
                return Err("invalid passphrase length");
            }
            Ok(Self {
                ssid: ssid.to_vec(),
                spa,
                aa,
                snonce,
                rsn_ie: RSN_IE_CCMP_PSK.to_vec(),
                pmk: derive_pmk(passphrase, ssid),
                ptk: None,
                anonce: None,
                replay_counter: [0u8; 8],
            })
        }

        /// Build a supplicant from a pre-derived PMK (the 64-hex raw PSK
        /// path), validating the SSID length.
        pub fn from_pmk(
            ssid: &[u8],
            pmk: [u8; PMK_LEN],
            spa: [u8; 6],
            aa: [u8; 6],
            snonce: [u8; 32],
        ) -> crate::Result<Self> {
            if ssid.is_empty() || ssid.len() > 32 {
                return Err("invalid ssid length");
            }
            Ok(Self {
                ssid: ssid.to_vec(),
                spa,
                aa,
                snonce,
                rsn_ie: RSN_IE_CCMP_PSK.to_vec(),
                pmk,
                ptk: None,
                anonce: None,
                replay_counter: [0u8; 8],
            })
        }

        pub fn with_rsn_ie(mut self, rsn_ie: &[u8]) -> Self {
            self.rsn_ie = rsn_ie.to_vec();
            self
        }

        pub fn ssid(&self) -> &[u8] {
            &self.ssid
        }

        pub fn rsn_ie(&self) -> &[u8] {
            &self.rsn_ie
        }

        pub fn pmk(&self) -> &[u8; 32] {
            &self.pmk
        }

        pub fn ptk(&self) -> Option<&Ptk> {
            self.ptk.as_ref()
        }

        pub fn anonce(&self) -> Option<&[u8; 32]> {
            self.anonce.as_ref()
        }

        pub fn replay_counter(&self) -> &[u8; 8] {
            &self.replay_counter
        }

        fn validate_frame(frame: &EapolKeyFrame) -> crate::Result<()> {
            if frame.descriptor_type != KEY_DESCRIPTOR_RSN {
                return Err("unsupported key descriptor type");
            }
            if frame.key_info & KEY_INFO_VERSION_MASK != KEY_INFO_VERSION_CCMP {
                return Err("unsupported key descriptor version");
            }
            if frame.key_info & KEY_INFO_PAIRWISE == 0 {
                return Err("not a pairwise key frame");
            }
            if frame.key_info & (KEY_INFO_ERROR | KEY_INFO_REQUEST) != 0 {
                return Err("invalid key info flags");
            }
            Ok(())
        }

        pub fn handle_msg1(&mut self, msg1: &EapolKeyFrame) -> crate::Result<EapolKeyFrame> {
            Self::validate_frame(msg1)?;
            if msg1.key_info & KEY_INFO_MIC != 0 {
                return Err("message 1 must not carry a mic");
            }
            self.anonce = Some(msg1.key_nonce);
            self.replay_counter = msg1.replay_counter;
            let ptk = derive_ptk(&self.pmk, &self.aa, &self.spa, &msg1.key_nonce, &self.snonce);
            self.ptk = Some(ptk);
            let mut msg2 = EapolKeyFrame {
                descriptor_type: KEY_DESCRIPTOR_RSN,
                key_info: KEY_INFO_VERSION_CCMP | KEY_INFO_PAIRWISE | KEY_INFO_MIC,
                key_length: 16,
                replay_counter: msg1.replay_counter,
                key_nonce: self.snonce,
                key_iv: [0u8; 16],
                key_rsc: [0u8; 8],
                key_id: [0u8; 8],
                key_mic: [0u8; 16],
                key_data: self.rsn_ie.clone(),
            };
            msg2.key_mic = msg2.compute_mic(&ptk.kck)?;
            Ok(msg2)
        }

        pub fn handle_msg1_bytes(&mut self, frame: &[u8]) -> crate::Result<Vec<u8>> {
            let msg1 = parse_eapol_key(frame)?;
            let msg2 = self.handle_msg1(&msg1)?;
            msg2.to_eapol_bytes()
        }

        pub fn handle_msg3(
            &mut self,
            msg3: &EapolKeyFrame,
        ) -> crate::Result<(EapolKeyFrame, InstalledKeys)> {
            let ptk = self.ptk.ok_or("message 1 not processed")?;
            Self::validate_frame(msg3)?;
            if msg3.key_info & KEY_INFO_MIC == 0 {
                return Err("message 3 missing mic flag");
            }
            if msg3.key_info & KEY_INFO_ENCRYPTED_KEY_DATA == 0 {
                return Err("message 3 key data not encrypted");
            }
            if msg3.replay_counter <= self.replay_counter {
                return Err("replay counter mismatch");
            }
            if !msg3.verify_mic(&ptk.kck)? {
                return Err("invalid key mic");
            }
            let plaintext = aes_key_unwrap(&ptk.kek, &msg3.key_data)?;
            let (gtk, key_id) = parse_gtk_kde(&plaintext)?.ok_or("missing gtk kde")?;
            self.replay_counter = msg3.replay_counter;
            let mut msg4 = EapolKeyFrame {
                descriptor_type: KEY_DESCRIPTOR_RSN,
                key_info: KEY_INFO_VERSION_CCMP
                    | KEY_INFO_PAIRWISE
                    | KEY_INFO_MIC
                    | KEY_INFO_SECURE,
                key_length: 16,
                replay_counter: msg3.replay_counter,
                key_nonce: [0u8; 32],
                key_iv: [0u8; 16],
                key_rsc: [0u8; 8],
                key_id: [0u8; 8],
                key_mic: [0u8; 16],
                key_data: Vec::new(),
            };
            msg4.key_mic = msg4.compute_mic(&ptk.kck)?;
            let keys = InstalledKeys { ptk_tk: ptk.tk, gtk: Some((gtk, key_id)) };
            Ok((msg4, keys))
        }

        pub fn handle_msg3_bytes(
            &mut self,
            frame: &[u8],
        ) -> crate::Result<(Vec<u8>, InstalledKeys)> {
            let msg3 = parse_eapol_key(frame)?;
            let (msg4, keys) = self.handle_msg3(&msg3)?;
            Ok((msg4.to_eapol_bytes()?, keys))
        }
    }
}
