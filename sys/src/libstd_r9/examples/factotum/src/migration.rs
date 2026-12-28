//! Canonical identity-bearing migration transport. The endpoint keeps all long-lived keys in Factotum.
use crate::proto::noise_ik::{DestinationGrant, Profile, Resident};
use crypto::identity::login::{HEADER as LOGIN_HEADER, Login, MAX_BYTES as MAX_LOGIN_BYTES, ParsedLogin};
use crypto::noise_ik::{Salt, Secret};
use meshsession::{
    Role, SealedStream,
    segmented::{Body, Exchange, Kind},
};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Child;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const SERVICE: &str = "/mnt/mig";
const DENIED: &str = "migration authentication refused";
const LIMIT: usize = 1_048_552;
const PSNAP_MAGIC: &[u8; 8] = b"R9PSNAP\0";
const PSNAP_HEADER: usize = 64;
const MIN_IDENTITY: usize = LOGIN_HEADER;
const MAX_IDENTITY: usize = MAX_LOGIN_BYTES;

pub const IMAGE: &str = "/bin/migsum";

pub fn image_digest() -> Result<[u8; 32], String> {
    fs::read(IMAGE).map(|bytes| crypto::mac::blake3_hash(&bytes)).map_err(|e| e.to_string())
}

pub struct Job(pub Child);

impl Job {
    fn ctl(&self, op: &[u8]) -> Result<(), String> {
        fs::OpenOptions::new()
            .write(true)
            .open(format!("#p/{}/ctl", self.0.id()))
            .and_then(|mut f| f.write_all(op))
            .map_err(|e| format!("job control: {e}"))
    }

    pub fn snapshot(&self) -> Result<Vec<u8>, String> {
        self.ctl(b"freeze")?;
        let path = format!("#p/{}/snap", self.0.id());
        let mut file = fs::File::open(path).map_err(|e| format!("job snapshot: {e}"))?;
        let mut out = vec![0; LIMIT];
        let n = file.read(&mut out).map_err(|e| format!("snapshot: {e}"))?;
        out.truncate(n);
        snapshot_login(&out)?;
        Ok(out)
    }

    pub fn thaw(&self) -> Result<(), String> {
        self.ctl(b"thaw")
    }

    pub fn stop(mut self) -> Result<(), String> {
        self.ctl(b"kill")?;
        let _ = self.thaw();
        self.0.wait().map_err(|e| e.to_string())?;
        Ok(())
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.ctl(b"kill");
            let _ = self.thaw();
            let _ = self.0.wait();
        }
    }
}

pub fn progress(snapshot: &[u8], origin: u64) -> Result<u64, String> {
    snapshot_parts(snapshot)?;
    if snapshot.len() < PSNAP_HEADER + 16 + 808 + 16
        || snapshot[10..12] != [2, 0]
        || snapshot[20..22] != [1, 0]
        || snapshot[64..68] != [0; 4]
        || snapshot[68..72] != 808u32.to_le_bytes()
        || snapshot[72..76] != 16u32.to_le_bytes()
    {
        return Err("unsupported process image".into());
    }
    let reg = |index: usize| {
        u64::from_le_bytes(snapshot[80 + index * 8..88 + index * 8].try_into().unwrap())
    };
    let count = reg(19);
    let pc = reg(32);
    if !matches!(pc, 0x10010 | 0x10014 | 0x10018 | 0x1001c) || count == 0 {
        return Err(format!("not at checksum loop: {pc:#x} count={count}"));
    }
    let delta = reg(22).wrapping_add(u64::from(matches!(pc, 0x10014 | 0x10018)));
    if reg(21) != origin || count.checked_sub(origin) != Some(delta) {
        return Err("continuation lost its source position".into());
    }
    let n = u128::from(count - u64::from(pc == 0x10014));
    if reg(20) != (n * (n + 1) / 2) as u64 {
        return Err("checksum checkpoint mismatch".into());
    }
    Ok(count)
}

pub struct Link {
    io: SealedStream<TcpStream, TcpStream>,
    peer: [u8; 32],
    credential: Option<[u8; 32]>,
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| DENIED)?;
    if bytes == [0; N] {
        return Err(DENIED.into());
    }
    Ok(bytes)
}

impl Link {
    pub fn open(mut tcp: TcpStream, agent: &Resident, role: Role) -> Result<Self, String> {
        if !agent.is_migration() {
            return Err(DENIED.into());
        }
        let stop = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(30);
        let exchange = Exchange::new(&mut tcp, deadline, &stop);
        let eph = Secret::new(random()?);
        let mut credential = None;
        let (outcome, transcript) = match role {
            Role::Client => {
                let client = agent.client().ok_or(DENIED)?;
                let (pending, msg) = client
                    .start(agent.now_unix(), eph, Salt::new(random()?))
                    .map_err(|_| DENIED)?;
                let first = Body::new(Kind::Msg1, msg.to_vec())?;
                let (reply, transcript) = exchange.raw_client(SERVICE, "migration", &first)?;
                (pending.finish(&client, agent.now_unix(), &reply).map_err(|_| DENIED)?, transcript)
            }
            Role::Server => exchange.raw_server(|service, user, msg| {
                if service != SERVICE || user != "migration" {
                    return Err(DENIED.into());
                }
                let server = agent.server().ok_or(DENIED)?;
                let (reply, accepted) = server
                    .respond(agent.now_unix(), eph, Secret::new(random()?), msg, |r| {
                        agent.authorize(r)
                    })
                    .map_err(|_| DENIED)?;
                credential = Some(crypto::mac::blake3_hash(accepted.peer_credential()));
                Ok((Body::new(Kind::Msg2, reply.to_vec())?, accepted.outcome))
            })?,
        };
        let io = SealedStream::new(
            role,
            &outcome.session_secret,
            &transcript,
            8192,
            tcp.try_clone().map_err(|e| e.to_string())?,
            tcp,
        );
        Ok(Self { io, peer: outcome.peer_static_pub, credential })
    }

    pub fn authorize<'a>(
        &self,
        agent: &'a Resident,
        snapshot: &[u8],
        live: Login,
    ) -> Result<DestinationGrant<'a>, String> {
        let (login, block) = snapshot_parts(snapshot)?;
        if login != live {
            return Err(DENIED.into());
        }
        let n = u32::from_le_bytes(block[12..16].try_into().unwrap()) as usize;
        let credential = block
            .get(LOGIN_HEADER..LOGIN_HEADER.checked_add(n).ok_or(DENIED)?)
            .ok_or(DENIED)?;
        if self.credential != Some(crypto::mac::blake3_hash(credential)) {
            return Err(DENIED.into());
        }
        agent.grant_transfer(snapshot, live, self.peer)
    }

    pub fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() || bytes.len() > LIMIT {
            return Err("invalid migration size".into());
        }
        let writer = &mut self.io.writer;
        writer
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .and_then(|_| writer.write_all(bytes))
            .and_then(|_| writer.flush())
            .map_err(|e| e.to_string())
    }

    pub fn receive(&mut self, limit: usize) -> Result<Vec<u8>, String> {
        let reader = &mut self.io.reader;
        let mut size = [0; 4];
        reader.read_exact(&mut size).map_err(|e| e.to_string())?;
        let size = u32::from_le_bytes(size) as usize;
        if size == 0 || size > limit.min(LIMIT) {
            return Err("invalid migration message".into());
        }
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    pub fn expect(&mut self, expected: &[u8]) -> Result<(), String> {
        if self.receive(expected.len())? != expected {
            return Err("invalid migration transition".into());
        }
        Ok(())
    }
}

fn snapshot_parts(snapshot: &[u8]) -> Result<(Login, &[u8]), String> {
    if snapshot.len() < PSNAP_HEADER || snapshot.len() > LIMIT || &snapshot[..8] != PSNAP_MAGIC {
        return Err(DENIED.into());
    }
    if snapshot[8..10] != [0, 0]
        || snapshot[22..28] != [0; 6]
        || snapshot[48..64] != [0; 16]
    {
        return Err(DENIED.into());
    }
    let word = |at: usize| u32::from_le_bytes(snapshot[at..at + 4].try_into().unwrap());
    let identity_len = word(44) as usize;
    if !(MIN_IDENTITY..=MAX_IDENTITY).contains(&identity_len)
        || word(16) == 0
        || word(12) & !3 != 0
        || !matches!(u16::from_le_bytes(snapshot[10..12].try_into().unwrap()), 1 | 2)
        || !(1..=256).contains(&u16::from_le_bytes(snapshot[20..22].try_into().unwrap()))
        || word(28) % 8 != 0
        || word(32) % 8 != 0
        || word(36) > 4096
        || word(40) > 8192
    {
        return Err(DENIED.into());
    }
    let data_end = PSNAP_HEADER
        .checked_add(word(28) as usize)
        .and_then(|n| n.checked_add(64usize.checked_mul(word(36) as usize)?))
        .and_then(|n| n.checked_add(word(32) as usize))
        .ok_or(DENIED)?;
    if data_end.checked_add(identity_len) != Some(snapshot.len()) {
        return Err(DENIED.into());
    }
    let block = &snapshot[data_end..];
    let parsed = ParsedLogin::decode(block).map_err(|_| DENIED)?;
    parsed.login.validate().map_err(|_| DENIED)?;
    Ok((parsed.login, block))
}

pub fn snapshot_login(snapshot: &[u8]) -> Result<Login, String> {
    snapshot_parts(snapshot).map(|(login, _)| login)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(magic: &[u8; 8], version: u16, identity_len: u32) -> Vec<u8> {
        let mut out = vec![0u8; PSNAP_HEADER];
        out[..8].copy_from_slice(magic);
        out[8..10].copy_from_slice(&version.to_le_bytes());
        out[10..12].copy_from_slice(&2u16.to_le_bytes());
        out[16..20].copy_from_slice(&7u32.to_le_bytes());
        out[20..22].copy_from_slice(&1u16.to_le_bytes());
        out[28..32].copy_from_slice(&24u32.to_le_bytes());
        out[44..48].copy_from_slice(&identity_len.to_le_bytes());
        out
    }

    fn with_identity(magic: &[u8; 8], version: u16, block: &[u8]) -> Vec<u8> {
        let mut out = header(magic, version, block.len() as u32);
        out.extend_from_slice(&[0u8; 24]);
        out.extend_from_slice(block);
        out
    }

    #[test]
    fn rejects_old_snapshot_and_login_blocks() {
        let block = vec![0u8; MIN_IDENTITY];
        for version in [1u16, 2, 3] {
            let old = with_identity(b"R9PSNAP1", version, &block);
            assert!(snapshot_login(&old).is_err());
        }
        let valid = with_identity(PSNAP_MAGIC, 0, &block);
        assert_eq!(&valid[8..10], &[0, 0]);
        let mut version = valid.clone();
        version[8..10].copy_from_slice(&3u16.to_le_bytes());
        assert!(snapshot_login(&version).is_err());
        let mut old_login = valid.clone();
        old_login[PSNAP_HEADER + 24..PSNAP_HEADER + 32].copy_from_slice(b"R9LOGIN3");
        assert!(snapshot_login(&old_login).is_err());
        let mut zero = valid.clone();
        zero[44..48].copy_from_slice(&0u32.to_le_bytes());
        assert!(snapshot_login(&zero).is_err());
        let mut reserved = valid.clone();
        reserved[48] = 1;
        assert!(snapshot_login(&reserved).is_err());
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(snapshot_login(&trailing).is_err());
        assert!(progress(&valid, 0).is_err());
    }
}
