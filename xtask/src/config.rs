use crate::{Arch, DynError, Profile};

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, create_dir_all},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, exit},
};

/// build section
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Build {
    /// The buildflags controls build-time operations and compiler settings.
    pub buildflags: Option<Vec<String>>,

    /// A list of custom flags to pass to all compiler invocations that Cargo performs.
    pub rustflags: Option<Vec<String>>,

    /// Build for the given architecture.
    pub target: String,
}

/// `[config]` passes features to Cargo and derives cfg names from list keys:
/// `dev = ["cap"]` emits `--cfg dev_cap`. Declare new cfg names in the workspace
/// check-cfg list before using them in Rust.
///
/// Example with a flag and a named value:
/// ```toml
///  dev = [
///     'arch',
///     'cap',
///     'foo="baz"'
///  ]
/// ```
///
/// Corresponding cfg attributes:
///  ```rust
/// #[cfg(dev_arch)]
/// pub mod devarch;
/// ```
/// ```rust
/// #[cfg(dev_foo = "baz")]
/// pub mod foobaz;
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub dev: Option<Vec<String>>,
    pub features: Option<Vec<String>>,
    pub ip: Option<Vec<String>>,
    pub link: Option<Vec<String>>,
    pub nodev: Option<Vec<String>>,
    pub nouart: Option<Vec<String>>,

    /// Board selector emitted as a cfg value, e.g. `platform = "virt"`.
    pub platform: Option<String>,

    /// Filepath of DTB file relative to crate
    pub dtb: Option<String>,
}

/// Qemu section
/// Affects arguments to be passed to qemu - doesn't affect build artefacts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Qemu {
    /// Machine (`-M`) value for qemu: raspi3b, raspi4b, etc.
    pub machine: Option<String>,

    /// Accelerator (`-accel`) value for qemu: tcg, kvm, hvf.
    /// Overridable per-invocation via --accel / R9_ACCEL.
    /// hvf (darwin) requires GICv3 + -cpu host: the virt legs derive that
    /// shape from this TOML via virt_resolved — TOML stays the TCG reference.
    pub accel: Option<String>,

    /// CPU model (`-cpu`) value for qemu: cortex-a72, host, etc.
    /// Overridable per-invocation via --cpu / R9_CPU.
    pub cpu: Option<String>,

    /// CPU count (`-smp`) for qemu.
    pub smp: Option<u32>,

    /// Guest RAM size (`-m`) value for qemu: 1024M, etc.
    pub memory: Option<String>,

    /// Filepath of DTB file relative to crate
    pub dtb: Option<String>,

    /// Initrd image delivery: qemu's `-initrd` flag
    /// never delivers for ELF kernels (hw/arm/boot.c: an ELF `-kernel` is
    /// not-linux, so the image is never loaded into guest RAM and /chosen is
    /// never patched), so the image is placed by qemu's generic loader at a
    /// fixed physical address and xtask writes linux,initrd-start/end into a
    /// patched copy of the DTB (see prepare_initrd_dtb).
    pub initrd: Option<Initrd>,

    /// Optional network mode tables and their default selector.
    pub netdev: Option<Netdev>,

    /// Extra QEMU arguments follow the structured options in the given order.
    pub extra: Option<Vec<String>>,
}

/// Both the q35 boot steps and `r9-netdev-args` select a backend from these tables. Only
/// configured modes are available.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Netdev {
    /// default selector used when a caller passes no explicit mode
    /// ("slirp" — the hermetic, zero-privilege, CI-able venue HNET-01)
    pub default: String,

    /// the slirp/user table — the committed default venue
    pub slirp: Option<SlirpNetdev>,

    /// Linux bridge settings. Name the helper explicitly because the Nix store
    /// copy lacks the privileges needed to attach to the bridge.
    pub tap: Option<TapNetdev>,

    /// Darwin socket_vmnet backend.
    pub vmnet: Option<VmnetNetdev>,
}

/// Slirp uses loopback host forwards. Mapping host 5670 to guest 567 avoids requiring
/// privileged host ports on Linux.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlirpNetdev {
    /// qemu backend string ("user" — the slirp selector's backend;
    /// the selector KEY is "slirp", this is the wire name)
    pub mode: String,

    /// The modern virtio-net PCI device model.
    pub device: String,

    /// hostfwd rules, appended to the -netdev token in order —
    /// loopback-bound host addresses only (D-04)
    pub hostfwd: Vec<String>,

    /// attach a per-run filter-dump pcap capture object when true AND
    /// the caller supplies a capture path (the gating is the
    /// builder's: data enables, the caller places)
    pub pcap: bool,
}

/// [qemu.netdev.tap] — the linux bridge-attached tap backend as data.
/// `br` and `helper` are BOTH required keys: the helper MUST be
/// explicit (Pitfall 1 — qemu's compiled-in default is its own nosuid
/// store libexec, where the setuid bit is dead; NixOS's live wrapper
/// is /run/wrappers/bin/qemu-bridge-helper).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapNetdev {
    /// qemu backend string ("tap")
    pub mode: String,

    /// PCI device model bound to the netdev
    pub device: String,

    /// host bridge the tap attaches to (br0 — the NAT'd private
    /// bridge, 16-CONTEXT D-08)
    pub br: String,

    /// path of the setuid qemu-bridge-helper wrapper
    pub helper: String,

    /// attach a per-run filter-dump pcap capture object when true AND
    /// the caller supplies a capture path
    pub pcap: bool,
}

/// [qemu.netdev.vmnet] — the darwin socket_vmnet backend as data
/// (HNET-04, documented-manual this era: socket_vmnet runs as root
/// exposing vmnet over a UNIX socket; qemu's builtin vmnet-* backends
/// are entitlement-walled on nixpkgs-built qemu).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmnetNetdev {
    /// qemu backend string ("vmnet-socket" — qemu >= 9.0)
    pub mode: String,

    /// PCI device model bound to the netdev
    pub device: String,

    /// Unix socket path for socket_vmnet, typically `/var/run/socket_vmnet`.
    #[serde(rename = "socket-path")]
    pub socket_path: String,

    /// attach a per-run filter-dump pcap capture object when true AND
    /// the caller supplies a capture path
    pub pcap: bool,
}

/// The initrd source and the guest physical address used by QEMU's generic loader.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Initrd {
    /// Filepath of initrd image relative to crate
    pub file: String,

    /// Guest physical address the image loads at (emitted as the generic
    /// loader's `addr=`).  Must sit inside guest RAM, clear of the kernel
    /// (0x40080000) and DTB (0x40000000) placements.
    pub addr: u64,
}

impl Initrd {
    /// Resolve the initrd image path.  Ordinary values pass through
    /// unchanged (workspace-relative — the qemu steps run with the
    /// workspace as cwd); `image:<name>` names an r9-assembled image.
    pub fn resolved_file(&self, arch: Arch) -> Result<PathBuf, String> {
        // D-16: `image:<name>` names an r9-assembled image, placed by the
        // assembler at target/images/<arch>/<name>.paq.  The path stays
        // workspace-relative like every other target/ path (the qemu steps
        // run with the workspace as cwd); the assembler materialises it on
        // demand (main.rs ensure_initrd_image).
        if let Some(name) = self.file.strip_prefix("image:") {
            if name.is_empty() {
                return Err(
                    "qemu initrd: bare `image:` prefix names no image (want image:<name>)"
                        .to_string(),
                );
            }
            crate::image::validate_image_name(name).map_err(|e| e.to_string())?;
            return Ok(crate::image::image_paq(arch, name));
        }
        Ok(PathBuf::from(&self.file))
    }

    /// The `-device` argument placing the image in guest RAM: qemu's generic
    /// loader is machine-agnostic and works for ELF kernels, unlike `-initrd`.
    /// An `image:`-prefixed file emits its resolved path.
    pub fn loader_device_arg(&self, arch: Arch) -> String {
        let file = match self.resolved_file(arch) {
            Ok(path) => path.display().to_string(),
            Err(e) => {
                // Both qemu steps run prepare_initrd_dtb (a Result path)
                // before argv assembly, so a resolution failure surfaces
                // there first; a config fatal here follows the file's
                // eprintln+exit idiom (Configuration::load).
                eprintln!("qemu initrd: {e}");
                exit(1);
            }
        };
        format!("loader,file={},addr={:#x}", file, self.addr)
    }

    /// Path (relative to the workspace) of the DTB copy prepare_initrd_dtb
    /// patches with /chosen linux,initrd-start/end — a target/ build
    /// artifact, never committed; the base DTB blob stays untouched.
    pub fn patched_dtb_path(dtb: &str) -> String {
        let stem = std::path::Path::new(dtb)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "dtb".to_string());
        format!("target/initrd-{stem}.dtb")
    }
}

/// Dist section
/// Selects the boot-image format produced by `cargo xtask dist`:
/// absent or "flat-gzip" = objcopy + gzip flat image (raspi);
/// "elf" = the cargo-built ELF is the boot image, dist is a no-op.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dist {
    /// Boot image format: "flat-gzip" (default when absent) or "elf".
    pub format: Option<String>,

    /// Stage `/boot/bootfs.paq` as a Multiboot2 module. `image:<name>` requests an
    /// assembled archive. Omit the key for a kernel-only ISO.
    pub module: Option<String>,

    /// GRUB passes this string to the kernel as the Multiboot2 command line. Omit the key
    /// for no append; an explicit blank value fails ISO composition.
    pub append: Option<String>,
}

/// the TOML document
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Configuration {
    pub build: Option<Build>,
    pub config: Option<Config>,
    pub link: Option<HashMap<String, String>>,
    pub qemu: Option<Qemu>,
    pub dist: Option<Dist>,
}

impl Configuration {
    pub fn load(filename: String) -> Self {
        let contents = match fs::read_to_string(filename.clone()) {
            Ok(c) => c,
            Err(_) => {
                eprintln!("Could not read file `{filename}`");
                exit(1);
            }
        };
        let config: Configuration = match toml::from_str(&contents) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("TOML: Unable to load data from `{filename}`");
                eprintln!("{e}");
                exit(1);
            }
        };
        config
    }
}

fn apply_build(cmd: &mut Command, rustflags: &mut Vec<String>, config: &Configuration) {
    if let Some(config) = &config.build {
        let target = &config.target;
        cmd.arg("--target").arg(target);
        // Force the integer curve25519-dalek backend to avoid SIMD in kernel code.
        cmd.env("CARGO_CFG_CURVE25519_DALEK_BACKEND", "serial");

        if let Some(flags) = &config.buildflags {
            // add the buildflags to the command
            for f in flags {
                cmd.arg(f);
            }
        }

        if let Some(flags) = &config.rustflags {
            // store the passed rustflags temporarily
            for f in flags {
                rustflags.push(f.to_string());
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FeatureOverrides {
    /// `--features <csv>`; `Some("")` explicitly selects an empty feature set.
    pub features: Option<String>,
    pub spec: Option<PathBuf>,
}

impl FeatureOverrides {
    pub fn is_explicit(&self) -> bool {
        self.features.is_some() || self.spec.is_some()
    }
}

fn normalize_features<I: IntoIterator<Item = String>>(features: I) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for feature in features {
        let feature = feature.trim();
        if feature.is_empty() || out.iter().any(|f| f == feature) {
            continue;
        }
        out.push(feature.to_string());
    }
    out
}

pub fn parse_features_csv(raw: &str) -> Vec<String> {
    normalize_features(raw.split(',').map(str::to_string))
}

pub fn spec_kernel_features(path: &Path) -> Result<Vec<String>, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read spec file `{}`: {e}", path.display()))?;
    let root = JsonParser::new(&text)
        .parse()
        .map_err(|e| format!("invalid JSON in spec file `{}`: {e}", path.display()))?;
    let hardware = match &root {
        Json::Object(entries) => json_get(entries, "hardware"),
        _ => None,
    };
    let Some(Json::Object(hardware)) = hardware else {
        return Err(format!(
            "spec file `{}`: missing `hardware` object",
            path.display()
        ));
    };
    let Some(kernel_features) = json_get(hardware, "kernelFeatures") else {
        return Err(format!(
            "spec file `{}`: missing `hardware.kernelFeatures` array",
            path.display()
        ));
    };
    let Json::Array(items) = kernel_features else {
        return Err(format!(
            "spec file `{}`: `hardware.kernelFeatures` must be an array of strings",
            path.display()
        ));
    };
    let mut features = Vec::with_capacity(items.len());
    for item in items {
        let Json::String(feature) = item else {
            return Err(format!(
                "spec file `{}`: `hardware.kernelFeatures` must be an array of strings",
                path.display()
            ));
        };
        features.push(feature.clone());
    }
    Ok(normalize_features(features))
}

pub fn resolve_features(
    config: Option<&Configuration>,
    overrides: &FeatureOverrides,
) -> Result<Vec<String>, String> {
    let spec_features = match &overrides.spec {
        Some(path) => Some(spec_kernel_features(path)?),
        None => None,
    };
    if let Some(raw) = &overrides.features {
        return Ok(parse_features_csv(raw));
    }
    if let Some(features) = spec_features {
        return Ok(features);
    }
    if let Some(features) =
        config.and_then(|c| c.config.as_ref()).and_then(|c| c.features.as_ref())
    {
        return Ok(normalize_features(features.clone()));
    }
    Ok(Vec::new())
}

pub fn apply_features(cmd: &mut Command, features: &[String]) {
    if features.is_empty() {
        return;
    }
    cmd.arg("--no-default-features");
    cmd.arg("--features");
    cmd.arg(features.join(","));
}

fn json_get<'a>(entries: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    entries.iter().rev().find(|(k, _)| k == key).map(|(_, value)| value)
}

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, bytes: input.as_bytes(), pos: 0 }
    }

    fn parse(mut self) -> Result<Json, String> {
        self.skip_ws();
        let value = self.parse_value()?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(self.err("trailing characters after JSON value"));
        }
        Ok(value)
    }

    fn err(&self, msg: &str) -> String {
        format!("{msg} at byte {}", self.pos)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn expect(&mut self, ch: u8) -> Result<(), String> {
        if self.bytes.get(self.pos) == Some(&ch) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected `{}` at byte {}", ch as char, self.pos))
        }
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), String> {
        if self.input[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err(self.err("invalid literal"))
        }
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.bytes.get(self.pos).copied() {
            None => Err(self.err("unexpected end of input")),
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => Ok(Json::String(self.parse_string()?)),
            Some(b't') => {
                self.expect_literal("true")?;
                Ok(Json::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal("false")?;
                Ok(Json::Bool(false))
            }
            Some(b'n') => {
                self.expect_literal("null")?;
                Ok(Json::Null)
            }
            Some(c) if c == b'-' || c.is_ascii_digit() => self.parse_number(),
            Some(_) => Err(self.err("unexpected character")),
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
        self.expect(b'{')?;
        self.skip_ws();
        let mut entries = Vec::new();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(Json::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect(b':')?;
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(entries));
                }
                _ => return Err(self.err("expected `,` or `}`")),
            }
        }
    }

    fn parse_array(&mut self) -> Result<Json, String> {
        self.expect(b'[')?;
        self.skip_ws();
        let mut items = Vec::new();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            let value = self.parse_value()?;
            items.push(value);
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(self.err("expected `,` or `]`")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let start = self.pos;
            while self.pos < self.bytes.len()
                && !matches!(self.bytes[self.pos], b'"' | b'\\')
                && self.bytes[self.pos] >= 0x20
            {
                self.pos += 1;
            }
            out.push_str(&self.input[start..self.pos]);
            match self.bytes.get(self.pos).copied() {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let Some(esc) = self.bytes.get(self.pos).copied() else {
                        return Err(self.err("unterminated escape"));
                    };
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let unit = self.parse_hex4()?;
                            let code = if (0xD800..=0xDBFF).contains(&unit) {
                                if self.input.get(self.pos..).is_none_or(|s| !s.starts_with("\\u"))
                                {
                                    return Err(self.err("invalid unicode surrogate"));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(self.err("invalid unicode surrogate"));
                                }
                                0x10000
                                    + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00))
                            } else {
                                unit as u32
                            };
                            let ch = char::from_u32(code)
                                .ok_or_else(|| self.err("invalid unicode code point"))?;
                            out.push(ch);
                        }
                        _ => return Err(self.err("invalid escape sequence")),
                    }
                }
                Some(_) => return Err(self.err("control character in string")),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let end = self.pos + 4;
        let digits = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| self.err("truncated unicode escape"))?;
        let text =
            std::str::from_utf8(digits).map_err(|_| self.err("invalid unicode escape"))?;
        let value =
            u16::from_str_radix(text, 16).map_err(|_| self.err("invalid unicode escape"))?;
        self.pos = end;
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos).copied() {
            Some(b'0') => self.pos += 1,
            Some(c) if c.is_ascii_digit() => {
                while self.bytes.get(self.pos).copied().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.err("invalid number")),
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            if !self.bytes.get(self.pos).copied().is_some_and(|b| b.is_ascii_digit()) {
                return Err(self.err("invalid number"));
            }
            while self.bytes.get(self.pos).copied().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos).copied(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos).copied(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.bytes.get(self.pos).copied().is_some_and(|b| b.is_ascii_digit()) {
                return Err(self.err("invalid number"));
            }
            while self.bytes.get(self.pos).copied().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        Ok(Json::Number(self.input[start..self.pos].to_string()))
    }
}

fn apply_platform_config(rustflags: &mut Vec<String>, config: &Configuration) {
    if let Some(config) = &config.config {
        if let Some(platform) = &config.platform {
            rustflags.push("--cfg".into());
            rustflags.push(format!("platform=\"{platform}\""));
        }

        if let Some(devices) = &config.dev {
            for dev in devices {
                rustflags.push("--cfg".into());

                rustflags.push(format!("dev_{dev}"));
            }
        }

        if let Some(ips) = &config.ip {
            for ip in ips {
                rustflags.push("--cfg".into());

                rustflags.push(format!("ip_{ip}"));
            }
        }
        if let Some(links) = &config.link {
            for link in links {
                rustflags.push("--cfg".into());

                rustflags.push(format!("link_{link}"));
            }
        }

        if let Some(nodevs) = &config.nodev {
            for nodev in nodevs {
                rustflags.push("--cfg".into());

                rustflags.push(format!("nodev_{nodev}"));
            }
        }

        if let Some(nouarts) = &config.nouart {
            for nouart in nouarts {
                rustflags.push("--cfg".into());

                rustflags.push(format!("nouart_{nouart}"));
            }
        }
    }
}

fn apply_link(
    rustflags: &mut Vec<String>,
    config: &Configuration,
    target: &str,
    profile: &Profile,
    workspace_path: &str,
) {
    // we don't need to handle the linker script for clippy
    if let Some(link) = &config.link {
        let filename = link["script"].clone();

        // do we have a linker script ?
        if !filename.is_empty() {
            let mut contents = match fs::read_to_string(format!("{workspace_path}/{filename}")) {
                Ok(c) => c,
                Err(_) => {
                    eprintln!("Could not read file `{filename}`");
                    exit(1);
                }
            };

            // replace the placeholders with the values from the TOML
            if let Some(link) = &config.link {
                for l in link.iter() {
                    match l.0.as_str() {
                        "arch" => contents = contents.replace("${ARCH}", l.1),
                        "load-address" => contents = contents.replace("${LOAD-ADDRESS}", l.1),
                        "script" => {} // do nothing for the script option
                        _ => eprintln!("ignoring unknown option '{} = {}'", l.0, l.1),
                    }
                }
            }

            // construct the path to the target directory
            let path = format!(
                "{}/target/{}/{}",
                workspace_path,
                target,
                profile.to_string().to_lowercase()
            );

            // make sure the target directory exists
            if !std::path::Path::new(&path).exists() {
                // if not, create it
                let _ = create_dir_all(&path);
            }

            // everything is setup, now create the linker script
            // in the target directory
            let mut file = File::create(format!("{path}/kernel.ld")).unwrap();
            let _ = file.write_all(contents.as_bytes());

            // pass the script path to the rustflags
            rustflags.push(format!("-Clink-args=-T{path}/kernel.ld"));
        }
    }
}

/// Per-invocation qemu overrides: values that beat the TOML [qemu]
/// keys at emission time. The full resolution chain (CLI flag > R9_ACCEL /
/// R9_CPU env > TOML > built-in default) is assembled by the caller in main.
#[derive(Debug, Default)]
pub struct QemuOverrides {
    pub accel: Option<String>,
    pub cpu: Option<String>,
}

fn apply_qemu_config(
    cmd: &mut Command,
    config: &Configuration,
    overrides: &QemuOverrides,
    arch: Arch,
) {
    if let Some(config) = &config.qemu {
        if let Some(machine) = &config.machine {
            cmd.arg("-M");
            cmd.arg(machine);
        }
        // A per-invocation override beats the TOML value.
        if let Some(accel) = overrides.accel.as_ref().or(config.accel.as_ref()) {
            cmd.arg("-accel");
            cmd.arg(accel);
        }
        if let Some(cpu) = overrides.cpu.as_ref().or(config.cpu.as_ref()) {
            cmd.arg("-cpu");
            cmd.arg(cpu);
        }
        if let Some(smp) = &config.smp {
            cmd.arg("-smp");
            cmd.arg(smp.to_string());
        }
        if let Some(memory) = &config.memory {
            cmd.arg("-m");
            cmd.arg(memory);
        }
        if let Some(dtb) = &config.dtb {
            cmd.arg("-dtb");
            // With an initrd configured the kernel needs the /chosen
            // linux,initrd-start/end properties, so qemu gets the patched
            // copy prepare_initrd_dtb produced, never the bare base blob.
            match &config.initrd {
                Some(_) => cmd.arg(Initrd::patched_dtb_path(dtb)),
                None => cmd.arg(dtb),
            };
        }
        if let Some(initrd) = &config.initrd {
            cmd.arg("-device");
            cmd.arg(initrd.loader_device_arg(arch));
        }
        // Verbatim extra tokens ride AFTER the structured keys — never
        // before them (an override of the same flag stays possible).
        if let Some(extra) = &config.extra {
            for arg in extra {
                cmd.arg(arg);
            }
        }
    }
}

/// Build the selected QEMU network arguments or exit on an invalid or missing mode. The
/// standalone emitter calls the checked builder directly to add its own usage message.
pub fn netdev_args(config: &Configuration, mode: &str, pcap_path: Option<&str>) -> Vec<String> {
    match netdev_args_checked(config, mode, pcap_path) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("qemu netdev: {e}");
            exit(1);
        }
    }
}

/// The pure, testable core of netdev_args (the emitter bin prints its
/// own usage line from the Err).  pcap gating: the filter-dump object
/// exists only when the mode table's pcap is true AND the caller
/// supplies a capture path — a path alone (pcap = false) emits
/// nothing, and the table's pcap = true alone emits nothing.
pub fn netdev_args_checked(
    config: &Configuration,
    mode: &str,
    pcap_path: Option<&str>,
) -> Result<Vec<String>, String> {
    let Some(netdev) = config.qemu.as_ref().and_then(|q| q.netdev.as_ref()) else {
        return Err("no [qemu.netdev] table in this config".to_string());
    };
    let (netdev_token, device, pcap) = match mode {
        "slirp" => {
            let Some(t) = netdev.slirp.as_ref() else {
                return Err(
                    "netdev mode `slirp` has no [qemu.netdev.slirp] table in this config"
                        .to_string(),
                );
            };
            let mut token = format!("{},id=n0", t.mode);
            for fwd in &t.hostfwd {
                token.push_str(",hostfwd=");
                token.push_str(fwd);
            }
            (token, &t.device, t.pcap)
        }
        "tap" => {
            let Some(t) = netdev.tap.as_ref() else {
                return Err(
                    "netdev mode `tap` has no [qemu.netdev.tap] table in this config".to_string()
                );
            };
            (
                format!("{},id=n0,br={},helper={}", t.mode, t.br, t.helper),
                &t.device,
                t.pcap,
            )
        }
        "vmnet" => {
            let Some(t) = netdev.vmnet.as_ref() else {
                return Err(
                    "netdev mode `vmnet` has no [qemu.netdev.vmnet] table in this config"
                        .to_string(),
                );
            };
            (format!("{},id=n0,path={}", t.mode, t.socket_path), &t.device, t.pcap)
        }
        _ => {
            return Err(format!("unknown netdev mode `{mode}`: want slirp|tap|vmnet"));
        }
    };
    let mut args = vec!["-netdev".to_string(), netdev_token];
    args.push("-device".to_string());
    args.push(format!("{device},netdev=n0"));
    if pcap {
        if let Some(path) = pcap_path {
            args.push("-object".to_string());
            args.push(format!("filter-dump,id=f0,netdev=n0,file={path}"));
        }
    }
    Ok(args)
}

/// Both q35 boot paths use the configured default mode and a separate capture path per
/// step.
pub fn apply_netdev(cmd: &mut Command, config: &Configuration, pcap_path: &str) {
    let q35 = config.config.as_ref().and_then(|c| c.platform.as_deref()) == Some("q35");
    if !q35 {
        return;
    }
    let Some(netdev) = config.qemu.as_ref().and_then(|q| q.netdev.as_ref()) else {
        return;
    };
    for arg in netdev_args(config, &netdev.default, Some(pcap_path)) {
        cmd.arg(arg);
    }
}

/// virt qemu resolution shared by QemuStep and BootTestStep: the accel
/// override chain completes here (CLI flag / R9_ACCEL > TOML > tcg), and
/// under hvf the effective config swaps the GICv2 machine/dtb pair for the
/// committed gicv3 shapes — qemu 11.1.2's hvf accel rejects GICv2 and
/// accepts only -cpu host, and the kernel's GICv3 driver now covers it.
/// The returned Configuration is the one prepare_initrd_dtb and the apply
/// path must see (the patched-DTB copy derives from the swapped blob).
pub fn virt_resolved(
    config: &Configuration,
    accel_override: &Option<String>,
    cpu_override: &Option<String>,
) -> (Configuration, QemuOverrides) {
    let toml = config.qemu.as_ref();
    let accel = accel_override
        .clone()
        .or_else(|| toml.and_then(|q| q.accel.clone()))
        .unwrap_or_else(|| "tcg".to_string());
    let config = hvf_effective_config(config, &accel);
    // -cpu: the per-invocation override wins; under hvf the only model qemu
    // accepts is host (the TOML's cortex-a72 is the TCG reference, so it
    // must NOT win here); otherwise TOML > built-in cortex-a72.
    let cpu = cpu_override
        .clone()
        .or_else(|| {
            if accel == "hvf" { None } else { config.qemu.as_ref().and_then(|q| q.cpu.clone()) }
        })
        .unwrap_or_else(|| if accel == "hvf" { "host".to_string() } else { "cortex-a72".to_string() });
    (config, QemuOverrides { accel: Some(accel), cpu: Some(cpu) })
}

/// The hvf effective config: swap the GICv2 machine/dtb pair for the gicv3
/// shapes.  Non-default TOML values pass through untouched (a gicv3 profile
/// is already hvf-shaped), and non-hvf accels pass through wholesale.
fn hvf_effective_config(config: &Configuration, accel: &str) -> Configuration {
    let mut config = config.clone();
    if accel != "hvf" {
        return config;
    }
    if let Some(q) = config.qemu.as_mut() {
        if q.machine.as_deref() == Some("virt,gic-version=2") {
            q.machine = Some("virt,gic-version=3".to_string());
        }
        if q.dtb.as_deref() == Some("aarch64/lib/virt-gicv2.dtb") {
            q.dtb = Some("aarch64/lib/virt-gicv3.dtb".to_string());
        }
    }
    config
}

fn apply_rustflags(cmd: &mut Command, rustflags: &[String]) {
    // pass the collected rustflags
    // !! this overrides the build.rustflags from the target Cargo.toml !!
    if !rustflags.is_empty() {
        let flat = rustflags.join(" ");
        cmd.arg("--config");
        cmd.arg(format!("build.rustflags='{flat}'"));
    }
}

/// Host-side initrd DTB patch.  When [qemu] carries an
/// initrd, copy the profile's DTB into target/ and set /chosen
/// linux,initrd-start/end with fdtput (from dtc, supplied by the nix
/// devshell).  The kernel's property_value_as_u64 reads each property as one
/// 8-byte big-endian cell; dtc has no 8-byte property type (its `l` is a
/// 4-byte size modifier and silently truncates u64s), so each u64 is written
/// as two 32-bit cells, high word first — byte-identical to one BE u64.
/// Returns the patched DTB path relative to the workspace, or None when no
/// initrd is configured.  The qemu steps call this BEFORE assembling argv so
/// a patch failure never reaches a qemu launch.
pub fn prepare_initrd_dtb(
    config: &Configuration,
    workspace_path: &str,
    arch: Arch,
) -> Result<Option<String>, DynError> {
    let Some(qemu) = &config.qemu else { return Ok(None) };
    let Some(initrd) = &qemu.initrd else { return Ok(None) };
    let Some(dtb) = &qemu.dtb else {
        return Err("[qemu] initrd requires a [qemu] dtb to patch the /chosen properties into"
            .into());
    };

    let resolved = initrd.resolved_file(arch)?;
    let image = std::path::Path::new(workspace_path).join(resolved);
    let size = fs::metadata(&image).map_err(|e| format!("initrd image {}: {e}", initrd.file))?.len();
    let patched = Initrd::patched_dtb_path(dtb);
    if let Some(parent) = std::path::Path::new(&patched).parent() {
        create_dir_all(format!("{workspace_path}/{}", parent.display()))?;
    }
    fs::copy(format!("{workspace_path}/{dtb}"), format!("{workspace_path}/{patched}"))
        .map_err(|e| format!("copy {dtb} -> {patched}: {e}"))?;

    let end = initrd.addr + size;
    for (prop, value) in [("linux,initrd-start", initrd.addr), ("linux,initrd-end", end)] {
        let hi = (value >> 32) as u32;
        let lo = value as u32;
        let status = Command::new("fdtput")
            .arg("-t")
            .arg("x")
            .arg(format!("{workspace_path}/{patched}"))
            .arg("/chosen")
            .arg(prop)
            .arg(format!("{hi:#x}"))
            .arg(format!("{lo:#x}"))
            .status()
            .map_err(|e| format!("spawn fdtput (the nix devshell provides dtc): {e}"))?;
        if !status.success() {
            return Err(format!("fdtput {prop} on {patched} failed: {status}").into());
        }
    }
    Ok(Some(patched))
}

pub fn apply_to_clippy_step(
    cmd: &mut Command,
    config: &Configuration,
    overrides: &FeatureOverrides,
) -> Result<(), String> {
    let features = resolve_features(Some(config), overrides)?;
    let mut rustflags: Vec<String> = Vec::new();
    apply_platform_config(&mut rustflags, config);
    apply_features(cmd, &features);
    apply_rustflags(cmd, &rustflags);
    Ok(())
}

/// The host-test leg's cfg set: the profile's platform/dev/... cfgs only
/// (no link script, no build-std, no path remap -- a host `cargo test`
/// links against std).  Same flag source as the build step, so a test
/// run under a profile sees exactly the cfgs that profile's kernel has.
pub fn apply_to_test_step(cmd: &mut Command, config: &Configuration) {
    let features = resolve_features(Some(config), &FeatureOverrides::default())
        .expect("no overrides, TOML features cannot fail");
    let mut rustflags: Vec<String> = Vec::new();
    apply_platform_config(&mut rustflags, config);
    apply_features(cmd, &features);
    apply_rustflags(cmd, &rustflags);
}

pub fn apply_to_build_step(
    cmd: &mut Command,
    config: &Configuration,
    target: &str,
    profile: &Profile,
    workspace_path: &str,
    overrides: &FeatureOverrides,
) -> Result<(), String> {
    let features = resolve_features(Some(config), overrides)?;
    let mut rustflags: Vec<String> = Vec::new();
    apply_build(cmd, &mut rustflags, config);
    apply_platform_config(&mut rustflags, config);
    apply_features(cmd, &features);
    apply_link(&mut rustflags, config, target, profile, workspace_path);
    apply_path_remap(&mut rustflags, workspace_path);
    apply_rustflags(cmd, &rustflags);
    Ok(())
}

pub fn apply_to_check_step(cmd: &mut Command, overrides: &FeatureOverrides) -> Result<(), String> {
    if !overrides.is_explicit() {
        return Ok(());
    }
    let features = resolve_features(None, overrides)?;
    apply_features(cmd, &features);
    Ok(())
}

/// Reproducible kernel bytes: rustc embeds absolute source paths (panic
/// locations, symbol/module hashes), and a nix sandbox build directory
/// differs on every build, so two builds of one source never matched byte
/// for byte.  Remap the build directory and the workspace to fixed
/// prefixes.  When several remaps match, rustc applies the last one, so the
/// more specific workspace remap goes after the NIX_BUILD_TOP one.
/// The flags ride build.rustflags (apply_rustflags), never RUSTFLAGS: the
/// env var would replace the --cfg set wholesale.
fn apply_path_remap(rustflags: &mut Vec<String>, workspace_path: &str) {
    if let Ok(top) = std::env::var("NIX_BUILD_TOP") {
        if !top.is_empty() && !top.contains(char::is_whitespace) {
            rustflags.push(format!("--remap-path-prefix={top}=/build"));
        }
    }
    if !workspace_path.is_empty() && !workspace_path.contains(char::is_whitespace) {
        rustflags.push(format!("--remap-path-prefix={workspace_path}=/r9"));
    }
}

pub fn apply_to_qemu_step_with_overrides(
    cmd: &mut Command,
    config: &Configuration,
    overrides: &QemuOverrides,
    arch: Arch,
) {
    apply_qemu_config(cmd, config, overrides, arch);
}

/// Both aarch64 virt boot paths attach a modern virtio-net PCI device and capture its
/// traffic. Unlike q35, virt uses fixed slirp arguments. Each step supplies its own pcap
/// path.
pub fn apply_virt_netdev(cmd: &mut Command, config: &Configuration, pcap_path: &str) {
    let virt = config.config.as_ref().and_then(|c| c.platform.as_deref()) == Some("virt");
    if !virt {
        return;
    }
    cmd.arg("-netdev").arg("user,id=n0");
    cmd.arg("-device").arg("virtio-net-pci-non-transitional,netdev=n0");
    cmd.arg("-object").arg(format!("filter-dump,id=f0,netdev=n0,file={pcap_path}"));
}

#[cfg(test)]
mod tests {
    use super::{
        Configuration, FeatureOverrides, Initrd, QemuOverrides, apply_to_build_step,
        apply_to_check_step, apply_to_clippy_step, apply_to_qemu_step_with_overrides,
        parse_features_csv, resolve_features,
    };

    /// Parse a TOML document and return the qemu argv it would emit.
    fn qemu_argv(toml_doc: &str) -> Vec<String> {
        let config: Configuration = toml::from_str(toml_doc).expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-aarch64");
        apply_to_qemu_step_with_overrides(&mut cmd, &config, &QemuOverrides::default(), crate::Arch::Aarch64);
        cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    /// A [qemu] section carrying all six keys (machine/accel/cpu/smp/
    /// memory/dtb) emits each as its qemu flag, in this order, after -M.
    #[test]
    fn qemu_full_keys_emit_all_flags() {
        let args = qemu_argv(
            r#"
                [qemu]
                machine = "virt,gic-version=2"
                accel = "tcg"
                cpu = "cortex-a72"
                smp = 1
                memory = "1024M"
                dtb = "aarch64/lib/virt-gicv2.dtb"
            "#,
        );
        assert_eq!(
            args,
            vec![
                "-M",
                "virt,gic-version=2",
                "-accel",
                "tcg",
                "-cpu",
                "cortex-a72",
                "-smp",
                "1",
                "-m",
                "1024M",
                "-dtb",
                "aarch64/lib/virt-gicv2.dtb",
            ]
        );
    }

    /// A [qemu] initrd table emits the generic-loader
    /// `-device` (qemu's `-initrd` never delivers for ELF kernels) and hands
    /// qemu the patched DTB copy in target/ in place of the base blob — one
    /// edit covers QemuStep and BootTestStep (both share the apply path).
    #[test]
    fn qemu_initrd_emits_loader_and_patched_dtb() {
        let args = qemu_argv(
            r#"
                [qemu]
                machine = "virt,gic-version=2"
                accel = "tcg"
                cpu = "cortex-a72"
                smp = 1
                memory = "1024M"
                dtb = "aarch64/lib/virt-gicv2.dtb"
                initrd = { file = "aarch64/lib/probe-initrd.txt", addr = 0x48000000 }
            "#,
        );
        assert_eq!(
            args,
            vec![
                "-M",
                "virt,gic-version=2",
                "-accel",
                "tcg",
                "-cpu",
                "cortex-a72",
                "-smp",
                "1",
                "-m",
                "1024M",
                "-dtb",
                "target/initrd-virt-gicv2.dtb",
                "-device",
                "loader,file=aarch64/lib/probe-initrd.txt,addr=0x48000000",
            ]
        );
    }

    /// `image:<name>` resolves under the configured architecture's image directory
    /// without reading any source files.
    #[test]
    fn initrd_image_scheme_resolves_under_target_images() {
        let initrd = Initrd { file: "image:smoke".to_string(), addr: 0x48000000 };
        assert_eq!(
            initrd.resolved_file(crate::Arch::Aarch64).unwrap(),
            std::path::PathBuf::from("target/images/aarch64/smoke.paq")
        );
        assert_eq!(
            initrd.resolved_file(crate::Arch::X86_64).unwrap(),
            std::path::PathBuf::from("target/images/x86_64/smoke.paq")
        );
        let bare = Initrd { file: "image:".to_string(), addr: 0 };
        let err = bare.resolved_file(crate::Arch::Aarch64).unwrap_err();
        assert!(err.contains("image:"), "{err}");
        for name in ["image:../../escape", "image:a/b", "image:.."] {
            let initrd = Initrd { file: name.to_string(), addr: 0 };
            let err = initrd.resolved_file(crate::Arch::Aarch64).unwrap_err();
            assert!(
                err.contains("single normal path component"),
                "{name}: {err}"
            );
        }
    }

    /// Backward compatibility: a [qemu] section with only today's machine/dtb
    /// keys emits exactly -M and -dtb and nothing else — the regression guard
    /// for every existing config TOML.
    #[test]
    fn qemu_minimal_keys_emit_only_machine_and_dtb() {
        let args =
            qemu_argv("[qemu]\nmachine = \"raspi3b\"\ndtb = \"aarch64/lib/bcm2710-rpi-3-b.dtb\"\n");
        assert_eq!(args, vec!["-M", "raspi3b", "-dtb", "aarch64/lib/bcm2710-rpi-3-b.dtb"]);
    }

    /// Only virt configurations receive the PCI NIC and filter-dump arguments.
    #[test]
    fn virt_netdev_stanza_is_virt_only() {
        let virt: Configuration = toml::from_str(
            "[config]\nplatform = \"virt\"\n[qemu]\nmachine = \"virt,gic-version=2\"\n",
        )
        .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-aarch64");
        super::apply_virt_netdev(&mut cmd, &virt, "target/boot-test-virt.pcap");
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            vec![
                "-netdev",
                "user,id=n0",
                "-device",
                "virtio-net-pci-non-transitional,netdev=n0",
                "-object",
                "filter-dump,id=f0,netdev=n0,file=target/boot-test-virt.pcap",
            ]
        );

        let raspi: Configuration =
            toml::from_str("[config]\nplatform = \"raspi3b\"\n[qemu]\nmachine = \"raspi3b\"\n")
                .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-aarch64");
        super::apply_virt_netdev(&mut cmd, &raspi, "target/qemu-default.pcap");
        assert_eq!(cmd.get_args().count(), 0);
    }

    /// Check the default slirp arguments and forwarding rules emitted from q35
    /// configuration.
    #[test]
    fn q35_netdev_stanza_emits_from_data() {
        let q35: Configuration = toml::from_str(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = [\"tcp:127.0.0.1:17010-:17010\", \
             \"tcp:127.0.0.1:5670-:567\"]\npcap = true\n",
        )
        .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-x86_64");
        super::apply_netdev(&mut cmd, &q35, "target/boot-test-q35shell.pcap");
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            vec![
                "-netdev",
                "user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567",
                "-device",
                "virtio-net-pci-non-transitional,netdev=n0",
                "-object",
                "filter-dump,id=f0,netdev=n0,file=target/boot-test-q35shell.pcap",
            ]
        );
        let mut cmd = std::process::Command::new("qemu-system-x86_64");
        super::apply_netdev(&mut cmd, &q35, "target/qemu-q35shell.pcap");
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.last().is_some_and(|a| a.ends_with("file=target/qemu-q35shell.pcap")));

        let nocap: Configuration = toml::from_str(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = [\"tcp:127.0.0.1:17010-:17010\", \
             \"tcp:127.0.0.1:5670-:567\"]\npcap = false\n",
        )
        .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-x86_64");
        super::apply_netdev(&mut cmd, &nocap, "target/qemu-q35shell.pcap");
        assert_eq!(cmd.get_args().count(), 4);

        let virt: Configuration = toml::from_str(
            "[config]\nplatform = \"virt\"\n[qemu]\nmachine = \"virt,gic-version=2\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = []\npcap = true\n",
        )
        .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-x86_64");
        super::apply_netdev(&mut cmd, &virt, "target/qemu-virt.pcap");
        assert_eq!(cmd.get_args().count(), 0);
    }

    /// A missing required slirp field must fail during deserialization.
    #[test]
    fn q35_netdev_table_requires_all_three_keys() {
        let bad = toml::from_str::<Configuration>(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\npcap = true\n",
        );
        let err = bad.expect_err("a slirp table without hostfwd must not deserialize");
        assert!(
            err.to_string().contains("hostfwd"),
            "serde must name the missing sub-table key: {err}"
        );
    }

    /// The in-process boot paths require a default selector.
    #[test]
    fn netdev_table_requires_default_key() {
        let bad = toml::from_str::<Configuration>(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev.slirp]\nmode \
             = \"user\"\ndevice = \"virtio-net-pci-non-transitional\"\nhostfwd = []\npcap = \
             true\n",
        );
        let err = bad.expect_err("a netdev table without default must not deserialize");
        assert!(
            err.to_string().contains("default"),
            "serde must name the missing default key: {err}"
        );
    }

    /// Capture requires both a request in the table and a path from the caller.
    #[test]
    fn netdev_args_without_pcap_path_emits_no_filter_dump() {
        let q35: Configuration = toml::from_str(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = [\"tcp:127.0.0.1:17010-:17010\", \
             \"tcp:127.0.0.1:5670-:567\"]\npcap = true\n",
        )
        .expect("test TOML must parse");
        let args = super::netdev_args_checked(&q35, "slirp", None).expect("slirp must emit");
        assert_eq!(
            args,
            vec![
                "-netdev",
                "user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567",
                "-device",
                "virtio-net-pci-non-transitional,netdev=n0",
            ]
        );
    }

    /// The in-process front end and standalone builder must agree on the default mode.
    #[test]
    fn netdev_args_matches_apply_netdev_default_path() {
        let q35: Configuration = toml::from_str(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = [\"tcp:127.0.0.1:17010-:17010\", \
             \"tcp:127.0.0.1:5670-:567\"]\npcap = true\n",
        )
        .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-x86_64");
        super::apply_netdev(&mut cmd, &q35, "target/qemu-q35shell.pcap");
        let via_apply: Vec<String> =
            cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let via_builder =
            super::netdev_args(&q35, "slirp", Some("target/qemu-q35shell.pcap"));
        assert_eq!(via_apply, via_builder);
    }

    /// Preserve the configured bridge and helper in the tap arguments.
    #[test]
    fn netdev_args_tap_emits_br_and_helper_verbatim() {
        let q35: Configuration = toml::from_str(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = []\npcap = true\n[qemu.netdev.tap]\n\
             mode = \"tap\"\ndevice = \"virtio-net-pci-non-transitional\"\nbr = \"br0\"\nhelper \
             = \"/run/wrappers/bin/qemu-bridge-helper\"\npcap = true\n",
        )
        .expect("test TOML must parse");
        let args = super::netdev_args_checked(&q35, "tap", Some("/tmp/probe.pcap"))
            .expect("tap must emit");
        assert_eq!(
            args,
            vec![
                "-netdev",
                "tap,id=n0,br=br0,helper=/run/wrappers/bin/qemu-bridge-helper",
                "-device",
                "virtio-net-pci-non-transitional,netdev=n0",
                "-object",
                "filter-dump,id=f0,netdev=n0,file=/tmp/probe.pcap",
            ]
        );
        // No path, no filter-dump — the caller places the capture.
        let bare = super::netdev_args_checked(&q35, "tap", None).expect("tap must emit");
        assert_eq!(bare.len(), 4);
    }

    /// Check the Darwin socket_vmnet arguments without starting a VM.
    #[test]
    fn netdev_args_vmnet_emits_socket_path() {
        let q35: Configuration = toml::from_str(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = []\npcap = true\n[qemu.netdev.vmnet]\n\
             mode = \"vmnet-socket\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nsocket-path = \"/var/run/socket_vmnet\"\npcap \
             = false\n",
        )
        .expect("test TOML must parse");
        let args = super::netdev_args_checked(&q35, "vmnet", Some("/tmp/probe.pcap"))
            .expect("vmnet must emit");
        assert_eq!(
            args,
            vec![
                "-netdev",
                "vmnet-socket,id=n0,path=/var/run/socket_vmnet",
                "-device",
                "virtio-net-pci-non-transitional,netdev=n0",
            ]
        );
    }

    /// Unknown selectors must report the available modes.
    #[test]
    fn netdev_args_unknown_mode_is_a_loud_error() {
        let q35: Configuration = toml::from_str(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev]\ndefault = \
             \"slirp\"\n[qemu.netdev.slirp]\nmode = \"user\"\ndevice = \
             \"virtio-net-pci-non-transitional\"\nhostfwd = []\npcap = true\n",
        )
        .expect("test TOML must parse");
        let err = super::netdev_args_checked(&q35, "bogus", None)
            .expect_err("an unknown mode must never emit");
        assert!(
            err.contains("slirp|tap|vmnet"),
            "the error must list the valid modes: {err}"
        );
        let err = super::netdev_args_checked(&q35, "tap", None)
            .expect_err("a selector without its table must never emit");
        assert!(
            err.contains("[qemu.netdev.tap]"),
            "the error must name the absent table: {err}"
        );
    }

    /// A tap table requires both a bridge and a helper.
    #[test]
    fn netdev_tap_table_requires_br_and_helper() {
        let bad = toml::from_str::<Configuration>(
            "[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n[qemu.netdev.tap]\nmode = \
             \"tap\"\ndevice = \"virtio-net-pci-non-transitional\"\nbr = \"br0\"\npcap = true\n",
        );
        let err = bad.expect_err("a tap table without helper must not deserialize");
        assert!(
            err.to_string().contains("helper"),
            "serde must name the missing helper key: {err}"
        );
    }

    /// Keep extra arguments in order after the structured options.
    #[test]
    fn q35_extra_args_emit_verbatim_after_structured_keys() {
        let args = qemu_argv(
            r#"
                [qemu]
                machine = "q35"
                accel = "kvm"
                cpu = "host"
                smp = 1
                memory = "1024M"
                extra = ["-global", "q35-pcihost.MCFG=0xe0000000"]
            "#,
        );
        assert_eq!(
            args,
            vec![
                "-M",
                "q35",
                "-accel",
                "kvm",
                "-cpu",
                "host",
                "-smp",
                "1",
                "-m",
                "1024M",
                "-global",
                "q35-pcihost.MCFG=0xe0000000",
            ]
        );
    }

    /// Missing optional tables must add no arguments.
    #[test]
    fn minimal_qemu_section_emits_neither_netdev_nor_extra() {
        let args =
            qemu_argv("[qemu]\nmachine = \"raspi3b\"\ndtb = \"aarch64/lib/bcm2710-rpi-3-b.dtb\"\n");
        assert_eq!(args, vec!["-M", "raspi3b", "-dtb", "aarch64/lib/bcm2710-rpi-3-b.dtb"]);
        let config: Configuration =
            toml::from_str("[config]\nplatform = \"q35\"\n[qemu]\nmachine = \"q35\"\n")
                .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-x86_64");
        super::apply_netdev(&mut cmd, &config, "target/qemu-q35.pcap");
        assert_eq!(cmd.get_args().count(), 0);
    }

    /// The [dist] section's format key parses to Some("elf") ("elf"
    /// selects the ELF-as-boot-image dist path; the flat-gzip default for an
    /// absent section is decided by the consumer).
    #[test]
    fn dist_format_elf_parses() {
        let config: Configuration =
            toml::from_str("[dist]\nformat = \"elf\"\n").expect("test TOML must parse");
        assert_eq!(config.dist.as_ref().and_then(|d| d.format.as_deref()), Some("elf"));
    }

    /// An absent [dist] section parses to None.
    #[test]
    fn dist_absent_parses_to_none() {
        let config: Configuration =
            toml::from_str("[qemu]\nmachine = \"raspi3b\"\n").expect("test TOML must parse");
        assert!(config.dist.is_none());
    }

    /// Emission-layer precedence: an explicit override beats the TOML
    /// value; a None override leaves the TOML value in place.
    #[test]
    fn qemu_overrides_beat_toml() {
        let config: Configuration =
            toml::from_str("[qemu]\naccel = \"tcg\"\ncpu = \"cortex-a72\"\n")
                .expect("test TOML must parse");
        let mut cmd = std::process::Command::new("qemu-system-aarch64");
        let overrides = QemuOverrides { accel: Some("kvm".to_string()), cpu: None };
        apply_to_qemu_step_with_overrides(&mut cmd, &config, &overrides, crate::Arch::Aarch64);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, vec!["-accel", "kvm", "-cpu", "cortex-a72"]);
    }

    const VIRT_TOML: &str = r#"
        [qemu]
        machine = "virt,gic-version=2"
        accel = "tcg"
        cpu = "cortex-a72"
        smp = 1
        memory = "1024M"
        dtb = "aarch64/lib/virt-gicv2.dtb"
    "#;

    /// hvf resolution swaps the GICv2 machine/dtb pair for the gicv3 shapes
    /// and forces -cpu host over the TOML's TCG reference (qemu's hvf accel
    /// rejects both GICv2 and non-host CPU models).
    #[test]
    fn virt_resolved_hvf_swaps_machine_dtb_and_cpu() {
        let config: Configuration = toml::from_str(VIRT_TOML).expect("test TOML must parse");
        let (effective, overrides) =
            super::virt_resolved(&config, &Some("hvf".to_string()), &None);
        let qemu = effective.qemu.expect("qemu section survives");
        assert_eq!(qemu.machine.as_deref(), Some("virt,gic-version=3"));
        assert_eq!(qemu.dtb.as_deref(), Some("aarch64/lib/virt-gicv3.dtb"));
        assert_eq!(overrides.accel.as_deref(), Some("hvf"));
        assert_eq!(overrides.cpu.as_deref(), Some("host"));
        // The TOML source of truth is untouched (the clone is the swap).
        assert_eq!(
            config.qemu.as_ref().and_then(|q| q.machine.as_deref()),
            Some("virt,gic-version=2")
        );
    }

    /// tcg resolution is the identity: TOML machine/dtb/cpu pass through and
    /// the defaults only fill gaps.
    #[test]
    fn virt_resolved_tcg_passes_through() {
        let config: Configuration = toml::from_str(VIRT_TOML).expect("test TOML must parse");
        let (effective, overrides) = super::virt_resolved(&config, &None, &None);
        let qemu = effective.qemu.expect("qemu section survives");
        assert_eq!(qemu.machine.as_deref(), Some("virt,gic-version=2"));
        assert_eq!(qemu.dtb.as_deref(), Some("aarch64/lib/virt-gicv2.dtb"));
        assert_eq!(overrides.accel.as_deref(), Some("tcg"));
        assert_eq!(overrides.cpu.as_deref(), Some("cortex-a72"));
    }

    /// A per-invocation --cpu beats even the hvf host default (qemu itself
    /// then reports an invalid model — the override is the user's intent).
    #[test]
    fn virt_resolved_cpu_override_beats_hvf_default() {
        let config: Configuration = toml::from_str(VIRT_TOML).expect("test TOML must parse");
        let (_effective, overrides) = super::virt_resolved(
            &config,
            &Some("hvf".to_string()),
            &Some("cortex-a72".to_string()),
        );
        assert_eq!(overrides.cpu.as_deref(), Some("cortex-a72"));
    }

    /// An already-gicv3 TOML is hvf-shaped: no swap, only -cpu host applies.
    #[test]
    fn virt_resolved_hvf_leaves_gicv3_toml_untouched() {
        let config: Configuration = toml::from_str(
            "[qemu]\nmachine = \"virt,gic-version=3\"\ndtb = \"aarch64/lib/virt-gicv3.dtb\"\n",
        )
        .expect("test TOML must parse");
        let (effective, overrides) =
            super::virt_resolved(&config, &Some("hvf".to_string()), &None);
        let qemu = effective.qemu.expect("qemu section survives");
        assert_eq!(qemu.machine.as_deref(), Some("virt,gic-version=3"));
        assert_eq!(qemu.dtb.as_deref(), Some("aarch64/lib/virt-gicv3.dtb"));
        assert_eq!(overrides.cpu.as_deref(), Some("host"));
    }

    fn feature_flags(args: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--no-default-features" {
                out.push(args[i].clone());
            } else if args[i] == "--features" {
                out.push(args[i].clone());
                i += 1;
                out.push(args.get(i).cloned().unwrap_or_default());
            }
            i += 1;
        }
        out
    }

    fn build_args(toml_doc: &str, overrides: &FeatureOverrides) -> Result<Vec<String>, String> {
        let config: Configuration = toml::from_str(toml_doc).expect("test TOML must parse");
        let mut cmd = std::process::Command::new("cargo");
        apply_to_build_step(
            &mut cmd,
            &config,
            "aarch64-unknown-none-elf",
            &crate::Profile::Debug,
            "",
            overrides,
        )?;
        Ok(cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect())
    }

    fn temp_spec(name: &str, contents: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "xtask-spec-{}-{name}-{unique}.json",
            std::process::id()
        ));
        std::fs::write(&path, contents).expect("write temp spec");
        path
    }

    /// Dedup preserves first occurrence; feature flags emit no-default-features.
    #[test]
    fn toml_features_emit_no_default_features_and_csv() {
        let args = build_args(
            "[config]\nfeatures = [\"board-virt\", \" drv-virtio \", \"\", \"board-virt\"]\n",
            &FeatureOverrides::default(),
        )
        .expect("build args");
        assert_eq!(
            feature_flags(&args),
            vec!["--no-default-features", "--features", "board-virt,drv-virtio"]
        );
        assert_eq!(
            parse_features_csv(" cli-a, ,cli-b,cli-a "),
            vec!["cli-a".to_string(), "cli-b".to_string()]
        );
    }

    #[test]
    fn bare_build_without_features_keeps_cargo_defaults() {
        let args = build_args("[config]\nplatform = \"virt\"\n", &FeatureOverrides::default())
            .expect("build args");
        assert!(feature_flags(&args).is_empty(), "{args:?}");
        assert!(!args.iter().any(|a| a == "--no-default-features" || a == "--features"));
    }

    #[test]
    fn cli_features_override_spec_and_toml() {
        let spec = temp_spec(
            "cli-override",
            r#"{"hardware":{"kernelFeatures":["spec-a","spec-b"]}}"#,
        );
        let overrides = FeatureOverrides {
            features: Some(" cli-a, ,cli-b,cli-a ".to_string()),
            spec: Some(spec.clone()),
        };
        let config: Configuration =
            toml::from_str("[config]\nfeatures = [\"toml-a\"]\n").expect("test TOML must parse");
        assert_eq!(
            resolve_features(Some(&config), &overrides).expect("features resolve"),
            vec!["cli-a".to_string(), "cli-b".to_string()]
        );
        let args =
            build_args("[config]\nfeatures = [\"toml-a\"]\n", &overrides).expect("build args");
        assert_eq!(
            feature_flags(&args),
            vec!["--no-default-features", "--features", "cli-a,cli-b"]
        );
        let _ = std::fs::remove_file(spec);
    }

    #[test]
    fn spec_kernel_features_override_toml() {
        let spec = temp_spec(
            "spec-override",
            r#"{
                "hardware": {"kernelFeatures": ["drv-virtio", " drv-nvme ", "drv-virtio"]},
                "ignored": [1, 2.5e-3, true, false, null, {"nested": "ok"}]
            }"#,
        );
        let overrides = FeatureOverrides { features: None, spec: Some(spec.clone()) };
        let config: Configuration =
            toml::from_str("[config]\nfeatures = [\"toml-a\"]\n").expect("test TOML must parse");
        assert_eq!(
            resolve_features(Some(&config), &overrides).expect("spec features resolve"),
            vec!["drv-virtio".to_string(), "drv-nvme".to_string()]
        );
        let args =
            build_args("[config]\nfeatures = [\"toml-a\"]\n", &overrides).expect("build args");
        assert_eq!(
            feature_flags(&args),
            vec!["--no-default-features", "--features", "drv-virtio,drv-nvme"]
        );
        let _ = std::fs::remove_file(spec);
    }

    #[test]
    fn feature_precedence_is_cli_then_spec_then_toml() {
        let spec = temp_spec("precedence", r#"{"hardware":{"kernelFeatures":["spec-f"]}}"#);
        let config: Configuration =
            toml::from_str("[config]\nfeatures = [\"toml-f\"]\n").expect("test TOML must parse");

        let all = FeatureOverrides { features: Some("cli-f".to_string()), spec: Some(spec.clone()) };
        assert_eq!(resolve_features(Some(&config), &all).unwrap(), vec!["cli-f"]);
        let spec_and_toml = FeatureOverrides { features: None, spec: Some(spec.clone()) };
        assert_eq!(resolve_features(Some(&config), &spec_and_toml).unwrap(), vec!["spec-f"]);
        assert_eq!(
            resolve_features(Some(&config), &FeatureOverrides::default()).unwrap(),
            vec!["toml-f"]
        );
        assert!(resolve_features(None, &FeatureOverrides::default()).unwrap().is_empty());

        let empty_cli = FeatureOverrides { features: Some("".to_string()), spec: Some(spec.clone()) };
        assert!(resolve_features(Some(&config), &empty_cli).unwrap().is_empty());
        let args = build_args("[config]\nfeatures = [\"toml-f\"]\n", &empty_cli)
            .expect("build args");
        assert!(feature_flags(&args).is_empty(), "{args:?}");
        let _ = std::fs::remove_file(spec);
    }

    #[test]
    fn invalid_or_missing_spec_errors_cleanly() {
        let missing = std::env::temp_dir().join("xtask-spec-does-not-exist-xyz.json");
        let err = build_args(
            "[config]\n",
            &FeatureOverrides { features: None, spec: Some(missing.clone()) },
        )
        .expect_err("missing spec must fail");
        assert!(err.contains("failed to read spec file"), "{err}");
        assert!(err.contains("xtask-spec-does-not-exist-xyz.json"), "{err}");

        for (name, contents, expected) in [
            ("bad-json", "{ \"hardware\": ", "invalid JSON in spec file"),
            ("no-hardware", "{}", "missing `hardware` object"),
            ("hardware-array", r#"{"hardware":[]}"#, "missing `hardware` object"),
            ("no-kernel-features", r#"{"hardware":{}}"#, "missing `hardware.kernelFeatures` array"),
            (
                "non-array",
                r#"{"hardware":{"kernelFeatures":"drv-virtio"}}"#,
                "must be an array of strings",
            ),
            (
                "non-string-item",
                r#"{"hardware":{"kernelFeatures":["drv-virtio",1]}}"#,
                "must be an array of strings",
            ),
        ] {
            let spec = temp_spec(name, contents);
            let overrides = FeatureOverrides { features: None, spec: Some(spec.clone()) };
            let err = resolve_features(None, &overrides).expect_err("invalid spec must fail");
            assert!(err.contains(expected), "{name}: {err}");
            assert!(err.contains(&spec.display().to_string()), "{name}: {err}");
            let _ = std::fs::remove_file(spec);
        }
    }

    #[test]
    fn clippy_and_check_apply_effective_features() {
        let config: Configuration = toml::from_str(
            "[config]\nfeatures = [\"board-q35\"]\nplatform = \"q35\"\n",
        )
        .expect("test TOML must parse");
        let mut clippy = std::process::Command::new("cargo");
        apply_to_clippy_step(&mut clippy, &config, &FeatureOverrides::default())
            .expect("clippy args");
        let clippy_args: Vec<String> =
            clippy.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            feature_flags(&clippy_args),
            vec!["--no-default-features", "--features", "board-q35"]
        );

        let mut check = std::process::Command::new("cargo");
        apply_to_check_step(&mut check, &FeatureOverrides::default()).expect("default check");
        assert_eq!(check.get_args().count(), 0);

        let mut check = std::process::Command::new("cargo");
        apply_to_check_step(
            &mut check,
            &FeatureOverrides { features: Some("board-virt, drv-virtio".to_string()), spec: None },
        )
        .expect("explicit check features");
        let check_args: Vec<String> =
            check.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            feature_flags(&check_args),
            vec!["--no-default-features", "--features", "board-virt,drv-virtio"]
        );

        let spec = temp_spec("check-spec", r#"{"hardware":{"kernelFeatures":["board-virt"]}}"#);
        let mut check = std::process::Command::new("cargo");
        apply_to_check_step(
            &mut check,
            &FeatureOverrides { features: None, spec: Some(spec.clone()) },
        )
        .expect("spec check features");
        let check_args: Vec<String> =
            check.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            feature_flags(&check_args),
            vec!["--no-default-features", "--features", "board-virt"]
        );
        let _ = std::fs::remove_file(spec);

        let mut check = std::process::Command::new("cargo");
        apply_to_check_step(
            &mut check,
            &FeatureOverrides { features: Some(String::new()), spec: None },
        )
        .expect("empty check features");
        assert_eq!(check.get_args().count(), 0);
    }
}
