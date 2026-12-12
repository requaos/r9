//! vacfs — a vac tree served over 9P2000.
//!
//! The handler keeps only a [`BlockSource`] and the root score: a walk
//! reads the directory block, a file's read fetches its pointer block and
//! then its data blocks, and every qid is a fold of the block's score.  The
//! tree is read-only.

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

use crate::vac::{self, BlockSource, DirBlock, NodeKind, Score};

/// The handler.
pub struct VacFs {
    source: Box<dyn BlockSource>,
    root: Score,
}

/// What a fid keeps: where it is and, once read, a file's bytes.
#[derive(Clone)]
pub struct Aux {
    score: Score,
    kind: NodeKind,
    mode: u32,
    mtime: u64,
    length: u64,
    name: String,
    data: Option<Vec<u8>>,
}

impl VacFs {
    pub fn new(source: Box<dyn BlockSource>, root: Score) -> VacFs {
        VacFs { source, root }
    }

    fn node(&self, score: &Score) -> Result<DirBlock> {
        let block = self.source.get(score)?;
        DirBlock::decode(&block).map_err(|error| error.to_string())
    }

    fn file(&mut self, aux: &mut Aux) -> Result<Vec<u8>> {
        if aux.data.is_none() {
            let data = vac::read_file(self.source.as_ref(), &aux.score, aux.length)?;
            aux.data = Some(data);
        }
        Ok(aux.data.clone().unwrap_or_default())
    }

    fn aux_for(&self, node: &vac::NodeRef, name: &str) -> Aux {
        Aux {
            score: node.score,
            kind: node.kind,
            mode: node.mode,
            mtime: node.mtime,
            length: node.length,
            name: name.to_string(),
            data: None,
        }
    }

    fn qid(aux: &Aux) -> Qid {
        let path = u64::from_le_bytes(aux.score[..8].try_into().unwrap());
        Qid::new(
            if aux.kind == NodeKind::Dir { Qid::QTDIR } else { Qid::QTFILE },
            aux.mtime as u32,
            path,
        )
    }

    fn stat_of(aux: &Aux) -> Stat {
        Stat {
            qid: Self::qid(aux),
            mode: if aux.kind == NodeKind::Dir { aux.mode | DMDIR } else { aux.mode & !DMDIR },
            atime: aux.mtime as u32,
            mtime: aux.mtime as u32,
            length: if aux.kind == NodeKind::Dir { 0 } else { aux.length as i64 },
            name: aux.name.as_bytes().to_vec(),
            uid: b"vac".to_vec(),
            gid: b"vac".to_vec(),
            ..Stat::default()
        }
    }

    fn attach_node(&self, aname: &[u8]) -> Result<Aux> {
        let mut aux = Aux {
            score: self.root,
            kind: NodeKind::Dir,
            mode: 0o555,
            mtime: 0,
            length: 0,
            name: "/".into(),
            data: None,
        };
        let text = String::from_utf8_lossy(aname);
        for part in text.split('/').filter(|part| !part.is_empty() && *part != ".") {
            let dir = self.node(&aux.score)?;
            let child = dir
                .children
                .iter()
                .find(|child| child.name == part)
                .ok_or_else(|| format!("vacfs: no such file: {part}"))?;
            aux = self.aux_for(child, part);
        }
        Ok(aux)
    }
}

impl Handler for VacFs {
    type Aux = Aux;

    fn name(&self) -> &str {
        "vacfs"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
        let aux = self.attach_node(aname)?;
        let qid = Self::qid(&aux);
        fid.aux = Some(aux);
        Ok(qid)
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let aux = fid.aux.as_ref().ok_or("vacfs: no aux")?;
        if aux.kind != NodeKind::Dir {
            return Err("walk in non-directory".into());
        }
        let name = String::from_utf8_lossy(name).into_owned();
        let dir = self.node(&aux.score)?;
        let child = dir
            .children
            .iter()
            .find(|child| child.name == name)
            .ok_or_else(|| format!("vacfs: no such file: {name}"))?;
        let next = self.aux_for(child, &name);
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.as_ref().ok_or("vacfs: no aux")?;
        if mode & 3 != 0 {
            return Err("vacfs: read-only".into());
        }
        Ok((Self::qid(aux), 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.as_mut().ok_or("vacfs: no aux")?;
        let bytes = if aux.kind == NodeKind::Dir {
            let dir = self.node(&aux.score)?;
            let mut listing = Vec::new();
            for child in &dir.children {
                let child_aux = self.aux_for(child, &child.name);
                let stat = Self::stat_of(&child_aux);
                if let Some(encoded) = stat.to_vec() {
                    listing.extend_from_slice(&encoded);
                }
            }
            listing
        } else {
            self.file(aux)?
        };
        let offset = usize::try_from(offset).map_err(|_| "vacfs: bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, _fid: &mut Fid<Aux>, _offset: i64, _data: &[u8]) -> Result<u32> {
        Err("vacfs: read-only".into())
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("vacfs: no aux")?;
        Ok(Self::stat_of(aux))
    }
}
