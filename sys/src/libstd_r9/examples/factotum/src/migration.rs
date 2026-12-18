//! Dedicated v3 migration transport. The endpoint keeps all long-lived keys in Factotum.
use crate::proto::noise_ik_v2::{Profile, Resident};
use crypto::identity::login::Login;
use crypto::noise_ik::v2::{Salt, Secret};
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

const SERVICE: &str = "/mnt/mig/v3";
const DENIED: &str = "migration authentication refused";
const LIMIT: usize = 1_048_552;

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
    if snapshot.len() < 64 + 16 + 808 + 16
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
    ) -> Result<crate::proto::noise_ik_v2::DestinationGrant<'a>, String> {
        let grant = agent.grant_transfer(snapshot, live, self.peer)?;
        let n = u32::from_le_bytes(snapshot[44..48].try_into().unwrap()) as usize;
        let block = &snapshot[snapshot.len() - n..];
        let len = u32::from_le_bytes(block[12..16].try_into().unwrap()) as usize;
        if self.credential != Some(crypto::mac::blake3_hash(&block[128..128 + len])) {
            return Err(DENIED.into());
        }
        Ok(grant)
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

pub fn snapshot_login(snapshot: &[u8]) -> Result<Login, String> {
    if snapshot.len() < 64
        || snapshot.len() > LIMIT
        || &snapshot[..8] != b"R9PSNAP1"
        || snapshot[8..10] != 3u16.to_le_bytes()
    {
        return Err(DENIED.into());
    }
    let n = u32::from_le_bytes(snapshot[44..48].try_into().unwrap()) as usize;
    let start = snapshot.len().checked_sub(n).filter(|&n| n >= 64).ok_or(DENIED)?;
    let login =
        crypto::identity::login::ParsedLogin::decode(&snapshot[start..]).map_err(|_| DENIED)?;
    Ok(login.login)
}
