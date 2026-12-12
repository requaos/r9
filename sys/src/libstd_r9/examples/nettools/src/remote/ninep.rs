//! A small 9P2000 client: enough for `import` and `rx` to read a remote
//! file and run a remote command.

use std::io::{Read, Write};

use r9_9p::{Msg, NOFID, OREAD, Stat, read_message, write_message};

pub struct Client<IO: Read + Write> {
    io: IO,
    msize: u32,
    tag: u16,
    fid: u32,
}

impl<IO: Read + Write> Client<IO> {
    pub fn new(io: IO) -> Client<IO> {
        Client { io, msize: 8192, tag: 1, fid: 1 }
    }

    fn call(&mut self, msg: Msg) -> Result<Msg, String> {
        let mut out = Vec::new();
        let bytes = msg.to_vec().ok_or("9P message too large")?;
        write_message(&mut out, &bytes).map_err(|e| e.to_string())?;
        self.io.write_all(&out).map_err(|e| e.to_string())?;
        let bytes = read_message(&mut self.io, self.msize as usize)
            .map_err(|e| e.to_string())?
            .ok_or("9P server closed the conversation")?;
        let reply = Msg::decode(&bytes).ok_or("9P reply did not decode")?.0;
        if let Msg::Rerror { ename, .. } = &reply {
            return Err(String::from_utf8_lossy(ename).into_owned());
        }
        Ok(reply)
    }

    fn tag(&mut self) -> u16 {
        let t = self.tag;
        self.tag = self.tag.wrapping_add(1).max(1);
        t
    }

    fn fid(&mut self) -> u32 {
        let f = self.fid;
        self.fid += 1;
        f
    }

    pub fn version(&mut self, msize: u32) -> Result<(), String> {
        let tag = self.tag();
        match self.call(Msg::Tversion { tag, msize, version: b"9P2000".to_vec() })? {
            Msg::Rversion { msize: m, .. } => {
                self.msize = m.min(msize);
                Ok(())
            }
            other => Err(format!("unexpected 9P reply: {other:?}")),
        }
    }

    pub fn attach(&mut self, uname: &str, aname: &str) -> Result<u32, String> {
        let fid = self.fid();
        let tag = self.tag();
        match self.call(Msg::Tattach {
            tag,
            fid,
            afid: NOFID,
            uname: uname.as_bytes().to_vec(),
            aname: aname.as_bytes().to_vec(),
        })? {
            Msg::Rattach { .. } => Ok(fid),
            other => Err(format!("unexpected attach reply: {other:?}")),
        }
    }

    pub fn walk(&mut self, fid: u32, names: &[&str]) -> Result<u32, String> {
        let newfid = self.fid();
        let tag = self.tag();
        match self.call(Msg::Twalk {
            tag,
            fid,
            newfid,
            wname: names.iter().map(|n| n.as_bytes().to_vec()).collect(),
        })? {
            Msg::Rwalk { wqid, .. } if wqid.len() == names.len() => Ok(newfid),
            Msg::Rwalk { .. } => Err("9P walk stopped early".into()),
            other => Err(format!("unexpected walk reply: {other:?}")),
        }
    }

    pub fn open(&mut self, fid: u32, mode: u8) -> Result<(), String> {
        let tag = self.tag();
        match self.call(Msg::Topen { tag, fid, mode })? {
            Msg::Ropen { .. } => Ok(()),
            other => Err(format!("unexpected open reply: {other:?}")),
        }
    }

    pub fn read(&mut self, fid: u32, offset: u64, count: u32) -> Result<Vec<u8>, String> {
        let tag = self.tag();
        match self.call(Msg::Tread { tag, fid, offset: offset as i64, count })? {
            Msg::Rread { data, .. } => Ok(data),
            other => Err(format!("unexpected read reply: {other:?}")),
        }
    }

    pub fn write(&mut self, fid: u32, offset: u64, data: &[u8]) -> Result<u32, String> {
        let tag = self.tag();
        match self.call(Msg::Twrite { tag, fid, offset: offset as i64, data: data.to_vec() })? {
            Msg::Rwrite { count, .. } => Ok(count),
            other => Err(format!("unexpected write reply: {other:?}")),
        }
    }

    pub fn clunk(&mut self, fid: u32) -> Result<(), String> {
        let tag = self.tag();
        match self.call(Msg::Tclunk { tag, fid })? {
            Msg::Rclunk { .. } => Ok(()),
            other => Err(format!("unexpected clunk reply: {other:?}")),
        }
    }

    /// Attach, walk `path` (slashes split it), open and read to EOF.
    pub fn read_file(&mut self, uname: &str, path: &str, limit: usize) -> Result<Vec<u8>, String> {
        self.version(8192)?;
        let root = self.attach(uname, "")?;
        let names: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let fid = if names.is_empty() { root } else { self.walk(root, &names)? };
        self.open(fid, OREAD)?;
        let mut out = Vec::new();
        loop {
            let data = self.read(fid, out.len() as u64, 8192)?;
            if data.is_empty() {
                break;
            }
            out.extend_from_slice(&data);
            if out.len() >= limit {
                out.truncate(limit);
                break;
            }
        }
        let _ = self.clunk(fid);
        if fid != root {
            let _ = self.clunk(root);
        }
        Ok(out)
    }

    /// List a remote directory by reading its stat records.
    pub fn list_dir(&mut self, uname: &str, path: &str) -> Result<Vec<Stat>, String> {
        self.version(8192)?;
        let root = self.attach(uname, "")?;
        let names: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let fid = if names.is_empty() { root } else { self.walk(root, &names)? };
        self.open(fid, OREAD)?;
        let mut bytes = Vec::new();
        loop {
            let data = self.read(fid, bytes.len() as u64, 8192)?;
            if data.is_empty() {
                break;
            }
            bytes.extend_from_slice(&data);
        }
        let mut out = Vec::new();
        let mut p = 0;
        while p + 2 <= bytes.len() {
            let Some((stat, used)) = Stat::decode(&bytes[p..]) else { break };
            out.push(stat);
            p += used;
        }
        let _ = self.clunk(fid);
        if fid != root {
            let _ = self.clunk(root);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Fid, Handler, Qid, Result as PResult};

    struct OneFile {
        data: Vec<u8>,
    }

    impl Handler for OneFile {
        type Aux = ();
        fn attach(&mut self, _fid: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> PResult<Qid> {
            Ok(Qid { r#type: Qid::QTDIR, vers: 0, path: 0 })
        }
        fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> PResult<Qid> {
            if name == b"file" {
                let q = Qid { r#type: Qid::QTFILE, vers: 0, path: 1 };
                fid.qid = q;
                Ok(q)
            } else {
                Err("no such file".into())
            }
        }
        fn read(&mut self, fid: &mut Fid<()>, offset: i64, buf: &mut [u8]) -> PResult<usize> {
            if fid.qid.path != 1 {
                return Err("not a file".into());
            }
            let off = offset.max(0) as usize;
            if off >= self.data.len() {
                return Ok(0);
            }
            let n = (self.data.len() - off).min(buf.len());
            buf[..n].copy_from_slice(&self.data[off..off + n]);
            Ok(n)
        }
        fn write(&mut self, _fid: &mut Fid<()>, _o: i64, data: &[u8]) -> PResult<u32> {
            Ok(data.len() as u32)
        }
    }

    #[test]
    fn reads_a_remote_file() {
        let (mut client_side, server_side) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let mut server_side = server_side;
            r9_9p::serve(&mut server_side, &mut OneFile { data: b"remote".to_vec() }).unwrap();
        });
        let data = {
            let mut client = Client::new(&mut client_side);
            client.read_file("glenda", "file", 1024).unwrap()
        };
        assert_eq!(data, b"remote");
        drop(client_side);
        server.join().unwrap();
    }
}
