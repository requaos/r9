//! wikifs — a wiki's pages as a 9P file system, with revisions.
//!
//! The root holds one file per page; writing a page commits a new
//! revision.  `_history` holds a directory per page whose files are the
//! revisions, named `1`, `2`, …; reading a page reads the newest revision.
//! A page is plain UTF-8 text, and a revision is immutable once written.

use std::collections::BTreeMap;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

/// The pages and their revisions, oldest first.
#[derive(Clone, Debug, Default)]
pub struct Wiki {
    pages: BTreeMap<String, Vec<Vec<u8>>>,
}

impl Wiki {
    pub fn new() -> Wiki {
        Wiki::default()
    }

    /// Commit `data` as a new revision of `page`; answer its number.
    pub fn commit(&mut self, page: &str, data: Vec<u8>) -> usize {
        let revisions = self.pages.entry(page.to_string()).or_default();
        revisions.push(data);
        revisions.len()
    }

    pub fn latest(&self, page: &str) -> Option<&[u8]> {
        self.pages.get(page)?.last().map(Vec::as_slice)
    }

    pub fn revision(&self, page: &str, number: usize) -> Option<&[u8]> {
        self.pages.get(page)?.get(number.checked_sub(1)?).map(Vec::as_slice)
    }

    pub fn revisions(&self, page: &str) -> usize {
        self.pages.get(page).map(Vec::len).unwrap_or(0)
    }

    pub fn pages(&self) -> impl Iterator<Item = (&String, &Vec<Vec<u8>>)> {
        self.pages.iter()
    }
}

/// The 9P handler.
pub struct WikiFs {
    wiki: Wiki,
}

#[derive(Clone, Debug)]
pub enum Aux {
    Root,
    HistoryRoot,
    Page(String),
    PageHistory(String),
    Revision(String, usize),
}

impl WikiFs {
    pub fn new(wiki: Wiki) -> WikiFs {
        WikiFs { wiki }
    }

    pub fn wiki(&self) -> &Wiki {
        &self.wiki
    }

    pub fn wiki_mut(&mut self) -> &mut Wiki {
        &mut self.wiki
    }

    fn qid(aux: &Aux) -> Qid {
        let hash = |text: &str| {
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for byte in text.bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
            }
            hash
        };
        match aux {
            Aux::Root => Qid::new(Qid::QTDIR, 0, 1),
            Aux::HistoryRoot => Qid::new(Qid::QTDIR, 0, 2),
            Aux::Page(page) => Qid::new(Qid::QTFILE, 0, hash(page) | 1),
            Aux::PageHistory(page) => Qid::new(Qid::QTDIR, 0, hash(page) | 2),
            Aux::Revision(page, n) => {
                Qid::new(Qid::QTFILE, 0, hash(page).wrapping_mul(31).wrapping_add(*n as u64))
            }
        }
    }

    fn stat_of(&self, aux: &Aux) -> Stat {
        let (name, dir, length) = match aux {
            Aux::Root => ("/".to_string(), true, 0),
            Aux::HistoryRoot => ("_history".to_string(), true, 0),
            Aux::Page(page) => {
                (page.clone(), false, self.wiki.latest(page).map(|d| d.len()).unwrap_or(0) as i64)
            }
            Aux::PageHistory(page) => (page.clone(), true, 0),
            Aux::Revision(page, n) => (
                n.to_string(),
                false,
                self.wiki.revision(page, *n).map(|d| d.len()).unwrap_or(0) as i64,
            ),
        };
        Stat {
            qid: Self::qid(aux),
            mode: if dir { 0o755 | DMDIR } else { 0o664 },
            length,
            name: name.into_bytes(),
            uid: b"wiki".to_vec(),
            gid: b"wiki".to_vec(),
            ..Stat::default()
        }
    }

    fn listing(&self, aux: &Aux) -> Vec<u8> {
        let mut out = Vec::new();
        let mut add = |stat: Stat| {
            if let Some(bytes) = stat.to_vec() {
                out.extend_from_slice(&bytes);
            }
        };
        match aux {
            Aux::Root => {
                add(self.stat_of(&Aux::HistoryRoot));
                for page in self.wiki.pages() {
                    add(self.stat_of(&Aux::Page(page.0.clone())));
                }
            }
            Aux::HistoryRoot => {
                for page in self.wiki.pages() {
                    add(self.stat_of(&Aux::PageHistory(page.0.clone())));
                }
            }
            Aux::PageHistory(page) => {
                for n in 1..=self.wiki.revisions(page) {
                    add(self.stat_of(&Aux::Revision(page.clone(), n)));
                }
            }
            _ => {}
        }
        out
    }

    fn find(&self, current: &Aux, name: &str) -> Option<Aux> {
        match current {
            Aux::Root => {
                if name == "_history" {
                    return Some(Aux::HistoryRoot);
                }
                self.wiki.latest(name).map(|_| Aux::Page(name.to_string()))
            }
            Aux::HistoryRoot => self
                .wiki
                .revisions(name)
                .gt(&0)
                .then(|| Aux::PageHistory(name.to_string())),
            Aux::PageHistory(page) => name.parse::<usize>().ok().and_then(|n| {
                (n >= 1 && n <= self.wiki.revisions(page)).then(|| Aux::Revision(page.clone(), n))
            }),
            _ => None,
        }
    }
}

impl Handler for WikiFs {
    type Aux = Aux;

    fn name(&self) -> &str {
        "wikifs"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Aux::Root);
        Ok(Self::qid(&Aux::Root))
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let current = fid.aux.clone().ok_or("wikifs: no aux")?;
        let name = String::from_utf8_lossy(name);
        let next = self
            .find(&current, &name)
            .ok_or_else(|| format!("wikifs: no such name: {name}"))?;
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("wikifs: no aux")?;
        let dir = matches!(aux, Aux::Root | Aux::HistoryRoot | Aux::PageHistory(_));
        if dir && mode & 3 != 0 {
            return Err("wikifs: is a directory".into());
        }
        if matches!(aux, Aux::Revision(..)) && mode & 3 != 0 {
            return Err("wikifs: revisions are read-only".into());
        }
        Ok((Self::qid(&aux), 0))
    }

    fn create(&mut self, fid: &mut Fid<Aux>, name: &[u8], perm: u32, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("wikifs: no aux")?;
        if !matches!(aux, Aux::Root) || perm & DMDIR != 0 {
            return Err("wikifs: create in the root only".into());
        }
        let name = String::from_utf8_lossy(name).into_owned();
        self.wiki.commit(&name, Vec::new());
        let next = Aux::Page(name);
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        let _ = mode;
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.clone().ok_or("wikifs: no aux")?;
        let bytes = match &aux {
            Aux::Page(page) => self.wiki.latest(page).unwrap_or(&[]).to_vec(),
            Aux::Revision(page, n) => self.wiki.revision(page, *n).unwrap_or(&[]).to_vec(),
            _ => self.listing(&aux),
        };
        let offset = usize::try_from(offset).map_err(|_| "wikifs: bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        let aux = fid.aux.clone().ok_or("wikifs: no aux")?;
        let Aux::Page(page) = aux else {
            return Err("wikifs: read-only file".into());
        };
        let mut text = self.wiki_page(&page);
        let offset = usize::try_from(offset).map_err(|_| "wikifs: bad offset".to_string())?;
        if offset > text.len() {
            text.resize(offset, 0);
        }
        if offset + data.len() > text.len() {
            text.resize(offset + data.len(), 0);
        }
        text[offset..offset + data.len()].copy_from_slice(data);
        self.wiki.commit(&page, text);
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("wikifs: no aux")?;
        Ok(self.stat_of(aux))
    }
}

impl WikiFs {
    fn wiki_page(&self, page: &str) -> Vec<u8> {
        self.wiki.latest(page).unwrap_or(&[]).to_vec()
    }
}
