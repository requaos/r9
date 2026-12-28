#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use factotum::env::Env;
use factotum::fs::{FactotumConfig, FactotumFs};
use factotum::rpc::{FsState, read_key_list};
use factotum::wire::{TICKETLEN, TICKREQLEN};
use meshsetup::{CpusrvControl, CpusrvSpec, Ctl, RandomSource};

static NEXT: AtomicU64 = AtomicU64::new(1);

pub struct TempRoot(pub PathBuf);

impl TempRoot {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "r9-meshsetup-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct FixedRandom {
    state: u64,
    pub calls: u64,
}

impl FixedRandom {
    pub fn new(seed: u64) -> Self {
        Self { state: if seed == 0 { 0x9e3779b97f4a7c15 } else { seed }, calls: 0 }
    }
}

impl RandomSource for FixedRandom {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), String> {
        self.calls += 1;
        for byte in out {
            let mut x = self.state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.state = x;
            *byte = (x >> 24) as u8;
        }
        Ok(())
    }
}

pub struct PanicRandom;

impl RandomSource for PanicRandom {
    fn fill(&mut self, _out: &mut [u8]) -> Result<(), String> {
        panic!("randomness must not be requested for idempotent/existing state");
    }
}

pub struct TestEnv {
    rng: u32,
    pub files: BTreeMap<String, Vec<u8>>,
    pub now: u64,
}

impl TestEnv {
    pub fn new(now: u64) -> Self {
        Self { rng: 0x1234_5678, files: BTreeMap::new(), now }
    }
}

impl Env for TestEnv {
    fn fill_random(&mut self, dst: &mut [u8]) {
        for b in dst {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            *b = self.rng as u8;
        }
    }

    fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
        true
    }

    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }

    fn now_secs(&self) -> u32 {
        self.now as u32
    }

    fn now_unix(&self) -> u64 {
        self.now
    }

    fn file_mtime(&mut self, _path: &str) -> Option<u64> {
        Some(self.now)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        if let Some(bytes) = self.files.get(path) {
            return Ok(bytes.clone());
        }
        fs::read(path).map_err(|e| format!("{path}: {e}"))
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        self.files.insert(path.to_string(), data.to_vec());
        Ok(())
    }

    fn vault_kdf(&self) -> factotum::vault::KdfParams {
        factotum::vault::KdfParams { m_kib: 8 * 1024, t: 1, p: 1 }
    }
}

pub struct FactotumCtl {
    fs: FactotumFs<TestEnv>,
}

impl FactotumCtl {
    pub fn new() -> Self {
        Self { fs: FactotumFs::new(FactotumConfig::new("glenda"), TestEnv::new(1_800_000_000)) }
    }

    pub fn with_now(now: u64) -> Self {
        Self { fs: FactotumFs::new(FactotumConfig::new("glenda"), TestEnv::new(now)) }
    }

    pub fn seed_domain_files(&mut self, root: &Path, domain: &str) {
        let dir = root.join("adm/mesh").join(domain);
        for name in ["revoked.roar", "users", "users.sig"] {
            if let Ok(bytes) = fs::read(dir.join(name)) {
                self.fs.env_mut().files.insert(format!("/n/dom/{domain}/{name}"), bytes);
            }
        }
    }
}

impl Ctl for FactotumCtl {
    fn listing(&mut self) -> Result<String, String> {
        let mut fss = FsState::new("glenda".to_string());
        let mut out = vec![0u8; 65_536];
        let n = read_key_list(self.fs.ring(), "glenda", false, &mut fss, &mut out);
        Ok(String::from_utf8_lossy(&out[..n]).into_owned())
    }

    fn write_line(&mut self, line: &str) -> Result<(), String> {
        self.fs.ctl_write(line)
    }
}

pub struct FakeCpusrv {
    pub ready: bool,
    pub starts: usize,
    pub specs: Vec<CpusrvSpec>,
}

impl FakeCpusrv {
    pub fn new(ready: bool) -> Self {
        Self { ready, starts: 0, specs: Vec::new() }
    }
}

impl CpusrvControl for FakeCpusrv {
    fn ready(&mut self, _spec: &CpusrvSpec) -> Result<bool, String> {
        Ok(self.ready)
    }

    fn start(&mut self, spec: &CpusrvSpec) -> Result<(), String> {
        self.ready = true;
        self.starts += 1;
        self.specs.push(spec.clone());
        Ok(())
    }
}

pub fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn parse_hex32_file(path: &Path) -> [u8; 32] {
    let text = fs::read_to_string(path).unwrap();
    let bytes: Vec<u8> =
        (0..32).map(|i| u8::from_str_radix(&text.trim()[2 * i..2 * i + 2], 16).unwrap()).collect();
    bytes.try_into().unwrap()
}

pub fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().into_owned();
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}
