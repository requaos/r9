//! The one-file 9P surface `ndb/cs` and `ndb/dns` export: attach to a
//! directory, walk to the file, write a text request, read the reply.

use r9_9p::{Fid, Handler, Qid, Stat, DMDIR, DMREAD, DMWRITE, Result};

/// A server-side request translator: text in, answer lines out.
pub trait Query: Send {
    fn name(&self) -> &str;
    fn answer(&mut self, request: &str) -> Result<Vec<String>>;
}

/// Per-fid pending reply.
#[derive(Debug, Default, Clone)]
pub struct Reply {
    pub text: Vec<u8>,
}

/// The handler.  The root qid is a directory; the walked-to file is 1.
#[derive(Debug)]
pub struct QueryFs<Q: Query> {
    pub query: Q,
}

impl<Q: Query> QueryFs<Q> {
    pub fn new(query: Q) -> QueryFs<Q> {
        QueryFs { query }
    }

    fn file_qid() -> Qid {
        Qid { r#type: Qid::QTFILE, vers: 0, path: 1 }
    }

    fn dir_qid() -> Qid {
        Qid { r#type: Qid::QTDIR, vers: 0, path: 0 }
    }
}

impl<Q: Query> Handler for QueryFs<Q> {
    type Aux = Reply;

    fn name(&self) -> &str {
        "ndb"
    }

    fn attach(&mut self, fid: &mut Fid<Reply>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        let qid = Self::dir_qid();
        fid.qid = qid;
        Ok(qid)
    }

    fn walk1(&mut self, fid: &mut Fid<Reply>, name: &[u8]) -> Result<Qid> {
        if fid.qid.r#type & Qid::QTDIR == 0 {
            return Err("walk in non-directory".into());
        }
        if name == b".." || name == b"." {
            let qid = if name == b"." { fid.qid } else { Self::dir_qid() };
            fid.qid = qid;
            return Ok(qid);
        }
        if name == self.query.name().as_bytes() {
            let qid = Self::file_qid();
            fid.qid = qid;
            return Ok(qid);
        }
        Err(format!("file does not exist: {}", String::from_utf8_lossy(name)))
    }

    fn open(&mut self, fid: &mut Fid<Reply>, mode: u8) -> Result<(Qid, u32)> {
        if fid.qid == Self::dir_qid() && mode & 3 != r9_9p::OREAD {
            return Err("permission denied".into());
        }
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<Reply>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if fid.qid == Self::dir_qid() {
            let mut stat = Stat {
                qid: Self::file_qid(),
                mode: DMDIR | DMREAD | DMWRITE,
                name: b".".to_vec(),
                uid: b"network".to_vec(),
                gid: b"network".to_vec(),
                muid: b"network".to_vec(),
                ..Stat::default()
            };
            let mut out = Vec::new();
            if offset == 0 {
                out.extend(stat.to_vec().unwrap_or_default());
            }
            let _ = &mut stat;
            let n = out.len().min(buf.len());
            buf[..n].copy_from_slice(&out[..n]);
            return Ok(n);
        }
        let Some(aux) = fid.aux.as_ref() else { return Ok(0) };
        let off = offset.max(0) as usize;
        if off >= aux.text.len() {
            return Ok(0);
        }
        let n = (aux.text.len() - off).min(buf.len());
        buf[..n].copy_from_slice(&aux.text[off..off + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Reply>, offset: i64, data: &[u8]) -> Result<u32> {
        if fid.qid == Self::dir_qid() {
            return Err("can't write directory".into());
        }
        if offset != 0 {
            return Err("writing at non-zero offset".into());
        }
        if data.len() >= 1024 {
            return Err("request too long".into());
        }
        let text = String::from_utf8_lossy(data);
        let request = text.trim_end_matches('\n');
        let lines = self.query.answer(request)?;
        let mut out = String::new();
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
        fid.aux = Some(Reply { text: out.into_bytes() });
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Reply>) -> Result<Stat> {
        let (name, qid, mode) = if fid.qid == Self::dir_qid() {
            (b".".to_vec(), Self::dir_qid(), DMDIR | DMREAD | DMWRITE)
        } else {
            (self.query.name().as_bytes().to_vec(), Self::file_qid(), DMREAD | DMWRITE)
        };
        Ok(Stat {
            qid,
            mode,
            name,
            uid: b"network".to_vec(),
            gid: b"network".to_vec(),
            muid: b"network".to_vec(),
            ..Stat::default()
        })
    }
}

/// Run one conversation over `conn` (tests use a socket pair or a
/// pre-filled cursor).
pub fn serve<Q: Query>(conn: &mut (impl std::io::Read + std::io::Write), query: Q) -> std::io::Result<()> {
    let mut handler = QueryFs::new(query);
    r9_9p::serve(conn, &mut handler)
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, read_message, write_message};

    struct Echo;
    impl Query for Echo {
        fn name(&self) -> &str {
            "cs"
        }
        fn answer(&mut self, request: &str) -> Result<Vec<String>> {
            Ok(vec![format!("tcp!{request}!80")])
        }
    }

    fn request(msg: &Msg) -> Vec<u8> {
        let mut out = Vec::new();
        let bytes = msg.to_vec().unwrap();
        write_message(&mut out, &bytes).unwrap();
        out
    }

    #[test]
    fn write_then_read_returns_the_answer() {
        let mut input = Vec::new();
        input.extend(request(&Msg::Tversion { tag: 1, msize: 8192, version: b"9P2000".to_vec() }));
        input.extend(request(&Msg::Tattach {
            tag: 2,
            fid: 0,
            afid: r9_9p::NOFID,
            uname: b"glenda".to_vec(),
            aname: b"".to_vec(),
        }));
        input.extend(request(&Msg::Twalk {
            tag: 3,
            fid: 0,
            newfid: 1,
            wname: vec![b"cs".to_vec()],
        }));
        input.extend(request(&Msg::Topen { tag: 4, fid: 1, mode: r9_9p::ORDWR }));
        input.extend(request(&Msg::Twrite { tag: 5, fid: 1, offset: 0, data: b"host!http".to_vec() }));
        input.extend(request(&Msg::Tread { tag: 6, fid: 1, offset: 0, count: 512 }));
        let input = input;
        let out;
        {
            let mut cursor = std::io::Cursor::new(input);
            let mut sink = Vec::new();
            let mut duplex = Duplex { input: &mut cursor, output: &mut sink };
            serve(&mut duplex, Echo).unwrap();
            out = sink;
        }
        let mut replies = Vec::new();
        let mut c = std::io::Cursor::new(out);
        while let Some(bytes) = read_message(&mut c, 1 << 20).unwrap() {
            replies.push(Msg::decode(&bytes).unwrap().0);
        }
        assert!(matches!(replies.last(), Some(Msg::Rread { data, .. }) if data == b"tcp!host!http!80\n"));
    }

    struct Duplex<'a> {
        input: &'a mut dyn std::io::Read,
        output: &'a mut Vec<u8>,
    }

    impl std::io::Read for Duplex<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl std::io::Write for Duplex<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}
