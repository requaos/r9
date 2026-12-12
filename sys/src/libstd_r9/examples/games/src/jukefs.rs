//! The 9P2000 music filesystems: `jukefs` exports a library tree and
//! `playlistfs` exports a playlist with a writable control file.

use std::io::{Read, Write};

use r9_9p::{DMDIR, Fid, Handler, Msg, Qid, Result, Server, Stat, OREAD};

use crate::audio::{Playlist, PlayerState, Track, encode_silence_placeholder, silent_frame};

#[derive(Clone, Debug, Default)]
pub struct VNode {
    pub name: String,
    pub dir: bool,
    pub data: Vec<u8>,
    pub writable: bool,
    pub children: Vec<VNode>,
}

impl VNode {
    pub fn dir(name: &str) -> Self {
        Self { name: name.to_string(), dir: true, ..Self::default() }
    }

    pub fn file(name: &str, data: Vec<u8>) -> Self {
        Self { name: name.to_string(), data, ..Self::default() }
    }

    pub fn writable_file(name: &str, data: Vec<u8>) -> Self {
        Self { name: name.to_string(), data, writable: true, ..Self::default() }
    }

    pub fn push(&mut self, child: VNode) {
        self.children.push(child);
    }

    pub fn child(&self, name: &str) -> Option<usize> {
        self.children.iter().position(|child| child.name == name)
    }
}

fn path_id(path: &[usize]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for index in path {
        for byte in (*index as u64).to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    hash
}

fn qid_of(node: &VNode, path: &[usize]) -> Qid {
    Qid::new(if node.dir { Qid::QTDIR } else { Qid::QTFILE }, 0, path_id(path))
}

fn stat_of(node: &VNode, path: &[usize], uid: &str) -> Stat {
    Stat {
        r#type: 0,
        dev: 0,
        qid: qid_of(node, path),
        mode: if node.dir { DMDIR | 0o755 } else { 0o644 },
        atime: 0,
        mtime: 0,
        length: if node.dir { 0 } else { node.data.len() as i64 },
        name: node.name.as_bytes().to_vec(),
        uid: uid.as_bytes().to_vec(),
        gid: uid.as_bytes().to_vec(),
        muid: uid.as_bytes().to_vec(),
    }
}

fn get<'a>(root: &'a VNode, path: &[usize]) -> Option<&'a VNode> {
    let mut node = root;
    for index in path {
        node = node.children.get(*index)?;
    }
    Some(node)
}

fn slice_at(data: &[u8], offset: i64, count: usize) -> Vec<u8> {
    if offset < 0 || offset as usize >= data.len() {
        return Vec::new();
    }
    let start = offset as usize;
    data[start..(start + count).min(data.len())].to_vec()
}

/// A read-only library tree: `/music/<artist>/<album>/<track>.mp3`.
#[derive(Clone, Debug)]
pub struct Jukefs {
    pub root: VNode,
    pub uid: String,
}

impl Jukefs {
    pub fn new(playlist: &Playlist) -> Self {
        let mut root = VNode::dir("/");
        let mut music = VNode::dir("music");
        for track in &playlist.tracks {
            let artist = if track.artist.is_empty() { "unknown" } else { &track.artist };
            let album = if track.album.is_empty() { "unknown" } else { &track.album };
            let mut artist_node = match music.child(artist) {
                Some(index) => music.children.remove(index),
                None => VNode::dir(artist),
            };
            let mut album_node = match artist_node.child(album) {
                Some(index) => artist_node.children.remove(index),
                None => VNode::dir(album),
            };
            let file_name = format!("{}.mp3", track.title);
            let audio = if track.seconds > 0 {
                encode_silence_placeholder(track.seconds)
            } else {
                silent_frame()
            };
            album_node.push(VNode::file(&file_name, audio));
            artist_node.push(album_node);
            music.push(artist_node);
        }
        root.push(music);
        Self { root, uid: "none".into() }
    }

    pub fn find(&self, names: &[&str]) -> Option<&VNode> {
        let mut node = &self.root;
        for name in names {
            node = node.children.iter().find(|child| child.name == *name)?;
        }
        Some(node)
    }
}

impl Handler for Jukefs {
    type Aux = Vec<usize>;

    fn name(&self) -> &str {
        "jukefs"
    }

    fn attach(&mut self, fid: &mut Fid<Self::Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Vec::new());
        Ok(qid_of(&self.root, &[]))
    }

    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> Result<Qid> {
        let name = String::from_utf8_lossy(name);
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        if name == "." {
            return Ok(qid_of(node, &path));
        }
        if name == ".." {
            let mut parent = path.clone();
            parent.pop();
            let node = get(&self.root, &parent).ok_or("unknown fid")?;
            fid.aux = Some(parent.clone());
            return Ok(qid_of(node, &parent));
        }
        let index = node.child(&name).ok_or_else(|| format!("file does not exist: {name}"))?;
        let mut next = path;
        next.push(index);
        let node = get(&self.root, &next).ok_or("unknown fid")?;
        fid.aux = Some(next.clone());
        Ok(qid_of(node, &next))
    }

    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> Result<(Qid, u32)> {
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        if mode & 3 != OREAD && (node.dir || !node.writable) {
            return Err("permission denied".into());
        }
        Ok((qid_of(node, &path), 0))
    }

    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        let data = if node.dir {
            let mut all = Vec::new();
            for (index, child) in node.children.iter().enumerate() {
                let mut child_path = path.clone();
                child_path.push(index);
                if let Some(record) = stat_of(child, &child_path, &self.uid).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            slice_at(&all, offset, buf.len())
        } else {
            slice_at(&node.data, offset, buf.len())
        };
        let count = data.len().min(buf.len());
        buf[..count].copy_from_slice(&data[..count]);
        Ok(count)
    }

    fn write(&mut self, _fid: &mut Fid<Self::Aux>, _offset: i64, _data: &[u8]) -> Result<u32> {
        Err("permission denied".into())
    }

    fn stat(&mut self, fid: &Fid<Self::Aux>) -> Result<Stat> {
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        Ok(stat_of(node, &path, &self.uid))
    }
}

/// A playlist with `/ctl`, `/playlist`, `/index`, `/now` and `/tracks`.
#[derive(Clone, Debug)]
pub struct Playlistfs {
    pub root: VNode,
    pub playlist: Playlist,
    pub current: usize,
    pub state: PlayerState,
    pub repeat: bool,
    pub shuffle: bool,
    pub uid: String,
}

impl Playlistfs {
    pub fn new(playlist: Playlist) -> Self {
        let mut fs = Self {
            root: VNode::dir("/"),
            playlist,
            current: 0,
            state: PlayerState::Stopped,
            repeat: false,
            shuffle: false,
            uid: "none".into(),
        };
        fs.rebuild();
        fs
    }

    fn rebuild(&mut self) {
        let mut root = VNode::dir("/");
        root.push(VNode::writable_file("ctl", Vec::new()));
        root.push(VNode::writable_file("playlist", self.playlist_text().into_bytes()));
        root.push(VNode::writable_file("index", self.current.to_string().into_bytes()));
        root.push(VNode::file("now", self.now_text().into_bytes()));
        root.push(VNode::file("state", self.state_text().as_bytes().to_vec()));
        let mut tracks = VNode::dir("tracks");
        for (index, track) in self.playlist.tracks.iter().enumerate() {
            let body = format!(
                "{}\t{}\t{}\t{}\t{}\n",
                track.path, track.title, track.artist, track.album, track.seconds
            );
            tracks.push(VNode::file(&index.to_string(), body.into_bytes()));
        }
        root.push(tracks);
        self.root = root;
    }

    fn playlist_text(&self) -> String {
        let mut out = String::new();
        for track in &self.playlist.tracks {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                track.path, track.title, track.artist, track.album, track.seconds
            ));
        }
        out
    }

    fn now_text(&self) -> String {
        match self.playlist.tracks.get(self.current) {
            Some(track) => format!(
                "{}\t{}\t{}\t{}\t{}\n",
                track.path, track.title, track.artist, track.album, track.seconds
            ),
            None => String::new(),
        }
    }

    fn state_text(&self) -> &'static str {
        match self.state {
            PlayerState::Stopped => "stopped\n",
            PlayerState::Playing => "playing\n",
            PlayerState::Paused => "paused\n",
        }
    }

    fn control(&mut self, command: &str) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        let (verb, rest) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
        match verb {
            "play" => {
                if !self.playlist.tracks.is_empty() {
                    self.state = PlayerState::Playing;
                }
            }
            "pause" => {
                self.state = match self.state {
                    PlayerState::Playing => PlayerState::Paused,
                    PlayerState::Paused => PlayerState::Playing,
                    PlayerState::Stopped => PlayerState::Stopped,
                };
            }
            "stop" => {
                self.state = PlayerState::Stopped;
                self.current = 0;
            }
            "next" => self.advance(1),
            "prev" => self.advance(-1),
            "repeat" => self.repeat = !matches!(rest.trim(), "off" | "0" | "false"),
            "shuffle" => self.shuffle = !matches!(rest.trim(), "off" | "0" | "false"),
            "select" => {
                if let Ok(index) = rest.trim().parse::<usize>() {
                    self.select(index);
                }
            }
            "add" => {
                let path = rest.trim();
                if !path.is_empty() {
                    self.playlist.tracks.push(Track {
                        path: path.to_string(),
                        title: path.rsplit('/').next().unwrap_or(path).to_string(),
                        artist: String::new(),
                        album: String::new(),
                        seconds: 0,
                    });
                }
            }
            "clear" => {
                self.playlist.tracks.clear();
                self.current = 0;
                self.state = PlayerState::Stopped;
            }
            _ => {}
        }
    }

    fn advance(&mut self, step: i32) {
        if self.playlist.tracks.is_empty() {
            return;
        }
        let len = self.playlist.tracks.len() as i32;
        let next = self.current as i32 + step;
        if next >= 0 && next < len {
            self.current = next as usize;
        } else if self.repeat {
            self.current = next.rem_euclid(len) as usize;
        } else if step > 0 {
            self.state = PlayerState::Stopped;
        }
    }

    fn select(&mut self, index: usize) {
        if index < self.playlist.tracks.len() {
            self.current = index;
        }
    }
}

impl Handler for Playlistfs {
    type Aux = Vec<usize>;

    fn name(&self) -> &str {
        "playlistfs"
    }

    fn attach(&mut self, fid: &mut Fid<Self::Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Vec::new());
        Ok(qid_of(&self.root, &[]))
    }

    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> Result<Qid> {
        let name = String::from_utf8_lossy(name);
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        if name == "." {
            return Ok(qid_of(node, &path));
        }
        if name == ".." {
            let mut parent = path.clone();
            parent.pop();
            let node = get(&self.root, &parent).ok_or("unknown fid")?;
            fid.aux = Some(parent.clone());
            return Ok(qid_of(node, &parent));
        }
        let index = node.child(&name).ok_or_else(|| format!("file does not exist: {name}"))?;
        let mut next = path;
        next.push(index);
        let node = get(&self.root, &next).ok_or("unknown fid")?;
        fid.aux = Some(next.clone());
        Ok(qid_of(node, &next))
    }

    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> Result<(Qid, u32)> {
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        if mode & 3 != OREAD && (node.dir || !node.writable) {
            return Err("permission denied".into());
        }
        Ok((qid_of(node, &path), 0))
    }

    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        let data = if node.dir {
            let mut all = Vec::new();
            for (index, child) in node.children.iter().enumerate() {
                let mut child_path = path.clone();
                child_path.push(index);
                if let Some(record) = stat_of(child, &child_path, &self.uid).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            slice_at(&all, offset, buf.len())
        } else {
            slice_at(&node.data, offset, buf.len())
        };
        let count = data.len().min(buf.len());
        buf[..count].copy_from_slice(&data[..count]);
        Ok(count)
    }

    fn write(&mut self, fid: &mut Fid<Self::Aux>, _offset: i64, data: &[u8]) -> Result<u32> {
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        if !node.writable {
            return Err("permission denied".into());
        }
        let text = String::from_utf8_lossy(data).to_string();
        match node.name.as_str() {
            "ctl" => {
                for line in text.lines() {
                    self.control(line);
                }
            }
            "playlist" => {
                self.playlist = Playlist::parse(&text);
                self.current = 0;
            }
            "index" => {
                if let Ok(index) = text.trim().parse::<usize>() {
                    self.select(index);
                }
            }
            _ => return Err("permission denied".into()),
        }
        self.rebuild();
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Self::Aux>) -> Result<Stat> {
        let path = fid.aux.clone().unwrap_or_default();
        let node = get(&self.root, &path).ok_or("unknown fid")?;
        Ok(stat_of(node, &path, &self.uid))
    }
}

/// Read all of a file at `path` through a fresh 9P conversation.  Used
/// by the tools and by tests.
pub fn read_file<H: Handler<Aux = Vec<usize>>>(
    handler: &mut H,
    path: &[&str],
) -> std::io::Result<Vec<u8>> {
    let mut server = Server::new();
    let mut out = Vec::new();
    let mut fid = 0u32;
    let step = |server: &mut Server<H>, handler: &mut H, message: Msg| -> Msg {
        server.handle(message, handler)
    };
    let _ = step(
        &mut server,
        handler,
        Msg::Tattach { tag: 1, fid, afid: 0, uname: b"none".to_vec(), aname: Vec::new() },
    );
    if !path.is_empty() {
        let names: Vec<Vec<u8>> = path.iter().map(|name| name.as_bytes().to_vec()).collect();
        let reply = step(
            &mut server,
            handler,
            Msg::Twalk { tag: 2, fid, newfid: fid + 1, wname: names },
        );
        if let Msg::Rerror { ename, .. } = reply {
            return Err(std::io::Error::other(String::from_utf8_lossy(&ename)));
        }
        fid += 1;
    }
    let reply = step(&mut server, handler, Msg::Topen { tag: 3, fid, mode: OREAD });
    if let Msg::Rerror { ename, .. } = reply {
        return Err(std::io::Error::other(String::from_utf8_lossy(&ename)));
    }
    let mut offset = 0i64;
    loop {
        let reply = step(
            &mut server,
            handler,
            Msg::Tread { tag: 4, fid, offset, count: 4096 },
        );
        match reply {
            Msg::Rread { data, .. } => {
                if data.is_empty() {
                    break;
                }
                offset += data.len() as i64;
                out.extend_from_slice(&data);
            }
            Msg::Rerror { ename, .. } => {
                return Err(std::io::Error::other(String::from_utf8_lossy(&ename)));
            }
            _ => break,
        }
    }
    let _ = step(&mut server, handler, Msg::Tclunk { tag: 5, fid });
    Ok(out)
}

/// Serve one of the filesystems over a duplex connection.
pub fn serve<H: Handler<Aux = Vec<usize>>, S: Read + Write>(
    conn: &mut S,
    handler: &mut H,
) -> std::io::Result<()> {
    r9_9p::serve(conn, handler)
}

#[cfg(test)]
mod tests {
    use super::{Jukefs, Playlistfs, read_file};
    use crate::audio::Playlist;

    fn playlist() -> Playlist {
        Playlist::parse(
            "/music/a.mp3\tAlpha\tArtist\tAlbum\t3\n/music/b.mp3\tBeta\tArtist\tAlbum\t4\n",
        )
    }

    #[test]
    fn jukefs_exports_the_library_tree() {
        let mut fs = Jukefs::new(&playlist());
        let listing = read_file(&mut fs, &["music"]).unwrap();
        assert!(listing.windows(6).any(|window| window == b"Artist"));
        let audio = read_file(&mut fs, &["music", "Artist", "Album", "Alpha.mp3"]).unwrap();
        assert!(audio.len() >= 417);
        assert!(read_file(&mut fs, &["music", "missing"]).is_err());
    }

    #[test]
    fn playlistfs_ctl_advances_and_updates_now() {
        let mut fs = Playlistfs::new(playlist());
        let now = read_file(&mut fs, &["now"]).unwrap();
        assert!(String::from_utf8_lossy(&now).contains("Alpha"));
        let mut server = r9_9p::Server::new();
        server.handle(
            r9_9p::Msg::Tattach { tag: 1, fid: 0, afid: 0, uname: b"none".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        server.handle(
            r9_9p::Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ctl".to_vec()] },
            &mut fs,
        );
        server.handle(r9_9p::Msg::Topen { tag: 3, fid: 1, mode: 1 }, &mut fs);
        let reply = server.handle(
            r9_9p::Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"play\nnext\n".to_vec() },
            &mut fs,
        );
        assert!(matches!(reply, r9_9p::Msg::Rwrite { count: 10, .. }));
        let now = read_file(&mut fs, &["now"]).unwrap();
        assert!(String::from_utf8_lossy(&now).contains("Beta"));
        assert_eq!(fs.state, crate::audio::PlayerState::Playing);
        let state = read_file(&mut fs, &["state"]).unwrap();
        assert_eq!(state, b"playing\n");
    }

    #[test]
    fn playlistfs_accepts_a_new_playlist_and_index() {
        let mut fs = Playlistfs::new(playlist());
        let mut server = r9_9p::Server::new();
        server.handle(
            r9_9p::Msg::Tattach { tag: 1, fid: 0, afid: 0, uname: b"none".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        server.handle(
            r9_9p::Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"playlist".to_vec()] },
            &mut fs,
        );
        server.handle(r9_9p::Msg::Topen { tag: 3, fid: 1, mode: 1 }, &mut fs);
        server.handle(
            r9_9p::Msg::Twrite {
                tag: 4,
                fid: 1,
                offset: 0,
                data: b"/new.mp3\tNew\tX\tY\t9\n".to_vec(),
            },
            &mut fs,
        );
        assert_eq!(fs.playlist.tracks.len(), 1);
        assert_eq!(fs.playlist.tracks[0].title, "New");
        let index = read_file(&mut fs, &["index"]).unwrap();
        assert_eq!(index, b"0");
    }

    #[test]
    fn directories_report_themselves() {
        let mut fs = Playlistfs::new(playlist());
        let mut server = r9_9p::Server::new();
        let reply = server.handle(
            r9_9p::Msg::Tattach { tag: 1, fid: 0, afid: 0, uname: b"none".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        assert!(matches!(reply, r9_9p::Msg::Rattach { qid, .. } if qid.is_dir()));
        server.handle(
            r9_9p::Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"tracks".to_vec()] },
            &mut fs,
        );
        let reply = server.handle(r9_9p::Msg::Tstat { tag: 3, fid: 1 }, &mut fs);
        assert!(matches!(reply, r9_9p::Msg::Rstat { .. }));
    }
}
