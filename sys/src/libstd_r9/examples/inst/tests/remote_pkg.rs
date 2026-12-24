use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use inst::remote_pkg::{
    MANIFEST_FILE, MANIFEST_HEADER, PART_SUFFIX, PackageClosure, PackageSelection, PackageSource,
    STAGE_LOCK_FILE, StageOptions, StagedPackage, TlsOptions, TrustPubkey, VerifyReport,
    parse_swap_free_bytes, probe_source, stage_packages, stage_packages_with_options,
    verify_staged_packages, verify_staged_packages_unpinned,
};
use r9_nixcfg::schema::NodeSpec;
use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgRecord, SourceTree, TreeEntry, blake3_hash, blake3_hex, encode_hex,
    public_key_from_seed,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

const SEED: [u8; 32] = [0x42; 32];
const TEST_CERT_DER: &[u8] = include_bytes!("../../nettools/tests/data/tls-cert.der");
const TEST_KEY_DER: &[u8] = include_bytes!("../../nettools/tests/data/tls-key.der");
const TEST_CA_DER: &[u8] = include_bytes!("../../nettools/tests/data/tls-ca-cert.der");

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn pubkey() -> [u8; 32] {
    public_key_from_seed(&SEED)
}

fn pubkey_hex() -> String {
    encode_hex(&pubkey())
}

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("r9-inst-pkg-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct Fixture {
    arch: PkgArch,
    index_text: String,
    blobs: BTreeMap<String, Vec<u8>>,
    scores: BTreeMap<String, String>,
}

fn source_tree_blob() -> Vec<u8> {
    SourceTree::new(vec![
        TreeEntry::dir("font", 0o755),
        TreeEntry::file("font/MAP", 0o644, b"map-bytes".to_vec()),
    ])
    .expect("valid source tree")
    .encode()
}

fn build_fixture(arch: PkgArch, bad_source_tree: bool) -> Fixture {
    let boot = b"\x7fELF-boot-fixture-payload".to_vec();
    let migd = b"\x7fELF-migd-fixture-payload-0123456789".to_vec();
    let other = b"unselected-package-blob".to_vec();
    let source =
        if bad_source_tree { b"not-an-r9tree-archive".to_vec() } else { source_tree_blob() };
    let mut blobs = BTreeMap::new();
    let mut scores = BTreeMap::new();

    let mut put = |name: &str, bytes: Vec<u8>| -> String {
        let score = blake3_hex(&bytes);
        blobs.insert(score.clone(), bytes);
        scores.insert(name.to_owned(), score.clone());
        score
    };
    let boot_score = put("boot", boot.clone());
    let migd_score = put("migd", migd.clone());
    let source_score = put("r9-fonts", source.clone());
    let _other_score = put("beacon-extra", other);

    let boot_hash = blake3_hash(&boot);
    let migd_hash = blake3_hash(&migd);
    let source_hash = blake3_hash(&source);
    assert_eq!(encode_hex(&boot_hash), boot_score);
    assert_eq!(encode_hex(&migd_hash), migd_score);
    assert_eq!(encode_hex(&source_hash), source_score);
    let entries = vec![
        PkgRecord::new(
            "beacon-extra",
            "0.0.0",
            arch,
            blake3_hash(b"unselected-package-blob"),
            "system",
            vec!["/<objtype>/bin/beacon-extra".to_owned()],
            "",
        ),
        PkgRecord::new(
            "boot",
            "1.0.0",
            arch,
            boot_hash,
            "initrd",
            vec!["/<objtype>/bin/boot".to_owned()],
            "",
        ),
        PkgRecord::new(
            "migd",
            "0.1.0",
            arch,
            migd_hash,
            "system",
            vec!["/<objtype>/bin/migd".to_owned()],
            "",
        ),
        PkgRecord::new(
            "r9-fonts",
            "0.0.0",
            arch,
            source_hash,
            "source",
            Vec::new(),
            encode_hex(&source_hash),
        ),
    ];
    let index = PkgIndex::new(arch, 1_700_000_000, entries)
        .expect("fixture index")
        .signed(&SEED)
        .expect("signed index");
    let index_text = index.encode().expect("encode index");
    Fixture { arch, index_text, blobs, scores }
}

fn write_local_source(fixture: &Fixture, root: &Path, layout: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("pkgs.idx"), &fixture.index_text).unwrap();
    let store = match layout {
        "venti" => root.join("venti"),
        "store" => root.join("store"),
        _ => root.join("pkgs-store"),
    };
    fs::create_dir_all(&store).unwrap();
    for (score, bytes) in &fixture.blobs {
        fs::write(store.join(score), bytes).unwrap();
    }
}

fn fixture_closure(fixture: &Fixture) -> PackageClosure {
    PackageClosure::new(
        fixture.arch,
        vec!["boot".to_owned()],
        vec!["migd".to_owned()],
        vec!["r9-fonts".to_owned()],
    )
}

fn node_spec(arch: &str) -> NodeSpec {
    let config = format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "stage01"; domain = "acme.r9"; }};
          mesh.join = {{
            enable = true;
            rootCaPub = "{pubkey}";
            enrollmentMethod = "offline-bundle";
            bundleFile = "/tmp/approved.r9join";
          }};
          mesh.discover.enable = false;
          boot.initrd.packages = [ "boot" ];
          environment.systemPackages = [ "migd" ];
          environment.sourceTrees = [ "r9-fonts" ];
          programs.git.enable = false;
          services.cpu.enable = false;
          services.cpu.migration.enable = false;
          services.crlsync.enable = false;
          system.autoUpgrade.enable = false;
          services.desktop.enable = false;
          system.stateVersion = "2026.12";
        }}
        "#,
        pubkey = pubkey_hex()
    );
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", config);
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch)
        .expect("fixture NodeSpec evaluates")
        .spec
}

// ---------------------------------------------------------------------------
// Mock HTTP/TLS server
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RequestLog {
    method: String,
    path: String,
    range: Option<String>,
}

struct ServerOptions {
    truncate_once: BTreeSet<String>,
    truncate_at: usize,
    omit_head: bool,
    ignore_range: bool,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            truncate_once: BTreeSet::new(),
            truncate_at: 8,
            omit_head: false,
            ignore_range: false,
        }
    }
}

struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RequestLog>>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start(fixture: &Fixture, options: ServerOptions) -> Self {
        let index = fixture.index_text.as_bytes().to_vec();
        let blobs = fixture.blobs.clone();
        let tls = None;
        Self::start_inner(index, blobs, options, tls)
    }

    fn start_tls(fixture: &Fixture, options: ServerOptions) -> Self {
        let index = fixture.index_text.as_bytes().to_vec();
        let blobs = fixture.blobs.clone();
        let tls = Some((TEST_CERT_DER.to_vec(), TEST_KEY_DER.to_vec()));
        Self::start_inner(index, blobs, options, tls)
    }

    fn start_inner(
        index: Vec<u8>,
        blobs: BTreeMap<String, Vec<u8>>,
        options: ServerOptions,
        tls: Option<(Vec<u8>, Vec<u8>)>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let requests_thread = requests.clone();
        let stop_thread = stop.clone();
        let join = thread::spawn(move || {
            let server_config = tls.map(|(cert, key)| {
                let config =
                    ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
                        .with_safe_default_protocol_versions()
                        .unwrap()
                        .with_no_client_auth()
                        .with_single_cert(
                            vec![CertificateDer::from(cert)],
                            PrivateKeyDer::try_from(key).unwrap(),
                        )
                        .unwrap();
                Arc::new(config)
            });
            let mut truncated: BTreeSet<String> = options.truncate_once.clone();
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let _ = socket.set_nonblocking(false);
                        let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = socket.set_write_timeout(Some(Duration::from_secs(2)));
                        let requests = requests_thread.clone();
                        let index = index.clone();
                        let blobs = blobs.clone();
                        let truncate = truncated.clone();
                        // Keep request handling synchronous to the accept loop: each
                        // installer request uses Connection: close and one connection.
                        let mut truncated_next = None;
                        let mut stream = match &server_config {
                            Some(config) => {
                                let conn = match ServerConnection::new(config.clone()) {
                                    Ok(conn) => conn,
                                    Err(_) => continue,
                                };
                                ServerStream::Tls(Box::new(StreamOwned::new(conn, socket)))
                            }
                            None => ServerStream::Plain(socket),
                        };
                        if handle_connection(
                            &mut stream,
                            &requests,
                            &index,
                            &blobs,
                            &options,
                            &truncate,
                            &mut truncated_next,
                        ) && let Some(path) = truncated_next
                        {
                            truncated.remove(&path);
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { addr, requests, stop, join: Some(join) }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    fn https_base_url(&self) -> String {
        format!("https://localhost:{}", self.addr.port())
    }

    fn requests(&self) -> Vec<RequestLog> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

enum ServerStream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ServerConnection, TcpStream>>),
}

impl Read for ServerStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for ServerStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

fn handle_connection(
    stream: &mut ServerStream,
    requests: &Arc<Mutex<Vec<RequestLog>>>,
    index: &[u8],
    blobs: &BTreeMap<String, Vec<u8>>,
    options: &ServerOptions,
    truncated: &BTreeSet<String>,
    truncated_next: &mut Option<String>,
) -> bool {
    let mut reader = std::io::BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return false;
    }
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return false;
    }
    let method = parts[0].to_owned();
    let path = parts[1].split('?').next().unwrap_or(parts[1]).to_owned();
    let range = headers.get("range").cloned();
    requests.lock().unwrap().push(RequestLog {
        method: method.clone(),
        path: path.clone(),
        range: range.clone(),
    });
    let data = if path == "/pkgs.idx" {
        Some(index)
    } else if let Some(score) = path.strip_prefix("/pkgs-store/") {
        blobs.get(score).map(Vec::as_slice)
    } else {
        None
    };
    let Some(data) = data else {
        let _ = write_response(reader.get_mut(), 404, "Not Found", &[], &[]);
        return false;
    };
    if method == "HEAD" {
        if options.omit_head {
            let _ = write_response(reader.get_mut(), 405, "Method Not Allowed", &[], &[]);
            return false;
        }
        let headers = vec![("Content-Length".to_owned(), data.len().to_string())];
        let _ = write_response(reader.get_mut(), 200, "OK", &headers, &[]);
        return false;
    }
    let mut status = 200;
    let mut reason = "OK";
    let mut body: Vec<u8> = data.to_vec();
    let mut response_headers = Vec::new();
    if !options.ignore_range
        && let Some(range_header) = range.as_deref()
        && let Some(rest) = range_header.strip_prefix("bytes=")
        && let Some((start_text, _end)) = rest.split_once('-')
    {
        let start: usize = start_text.parse().unwrap_or(0);
        if start >= data.len() {
            response_headers.push(("Content-Range".to_owned(), format!("bytes */{}", data.len())));
            let _ = write_response(
                reader.get_mut(),
                416,
                "Range Not Satisfiable",
                &response_headers,
                &[],
            );
            return false;
        }
        status = 206;
        reason = "Partial Content";
        body = data[start..].to_vec();
        response_headers.push((
            "Content-Range".to_owned(),
            format!("bytes {}-{}/{}", start, data.len() - 1, data.len()),
        ));
    }
    response_headers.push(("Content-Length".to_owned(), body.len().to_string()));
    if truncated.contains(&path) {
        let cut = options.truncate_at.min(body.len().saturating_sub(1));
        *truncated_next = Some(path.clone());
        let _ = write_response(reader.get_mut(), status, reason, &response_headers, &body[..cut]);
        return true;
    }
    let _ = write_response(reader.get_mut(), status, reason, &response_headers, &body);
    false
}

fn write_response(
    stream: &mut ServerStream,
    status: u16,
    reason: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut out = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\n").into_bytes();
    for (name, value) in headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    stream.write_all(&out)?;
    stream.flush()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn local_staging_writes_verified_layout_and_manifest_from_nodespec() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let source_dir = TempDir::new("local-src");
    write_local_source(&fixture, &source_dir.root, "pkgs-store");
    let stage = TempDir::new("local-stage");
    let spec = node_spec("x86_64");
    assert_eq!(spec.initrd.packages, vec!["boot".to_owned()]);
    assert_eq!(spec.environment.system_packages, vec!["migd".to_owned()]);
    assert_eq!(spec.environment.source_trees, vec!["r9-fonts".to_owned()]);

    let report =
        stage_packages(PackageSource::local(&source_dir.root), &pubkey_hex(), &spec, &stage.root)
            .expect("local staging succeeds");
    assert_eq!(report.arch, PkgArch::Amd64);
    assert_eq!(report.index_pubkey, pubkey_hex());
    assert_eq!(report.index_blake3, blake3_hex(fixture.index_text.as_bytes()));
    assert_eq!(report.downloaded.len(), 3);
    assert!(report.cached.is_empty());
    assert_eq!(report.packages.len(), 3);
    assert!(stage.root.join(MANIFEST_FILE).is_file());
    assert!(stage.root.join("pkgs.idx").is_file());
    assert_eq!(fs::read(stage.root.join("pkgs.idx")).unwrap(), fixture.index_text.as_bytes());
    for name in ["boot", "migd", "r9-fonts"] {
        let score = &fixture.scores[name];
        let path = stage.root.join("pkgs-store").join(score);
        assert!(path.is_file(), "blob {score} staged");
        assert_eq!(fs::read(&path).unwrap(), fixture.blobs[score]);
    }
    let extra_score = fixture.scores["beacon-extra"].clone();
    assert!(!stage.root.join("pkgs-store").join(&extra_score).exists());
    assert!(!stage.root.join(STAGE_LOCK_FILE).exists());
    for entry in fs::read_dir(stage.root.join("pkgs-store")).unwrap() {
        let entry = entry.unwrap();
        assert!(
            !entry.file_name().to_string_lossy().ends_with(PART_SUFFIX),
            "no .part left after success"
        );
    }

    let manifest = fs::read_to_string(stage.root.join(MANIFEST_FILE)).unwrap();
    let lines: Vec<&str> = manifest.lines().collect();
    assert_eq!(lines[0], MANIFEST_HEADER);
    assert_eq!(lines[1], "arch=amd64");
    assert_eq!(lines[2], format!("index_blake3={}", blake3_hex(fixture.index_text.as_bytes())));
    assert_eq!(lines[3], format!("index_pubkey={}", pubkey_hex()));
    let package_lines = lines[4..].to_vec();
    let sorted = {
        let mut copy = package_lines.clone();
        copy.sort();
        copy
    };
    assert_eq!(package_lines, sorted, "manifest package lines sorted");
    assert_eq!(package_lines.len(), 3);
    assert!(package_lines[0].starts_with("package=initrd\tboot\t1.0.0\t"));
    assert!(package_lines[1].starts_with("package=source\tr9-fonts\t0.0.0\t"));
    assert!(package_lines[1].ends_with(&format!("\t{}", fixture.scores["r9-fonts"])));
    assert!(package_lines[2].starts_with("package=system\tmigd\t0.1.0\t"));
    assert!(package_lines[2].ends_with("\t-"));

    let verified = verify_staged_packages(&stage.root, &spec, Some(&pubkey_hex()))
        .expect("pinned verification passes");
    assert_eq!(verified.arch, PkgArch::Amd64);
    assert_eq!(verified.blobs, 3);
    assert_eq!(
        verified.bytes_verified,
        fixture.blobs[&fixture.scores["boot"]].len() as u64
            + fixture.blobs[&fixture.scores["migd"]].len() as u64
            + fixture.blobs[&fixture.scores["r9-fonts"]].len() as u64
    );
    assert_eq!(verified.index_blake3, report.index_blake3);
    verify_staged_packages(&stage.root, &spec, Some(&pubkey())).expect("raw byte key works");
    verify_staged_packages_unpinned(&stage.root, &spec).expect("manifest key consistency passes");
    let _: VerifyReport = verify_staged_packages(
        &stage.root,
        &spec,
        Some(&pubkey_hex().as_bytes().to_vec().as_slice()),
    )
    .expect("slice key works");
}

#[test]
fn closure_venti_staging_and_cache_reuse_and_invalid_blob_replacement() {
    let fixture = build_fixture(PkgArch::Arm64, false);
    let publish = TempDir::new("venti-pub");
    fs::create_dir_all(&publish.root).unwrap();
    fs::write(publish.root.join("pkgs.idx"), &fixture.index_text).unwrap();
    let store = publish.root.join("pkgs-store");
    fs::create_dir_all(&store).unwrap();
    for (score, bytes) in &fixture.blobs {
        fs::write(store.join(score), bytes).unwrap();
    }
    let stage = TempDir::new("venti-stage");
    let closure = fixture_closure(&fixture);
    let source = PackageSource::venti(publish.root.join("pkgs.idx"), &store);
    let report = stage_packages(&source, &pubkey(), &closure, &stage.root).expect("venti stage");
    assert_eq!(report.arch, PkgArch::Arm64);
    assert_eq!(report.downloaded.len(), 3);

    // Cached verified blobs are reused even if the source store disappears.
    let cached_stage = TempDir::new("venti-cache");
    let first = stage_packages(&source, &pubkey(), &closure, &cached_stage.root).unwrap();
    assert_eq!(first.downloaded.len(), 3);
    fs::remove_dir_all(&store).unwrap();
    let second = stage_packages(&source, &pubkey(), &closure, &cached_stage.root).unwrap();
    assert!(second.downloaded.is_empty());
    assert_eq!(second.cached.len(), 3);
    verify_staged_packages(&cached_stage.root, &closure, Some(&pubkey_hex()))
        .expect("cached stage still verifies");

    // Restore the source store, then prove a corrupt visible blob is removed
    // and re-fetched, never trusted.
    fs::create_dir_all(&store).unwrap();
    for (score, bytes) in &fixture.blobs {
        fs::write(store.join(score), bytes).unwrap();
    }
    let bad_score = fixture.scores["migd"].clone();
    let bad_path = cached_stage.root.join("pkgs-store").join(&bad_score);
    fs::write(&bad_path, b"corrupt-visible-blob").unwrap();
    let third = stage_packages(&source, &pubkey(), &closure, &cached_stage.root).unwrap();
    assert_eq!(third.downloaded, vec![bad_score.clone()]);
    assert_eq!(fs::read(&bad_path).unwrap(), fixture.blobs[&bad_score]);
    verify_staged_packages_unpinned(&cached_stage.root, &closure).expect("repaired stage verifies");
    assert_eq!(
        fixture_closure(&fixture)
            .resolve_against(&PkgIndex::parse_and_verify(&fixture.index_text, &pubkey()).unwrap())
            .unwrap()
            .package_count(),
        3
    );
}

#[test]
fn wrong_pubkey_bad_signature_wrong_arch_and_missing_package_fail_before_download() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let source_dir = TempDir::new("bad-src");
    write_local_source(&fixture, &source_dir.root, "pkgs-store");
    let closure = fixture_closure(&fixture);

    let wrong_key = encode_hex(&public_key_from_seed(&[0x55; 32]));
    let stage = TempDir::new("bad-key");
    let error =
        stage_packages(PackageSource::local(&source_dir.root), &wrong_key, &closure, &stage.root)
            .unwrap_err();
    assert!(error.contains("signature") || error.contains("verification failed"), "{error}");
    assert!(!stage.root.join(MANIFEST_FILE).exists());
    assert_eq!(fs::read_dir(stage.root.join("pkgs-store")).unwrap().count(), 0);

    // Tamper with the signature line.
    let mut tampered = fixture.index_text.clone();
    let last = tampered.pop().unwrap();
    tampered.push(if last == '0' { '1' } else { '0' });
    let tampered_dir = TempDir::new("bad-sig");
    fs::create_dir_all(tampered_dir.root.join("pkgs-store")).unwrap();
    fs::write(tampered_dir.root.join("pkgs.idx"), tampered).unwrap();
    let error = stage_packages(
        PackageSource::local(&tampered_dir.root),
        &pubkey_hex(),
        &closure,
        &stage.root,
    )
    .unwrap_err();
    assert!(error.contains("signature"), "{error}");

    // Truncated signature line: must fail closed.
    let truncated = {
        let mut text = fixture.index_text.clone();
        text.truncate(text.len() - 4);
        text
    };
    let stage2 = TempDir::new("bad-sig2");
    let damaged = TempDir::new("bad-sig2-src");
    write_local_source(&fixture, &damaged.root, "pkgs-store");
    fs::write(damaged.root.join("pkgs.idx"), truncated).unwrap();
    let error =
        stage_packages(PackageSource::local(&damaged.root), &pubkey_hex(), &closure, &stage2.root)
            .unwrap_err();
    assert!(error.contains("signature") || error.contains("index"), "{error}");

    // Wrong architecture: arm64 index for amd64 closure.
    let arm_fixture = build_fixture(PkgArch::Arm64, false);
    let arm_dir = TempDir::new("arm-src");
    write_local_source(&arm_fixture, &arm_dir.root, "pkgs-store");
    let stage = TempDir::new("wrong-arch");
    let error =
        stage_packages(PackageSource::local(&arm_dir.root), &pubkey_hex(), &closure, &stage.root)
            .unwrap_err();
    assert!(error.contains("arch"), "{error}");
    assert!(!stage.root.join(MANIFEST_FILE).exists());

    // Missing package in index: fails during closure resolution, no blob copied.
    let missing = PackageClosure::new(
        PkgArch::Amd64,
        vec!["boot".to_owned()],
        vec!["no-such-pkg".to_owned()],
        vec![],
    );
    let stage = TempDir::new("missing-pkg");
    let error = stage_packages(
        PackageSource::local(&source_dir.root),
        &pubkey_hex(),
        &missing,
        &stage.root,
    )
    .unwrap_err();
    assert!(error.contains("no-such-pkg") && error.contains("not in the index"), "{error}");
    assert_eq!(fs::read_dir(stage.root.join("pkgs-store")).unwrap().count(), 0);
}

#[test]
fn bad_blob_hash_and_bad_source_tree_fail_closed_without_visible_blob() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let source_dir = TempDir::new("bad-hash-src");
    write_local_source(&fixture, &source_dir.root, "pkgs-store");
    let bad_score = fixture.scores["migd"].clone();
    fs::write(source_dir.root.join("pkgs-store").join(&bad_score), b"corrupted").unwrap();
    let stage = TempDir::new("bad-hash-stage");
    let closure = fixture_closure(&fixture);
    let error = stage_packages(
        PackageSource::local(&source_dir.root),
        &pubkey_hex(),
        &closure,
        &stage.root,
    )
    .unwrap_err();
    assert!(error.contains("BLAKE3 mismatch"), "{error}");
    assert!(!stage.root.join("pkgs-store").join(&bad_score).exists());
    assert!(!stage.root.join("pkgs-store").join(format!("{bad_score}.part")).exists());
    assert!(!stage.root.join(MANIFEST_FILE).exists());
    for entry in fs::read_dir(stage.root.join("pkgs-store")).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(PART_SUFFIX), "no partial blob left visible");
        assert_ne!(name, bad_score, "corrupt blob is never visible at its score name");
    }

    // Source tree bytes hash-match the index but are not an R9TREE01 archive.
    let bad_tree = build_fixture(PkgArch::Amd64, true);
    let tree_src = TempDir::new("bad-tree-src");
    write_local_source(&bad_tree, &tree_src.root, "pkgs-store");
    let tree_stage = TempDir::new("bad-tree-stage");
    let error = stage_packages(
        PackageSource::local(&tree_src.root),
        &pubkey_hex(),
        &fixture_closure(&bad_tree),
        &tree_stage.root,
    )
    .unwrap_err();
    assert!(error.contains("R9TREE01") || error.contains("source tree"), "{error}");
    let tree_score = bad_tree.scores["r9-fonts"].clone();
    assert!(!tree_stage.root.join("pkgs-store").join(&tree_score).exists());
    assert!(!tree_stage.root.join(MANIFEST_FILE).exists());
}

#[test]
fn remote_http_staging_only_fetches_selected_closure_and_rejects_credentials_in_url() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let server = MockServer::start(&fixture, ServerOptions::default());
    let stage = TempDir::new("http-stage");
    let closure = fixture_closure(&fixture);
    let source = PackageSource::remote(server.base_url());
    probe_source(&source).expect("source probe succeeds");
    let report = stage_packages(&source, &pubkey_hex(), &closure, &stage.root)
        .expect("remote HTTP staging succeeds");
    assert_eq!(report.downloaded.len(), 3);
    let extra_score = fixture.scores["beacon-extra"].clone();
    assert!(!stage.root.join("pkgs-store").join(&extra_score).exists());
    verify_staged_unpinned(&stage.root, &closure);

    let requests = server.requests();
    assert!(requests.iter().any(|r| r.method == "GET" && r.path == "/pkgs.idx"));
    assert!(requests.iter().any(|r| r.method == "HEAD"));
    assert!(
        !requests.iter().any(|r| r.path.contains(&extra_score)),
        "unselected blob must not be requested: {requests:?}"
    );
    for name in ["boot", "migd", "r9-fonts"] {
        let score = &fixture.scores[name];
        assert!(requests.iter().any(|r| r.path == format!("/pkgs-store/{score}")));
    }

    // A URL with userinfo/credentials is rejected before any request.
    let cred_stage = TempDir::new("http-cred");
    let cred_url = format!("http://user:secret-pass@127.0.0.1:{}/", server.addr.port());
    let before = server.requests().len();
    let error = stage_packages(&cred_url, &pubkey_hex(), &closure, &cred_stage.root).unwrap_err();
    assert!(error.contains("credentials"), "{error}");
    assert!(!error.contains("secret-pass"), "error leaked credential: {error}");
    assert_eq!(server.requests().len(), before);
    assert!(!cred_stage.root.join(MANIFEST_FILE).exists());

    // Direct .idx URL base also works.
    let idx_stage = TempDir::new("http-idx");
    let direct = format!("{}/pkgs.idx", server.base_url());
    stage_packages(&direct, &pubkey_hex(), &closure, &idx_stage.root)
        .expect("direct index URL staging succeeds");
    verify_staged_packages_unpinned(&idx_stage.root, &closure).expect("direct URL verifies");
}

fn verify_staged_unpinned(stage: &Path, closure: &PackageClosure) {
    verify_staged_packages_unpinned(stage, closure).expect("unpinned verification passes");
}

#[test]
fn remote_http_resume_uses_range_after_truncation_and_restarts_corrupt_part() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let target_score = fixture.scores["migd"].clone();
    let target_path = format!("/pkgs-store/{target_score}");
    let mut options = ServerOptions::default();
    options.truncate_once.insert(target_path.clone());
    options.truncate_at = 10;
    let server = MockServer::start(&fixture, options);
    let stage = TempDir::new("resume-stage");
    let closure = fixture_closure(&fixture);
    let source = PackageSource::remote(server.base_url());

    let error = stage_packages(&source, &pubkey_hex(), &closure, &stage.root).unwrap_err();
    assert!(error.contains("truncated"), "expected truncated error, got {error}");
    let final_path = stage.root.join("pkgs-store").join(&target_score);
    let part_path = stage.root.join("pkgs-store").join(format!("{target_score}{PART_SUFFIX}"));
    assert!(!final_path.exists(), "partial blob must not be visible at score name");
    assert!(part_path.is_file());
    let partial_len = fs::metadata(&part_path).unwrap().len();
    assert!(partial_len > 0 && partial_len < fixture.blobs[&target_score].len() as u64);
    assert!(!stage.root.join(MANIFEST_FILE).exists());

    let report =
        stage_packages(&source, &pubkey_hex(), &closure, &stage.root).expect("resume succeeds");
    assert!(report.downloaded.contains(&target_score));
    assert!(report.bytes_resumed >= partial_len);
    assert!(!part_path.exists());
    assert_eq!(fs::read(&final_path).unwrap(), fixture.blobs[&target_score]);
    assert_eq!(fs::read(stage.root.join("pkgs.idx")).unwrap(), fixture.index_text.as_bytes());
    verify_staged_packages_unpinned(&stage.root, &closure).expect("resumed stage verifies");
    let requests = server.requests();
    assert!(
        requests
            .iter()
            .any(|r| r.path == target_path && r.range == Some(format!("bytes={partial_len}-"))),
        "resume request must carry Range from partial length {partial_len}: {requests:?}"
    );

    // A stale corrupt .part of the wrong prefix must be truncated and restarted.
    let restart_stage = TempDir::new("restart-stage");
    fs::create_dir_all(restart_stage.root.join("pkgs-store")).unwrap();
    let bad_part = restart_stage.root.join("pkgs-store").join(format!("{target_score}.part"));
    fs::write(&bad_part, b"wrong-prefix").unwrap();
    let server2 = MockServer::start(&fixture, ServerOptions::default());
    let source2 = PackageSource::remote(server2.base_url());
    let report = stage_packages(&source2, &pubkey_hex(), &closure, &restart_stage.root)
        .expect("corrupt partial restarts");
    assert!(report.downloaded.contains(&target_score));
    assert_eq!(
        fs::read(restart_stage.root.join("pkgs-store").join(&target_score)).unwrap(),
        fixture.blobs[&target_score]
    );
    let requests2 = server2.requests();
    let target_requests: Vec<&RequestLog> =
        requests2.iter().filter(|r| r.path == format!("/pkgs-store/{target_score}")).collect();
    assert!(
        target_requests.iter().any(|r| r.range.is_some()),
        "first request resumes from stale .part: {target_requests:?}"
    );
    assert!(
        target_requests.iter().any(|r| r.range.is_none()),
        "mismatched partial causes a fresh GET without Range: {target_requests:?}"
    );
    verify_staged_packages_unpinned(&restart_stage.root, &closure)
        .expect("restarted stage verifies");
}

#[test]
fn remote_https_staging_uses_rustls_roots_and_wrong_root_fails() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let server = MockServer::start_tls(&fixture, ServerOptions::default());
    let ca_dir = TempDir::new("https-ca");
    let ca_path = ca_dir.path("ca.der");
    fs::write(&ca_path, TEST_CA_DER).unwrap();
    let tls = TlsOptions::roots_pem(&ca_path);
    let source = PackageSource::remote_with_tls(server.https_base_url(), tls);
    let stage = TempDir::new("https-stage");
    let closure = fixture_closure(&fixture);
    let report = stage_packages(&source, &pubkey_hex(), &closure, &stage.root)
        .expect("HTTPS staging succeeds");
    assert_eq!(report.downloaded.len(), 3);
    verify_staged_packages_unpinned(&stage.root, &closure).expect("HTTPS stage verifies");
    assert!(server.requests().iter().any(|r| r.path == "/pkgs.idx"));

    // A non-matching trust root fails closed.
    let wrong_ca = ca_dir.path("cert.der");
    fs::write(&wrong_ca, TEST_CERT_DER).unwrap();
    let bad_source =
        PackageSource::remote_with_tls(server.https_base_url(), TlsOptions::roots_pem(&wrong_ca));
    let bad_stage = TempDir::new("https-bad-ca");
    let error = stage_packages(&bad_source, &pubkey_hex(), &closure, &bad_stage.root).unwrap_err();
    assert!(
        error.contains("TLS") || error.contains("certificate") || error.contains("Handshake"),
        "{error}"
    );
    assert!(!bad_stage.root.join(MANIFEST_FILE).exists());
}

#[test]
fn unreachable_source_insufficient_disk_and_stage_lock_fail_explicitly() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let closure = fixture_closure(&fixture);

    // Unreachable local path.
    let missing = TempDir::new("unreachable-local");
    let error = stage_packages(
        PackageSource::local(missing.path("nope")),
        &pubkey_hex(),
        &closure,
        missing.path("stage"),
    )
    .unwrap_err();
    assert!(error.contains("package source index"), "{error}");

    // Unreachable remote port.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let remote_stage = TempDir::new("unreachable-remote");
    let options = StageOptions::default().with_timeout_secs(1);
    let error = stage_packages_with_options(
        PackageSource::remote(format!("http://127.0.0.1:{port}")),
        &pubkey_hex(),
        &closure,
        &remote_stage.root,
        &options,
    )
    .unwrap_err();
    assert!(error.contains("unreachable"), "{error}");
    assert!(!remote_stage.root.join(MANIFEST_FILE).exists());

    // Injectable insufficient disk capacity: preflight fails before any blob copy.
    let source_dir = TempDir::new("disk-src");
    write_local_source(&fixture, &source_dir.root, "pkgs-store");
    let needed: u64 = fixture.index_text.len() as u64
        + fixture.blobs[&fixture.scores["boot"]].len() as u64
        + fixture.blobs[&fixture.scores["migd"]].len() as u64
        + fixture.blobs[&fixture.scores["r9-fonts"]].len() as u64;
    let stage = TempDir::new("disk-small");
    let error = stage_packages_with_options(
        PackageSource::local(&source_dir.root),
        &pubkey_hex(),
        &closure,
        &stage.root,
        &StageOptions::default().with_free_bytes(needed - 1),
    )
    .unwrap_err();
    assert!(error.contains("insufficient free space"), "{error}");
    assert!(!stage.root.join(MANIFEST_FILE).exists());
    assert_eq!(
        fs::read_dir(stage.root.join("pkgs-store")).unwrap().count(),
        0,
        "preflight failure downloads nothing"
    );
    assert!(!stage.root.join(STAGE_LOCK_FILE).exists());

    // Exact capacity succeeds.
    let exact_stage = TempDir::new("disk-exact");
    stage_packages_with_options(
        PackageSource::local(&source_dir.root),
        &pubkey_hex(),
        &closure,
        &exact_stage.root,
        &StageOptions::default().with_free_bytes(needed),
    )
    .expect("exact free space succeeds");
    verify_staged_packages_unpinned(&exact_stage.root, &closure).expect("exact stage verifies");

    // Concurrent stage lock is refused.
    let locked = TempDir::new("locked-stage");
    fs::write(locked.root.join(STAGE_LOCK_FILE), "pid=999999\n").unwrap();
    let error = stage_packages(
        PackageSource::local(&source_dir.root),
        &pubkey_hex(),
        &closure,
        &locked.root,
    )
    .unwrap_err();
    assert!(error.contains("locked"), "{error}");
    assert!(!locked.root.join(MANIFEST_FILE).exists());
    fs::remove_file(locked.root.join(STAGE_LOCK_FILE)).unwrap();
    stage_packages(PackageSource::local(&source_dir.root), &pubkey_hex(), &closure, &locked.root)
        .expect("lock release allows staging");
}

#[test]
fn verify_staged_packages_detects_tampering_missing_files_and_manifest_errors() {
    let fixture = build_fixture(PkgArch::Amd64, false);
    let source_dir = TempDir::new("verify-src");
    write_local_source(&fixture, &source_dir.root, "pkgs-store");

    let make_stage = |label: &str| -> TempDir {
        let stage = TempDir::new(label);
        stage_packages(
            PackageSource::local(&source_dir.root),
            &pubkey_hex(),
            &fixture_closure(&fixture),
            &stage.root,
        )
        .expect("stage for verification");
        stage
    };

    // Wrong pinned pubkey.
    let stage = make_stage("verify-key");
    let wrong = encode_hex(&public_key_from_seed(&[0x99; 32]));
    let error =
        verify_staged_packages(&stage.root, &fixture_closure(&fixture), Some(&wrong)).unwrap_err();
    assert!(error.contains("does not match pinned") || error.contains("signature"), "{error}");

    // Tampered index byte / digest mismatch.
    let stage = make_stage("verify-index");
    let index_path = stage.root.join("pkgs.idx");
    let mut index = fs::read(&index_path).unwrap();
    let pos = index.iter().position(|b| *b == b'1').unwrap_or(0);
    index[pos] = if index[pos] == b'0' { b'1' } else { b'0' };
    fs::write(&index_path, &index).unwrap();
    let error =
        verify_staged_packages_unpinned(&stage.root, &fixture_closure(&fixture)).unwrap_err();
    assert!(error.contains("BLAKE3") || error.contains("signature"), "{error}");

    // Tampered blob byte.
    let stage = make_stage("verify-blob");
    let score = fixture.scores["migd"].clone();
    let blob_path = stage.root.join("pkgs-store").join(&score);
    let mut blob = fs::read(&blob_path).unwrap();
    blob[0] ^= 0xff;
    fs::write(&blob_path, &blob).unwrap();
    let error =
        verify_staged_packages_unpinned(&stage.root, &fixture_closure(&fixture)).unwrap_err();
    assert!(error.contains("BLAKE3 mismatch"), "{error}");

    // Missing blob.
    let stage = make_stage("verify-missing");
    fs::remove_file(stage.root.join("pkgs-store").join(&score)).unwrap();
    let error =
        verify_staged_packages_unpinned(&stage.root, &fixture_closure(&fixture)).unwrap_err();
    assert!(error.contains("missing staged blob"), "{error}");

    // Manifest package line removed / modified.
    let stage = make_stage("verify-manifest");
    let manifest_path = stage.root.join(MANIFEST_FILE);
    let text = fs::read_to_string(&manifest_path).unwrap();
    let mutated = text
        .lines()
        .filter(|line| !line.starts_with("package=system\tmigd"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&manifest_path, mutated).unwrap();
    let error =
        verify_staged_packages_unpinned(&stage.root, &fixture_closure(&fixture)).unwrap_err();
    assert!(error.contains("manifest") && error.contains("missing"), "{error}");

    // Unsorted manifest lines rejected by parser.
    let stage = make_stage("verify-order");
    let manifest_path = stage.root.join(MANIFEST_FILE);
    let text = fs::read_to_string(&manifest_path).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let packages = lines.split_off(4);
    lines.extend(packages.into_iter().rev());
    fs::write(&manifest_path, format!("{}\n", lines.join("\n"))).unwrap();
    let error =
        verify_staged_packages_unpinned(&stage.root, &fixture_closure(&fixture)).unwrap_err();
    assert!(error.contains("sorted"), "{error}");

    // Manifest arch mismatch.
    let stage = make_stage("verify-arch");
    let manifest_path = stage.root.join(MANIFEST_FILE);
    let text = fs::read_to_string(&manifest_path).unwrap().replacen("arch=amd64", "arch=arm64", 1);
    fs::write(&manifest_path, text).unwrap();
    let error =
        verify_staged_packages_unpinned(&stage.root, &fixture_closure(&fixture)).unwrap_err();
    assert!(error.contains("arch"), "{error}");

    // Missing manifest.
    let stage = make_stage("verify-nomanifest");
    fs::remove_file(stage.root.join(MANIFEST_FILE)).unwrap();
    let error =
        verify_staged_packages_unpinned(&stage.root, &fixture_closure(&fixture)).unwrap_err();
    assert!(error.contains("manifest"), "{error}");

    // Wrong closure resolved from same index disagrees with manifest.
    let stage = make_stage("verify-closure");
    let other = PackageClosure::new(PkgArch::Amd64, vec!["boot".to_owned()], vec![], vec![]);
    let error = verify_staged_packages_unpinned(&stage.root, &other).unwrap_err();
    assert!(error.contains("manifest"), "{error}");
}

#[test]
fn trust_pubkey_parser_rejects_bad_lengths_and_preserves_error_detail() {
    assert!("zz".repeat(32).as_str().decode_trust_pubkey().is_err());
    assert!("ab".repeat(31).decode_trust_pubkey().is_err());
    assert!(vec![7u8; 31].decode_trust_pubkey().is_err());
    let key = pubkey();
    assert_eq!(key.decode_trust_pubkey().unwrap(), key);
    assert_eq!(pubkey_hex().decode_trust_pubkey().unwrap(), key);
    let staged = StagedPackage {
        layer: "system".to_owned(),
        name: "migd".to_owned(),
        version: "0.1.0".to_owned(),
        score_hex: "11".repeat(32),
        tree_root: None,
    };
    assert!(staged.manifest_line().ends_with("\t-"));
}

#[test]
fn swap_status_parser_reports_free_user_frames() {
    let text = "1073741824 memory\n4096 pagesize\n1024 kernel\n100/200 user\n0/0 swap\n0/0 kernel malloc\n0/0 kernel draw\nzram: bytes=0 arenas=0\n";
    assert_eq!(parse_swap_free_bytes(text), Some(100 * 4096));
    assert_eq!(parse_swap_free_bytes("0 memory\n4096 pagesize\n0/0 user\n"), Some(0));
    assert_eq!(parse_swap_free_bytes("512 memory\nuser\n"), None);
    assert_eq!(parse_swap_free_bytes("512 memory\n0 pagesize\n0/10 user\n"), None);
}
