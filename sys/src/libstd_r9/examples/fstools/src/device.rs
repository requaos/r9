//! A disk server's device as its attach names it: 9660srv, dossrv and
//! ext2srv are posted with no device, and `mount /srv/dos /n/d img` opens
//! `img` at the attach (`-f devicefile` is the default).  Unlike the
//! donor's, one server serves one device: an attach naming another is
//! refused.

use r9_9p::{Fid, Handler, Qid, Result, Stat};

pub struct DeviceFs<H> {
    inner: Option<(String, H)>,
    device: Option<String>,
    open: fn(&str) -> Result<H>,
}

impl<H: Handler> DeviceFs<H> {
    pub fn new(device: Option<String>, open: fn(&str) -> Result<H>) -> DeviceFs<H> {
        DeviceFs { inner: None, device, open }
    }

    fn inner(&mut self) -> Result<&mut H> {
        self.inner.as_mut().map(|(_, h)| h).ok_or_else(|| "no device attached".into())
    }
}

impl<H: Handler> Handler for DeviceFs<H> {
    type Aux = H::Aux;

    fn name(&self) -> &str {
        self.inner.as_ref().map_or("fstools", |(_, h)| h.name())
    }

    fn auth(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> Result<Qid> {
        match self.inner.as_mut() {
            Some((_, h)) => h.auth(fid, uname, aname),
            None => Err(format!("{}: authentication not required", self.name())),
        }
    }

    fn attach(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> Result<Qid> {
        let named = String::from_utf8_lossy(aname).into_owned();
        let device = if named.is_empty() {
            self.device.clone().ok_or("no device file: name one as the attach name or with -f")?
        } else {
            named
        };
        match &self.inner {
            Some((open, _)) if *open != device => {
                return Err(format!("serving {open}; {device} needs a server of its own"));
            }
            Some(_) => {}
            None => self.inner = Some((device.clone(), (self.open)(&device)?)),
        }
        self.inner()?.attach(fid, uname, b"")
    }

    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> Result<()> {
        self.inner()?.clone(from, to)
    }

    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> Result<Qid> {
        self.inner()?.walk1(fid, name)
    }

    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> Result<(Qid, u32)> {
        self.inner()?.open(fid, mode)
    }

    fn create(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        name: &[u8],
        perm: u32,
        mode: u8,
    ) -> Result<(Qid, u32)> {
        self.inner()?.create(fid, name, perm, mode)
    }

    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        self.inner()?.read(fid, offset, buf)
    }

    fn write(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        self.inner()?.write(fid, offset, data)
    }

    fn remove(&mut self, fid: &mut Fid<Self::Aux>) -> Result<()> {
        self.inner()?.remove(fid)
    }

    fn stat(&mut self, fid: &Fid<Self::Aux>) -> Result<Stat> {
        self.inner()?.stat(fid)
    }

    fn has_wstat(&self) -> bool {
        self.inner.as_ref().is_some_and(|(_, h)| h.has_wstat())
    }

    fn wstat(&mut self, fid: &mut Fid<Self::Aux>, stat: &Stat) -> Result<()> {
        self.inner()?.wstat(fid, stat)
    }

    fn clunked(&mut self, fid: Fid<Self::Aux>) {
        if let Some((_, h)) = self.inner.as_mut() {
            h.clunked(fid);
        }
    }

    fn ended(&mut self) {
        if let Some((_, h)) = self.inner.as_mut() {
            h.ended();
        }
    }
}
