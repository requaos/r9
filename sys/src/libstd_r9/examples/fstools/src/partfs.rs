//! partfs — a synthetic 9P device exposing partitions of a backing image.
//!
//! The root holds a read-only `ctl` and one directory per partition.  A
//! partition directory holds `data`, a file of the partition's bytes:
//! reads and writes are bounded by its start and end, so a write past the
//! end is refused rather than reaching the next partition.

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

use crate::prep::{Part, Table};

/// The handler.
pub struct PartFs {
    backing: Vec<u8>,
    sector: usize,
    parts: Vec<Part>,
}

#[derive(Clone, Debug)]
pub enum Aux {
    Root,
    Ctl,
    PartDir(usize),
    Data(usize),
}

impl PartFs {
    pub fn new(backing: Vec<u8>, sector: usize, table: &Table) -> PartFs {
        PartFs { backing, sector, parts: table.parts.clone() }
    }

    pub fn backing(&self) -> &[u8] {
        &self.backing
    }

    fn ctl(&self) -> String {
        let mut text = String::new();
        for part in &self.parts {
            text.push_str(&format!("part {} {} {}\n", part.name, part.start, part.end));
        }
        text
    }

    fn qid(aux: &Aux) -> Qid {
        match aux {
            Aux::Root => Qid::new(Qid::QTDIR, 0, 1),
            Aux::Ctl => Qid::new(Qid::QTFILE, 0, 2),
            Aux::PartDir(i) => Qid::new(Qid::QTDIR, 0, 10 + 2 * *i as u64),
            Aux::Data(i) => Qid::new(Qid::QTFILE, 0, 11 + 2 * *i as u64),
        }
    }

    fn stat_of(aux: &Aux, part: Option<&Part>) -> Stat {
        let name = match aux {
            Aux::Root => "/",
            Aux::Ctl => "ctl",
            Aux::PartDir(_) => part.map(|p| p.name.as_str()).unwrap_or("part"),
            Aux::Data(_) => "data",
        };
        let dir = matches!(aux, Aux::Root | Aux::PartDir(_));
        Stat {
            qid: Self::qid(aux),
            mode: if dir { 0o755 | DMDIR } else { 0o660 },
            length: if dir {
                0
            } else if matches!(aux, Aux::Data(_)) {
                part.map(|p| (p.sectors() * 512) as i64).unwrap_or(0)
            } else {
                0
            },
            name: name.as_bytes().to_vec(),
            uid: b"partfs".to_vec(),
            gid: b"partfs".to_vec(),
            ..Stat::default()
        }
    }

    fn part(&self, aux: &Aux) -> Option<&Part> {
        match aux {
            Aux::PartDir(i) | Aux::Data(i) => self.parts.get(*i),
            _ => None,
        }
    }

    fn dir_bytes(&self, aux: &Aux) -> Vec<u8> {
        let mut out = Vec::new();
        match aux {
            Aux::Root => {
                out.extend_from_slice(&Self::stat_of(&Aux::Ctl, None).to_vec().unwrap_or_default());
                for i in 0..self.parts.len() {
                    let part = &self.parts[i];
                    out.extend_from_slice(
                        &Self::stat_of(&Aux::PartDir(i), Some(part)).to_vec().unwrap_or_default(),
                    );
                }
            }
            Aux::PartDir(i) => {
                let part = &self.parts[*i];
                out.extend_from_slice(
                    &Self::stat_of(&Aux::Data(*i), Some(part)).to_vec().unwrap_or_default(),
                );
            }
            _ => {}
        }
        out
    }

    fn find(&self, current: &Aux, name: &str) -> Option<Aux> {
        match current {
            Aux::Root => {
                if name == "ctl" {
                    return Some(Aux::Ctl);
                }
                self.parts.iter().position(|part| part.name == name).map(Aux::PartDir)
            }
            Aux::PartDir(i) => (name == "data").then_some(Aux::Data(*i)),
            _ => None,
        }
    }
}

impl Handler for PartFs {
    type Aux = Aux;

    fn name(&self) -> &str {
        "partfs"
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
        let current = fid.aux.clone().ok_or("partfs: no aux")?;
        let name = String::from_utf8_lossy(name);
        let next = self.find(&current, &name).ok_or_else(|| format!("partfs: no such name {name}"))?;
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("partfs: no aux")?;
        if matches!(aux, Aux::Root | Aux::PartDir(_)) && mode & 3 != 0 {
            return Err("partfs: is a directory".into());
        }
        Ok((Self::qid(&aux), 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.clone().ok_or("partfs: no aux")?;
        let bytes = match &aux {
            Aux::Ctl => self.ctl().into_bytes(),
            Aux::Root | Aux::PartDir(_) => self.dir_bytes(&aux),
            Aux::Data(i) => {
                let part = &self.parts[*i];
                let start = part.start as usize * self.sector;
                let end = part.end as usize * self.sector;
                self.backing.get(start..end).unwrap_or(&[]).to_vec()
            }
        };
        let offset = usize::try_from(offset).map_err(|_| "partfs: bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        let aux = fid.aux.clone().ok_or("partfs: no aux")?;
        let Aux::Data(i) = aux else {
            return Err("partfs: read-only file".into());
        };
        let part = &self.parts[i];
        let start = part.start as usize * self.sector;
        let end = part.end as usize * self.sector;
        let offset = usize::try_from(offset).map_err(|_| "partfs: bad offset".to_string())?;
        let target = start
            .checked_add(offset)
            .ok_or("partfs: offset overflow")?;
        if target + data.len() > end {
            return Err("partfs: write outside the partition".into());
        }
        self.backing[target..target + data.len()].copy_from_slice(data);
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("partfs: no aux")?;
        let part = self.part(aux).cloned();
        Ok(Self::stat_of(aux, part.as_ref()))
    }
}
