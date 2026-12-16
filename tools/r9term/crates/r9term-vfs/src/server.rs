//! The `/mnt/term` handler: `dev/*`, `/android/*` and SAF-backed storage.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use r9_9p::{DMDIR, Fid, Handler, ORDWR, OWRITE, Qid, Result, Stat};
use r9term_draw::devdraw_srv::DevDrawServer;

use crate::devs::PlatformHost;
use crate::devs::input::InputHub;

/// The single `/dev/draw` client this tree serves.
const DRAW_CLIENT_ID: u32 = 1;

/// A node in the synthetic tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Node {
    Root,
    Dev,
    Android,
    Mouse,
    Cons,
    ConsCtl,
    Kbd,
    Snarf,
    Draw,
    DrawNew,
    Audio,
    AudioCtl,
    Sensors,
    Camera,
    CameraBack,
    CameraFront,
    CameraQr,
    Notify,
    Intent,
    SafRoot,
    SafDir(String),
    SafFile(String),
}

impl Node {
    fn is_dir(&self) -> bool {
        matches!(
            self,
            Self::Root
                | Self::Dev
                | Self::Android
                | Self::Draw
                | Self::Camera
                | Self::SafRoot
                | Self::SafDir(_)
        )
    }

    fn name(&self) -> String {
        match self {
            Self::Root => "term".to_string(),
            Self::Dev => "dev".to_string(),
            Self::Android => "android".to_string(),
            Self::Mouse => "mouse".to_string(),
            Self::Cons => "cons".to_string(),
            Self::ConsCtl => "consctl".to_string(),
            Self::Kbd => "kbd".to_string(),
            Self::Snarf => "snarf".to_string(),
            Self::Draw => "draw".to_string(),
            Self::DrawNew => "new".to_string(),
            Self::Audio => "audio".to_string(),
            Self::AudioCtl => "audioctl".to_string(),
            Self::Sensors => "sensors".to_string(),
            Self::Camera => "camera".to_string(),
            Self::CameraBack => "back.jpg".to_string(),
            Self::CameraFront => "front.jpg".to_string(),
            Self::CameraQr => "qr".to_string(),
            Self::Notify => "notify".to_string(),
            Self::Intent => "intent".to_string(),
            Self::SafRoot => "storage".to_string(),
            Self::SafDir(path) | Self::SafFile(path) => {
                path.rsplit('/').next().unwrap_or(path).to_string()
            }
        }
    }

    fn path(&self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Dev => 2,
            Self::Mouse => 3,
            Self::Cons => 4,
            Self::ConsCtl => 5,
            Self::Kbd => 20,
            Self::Snarf => 6,
            Self::Draw => 7,
            Self::DrawNew => 8,
            Self::Audio => 9,
            Self::Android => 10,
            Self::AudioCtl => 11,
            Self::Sensors => 12,
            Self::Camera => 13,
            Self::CameraBack => 14,
            Self::CameraFront => 15,
            Self::CameraQr => 16,
            Self::Notify => 17,
            Self::Intent => 18,
            Self::SafRoot => 19,
            Self::SafDir(path) | Self::SafFile(path) => 0x1_0000 + fnv(path),
        }
    }

    fn perm(&self) -> u32 {
        match self {
            Self::Root | Self::Dev | Self::Android | Self::Draw | Self::Camera | Self::SafRoot => {
                DMDIR | 0o555
            }
            Self::SafDir(_) => DMDIR | 0o555,
            Self::Mouse | Self::Audio | Self::CameraBack | Self::CameraFront => 0o600,
            Self::Cons | Self::Snarf | Self::Sensors | Self::CameraQr | Self::SafFile(_) => 0o666,
            Self::Kbd => 0o600,
            Self::ConsCtl | Self::Notify => 0o222,
            Self::Intent => 0o200,
            Self::DrawNew | Self::AudioCtl => 0o660,
        }
    }
}

fn fnv(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// The `/mnt/term` handler.
pub struct Term9pServer<H: PlatformHost> {
    host: Arc<H>,
    pub input: InputHub,
    latched: HashMap<u32, Vec<u8>>,
    files: HashMap<u32, File>,
    draw: DevDrawServer,
}

impl<H: PlatformHost> Term9pServer<H> {
    /// Build the handler over an Android host.
    pub fn new(host: H) -> Self {
        Self::new_shared(Arc::new(host))
    }

    /// Build the handler over a host shared with the session runtime.
    pub fn new_shared(host: Arc<H>) -> Self {
        Self::new_shared_with_input(host, InputHub::new())
    }

    /// Build the handler over a host and an input queue the UI also feeds.
    pub fn new_shared_with_input(host: Arc<H>, input: InputHub) -> Self {
        Self {
            host,
            input,
            latched: HashMap::new(),
            files: HashMap::new(),
            draw: DevDrawServer::new(),
        }
    }

    /// The platform host.
    pub fn host(&self) -> &H {
        &self.host
    }

    /// The `/dev/draw` raster state.
    pub fn draw(&self) -> &DevDrawServer {
        &self.draw
    }

    /// The `/dev/draw` raster state, mutably.
    pub fn draw_mut(&mut self) -> &mut DevDrawServer {
        &mut self.draw
    }

    fn qid(&self, node: &Node) -> Qid {
        if node.is_dir() {
            Qid::new(Qid::QTDIR, 1, node.path())
        } else {
            Qid::new(Qid::QTFILE, 1, node.path())
        }
    }

    fn stat_node(&self, node: &Node) -> Result<Stat> {
        let length = match node {
            Node::Snarf => self.host.get_clipboard().map(|s| s.len() as i64).unwrap_or(0),
            Node::Sensors => self.sensors_text().len() as i64,
            Node::CameraQr => 0,
            Node::SafFile(path) => {
                self.host.stat_saf_path(path).map(|m| m.size as i64).unwrap_or(0)
            }
            _ => 0,
        };
        Ok(Stat {
            r#type: 0,
            dev: 0,
            qid: self.qid(node),
            mode: node.perm(),
            atime: 0,
            mtime: 0,
            length,
            name: node.name().into_bytes(),
            uid: b"android".to_vec(),
            gid: b"android".to_vec(),
            muid: b"android".to_vec(),
        })
    }

    fn children(&self, node: &Node) -> Result<Vec<Node>> {
        Ok(match node {
            Node::Root => vec![Node::Dev, Node::Android],
            Node::Dev => vec![
                Node::Cons,
                Node::ConsCtl,
                Node::Kbd,
                Node::Mouse,
                Node::Snarf,
                Node::Draw,
                Node::Audio,
                Node::AudioCtl,
            ],
            Node::Draw => vec![Node::DrawNew],
            Node::Android => {
                vec![Node::SafRoot, Node::Sensors, Node::Camera, Node::Notify, Node::Intent]
            }
            Node::Camera => vec![Node::CameraBack, Node::CameraFront, Node::CameraQr],
            Node::SafRoot => self.saf_children("")?,
            Node::SafDir(path) => self.saf_children(path)?,
            _ => return Err("not a directory".into()),
        })
    }

    fn saf_children(&self, path: &str) -> Result<Vec<Node>> {
        let entries = self.host.list_saf_dir(path)?;
        Ok(entries
            .into_iter()
            .map(|e| {
                let child = join(path, &e.name);
                if e.is_dir { Node::SafDir(child) } else { Node::SafFile(child) }
            })
            .collect())
    }

    fn sensors_text(&self) -> String {
        let s = self.host.read_sensors();
        format!(
            "{} {} {} {} {} {} {} {} {} {} {}\n",
            s.timestamp_ns,
            s.lat_e7,
            s.lon_e7,
            s.accel_mg[0],
            s.accel_mg[1],
            s.accel_mg[2],
            s.gyro_mdps[0],
            s.gyro_mdps[1],
            s.gyro_mdps[2],
            s.battery_pct,
            s.charging
        )
    }

    fn read_dir(&self, node: &Node, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let mut all = Vec::new();
        for child in self.children(node)? {
            let stat = self.stat_node(&child)?;
            let size = stat.encoded_size().ok_or("stat too large")?;
            let start = all.len();
            all.resize(start + size, 0);
            stat.encode_into(&mut all[start..]).ok_or("stat too large")?;
        }
        copy_out(&all, offset, buf)
    }

    fn latched(&self, fid: &Fid<Node>) -> Option<&[u8]> {
        self.latched.get(&fid.number).map(Vec::as_slice)
    }
}

fn join(base: &str, name: &str) -> String {
    if base.is_empty() { name.to_string() } else { format!("{base}/{name}") }
}

fn copy_out(data: &[u8], offset: i64, buf: &mut [u8]) -> Result<usize> {
    let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
    if offset > data.len() {
        return Err("bad offset".into());
    }
    let n = (data.len() - offset).min(buf.len());
    buf[..n].copy_from_slice(&data[offset..offset + n]);
    Ok(n)
}

impl<H: PlatformHost> Handler for Term9pServer<H> {
    type Aux = Node;

    fn name(&self) -> &str {
        "r9term-vfs"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(self.qid(&Node::Root))
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> Result<()> {
        to.aux = from.aux.clone();
        self.latched.remove(&to.number);
        self.files.remove(&to.number);
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> Result<Qid> {
        let from = fid.aux.clone().ok_or("unknown fid")?;
        let name = std::str::from_utf8(name).map_err(|_| "non-UTF8 name".to_string())?;
        let to = if name == ".." {
            match from {
                Node::Dev | Node::Android => Node::Root,
                Node::Draw => Node::Dev,
                Node::SafRoot => Node::Android,
                Node::Camera => Node::Android,
                Node::SafDir(ref path) => match path.rsplit_once('/') {
                    Some((parent, _)) => Node::SafDir(parent.to_string()),
                    None => Node::SafRoot,
                },
                _ => Node::Root,
            }
        } else {
            self.children(&from)?
                .into_iter()
                .find(|n| n.name() == name)
                .ok_or_else(|| "file does not exist".to_string())?
        };
        fid.aux = Some(to.clone());
        Ok(self.qid(&to))
    }

    fn open(&mut self, fid: &mut Fid<Node>, mode: u8) -> Result<(Qid, u32)> {
        let node = fid.aux.clone().ok_or("unknown fid")?;
        let wants_write = mode & 3 == OWRITE || mode & 3 == ORDWR;
        if node.is_dir() {
            return Err("is a directory".into());
        }
        match &node {
            Node::Snarf => {
                let text = self.host.get_clipboard()?;
                self.latched.insert(fid.number, text.into_bytes());
            }
            Node::Sensors => {
                self.latched.insert(fid.number, self.sensors_text().into_bytes());
            }
            Node::CameraBack => {
                self.latched.insert(fid.number, self.host.capture_jpeg("back")?);
            }
            Node::CameraFront => {
                self.latched.insert(fid.number, self.host.capture_jpeg("front")?);
            }
            Node::CameraQr => {
                let mut text = self.host.scan_qr_once()?;
                text.push('\n');
                self.latched.insert(fid.number, text.into_bytes());
            }
            Node::SafFile(path) => {
                let fd = self.host.open_saf_fd(path, mode, false)?;
                self.files.insert(fid.number, File::from(fd));
            }
            Node::Cons if mode & 3 == OWRITE => {}
            Node::ConsCtl if !wants_write => {
                return Err("permission denied".into());
            }
            Node::Notify | Node::Intent if !wants_write => {
                return Err("permission denied".into());
            }
            _ => {}
        }
        Ok((self.qid(&node), self.latched.get(&fid.number).map_or(0, |b| b.len() as u32)))
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let node = fid.aux.clone().ok_or("unknown fid")?;
        if node.is_dir() {
            return self.read_dir(&node, offset, buf);
        }
        match node {
            Node::Mouse => {
                let Some(rec) = self.input.pop_mouse() else { return Ok(0) };
                copy_out(&rec.encode_49b(), offset, buf)
            }
            Node::Cons => {
                let available = self.input.cons_len();
                let n = available.min(buf.len());
                let mut tmp = vec![0u8; n];
                let n = self.input.read_cons(&mut tmp);
                copy_out(&tmp[..n], offset, buf)
            }
            Node::Kbd => {
                let available = self.input.kbd_len();
                let n = available.min(buf.len());
                let mut tmp = vec![0u8; n];
                let n = self.input.read_kbd(&mut tmp);
                copy_out(&tmp[..n], offset, buf)
            }
            Node::Snarf | Node::Sensors | Node::CameraBack | Node::CameraFront | Node::CameraQr => {
                let data = self.latched(&*fid).unwrap_or(&[]).to_vec();
                copy_out(&data, offset, buf)
            }
            Node::SafFile(_) => {
                let file = self.files.get(&fid.number).ok_or("fid not open")?;
                let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
                file.read_at(buf, offset as u64).map_err(|e| e.to_string())
            }
            Node::DrawNew => copy_out(&self.draw.ctl_record(DRAW_CLIENT_ID), offset, buf),
            _ => Err("permission denied".into()),
        }
    }

    fn write(&mut self, fid: &mut Fid<Node>, offset: i64, data: &[u8]) -> Result<u32> {
        let node = fid.aux.clone().ok_or("unknown fid")?;
        if node.is_dir() {
            return Err("is a directory".into());
        }
        match node {
            Node::Cons => {
                self.input.push_cons_bytes(data);
                Ok(data.len() as u32)
            }
            Node::Audio => {
                self.host.write_audio(data)?;
                Ok(data.len() as u32)
            }
            Node::ConsCtl => {
                let text = std::str::from_utf8(data).map_err(|_| "non-UTF8 write".to_string())?;
                self.input.write_consctl(text.trim())?;
                Ok(data.len() as u32)
            }
            Node::Snarf => {
                let text = std::str::from_utf8(data).map_err(|_| "non-UTF8 write".to_string())?;
                self.host.set_clipboard(text)?;
                Ok(data.len() as u32)
            }
            Node::Notify => {
                let text = std::str::from_utf8(data).map_err(|_| "non-UTF8 write".to_string())?;
                let (title, body) = text.split_once('\t').unwrap_or(("r9term", text));
                self.host.post_notification(title, body)?;
                Ok(data.len() as u32)
            }
            Node::Intent => {
                let text = std::str::from_utf8(data).map_err(|_| "non-UTF8 write".to_string())?;
                self.host.launch_intent_uri(text.trim())?;
                Ok(data.len() as u32)
            }
            Node::SafFile(_) => {
                let file = self.files.get(&fid.number).ok_or("fid not open")?;
                let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
                file.write_at(data, offset as u64).map_err(|e| e.to_string())?;
                Ok(data.len() as u32)
            }
            Node::DrawNew => {
                self.draw.apply_stream(data).map_err(|error| format!("draw: {error:?}"))?;
                Ok(data.len() as u32)
            }
            _ => Err("permission denied".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<Node>) -> Result<Stat> {
        self.stat_node(fid.aux.as_ref().ok_or("unknown fid")?)
    }

    fn clunked(&mut self, fid: Fid<Node>) {
        self.latched.remove(&fid.number);
        self.files.remove(&fid.number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devs::{SafEntryMeta, SensorSnapshot, SyntheticNode};
    use r9term_draw::Point;
    use r9term_draw::chord::Plan9MouseRecord;
    use std::os::fd::OwnedFd;

    struct FakeHost;

    impl PlatformHost for FakeHost {
        fn get_clipboard(&self) -> Result<String, &'static str> {
            Ok("clipboard text".to_string())
        }
        fn set_clipboard(&self, _text: &str) -> Result<(), &'static str> {
            Ok(())
        }
        fn stat_saf_path(&self, rel_path: &str) -> Result<SafEntryMeta, &'static str> {
            Ok(SafEntryMeta {
                name: rel_path.rsplit('/').next().unwrap_or("").to_string(),
                is_dir: false,
                size: 5,
                mtime_sec: 1,
                qid_hash: 1,
            })
        }
        fn list_saf_dir(&self, rel_path: &str) -> Result<Vec<SafEntryMeta>, &'static str> {
            if rel_path.is_empty() {
                Ok(vec![SafEntryMeta {
                    name: "Documents".to_string(),
                    is_dir: true,
                    size: 0,
                    mtime_sec: 0,
                    qid_hash: 1,
                }])
            } else {
                Ok(vec![SafEntryMeta {
                    name: "note.txt".to_string(),
                    is_dir: false,
                    size: 5,
                    mtime_sec: 0,
                    qid_hash: 2,
                }])
            }
        }
        fn open_saf_fd(
            &self,
            _rel_path: &str,
            _mode: u8,
            _create: bool,
        ) -> Result<OwnedFd, &'static str> {
            let file = File::open("/dev/null").map_err(|_| "no /dev/null")?;
            Ok(file.into())
        }
        fn read_sensors(&self) -> SensorSnapshot {
            SensorSnapshot {
                timestamp_ns: 7,
                lat_e7: 1,
                lon_e7: 2,
                accel_mg: [3, 4, 5],
                gyro_mdps: [6, 7, 8],
                battery_pct: 90,
                charging: 1,
            }
        }
        fn capture_jpeg(&self, _lens: &str) -> Result<Vec<u8>, &'static str> {
            Ok(b"jpeg".to_vec())
        }
        fn scan_qr_once(&self) -> Result<String, &'static str> {
            Ok("r9enroll://v1/test".to_string())
        }
        fn post_notification(&self, _title: &str, _body: &str) -> Result<(), &'static str> {
            Ok(())
        }
        fn launch_intent_uri(&self, _uri_or_mime: &str) -> Result<(), &'static str> {
            Ok(())
        }
    }

    fn walk(server: &mut Term9pServer<FakeHost>, fid: &mut Fid<Node>, names: &[&str]) {
        for name in names {
            server.walk1(fid, name.as_bytes()).unwrap();
        }
    }

    #[test]
    fn device_tree_and_clipboard_reads_work() {
        let mut server = Term9pServer::new(FakeHost);
        let mut fid = Fid::new(1);
        server.attach(&mut fid, b"glenda", b"").unwrap();
        walk(&mut server, &mut fid, &["dev", "snarf"]);
        server.open(&mut fid, 0).unwrap();
        let mut buf = [0u8; 64];
        let n = server.read(&mut fid, 0, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"clipboard text");

        let mut sensors = Fid::new(2);
        server.attach(&mut sensors, b"glenda", b"").unwrap();
        walk(&mut server, &mut sensors, &["android", "sensors"]);
        server.open(&mut sensors, 0).unwrap();
        let n = server.read(&mut sensors, 0, &mut buf).unwrap();
        assert!(std::str::from_utf8(&buf[..n]).unwrap().contains("90 1"));
        assert_eq!(SyntheticNode::Sensors.perm(), 0o666);
    }

    #[test]
    fn mouse_and_console_flow_through_the_input_hub() {
        let mut server = Term9pServer::new(FakeHost);
        let mut mouse = Fid::new(1);
        server.attach(&mut mouse, b"glenda", b"").unwrap();
        walk(&mut server, &mut mouse, &["dev", "mouse"]);
        server.open(&mut mouse, 0).unwrap();
        server.input.push_mouse_batch(&{
            let mut b = r9term_draw::chord::InlinePacketBatch::empty();
            b.push(Plan9MouseRecord::motion(Point::new(5, 6), 1, 7));
            b
        });
        let mut buf = [0u8; 49];
        assert_eq!(server.read(&mut mouse, 0, &mut buf).unwrap(), 49);
        assert_eq!(buf[0], b'm');

        let mut ctl = Fid::new(2);
        server.attach(&mut ctl, b"glenda", b"").unwrap();
        walk(&mut server, &mut ctl, &["dev", "consctl"]);
        server.open(&mut ctl, OWRITE).unwrap();
        server.write(&mut ctl, 0, b"rawon").unwrap();
        assert!(server.input.raw_mode());

        let mut cons = Fid::new(3);
        server.attach(&mut cons, b"glenda", b"").unwrap();
        walk(&mut server, &mut cons, &["dev", "cons"]);
        server.open(&mut cons, ORDWR).unwrap();
        server.write(&mut cons, 0, b"hi").unwrap();
        let n = server.read(&mut cons, 0, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"hi");
    }

    #[test]
    fn saf_directories_list_and_open() {
        let mut server = Term9pServer::new(FakeHost);
        let mut_fid = |server: &mut Term9pServer<FakeHost>, id| {
            let mut fid = Fid::new(id);
            server.attach(&mut fid, b"glenda", b"").unwrap();
            fid
        };
        let mut storage = mut_fid(&mut server, 1);
        walk(&mut server, &mut storage, &["android", "storage"]);
        server.open(&mut storage, 0).unwrap_err();
        let mut buf = [0u8; 512];
        let n = server.read(&mut storage, 0, &mut buf).unwrap();
        assert!(buf[..n].windows(9).any(|w| w == b"Documents"));

        let mut dir = mut_fid(&mut server, 2);
        walk(&mut server, &mut dir, &["android", "storage", "Documents"]);
        let n = server.read(&mut dir, 0, &mut buf).unwrap();
        assert!(buf[..n].windows(8).any(|w| w == b"note.txt"));

        let mut file = mut_fid(&mut server, 3);
        walk(&mut server, &mut file, &["android", "storage", "Documents", "note.txt"]);
        let stat = server.stat_node(&Node::SafFile("Documents/note.txt".to_string())).unwrap();
        assert_eq!(stat.length, 5);
        server.open(&mut file, 0).unwrap();
    }

    fn alloc_packet(id: u32, w: i32, h: i32, color: u32) -> Vec<u8> {
        let mut p = vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&r9term_draw::devdraw_srv::RGBA32.to_le_bytes());
        for (i, v) in [0, 0, w, h, 0, 0, w, h].iter().enumerate() {
            p[15 + 4 * i..19 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        p[47..51].copy_from_slice(&color.to_le_bytes());
        p
    }

    fn open_draw_new(server: &mut Term9pServer<FakeHost>) -> Fid<Node> {
        let mut fid = Fid::new(1);
        server.attach(&mut fid, b"glenda", b"").unwrap();
        walk(server, &mut fid, &["dev", "draw", "new"]);
        server.open(&mut fid, ORDWR).unwrap();
        fid
    }

    #[test]
    fn one_draw_write_applies_every_whole_packet() {
        let mut server = Term9pServer::new(FakeHost);
        let mut fid = open_draw_new(&mut server);
        let mut batch = alloc_packet(5, 4, 4, 0xFF00_00FF);
        batch.extend(alloc_packet(6, 1, 1, 0x00FF_00FF));
        let mut y = vec![0u8; 21 + 4];
        y[0] = b'y';
        y[1..5].copy_from_slice(&6u32.to_le_bytes());
        y[13..17].copy_from_slice(&1i32.to_le_bytes());
        y[17..21].copy_from_slice(&1i32.to_le_bytes());
        // r8g8b8a8 in Plan 9 memory order: A,B,G,R.
        y[21..25].copy_from_slice(&[0xFF, 0x30, 0x20, 0x10]);
        batch.extend(&y);
        batch.push(b'v');
        assert_eq!(server.write(&mut fid, 0, &batch).unwrap() as usize, batch.len());
        assert!(server.draw().image(5).is_some());
        assert_eq!(&server.draw().image(6).unwrap().pixels, &[0x10, 0x20, 0x30, 0xFF]);

        let mut partial = alloc_packet(7, 1, 1, 0);
        partial.extend(&alloc_packet(8, 1, 1, 0)[..20]);
        assert!(server.write(&mut fid, 0, &partial).is_err());
        assert!(server.draw().image(7).is_some());
        assert!(server.draw().image(8).is_none());
    }

    #[test]
    fn draw_new_reads_the_plan9_ctl_record() {
        let mut server = Term9pServer::new(FakeHost);
        let mut fid = open_draw_new(&mut server);
        server.write(&mut fid, 0, &alloc_packet(3, 640, 480, 0)).unwrap();
        let mut buf = [0u8; 256];
        let n = server.read(&mut fid, 0, &mut buf).unwrap();
        assert_eq!(n, 144);
        let fields: Vec<&str> = buf[..n]
            .chunks_exact(12)
            .map(|f| {
                assert_eq!(f[11], b' ');
                std::str::from_utf8(&f[..11]).unwrap().trim_start()
            })
            .collect();
        assert_eq!(
            fields,
            ["1", "0", "r8g8b8a8", "0", "0", "0", "640", "480", "0", "0", "640", "480"]
        );
    }

    #[test]
    fn notifications_and_intents_accept_writes() {
        let mut server = Term9pServer::new(FakeHost);
        let mut notify = Fid::new(1);
        server.attach(&mut notify, b"glenda", b"").unwrap();
        walk(&mut server, &mut notify, &["android", "notify"]);
        server.open(&mut notify, OWRITE).unwrap();
        assert_eq!(server.write(&mut notify, 0, b"Title\tBody").unwrap(), 10);

        let mut intent = Fid::new(2);
        server.attach(&mut intent, b"glenda", b"").unwrap();
        walk(&mut server, &mut intent, &["android", "intent"]);
        server.open(&mut intent, OWRITE).unwrap();
        assert_eq!(server.write(&mut intent, 0, b"https://example.com\n").unwrap(), 20);
    }
}
