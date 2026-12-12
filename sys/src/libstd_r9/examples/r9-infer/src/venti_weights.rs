//! Content-addressed model weights in Venti.
//!
//! A GGUF layer tensor is split into [`WEIGHT_BLOCK`]-bounded blocks, each
//! stored in a [`BlockStore`] and named by its BLAKE3 score.  The
//! [`WeightManifest`] is the deterministic index: shard digests, per-tensor
//! block lists and a BLAKE3 tag over the whole record.  Identical tensors
//! produce identical scores, so two model shards that repeat a layer share
//! its blocks; a score that does not match the bytes it names fails closed.

use std::collections::BTreeMap;
use std::fmt;

use crypto::mac::{Blake3, blake3_hash};
use ds::tpht::store::TphtStore;
use venti::blockdev::BlockDevice;
use venti::index::WORDS;
use venti::store::VentiStore;
use venti::tag::BlockType;

use crate::gguf::{GgufError, GgufFile, TensorKind};

/// The largest block a tensor is split into: one Venti super-block.
pub const WEIGHT_BLOCK: usize = 65_536;
/// The manifest's magic: `R9WMAN1`.
pub const MANIFEST_MAGIC: [u8; 8] = *b"R9WMAN1\0";
/// The manifest's format version.
pub const MANIFEST_VERSION: u32 = 1;
/// The 9P qid bit that marks a Venti-backed weight as immutable: its score
/// is its name, so a reader never revalidates the bytes it caches.
pub const QTIMMUTABLE: u8 = 0x20;

/// A block's content address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Score(pub [u8; 32]);

impl Score {
    /// The score of `bytes`.
    pub fn of(bytes: &[u8]) -> Score {
        Score(blake3_hash(bytes))
    }

    /// The score as lowercase hex.
    pub fn hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}

/// One block of one tensor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockRef {
    /// The block's content address.
    pub score: Score,
    /// The block's byte length.
    pub len: u32,
}

/// One tensor's row in a weight manifest.
#[derive(Clone, Debug, PartialEq)]
pub struct TensorEntry {
    /// The shard the tensor came from.
    pub shard: u32,
    /// The transformer layer, when the tensor is a `blk.N.` tensor.
    pub layer: Option<u32>,
    /// The GGUF tensor name.
    pub name: String,
    /// The stored element format.
    pub kind: TensorKind,
    /// The tensor's dimensions.
    pub dims: Vec<u64>,
    /// The tensor's element count.
    pub element_count: u64,
    /// The tensor's stored byte length.
    pub byte_size: u64,
    /// The blocks, in tensor order.
    pub blocks: Vec<BlockRef>,
}

/// One ingested model shard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShardInfo {
    /// The shard's index in ingestion order.
    pub index: u32,
    /// The BLAKE3 digest of the shard's tensor table and block scores.
    pub digest: Score,
    /// How many tensors the shard holds.
    pub tensors: u32,
    /// How many tensor bytes the shard references.
    pub bytes: u64,
}

/// Every refusal the weight store reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeightError {
    /// The GGUF reader refused the file.
    Gguf(GgufError),
    /// The block store refused an operation.
    Store(String),
    /// A block's bytes do not hash to the score that names them.
    Corruption(Score),
    /// The manifest is malformed.
    Manifest(&'static str),
    /// A length overflows.
    Overflow,
    /// No shard has been ingested.
    Empty,
}

impl fmt::Display for WeightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WeightError::Gguf(error) => write!(f, "weights: {error}"),
            WeightError::Store(why) => write!(f, "weights: store: {why}"),
            WeightError::Corruption(score) => {
                write!(f, "weights: block {} does not match its score", score.hex())
            }
            WeightError::Manifest(why) => write!(f, "weights: manifest: {why}"),
            WeightError::Overflow => f.write_str("weights: length overflow"),
            WeightError::Empty => f.write_str("weights: no shard was ingested"),
        }
    }
}

impl std::error::Error for WeightError {}

impl From<GgufError> for WeightError {
    fn from(error: GgufError) -> WeightError {
        WeightError::Gguf(error)
    }
}

/// The content-addressed store the manifest is written through.
pub trait BlockStore {
    /// Store a block, returning its score and whether the bytes were
    /// already present.
    fn put_block(&mut self, bytes: &[u8]) -> Result<(Score, bool), WeightError>;
    /// Read the block a score names.
    fn get_block(&self, score: &Score) -> Result<Vec<u8>, WeightError>;
}

/// An in-memory block store: the tests' view of the CAS contract.
#[derive(Default)]
pub struct MemBlockStore {
    blocks: BTreeMap<Score, Vec<u8>>,
    puts: u64,
}

impl MemBlockStore {
    /// An empty store.
    pub fn new() -> MemBlockStore {
        MemBlockStore::default()
    }

    /// How many put calls have been made.
    pub fn puts(&self) -> u64 {
        self.puts
    }

    /// How many distinct blocks are stored.
    pub fn blocks(&self) -> usize {
        self.blocks.len()
    }

    /// Corrupt one stored block, keeping its score.
    pub fn corrupt(&mut self, score: &Score) -> bool {
        match self.blocks.get_mut(score) {
            Some(bytes) if !bytes.is_empty() => {
                bytes[0] ^= 0xff;
                true
            }
            _ => false,
        }
    }
}

impl BlockStore for MemBlockStore {
    fn put_block(&mut self, bytes: &[u8]) -> Result<(Score, bool), WeightError> {
        if bytes.is_empty() || bytes.len() > WEIGHT_BLOCK {
            return Err(WeightError::Manifest("block length is out of range"));
        }
        self.puts += 1;
        let score = Score::of(bytes);
        let fresh = match self.blocks.get(&score) {
            Some(stored) => {
                if stored.as_slice() != bytes {
                    return Err(WeightError::Corruption(score));
                }
                false
            }
            None => {
                self.blocks.insert(score, bytes.to_vec());
                true
            }
        };
        Ok((score, fresh))
    }

    fn get_block(&self, score: &Score) -> Result<Vec<u8>, WeightError> {
        let bytes = self.blocks.get(score).ok_or(WeightError::Store("block is absent".into()))?;
        if Score::of(bytes) != *score {
            return Err(WeightError::Corruption(*score));
        }
        Ok(bytes.clone())
    }
}

impl<D: BlockDevice, S: TphtStore<WORDS>> BlockStore for VentiStore<D, S> {
    fn put_block(&mut self, bytes: &[u8]) -> Result<(Score, bool), WeightError> {
        let outcome = self
            .put(BlockType::Data, bytes)
            .map_err(|error| WeightError::Store(format!("{error:?}")))?;
        Ok((Score(outcome.score), !outcome.already_present))
    }

    fn get_block(&self, score: &Score) -> Result<Vec<u8>, WeightError> {
        self.get(&score.0).map_err(|error| WeightError::Store(format!("{error:?}")))
    }
}

/// A deterministic weight manifest.
#[derive(Clone, Debug)]
pub struct WeightManifest {
    shards: Vec<ShardInfo>,
    entries: Vec<TensorEntry>,
    unique_blocks: usize,
    digest: Score,
}

impl WeightManifest {
    /// The shards in ingestion order.
    pub fn shards(&self) -> &[ShardInfo] {
        &self.shards
    }
    /// The tensor rows, sorted by shard, layer and name.
    pub fn entries(&self) -> &[TensorEntry] {
        &self.entries
    }

    /// The BLAKE3 tag over the manifest's bytes.
    pub fn digest(&self) -> Score {
        self.digest
    }

    /// The qid bit a server exports these blocks under.
    pub const fn qid_type(&self) -> u8 {
        QTIMMUTABLE
    }

    /// How many distinct blocks the manifest references.
    pub fn unique_blocks(&self) -> usize {
        self.unique_blocks
    }

    /// Sum of every referenced block's length, duplicates included.
    pub fn referenced_bytes(&self) -> u64 {
        self.entries.iter().map(|entry| entry.byte_size).sum()
    }

    /// The distinct bytes the store must hold.
    pub fn unique_bytes(&self) -> u64 {
        let mut seen = BTreeMap::new();
        for entry in &self.entries {
            for block in &entry.blocks {
                seen.entry(block.score).or_insert(block.len);
            }
        }
        seen.values().map(|len| u64::from(*len)).sum()
    }

    /// One tensor's row.
    pub fn tensor(&self, shard: u32, name: &str) -> Option<&TensorEntry> {
        self.entries.iter().find(|entry| entry.shard == shard && entry.name == name)
    }

    /// Reassemble one tensor from its blocks, checking every score.
    pub fn load_tensor(
        &self,
        store: &dyn BlockStore,
        shard: u32,
        name: &str,
    ) -> Result<Vec<u8>, WeightError> {
        let entry = self
            .tensor(shard, name)
            .ok_or(WeightError::Manifest("no such tensor in the manifest"))?;
        let capacity = usize::try_from(entry.byte_size).map_err(|_| WeightError::Overflow)?;
        let mut out = Vec::with_capacity(capacity);
        for block in &entry.blocks {
            let bytes = store.get_block(&block.score)?;
            if bytes.len() != block.len as usize {
                return Err(WeightError::Corruption(block.score));
            }
            if Score::of(&bytes) != block.score {
                return Err(WeightError::Corruption(block.score));
            }
            out.extend_from_slice(&bytes);
        }
        if out.len() != capacity {
            return Err(WeightError::Manifest("tensor reassembly has the wrong length"));
        }
        Ok(out)
    }

    /// Check every block the manifest names.
    pub fn verify(&self, store: &dyn BlockStore) -> Result<(), WeightError> {
        let mut checked = BTreeMap::new();
        for entry in &self.entries {
            for block in &entry.blocks {
                if checked.insert(block.score, block.len).is_some() {
                    continue;
                }
                let bytes = store.get_block(&block.score)?;
                if bytes.len() != block.len as usize || Score::of(&bytes) != block.score {
                    return Err(WeightError::Corruption(block.score));
                }
            }
        }
        Ok(())
    }

    /// The canonical bytes: the body and its BLAKE3 tag.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&MANIFEST_MAGIC);
        body.extend_from_slice(&MANIFEST_VERSION.to_le_bytes());
        body.extend_from_slice(&(self.shards.len() as u32).to_le_bytes());
        for shard in &self.shards {
            body.extend_from_slice(&shard.index.to_le_bytes());
            body.extend_from_slice(&shard.digest.0);
            body.extend_from_slice(&shard.tensors.to_le_bytes());
            body.extend_from_slice(&shard.bytes.to_le_bytes());
        }
        body.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for entry in &self.entries {
            body.extend_from_slice(&(entry.name.len() as u32).to_le_bytes());
            body.extend_from_slice(entry.name.as_bytes());
            body.extend_from_slice(&entry.shard.to_le_bytes());
            body.extend_from_slice(&entry.layer.map_or(-1i32, |layer| layer as i32).to_le_bytes());
            body.extend_from_slice(&entry.kind.type_id().to_le_bytes());
            body.extend_from_slice(&(entry.dims.len() as u32).to_le_bytes());
            for dim in &entry.dims {
                body.extend_from_slice(&dim.to_le_bytes());
            }
            body.extend_from_slice(&entry.element_count.to_le_bytes());
            body.extend_from_slice(&entry.byte_size.to_le_bytes());
            body.extend_from_slice(&(entry.blocks.len() as u32).to_le_bytes());
            for block in &entry.blocks {
                body.extend_from_slice(&block.score.0);
                body.extend_from_slice(&block.len.to_le_bytes());
            }
        }
        let tag = blake3_hash(&body);
        body.extend_from_slice(&tag);
        body
    }

    /// Parse a manifest and verify its tag.
    pub fn decode_bytes(bytes: &[u8]) -> Result<WeightManifest, WeightError> {
        let mut reader = ManifestReader { bytes, pos: 0 };
        if reader.take(MANIFEST_MAGIC_LEN)? != MANIFEST_MAGIC {
            return Err(WeightError::Manifest("bad magic"));
        }
        let version = reader.u32()?;
        if version != MANIFEST_VERSION {
            return Err(WeightError::Manifest("unsupported version"));
        }
        let shard_count = reader.u32()? as usize;
        if shard_count > reader.remaining() / 48 {
            return Err(WeightError::Manifest("shard count is out of bounds"));
        }
        let mut shards = Vec::with_capacity(shard_count);
        for index in 0..shard_count {
            let declared = reader.u32()?;
            if declared != index as u32 {
                return Err(WeightError::Manifest("shard indices are not canonical"));
            }
            shards.push(ShardInfo {
                index: declared,
                digest: Score(reader.score()?),
                tensors: reader.u32()?,
                bytes: reader.u64()?,
            });
        }
        let entry_count = reader.u32()? as usize;
        if entry_count > reader.remaining() / 37 {
            return Err(WeightError::Manifest("tensor count is out of bounds"));
        }
        let mut entries = Vec::with_capacity(entry_count);
        for _ in 0..entry_count {
            let name_len = reader.u32()? as usize;
            let name = std::str::from_utf8(reader.take(name_len)?)
                .map_err(|_| WeightError::Manifest("tensor name is not UTF-8"))?
                .to_owned();
            let shard = reader.u32()?;
            let layer = match reader.i32()? {
                -1 => None,
                layer if layer >= 0 => Some(layer as u32),
                _ => return Err(WeightError::Manifest("layer is not canonical")),
            };
            let kind_id = reader.u32()?;
            let kind = TensorKind::from_type_id(kind_id)
                .ok_or(WeightError::Manifest("unknown tensor kind"))?;
            let dim_count = reader.u32()? as usize;
            if dim_count == 0 || dim_count > 4 {
                return Err(WeightError::Manifest("tensor has an impossible dimension count"));
            }
            let mut dims = Vec::with_capacity(dim_count);
            for _ in 0..dim_count {
                dims.push(reader.u64()?);
            }
            let element_count = reader.u64()?;
            let byte_size = reader.u64()?;
            let block_count = reader.u32()? as usize;
            if block_count > reader.remaining() / 36 {
                return Err(WeightError::Manifest("block count is out of bounds"));
            }
            let mut blocks = Vec::with_capacity(block_count);
            for _ in 0..block_count {
                blocks.push(BlockRef { score: Score(reader.score()?), len: reader.u32()? });
            }
            entries.push(TensorEntry {
                shard,
                layer,
                name,
                kind,
                dims,
                element_count,
                byte_size,
                blocks,
            });
        }
        let body_len = reader.pos;
        let tag = reader.score()?;
        if reader.pos != bytes.len() {
            return Err(WeightError::Manifest("trailing bytes"));
        }
        if blake3_hash(&bytes[..body_len]) != tag {
            return Err(WeightError::Manifest("manifest tag does not match its body"));
        }
        if !entries.windows(2).all(|pair| order_key(&pair[0]) <= order_key(&pair[1])) {
            return Err(WeightError::Manifest("tensor rows are not canonical"));
        }
        if entries.iter().any(|entry| entry.shard as usize >= shards.len()) {
            return Err(WeightError::Manifest("tensor names an absent shard"));
        }
        let unique_blocks = entries
            .iter()
            .flat_map(|entry| entry.blocks.iter().map(|block| (block.score, ())))
            .collect::<BTreeMap<_, ()>>()
            .len();
        Ok(WeightManifest { shards, entries, unique_blocks, digest: Score(tag) })
    }
}

const MANIFEST_MAGIC_LEN: usize = 8;

fn order_key(entry: &TensorEntry) -> (u32, i64, &str) {
    (entry.shard, entry.layer.map_or(-1, i64::from), entry.name.as_str())
}

/// Builds a manifest by ingesting one shard at a time.
#[derive(Default)]
pub struct WeightIngest {
    shards: Vec<ShardInfo>,
    entries: Vec<TensorEntry>,
    unique: BTreeMap<Score, u32>,
    references: u64,
}

impl WeightIngest {
    /// A fresh ingest.
    pub fn new() -> WeightIngest {
        WeightIngest::default()
    }

    /// Ingest every tensor of one GGUF shard, returning its index.
    pub fn ingest_shard<S: BlockStore>(
        &mut self,
        store: &mut S,
        file: &GgufFile,
    ) -> Result<u32, WeightError> {
        let shard = u32::try_from(self.shards.len()).map_err(|_| WeightError::Overflow)?;
        let mut tensors = file.tensors().to_vec();
        tensors.sort_by(|left, right| left.name.cmp(&right.name));
        let mut digest = Blake3::new();
        digest.update(&shard.to_le_bytes());
        let mut shard_bytes = 0u64;
        for tensor in &tensors {
            let bytes = file.tensor_data(tensor)?;
            shard_bytes =
                shard_bytes.checked_add(bytes.len() as u64).ok_or(WeightError::Overflow)?;
            let mut blocks = Vec::new();
            if bytes.is_empty() {
                // An empty tensor has no block to name.
            } else {
                for chunk in bytes.chunks(WEIGHT_BLOCK) {
                    let (score, _fresh) = store.put_block(chunk)?;
                    self.references += 1;
                    self.unique.entry(score).or_insert(chunk.len() as u32);
                    blocks.push(BlockRef { score, len: chunk.len() as u32 });
                }
            }
            let element_count = tensor.elements().ok_or(WeightError::Overflow)?;
            digest.update(&(tensor.name.len() as u32).to_le_bytes());
            digest.update(tensor.name.as_bytes());
            digest.update(&tensor.kind.type_id().to_le_bytes());
            for dim in &tensor.dims {
                digest.update(&dim.to_le_bytes());
            }
            for block in &blocks {
                digest.update(&block.score.0);
            }
            self.entries.push(TensorEntry {
                shard,
                layer: layer_of(&tensor.name),
                name: tensor.name.clone(),
                kind: tensor.kind,
                dims: tensor.dims.clone(),
                element_count,
                byte_size: bytes.len() as u64,
                blocks,
            });
        }
        self.shards.push(ShardInfo {
            index: shard,
            digest: Score(digest.finalize()),
            tensors: tensors.len() as u32,
            bytes: shard_bytes,
        });
        Ok(shard)
    }

    /// How many distinct blocks have been referenced.
    pub fn unique_blocks(&self) -> usize {
        self.unique.len()
    }

    /// How many block references have been made.
    pub fn references(&self) -> u64 {
        self.references
    }

    /// The finished, canonically ordered manifest.
    pub fn finish(mut self) -> Result<WeightManifest, WeightError> {
        if self.shards.is_empty() {
            return Err(WeightError::Empty);
        }
        self.entries.sort_by(|left, right| order_key(left).cmp(&order_key(right)));
        let unique_blocks = self.unique.len();
        let manifest = WeightManifest {
            shards: self.shards,
            entries: self.entries,
            unique_blocks,
            digest: Score([0u8; 32]),
        };
        let bytes = manifest.encode();
        let tag: [u8; 32] =
            bytes[bytes.len() - 32..].try_into().map_err(|_| WeightError::Overflow)?;
        Ok(WeightManifest {
            shards: manifest.shards,
            entries: manifest.entries,
            unique_blocks,
            digest: Score(tag),
        })
    }
}

fn layer_of(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("blk.")?;
    let (layer, _) = rest.split_once('.')?;
    layer.parse().ok()
}

struct ManifestReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ManifestReader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], WeightError> {
        let end = self.pos.checked_add(len).ok_or(WeightError::Overflow)?;
        let slice = self.bytes.get(self.pos..end).ok_or(WeightError::Manifest("truncated"))?;
        self.pos = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, WeightError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i32(&mut self) -> Result<i32, WeightError> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64, WeightError> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn score(&mut self) -> Result<[u8; 32], WeightError> {
        let bytes = self.take(32)?;
        let mut score = [0u8; 32];
        score.copy_from_slice(bytes);
        Ok(score)
    }
}
