//! pipefs — one 9P file whose reads and writes pass through a command.
//!
//! Writes to `data` accumulate in a buffer; the first read runs the command
//! with that buffer on its standard input and caches the command's standard
//! output.  A later write invalidates the cache.  The buffer is bounded (16
//! MiB) so a pipeline cannot exhaust the server's memory.

use std::io::Write;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

const LIMIT: usize = 16 * 1024 * 1024;

/// The handler.
pub struct PipeFs {
    command: String,
    input: Vec<u8>,
    output: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug)]
pub enum Aux {
    Root,
    Data,
}

impl PipeFs {
    pub fn new(command: impl Into<String>) -> PipeFs {
        PipeFs { command: command.into(), input: Vec::new(), output: None }
    }

    fn qid(aux: Aux) -> Qid {
        match aux {
            Aux::Root => Qid::new(Qid::QTDIR, 0, 1),
            Aux::Data => Qid::new(Qid::QTFILE, 0, 2),
        }
    }

    fn stat_of(&self, aux: Aux) -> Stat {
        let dir = matches!(aux, Aux::Root);
        Stat {
            qid: Self::qid(aux),
            mode: if dir { 0o755 | DMDIR } else { 0o666 },
            length: if dir { 0 } else { self.output.as_ref().map(|d| d.len()).unwrap_or(0) as i64 },
            name: if dir { b"/".to_vec() } else { b"data".to_vec() },
            uid: b"pipefs".to_vec(),
            gid: b"pipefs".to_vec(),
            ..Stat::default()
        }
    }

    fn listing(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(bytes) = self.stat_of(Aux::Data).to_vec() {
            out.extend_from_slice(&bytes);
        }
        out
    }

    fn run(&mut self) -> Result<Vec<u8>> {
        if let Some(output) = &self.output {
            return Ok(output.clone());
        }
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut child = std::process::Command::new(shell)
            .arg("-c")
            .arg(&self.command)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| format!("pipefs: {error}"))?;
        child
            .stdin
            .take()
            .ok_or("pipefs: no stdin")?
            .write_all(&self.input)
            .map_err(|error| format!("pipefs: {error}"))?;
        let result = child.wait_with_output().map_err(|error| format!("pipefs: {error}"))?;
        if !result.status.success() {
            return Err(format!("pipefs: {} exited {}", self.command, result.status));
        }
        self.output = Some(result.stdout);
        Ok(self.output.clone().unwrap_or_default())
    }
}

impl Handler for PipeFs {
    type Aux = Aux;

    fn name(&self) -> &str {
        "pipefs"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Aux::Root);
        Ok(Self::qid(Aux::Root))
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        match (fid.aux, name) {
            (Some(Aux::Root), b"data") => {
                fid.aux = Some(Aux::Data);
                Ok(Self::qid(Aux::Data))
            }
            _ => Err("pipefs: no such name".into()),
        }
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.ok_or("pipefs: no aux")?;
        if matches!(aux, Aux::Root) && mode & 3 != 0 {
            return Err("pipefs: is a directory".into());
        }
        Ok((Self::qid(aux), 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.ok_or("pipefs: no aux")?;
        let bytes = match aux {
            Aux::Root => self.listing(),
            Aux::Data => self.run()?,
        };
        let offset = usize::try_from(offset).map_err(|_| "pipefs: bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        if !matches!(fid.aux, Some(Aux::Data)) {
            return Err("pipefs: read-only file".into());
        }
        let offset = usize::try_from(offset).map_err(|_| "pipefs: bad offset".to_string())?;
        if offset > self.input.len() {
            self.input.resize(offset, 0);
        }
        if offset + data.len() > LIMIT {
            return Err("pipefs: pipeline buffer is full".into());
        }
        if offset + data.len() > self.input.len() {
            self.input.resize(offset + data.len(), 0);
        }
        self.input[offset..offset + data.len()].copy_from_slice(data);
        self.output = None;
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        Ok(self.stat_of(fid.aux.ok_or("pipefs: no aux")?))
    }
}
