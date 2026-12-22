//! `usb/disk`: USB mass storage over the Bulk-Only Transport (BOT) and a
//! small SCSI command set, with a block-oriented 9P view.

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};

use crate::usb::{UsbEndpoint, UsbError, le32};

/// The CBW signature, `USBC`.
pub const CBW_SIGNATURE: u32 = 0x4342_5355;
/// The CSW signature, `USBS`.
pub const CSW_SIGNATURE: u32 = 0x5342_5355;

/// A Command Block Wrapper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cbw {
    /// The tag, echoed by the CSW.
    pub tag: u32,
    /// The data transfer length.
    pub data_length: u32,
    /// Whether the data phase is into the host.
    pub direction_in: bool,
    /// The logical unit.
    pub lun: u8,
    /// The SCSI command.
    pub cdb: [u8; 16],
}

impl Cbw {
    /// Encode the 31-byte wrapper.
    pub fn encode(&self) -> [u8; 31] {
        let mut out = [0u8; 31];
        out[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
        out[4..8].copy_from_slice(&self.tag.to_le_bytes());
        out[8..12].copy_from_slice(&self.data_length.to_le_bytes());
        out[12] = if self.direction_in { 0x80 } else { 0x00 };
        out[13] = self.lun & 0x0f;
        out[14] = 16;
        out[15..31].copy_from_slice(&self.cdb);
        out
    }

    /// Decode a wrapper.
    pub fn decode(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 31 || le32(bytes, 0) != CBW_SIGNATURE {
            return Err(UsbError::Protocol(String::from("bad CBW")));
        }
        let mut cdb = [0u8; 16];
        cdb.copy_from_slice(&bytes[15..31]);
        Ok(Self {
            tag: le32(bytes, 4),
            data_length: le32(bytes, 8),
            direction_in: bytes[12] & 0x80 != 0,
            lun: bytes[13],
            cdb,
        })
    }
}

/// A Command Status Wrapper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Csw {
    /// The tag from the CBW.
    pub tag: u32,
    /// Bytes not transferred.
    pub residue: u32,
    /// 0 passed, 1 failed, 2 phase error.
    pub status: u8,
}

impl Csw {
    /// Parse the 13-byte wrapper.
    pub fn decode(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 13 || le32(bytes, 0) != CSW_SIGNATURE {
            return Err(UsbError::Protocol(String::from("bad CSW")));
        }
        Ok(Self { tag: le32(bytes, 4), residue: le32(bytes, 8), status: bytes[12] })
    }

    /// Whether the command passed.
    pub fn passed(&self) -> bool {
        self.status == 0
    }
}

/// A BOT device over an endpoint.
pub struct Bot<E: UsbEndpoint> {
    /// The transport.
    pub endpoint: E,
    /// The next tag.
    pub tag: u32,
    /// Bulk OUT endpoint.
    pub out_endpoint: u8,
    /// Bulk IN endpoint.
    pub in_endpoint: u8,
    /// The logical unit.
    pub lun: u8,
}

impl<E: UsbEndpoint> Bot<E> {
    /// A device with the standard endpoint addresses.
    pub fn new(endpoint: E) -> Self {
        Self { endpoint, tag: 1, out_endpoint: 0x02, in_endpoint: 0x81, lun: 0 }
    }

    /// Run one SCSI command.
    pub fn command(
        &mut self,
        cdb: &[u8],
        data_out: Option<&[u8]>,
        read_length: usize,
    ) -> Result<Vec<u8>, UsbError> {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        let mut cdb16 = [0u8; 16];
        if cdb.len() > 16 {
            return Err(UsbError::Protocol(String::from("CDB too long")));
        }
        cdb16[..cdb.len()].copy_from_slice(cdb);
        let cbw = Cbw {
            tag,
            data_length: data_out.map(|data| data.len() as u32).unwrap_or(read_length as u32),
            direction_in: data_out.is_none(),
            lun: self.lun,
            cdb: cdb16,
        };
        self.endpoint.bulk_out(self.out_endpoint, &cbw.encode())?;
        let data = if let Some(data) = data_out {
            self.endpoint.bulk_out(self.out_endpoint, data)?;
            Vec::new()
        } else if read_length > 0 {
            self.endpoint.bulk_in(self.in_endpoint, read_length)?
        } else {
            Vec::new()
        };
        let csw = self.endpoint.bulk_in(self.in_endpoint, 13)?;
        let csw = Csw::decode(&csw)?;
        if csw.tag != tag {
            return Err(UsbError::Protocol(String::from("CSW tag mismatch")));
        }
        if !csw.passed() {
            return Err(UsbError::Protocol(format!("SCSI status {}", csw.status)));
        }
        Ok(data)
    }
}

/// The result of INQUIRY.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inquiry {
    /// Vendor identification.
    pub vendor: String,
    /// Product identification.
    pub product: String,
    /// Revision.
    pub revision: String,
}

/// Disk capacity in blocks and bytes per block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    /// The last logical block address.
    pub last_lba: u32,
    /// Bytes per block.
    pub block_size: u32,
}

impl Capacity {
    /// The number of blocks.
    pub fn blocks(&self) -> u64 {
        u64::from(self.last_lba) + 1
    }

    /// The capacity in bytes.
    pub fn bytes(&self) -> u64 {
        self.blocks() * u64::from(self.block_size)
    }
}

impl<E: UsbEndpoint> Bot<E> {
    /// `TEST UNIT READY`.
    pub fn test_unit_ready(&mut self) -> Result<(), UsbError> {
        self.command(&[0x00, 0, 0, 0, 0, 0], None, 0)?;
        Ok(())
    }

    /// `INQUIRY`.
    pub fn inquiry(&mut self) -> Result<Inquiry, UsbError> {
        let data = self.command(&[0x12, 0, 0, 0, 36, 0], None, 36)?;
        if data.len() < 36 {
            return Err(UsbError::Protocol(String::from("short INQUIRY")));
        }
        let text =
            |range: std::ops::Range<usize>| String::from_utf8_lossy(&data[range]).trim().to_owned();
        Ok(Inquiry { vendor: text(8..16), product: text(16..32), revision: text(32..36) })
    }

    /// `READ CAPACITY(10)`.
    pub fn capacity(&mut self) -> Result<Capacity, UsbError> {
        let data = self.command(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], None, 8)?;
        if data.len() < 8 {
            return Err(UsbError::Protocol(String::from("short READ CAPACITY")));
        }
        Ok(Capacity {
            last_lba: u32::from_be_bytes([data[0], data[1], data[2], data[3]]),
            block_size: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
        })
    }

    /// `READ(10)`.
    pub fn read(&mut self, lba: u32, blocks: u16, block_size: usize) -> Result<Vec<u8>, UsbError> {
        let cdb = read_cdb(lba, blocks);
        self.command(&cdb, None, blocks as usize * block_size)
    }

    /// `WRITE(10)`.
    pub fn write(&mut self, lba: u32, blocks: u16, data: &[u8]) -> Result<(), UsbError> {
        let cdb = write_cdb(lba, blocks);
        self.command(&cdb, Some(data), 0)?;
        Ok(())
    }

    /// `REQUEST SENSE`.
    pub fn request_sense(&mut self) -> Result<Vec<u8>, UsbError> {
        self.command(&[0x03, 0, 0, 0, 18, 0], None, 18)
    }
}

fn read_cdb(lba: u32, blocks: u16) -> [u8; 10] {
    let mut cdb = [0u8; 10];
    cdb[0] = 0x28;
    cdb[2..6].copy_from_slice(&lba.to_be_bytes());
    cdb[7..9].copy_from_slice(&blocks.to_be_bytes());
    cdb
}

fn write_cdb(lba: u32, blocks: u16) -> [u8; 10] {
    let mut cdb = read_cdb(lba, blocks);
    cdb[0] = 0x2a;
    cdb
}

/// One node of the disk's 9P view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    Root,
    Data,
    Ctl,
    Stat,
}

impl Node {
    fn name(self) -> &'static str {
        match self {
            Self::Root => "/",
            Self::Data => "data",
            Self::Ctl => "ctl",
            Self::Stat => "stat",
        }
    }

    fn path(self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Data => 2,
            Self::Ctl => 3,
            Self::Stat => 4,
        }
    }

    fn is_dir(self) -> bool {
        self == Self::Root
    }
}

/// A 9P block view of a BOT disk.
pub struct DiskFs<E: UsbEndpoint> {
    /// The device.
    pub bot: Bot<E>,
    /// Cached capacity.
    pub capacity: Option<Capacity>,
}

impl<E: UsbEndpoint> DiskFs<E> {
    /// A filesystem over a device.
    pub fn new(bot: Bot<E>) -> Self {
        Self { bot, capacity: None }
    }

    /// Refresh and return the capacity.
    pub fn capacity(&mut self) -> Result<Capacity, UsbError> {
        let capacity = self.bot.capacity()?;
        self.capacity = Some(capacity);
        Ok(capacity)
    }

    fn block_size(&mut self) -> usize {
        self.capacity.map(|capacity| capacity.block_size as usize).unwrap_or(512)
    }

    fn stat_text(&self) -> String {
        match self.capacity {
            Some(capacity) => format!(
                "blocks {} block_size {} bytes {}\n",
                capacity.blocks(),
                capacity.block_size,
                capacity.bytes()
            ),
            None => String::from("blocks unknown\n"),
        }
    }
}

impl<E: UsbEndpoint> Handler for DiskFs<E> {
    type Aux = Node;

    fn name(&self) -> &str {
        "usb/disk"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(self.qid(Node::Root))
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> P9Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> P9Result<Qid> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        if name == b".." {
            fid.aux = Some(Node::Root);
            return Ok(self.qid(Node::Root));
        }
        if node != Node::Root {
            return Err(String::from("not a directory"));
        }
        let next = match name {
            b"data" => Node::Data,
            b"ctl" => Node::Ctl,
            b"stat" => Node::Stat,
            _ => return Err(String::from("no such file")),
        };
        fid.aux = Some(next);
        Ok(self.qid(next))
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        let data = match node {
            Node::Root => {
                let mut all = Vec::new();
                for child in [Node::Data, Node::Ctl, Node::Stat] {
                    if let Some(record) = self.stat_of(child).to_vec() {
                        all.extend_from_slice(&record);
                    }
                }
                all
            }
            Node::Data => {
                let block_size = self.block_size();
                let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
                let lba = (offset / block_size) as u32;
                let blocks = buf.len().div_ceil(block_size).max(1) as u16;
                let data =
                    self.bot.read(lba, blocks, block_size).map_err(|error| error.to_string())?;
                let at = offset % block_size;
                data.get(at..).map(|data| data.to_vec()).unwrap_or_default()
            }
            Node::Ctl => Vec::new(),
            Node::Stat => self.stat_text().into_bytes(),
        };
        let offset = usize::try_from(offset).unwrap_or(0);
        let data = if node == Node::Data {
            data
        } else {
            data.get(offset..).map(|data| data.to_vec()).unwrap_or_default()
        };
        let count = data.len().min(buf.len());
        buf[..count].copy_from_slice(&data[..count]);
        Ok(count)
    }

    fn write(&mut self, fid: &mut Fid<Node>, offset: i64, data: &[u8]) -> P9Result<u32> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        match node {
            Node::Data => {
                let block_size = self.block_size();
                let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
                let lba = (offset / block_size) as u32;
                let blocks = data.len().div_ceil(block_size).max(1) as u16;
                self.bot.write(lba, blocks, data).map_err(|error| error.to_string())?;
                Ok(data.len() as u32)
            }
            Node::Ctl => {
                let text = String::from_utf8_lossy(data).trim().to_ascii_lowercase();
                if text == "capacity" {
                    self.capacity().map_err(|error| error.to_string())?;
                }
                Ok(data.len() as u32)
            }
            _ => Err(String::from("permission denied")),
        }
    }

    fn stat(&mut self, fid: &Fid<Node>) -> P9Result<Stat> {
        Ok(self.stat_of(fid.aux.unwrap_or(Node::Root)))
    }

    fn volatility(&self, fid: &Fid<Node>) -> VolatilityClass {
        match fid.aux {
            Some(Node::Data) => VolatilityClass::Leased,
            _ => VolatilityClass::Volatile,
        }
    }
}

impl<E: UsbEndpoint> DiskFs<E> {
    fn qid(&self, node: Node) -> Qid {
        if node.is_dir() {
            Qid::new(Qid::QTDIR, 0, node.path())
        } else {
            Qid::new(Qid::QTFILE, 0, node.path())
        }
    }

    fn stat_of(&mut self, node: Node) -> Stat {
        Stat {
            qid: self.qid(node),
            mode: if node.is_dir() { DMDIR | 0o555 } else { 0o666 },
            length: if node == Node::Stat { self.stat_text().len() as i64 } else { 0 },
            name: node.name().as_bytes().to_vec(),
            uid: b"usb".to_vec(),
            gid: b"usb".to_vec(),
            muid: b"usb".to_vec(),
            ..Stat::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::{MockEndpoint, UsbError};

    fn csw(tag: u32) -> Vec<u8> {
        let mut out = vec![0u8; 13];
        out[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
        out[4..8].copy_from_slice(&tag.to_le_bytes());
        out
    }

    #[test]
    fn cbw_and_csw_round_trip() {
        let cbw = Cbw { tag: 7, data_length: 512, direction_in: true, lun: 0, cdb: [0x28; 16] };
        let bytes = cbw.encode();
        assert_eq!(&bytes[..4], b"USBC");
        assert_eq!(Cbw::decode(&bytes).unwrap(), cbw);
        let status = Csw { tag: 7, residue: 0, status: 0 };
        let bytes = {
            let mut out = vec![0u8; 13];
            out[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
            out[4..8].copy_from_slice(&status.tag.to_le_bytes());
            out[12] = status.status;
            out
        };
        assert_eq!(Csw::decode(&bytes).unwrap(), status);
        assert!(Csw::decode(b"xxxx").is_err());
    }

    #[test]
    fn reads_and_writes_issue_bot_transfers() {
        let mut endpoint = MockEndpoint::default();
        endpoint.queue(0x81, vec![0u8; 512]);
        endpoint.queue(0x81, csw(1));
        let mut bot = Bot::new(endpoint);
        let data = bot.read(2, 1, 512).unwrap();
        assert_eq!(data.len(), 512);
        let cbw = Cbw::decode(&bot.endpoint.writes[0].1).unwrap();
        assert!(cbw.direction_in);
        assert_eq!(cbw.data_length, 512);
        assert_eq!(cbw.cdb[0], 0x28);
        assert_eq!(&cbw.cdb[2..6], &2u32.to_be_bytes());

        let mut endpoint = MockEndpoint::default();
        endpoint.queue(0x81, csw(1));
        let mut bot = Bot::new(endpoint);
        bot.write(3, 1, &[0xaa; 512]).unwrap();
        let cbw = Cbw::decode(&bot.endpoint.writes[0].1).unwrap();
        assert!(!cbw.direction_in);
        assert_eq!(cbw.cdb[0], 0x2a);
        assert_eq!(bot.endpoint.writes[1].1.len(), 512);
    }

    #[test]
    fn inquiry_and_capacity_decode() {
        let mut inquiry = vec![0u8; 36];
        inquiry[8..16].copy_from_slice(b"R9 DISK ");
        inquiry[16..32].copy_from_slice(b"USB STORAGE     ");
        inquiry[32..36].copy_from_slice(b"1.00");
        let mut endpoint = MockEndpoint::default();
        endpoint.queue(0x81, inquiry);
        endpoint.queue(0x81, csw(1));
        endpoint.queue(0x81, {
            let mut data = vec![0u8; 8];
            data[..4].copy_from_slice(&99u32.to_be_bytes());
            data[4..].copy_from_slice(&512u32.to_be_bytes());
            data
        });
        endpoint.queue(0x81, csw(2));
        let mut bot = Bot::new(endpoint);
        let inquiry = bot.inquiry().unwrap();
        assert_eq!(inquiry.vendor, "R9 DISK");
        assert_eq!(inquiry.product, "USB STORAGE");
        let capacity = bot.capacity().unwrap();
        assert_eq!(capacity.blocks(), 100);
        assert_eq!(capacity.bytes(), 51_200);
    }

    #[test]
    fn a_failed_csw_is_an_error() {
        let mut endpoint = MockEndpoint::default();
        let mut bad = csw(1);
        bad[12] = 1;
        endpoint.queue(0x81, bad);
        let mut bot = Bot::new(endpoint);
        assert!(matches!(bot.test_unit_ready(), Err(UsbError::Protocol(_))));
    }

    fn compound_result(
        server: &mut r9_9p::Server<DiskFs<MockEndpoint>>,
        fs: &mut DiskFs<MockEndpoint>,
        tag: u16,
        ops: &[r9_9p::Msg],
    ) -> (u16, u16, Vec<r9_9p::Msg>) {
        let mut op_stream = Vec::new();
        for op in ops {
            op_stream.extend_from_slice(&op.to_vec().unwrap());
        }
        let (reply, _) = server.handle_extended(
            r9_9p::Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream },
            fs,
        );
        let r9_9p::Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
            panic!("expected Rcompound, got {reply:?}");
        };
        let mut results = Vec::new();
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            let (message, took) = r9_9p::Msg::decode(rest).unwrap();
            results.push(message);
            rest = &rest[took..];
        }
        (num_completed, status, results)
    }

    #[test]
    fn extended_compound_and_leased_volatility() {
        use r9_9p::{FID_CURRENT, Msg, NOFID, NOTAG, OREAD, Server, VERSION_EXTENDED};
        let mut endpoint = MockEndpoint::default();
        endpoint.queue(0x81, vec![0x22; 512]);
        endpoint.queue(0x81, csw(1));
        let mut fs = DiskFs::new(Bot::new(endpoint));
        fs.capacity = Some(Capacity { last_lba: 9, block_size: 512 });
        let mut server = Server::new();
        let version = Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        };
        let (reply, _) = server.handle_extended(version, &mut fs);
        assert!(
            matches!(reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED)
        );
        let attach = Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"u".to_vec(),
            aname: Vec::new(),
        };
        let (reply, exts) = server.handle_extended(attach, &mut fs);
        assert!(matches!(reply, Msg::Rattach { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

        for (tag, name, fid, class) in [
            (2u16, "data", 1u32, VolatilityClass::Leased),
            (3, "ctl", 2, VolatilityClass::Volatile),
            (4, "stat", 3, VolatilityClass::Volatile),
        ] {
            let walk = Msg::Twalk {
                tag,
                fid: 0,
                newfid: fid,
                wname: vec![name.as_bytes().to_vec()],
            };
            let (reply, exts) = server.handle_extended(walk, &mut fs);
            assert!(matches!(reply, Msg::Rwalk { .. }));
            assert_eq!(exts.qid_volatility.unwrap().class(), Some(class));
        }
        let (reply, exts) =
            server.handle_extended(Msg::Topen { tag: 5, fid: 1, mode: OREAD }, &mut fs);
        assert!(matches!(reply, Msg::Ropen { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Leased));
        assert!(exts.stream_prio.is_none());
        server.handle(Msg::Tclunk { tag: 6, fid: 1 }, &mut fs);

        let ops = [
            Msg::Twalk {
                tag: 20,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"data".to_vec()],
            },
            Msg::Tstat { tag: 21, fid: FID_CURRENT },
            Msg::Tclunk { tag: 22, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 23, &ops);
        assert_eq!((completed, status), (3, r9_9p::COMPOUND_OK));
        assert!(matches!(results[0], Msg::Rwalk { .. }));
        assert!(matches!(results[1], Msg::Rstat { .. }));
        assert!(matches!(results[2], Msg::Rclunk { .. }));

        let ops = [
            Msg::Twalk {
                tag: 30,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"data".to_vec()],
            },
            Msg::Topen { tag: 31, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 32, fid: FID_CURRENT, offset: 0, count: 512 },
            Msg::Tclunk { tag: 33, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 34, &ops);
        assert_eq!((completed, status), (4, r9_9p::COMPOUND_OK));
        assert!(matches!(
            &results[2],
            Msg::Rread { data, .. } if data.len() == 512 && data.iter().all(|byte| *byte == 0x22)
        ));
    }

    #[test]
    fn disk_fs_reads_blocks_over_9p() {
        use r9_9p::{Msg, NOFID, Server};
        let mut endpoint = MockEndpoint::default();
        endpoint.queue(0x81, vec![0x11; 512]);
        endpoint.queue(0x81, csw(1));
        let mut fs = DiskFs::new(Bot::new(endpoint));
        fs.capacity = Some(Capacity { last_lba: 9, block_size: 512 });
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"data".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 4, fid: 1, offset: 0, count: 512 }, &mut fs)
        else {
            panic!()
        };
        assert_eq!(data.len(), 512);
        assert!(data.iter().all(|byte| *byte == 0x11));
    }
}
