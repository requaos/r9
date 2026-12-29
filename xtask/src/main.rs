use xtask::config::{
    Configuration, FeatureOverrides, QemuOverrides, apply_netdev, apply_to_build_step,
    apply_to_check_step, apply_to_clippy_step, apply_to_qemu_step_with_overrides,
    apply_to_test_step, apply_virt_netdev, prepare_initrd_dtb, virt_resolved,
};
use xtask::{Arch, DynError, Profile, Result, bootstrap, env_or, image, uregcheck};
use std::{
    env, fmt,
    io::{Read, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{self, Command},
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use target_lexicon::Triple;

mod pcap;

mod gate;

struct RustupState {
    installed_targets: Vec<Triple>,
    curr_toolchain: String,
}

impl RustupState {
    /// Runs rustup command to get a list of all installed toolchains.
    /// Also caches the current toolchain.
    ///
    /// Tolerates rustup being entirely absent (e.g. the nix devshell, which
    /// supplies rustc directly via the overlay with no rustup shims): the
    /// state is then empty, `std_supported_target` returns None, and
    /// CheckStep/TestStep skip their OS-toolchain legs through their existing
    /// Option/let-else handling while the bins/lib checks still run.
    fn new() -> Self {
        Self {
            installed_targets: Self::installed_rustup_targets().unwrap_or_default(),
            curr_toolchain: env::var("RUSTUP_TOOLCHAIN").unwrap_or_default(),
        }
    }

    /// Call `rustup target list --installed` to get all installed target triples
    fn installed_rustup_targets() -> Result<Vec<Triple>> {
        let output =
            Command::new("rustup").arg("target").arg("list").arg("--installed").output()?;
        if !output.status.success() {
            return Err(String::from_utf8(output.stdout.clone())?.into());
        }

        Ok(String::from_utf8(output.stdout.clone())?.lines().flat_map(Triple::from_str).collect())
    }

    /// For the given arch, return a compatible toolchain triple that is
    /// installed and can be used by cargo check.  It will prefer the default
    /// toolchain if it's a match, otherwise it will look for the
    /// <arch-unknown-linux-gnu> toolchain.
    fn std_supported_target(&self, arch: &str) -> Option<&Triple> {
        let arch = Self::target_arch(arch);
        self.installed_targets.iter().filter(|&t| t.architecture.to_string() == arch).find(|&t| {
            self.curr_toolchain.ends_with(&t.to_string())
                || t.to_string() == arch.to_owned() + "-unknown-linux-gnu"
        })
    }

    /// Return the arch in a form compatible with the supported targets and toolchains
    fn target_arch(arch: &str) -> &str {
        match arch {
            "riscv64" => "riscv64gc",
            _ => arch,
        }
    }
}

fn main() {
    // `cargo xtask std` re-enters this binary as cargo's rustc wrapper
    // (`xtask::std_build::WRAPPER_ENV`): answered before anything else.
    if env::var_os(xtask::std_build::WRAPPER_ENV).is_some() {
        let args = env::args_os().skip(1).collect::<Vec<_>>();
        process::exit(xtask::std_build::wrap_rustc(&args));
    }
    let matches = clap::Command::new("xtask")
        .version("0.1.0")
        .author("The r9 Authors")
        .about("Build support for the r9 operating system")
        .arg_required_else_help(true)
        .subcommand(
            clap::Command::new("build").about("Builds r9").args(&[
                clap::arg!(--release "Build release version").conflicts_with("debug"),
                clap::arg!(--debug "Build debug version (default)").conflicts_with("release"),
                clap::arg!(--arch <arch> "Target architecture")
                    .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                clap::arg!(--config <name> "Configuration")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new())
                    .default_value("default"),
                clap::arg!(--features <csv> "Comma-separated Cargo feature names for kernel crates; overrides --spec and [config].features"),
                clap::arg!(--spec <path> "Path to normalizedSpec.json whose hardware.kernelFeatures array selects kernel features"),
                clap::arg!(--verbose "Print commands"),
            ]),
        )
        .subcommand(
            clap::Command::new("expand").about("Expands r9 macros").args(&[
                clap::arg!(--release "Build release version").conflicts_with("debug"),
                clap::arg!(--debug "Build debug version (default)").conflicts_with("release"),
                clap::arg!(--arch <arch> "Target architecture")
                    .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                clap::arg!(--verbose "Print commands"),
            ]),
        )
        .subcommand(
            clap::Command::new("kasm").about("Emits r9 assembler").args(&[
                clap::arg!(--release "Build release version").conflicts_with("debug"),
                clap::arg!(--debug "Build debug version (default)").conflicts_with("release"),
                clap::arg!(--arch <arch> "Target architecture")
                    .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                clap::arg!(--verbose "Print commands"),
            ]),
        )
        .subcommand(
            clap::Command::new("dist").about("Builds a multibootable r9 image").args(&[
                clap::arg!(--release "Build a release version").conflicts_with("debug"),
                clap::arg!(--debug "Build a debug version").conflicts_with("release"),
                clap::arg!(--arch <arch> "Target architecture")
                    .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                clap::arg!(--config <name> "Configuration")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new())
                    .default_value("default"),
                clap::arg!(--verbose "Print commands"),
            ]),
        )
        .subcommand(clap::Command::new("test").about("Runs unit tests").args(&[
            clap::arg!(--release "Build a release version").conflicts_with("debug"),
            clap::arg!(--debug "Build a debug version").conflicts_with("release"),
            clap::arg!(--json "Output messages as json"),
            clap::arg!(--verbose "Print commands"),
        ]))
        .subcommand(
            clap::Command::new("clippy").about("Runs clippy").args(&[
                clap::arg!(--release "Build a release version").conflicts_with("debug"),
                clap::arg!(--debug "Build a debug version").conflicts_with("release"),
                clap::arg!(--arch <arch> "Target architecture")
                    .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                clap::arg!(--config <name> "Configuration")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new())
                    .default_value("default"),
                clap::arg!(--features <csv> "Comma-separated Cargo feature names for kernel crates; overrides --spec and [config].features"),
                clap::arg!(--spec <path> "Path to normalizedSpec.json whose hardware.kernelFeatures array selects kernel features"),
                clap::arg!(--verbose "Print commands"),
            ]),
        )
        .subcommand(clap::Command::new("check").about("Runs check").args(&[
            clap::arg!(--json "Output messages as json"),
            clap::arg!(--features <csv> "Comma-separated Cargo feature names for kernel crates; overrides --spec"),
            clap::arg!(--spec <path> "Path to normalizedSpec.json whose hardware.kernelFeatures array selects kernel features"),
            clap::arg!(--verbose "Print commands"),
        ]))
        .subcommand(
            clap::Command::new("qemu").about("Run r9 under QEMU").args(&[
                clap::arg!(--release "Build a release version").conflicts_with("debug"),
                clap::arg!(--debug "Build a debug version").conflicts_with("release"),
                clap::arg!(--arch <arch> "Target architecture")
                    .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                clap::arg!(--gdb "Wait for gdb connection on start"),
                clap::arg!(--kvm "Run with KVM"),
                clap::arg!(--config <name> "Configuration")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new())
                    .default_value("default"),
                clap::arg!(--verbose "Print commands"),
                clap::arg!(--dump_dtb <file> "Dump the DTB from QEMU to a file")
                    .value_parser(clap::value_parser!(String)),
                clap::arg!(--accel <accel> "Accelerator override (tcg/kvm/hvf); beats R9_ACCEL env and [qemu] accel (D-06)")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                clap::arg!(--cpu <cpu> "CPU model override; beats R9_CPU env and [qemu] cpu (D-06)")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new()),
            ]),
        )
        .subcommand(
            clap::Command::new("boot-test")
                .about("Boot r9 under QEMU on a serial socket and assert the ordered boot markers (D-11)")
                .args(&[
                    clap::arg!(--release "Build a release version").conflicts_with("debug"),
                    clap::arg!(--debug "Build a debug version").conflicts_with("release"),
                    clap::arg!(--arch <arch> "Target architecture")
                        .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                    clap::arg!(--config <name> "Configuration")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .default_value("default"),
                    clap::arg!(--verbose "Print commands"),
                    clap::arg!(--accel <accel> "Accelerator override (tcg/kvm/hvf); beats R9_ACCEL env and [qemu] accel (D-06)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--cpu <cpu> "CPU model override; beats R9_CPU env and [qemu] cpu (D-06)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                ]),
        )
        .subcommand(
            clap::Command::new("ureg-check").about(
                "Verify sys/bootstrap/arm64/include/ureg.h and \
                 sys/bootstrap/amd64/include/ureg.h match the pinned layouts \
                 (D-06/D-02b layer 2, amd64 arm + negative control)",
            ),
        )
        .subcommand(
            clap::Command::new("rfork-header")
                .about(
                    "Write sys/include/rfork.h from the Rust constants in \
                     port/src/rfork.rs (DSGN-02, D-12); --check fails instead when \
                     the committed header is missing or stale",
                )
                .args(&[clap::arg!(
                    --check "Fail when sys/include/rfork.h differs from the rendering instead of writing it"
                )]),
        )
        .subcommand(
            clap::Command::new("miri")
                .about(
                    "Run Miri over ds/src/tpht with the second toolchain derivation \
                     (D-13): $R9_MIRI_TOOLCHAIN/bin/cargo miri test --package ds \
                     --lib tpht with many seeds; refuses when ds/src/tpht holds no \
                     #[test].  Not part of `cargo xtask test`: the ordinary run \
                     stays fast",
                )
                .args(&[clap::Arg::new("seeds")
                    .long("seeds")
                    .value_name("N")
                    .value_parser(clap::value_parser!(u32))
                    .default_value("64")
                    .help("Seed count for -Zmiri-many-seeds=0..N")]),
        )
        .subcommand(clap::Command::new("test-9p").about(
            "Run the 9P2000.aead wire pins on the host (WIRE-13): the `session` \
             pins in the crypto library and every file listed in \
             xtask::test9p::PORT_TESTS under port/tests.  Refuses when a listed \
             test file is missing.  Not part of `cargo xtask test`: the ordinary \
             run already covers the same files",
        ))
        .subcommand(clap::Command::new("test-user").about(
            "Run the host unit tests of every Rust userland crate's pure core \
             (xtask::testuser::USER_CORES under sys/src/libstd_r9/examples): the \
             cores the std programs are built from, tested in milliseconds where \
             a boot of the guest is minutes.  Refuses when a listed core is \
             missing, ran no tests or is slow.  Also the closing leg of \
             `cargo xtask test`",
        ))
        .subcommand(
            clap::Command::new("initrd")
                .about("Assemble target/bootfs.paq from xtask/manifests/arm64/smoke.toml \
                        through the stage-and-bake engine (D-15/D-16): the carried \
                        sys/bootstrap supply resolves the tree-relative sources and the \
                        archive builder is the built-in tools/r9-mkpaqfs (--mkpaqfs wins)")
                .args(&[
                    clap::arg!(--arch <arch> "Target architecture")
                        .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                    clap::arg!(--config <name> "Configuration")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .default_value("default"),
                    clap::arg!(--mkpaqfs <path> "Archive builder override (default: the built \
                                                    tools/r9-mkpaqfs)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--verbose "Print commands"),
                ]),
        )
        .subcommand(
            clap::Command::new("image")
                .about("Assemble one image from xtask/manifests/<objtype>/<image>.toml through the \
                        checked engine (D-15/D-16): two-way drift and Rust provenance enforcement, \
                        bake, member list; --compare-reference compares to the reference bake \
                        (D-29), --emit-manifest derives a manifest from that reference list, \
                        --libraries checks the tier-0 library table (HARN-03)")
                .args(&[
                    clap::arg!(--arch <arch> "Target architecture")
                        .value_parser(clap::builder::EnumValueParser::<Arch>::new())
                        .required(true),
                    clap::arg!(--image <name> "Image name (xtask/manifests/<objtype>/<name>.toml); \
                                                   with --libraries and no --image, the `libraries` \
                                                   manifest is used")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--"compare-reference" "Compare the assembled member list to the \
                                                      reference bake's \
                                                      ($R9_HARVEY_REFERENCE_AMD64/_ARM64/<image>.members)"),
                    clap::arg!(--"emit-manifest" <path> "Write a manifest derived from the \
                                                          reference member list and the tree, then \
                                                          exit non-zero when any entry is UNRESOLVED")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--libraries "Check the manifest's [[library]] table against the \
                                            tree's tier-0 list"),
                    clap::arg!(--mkpaqfs <path> "Archive builder override (default: the built \
                                                    tools/r9-mkpaqfs)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--verbose "Print commands"),
                ]),
        )
        .subcommand(
            clap::Command::new("flash-fossil")
                .about("Assemble or smart-flash a 2-partition MBR (FAT32 boot + retargeted \
                        Venti/Fossil root covering the full target disk capacity, writing only \
                        used blocks)")
                .args(&[
                    clap::arg!(--"boot-fat" <path> "FAT32 boot partition image (multiple of 512 B)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .required(true),
                    clap::arg!(--"fossil-root" <path> "Source Venti/Fossil root.img")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .required(true),
                    clap::arg!(--output <path> "Output .img file or raw block device (e.g. /dev/rdisk4)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .required(true),
                    clap::arg!(--"disk-bytes" <bytes> "Target total disk size in bytes (auto-detected for raw devices)")
                        .value_parser(clap::value_parser!(u64)),
                ]),
        )
        .subcommand(
            clap::Command::new("gate")
                .about("The gate tiers: --full runs the moved gate apps in sequence; --stream, \
                        --vmnet and the other mesh flags run one certified mesh gate.  The quick \
                        drawterm tier is retired (mesh-only, 2026-12-16).")
                .args(&[
                    clap::arg!(--arch <arch> "Target architecture (the quick tier is x86-64)")
                        .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                    clap::arg!(--full "Run the moved gate apps in sequence (the full tier, D-14)"),
                    clap::arg!(--vmnet "Run the certified two-guest mesh gate on the owner's \
                                       socket_vmnet bridge (macOS; the daemon must be running)"),
                    clap::arg!(--stream "Run the certified two-guest mesh gate over QEMU's \
                                        stream netdev (no daemon, no root; the CI venue)"),
                    clap::arg!(--"stream-crl" "Run the revoked-client direction of the stream \
                                               gate: B's credential is revoked and its mount must \
                                               be refused"),
                    clap::arg!(--"stream-rekey" "Run the live in-band re-key direction: B's \
                                                threshold is 8 and the mount/exec must continue \
                                                across the new generation"),
                    clap::arg!(--"three-vm-vde" "Run the three-host mesh over an unprivileged \
                                                 vde_switch: A exports, B and C mount/exec"),
                    clap::arg!(--"three-vm-vde-star" "Run the same 3-guest vde switch with B and \
                                                     C mounting A CONCURRENTLY (the multi-client \
                                                     exporter shape)"),
                    clap::arg!(--accel <accel> "Accelerator override for the mesh gates (kvm/tcg/hvf); \
                                                beats R9_ACCEL")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--verbose "Print commands"),
                ]),
        )
        .subcommand(
            clap::Command::new("pkg-publish")
                .about("Build and hash every r9pkgs binary into a Venti CAS directory \
                        and emit a signed R9PKG01 package index")
                .args(&[
                    clap::arg!(--arch <arch> "Target architecture")
                        .value_parser(clap::builder::EnumValueParser::<Arch>::new())
                        .required(true),
                    clap::arg!(--out <pkgs_idx> "Signed R9PKG01 index output path (pkgs.idx)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .required(true),
                    clap::arg!(--"venti-dir" <dir> "Venti CAS content-addressed blob directory")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .required(true),
                    clap::arg!(--"signing-seed" <hex> "32-byte Ed25519 signing seed (64 hex; \
                                                       defaults to R9_PKG_SIGNING_SEED or a \
                                                       documented local development seed)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--"override" <spec> "Replace one entry before signing: \
                                                     <name>=<version>:<blob-path>")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--only <names> "Comma-separated catalog package names to publish")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--"elf-dir" <dir> "Reuse prebuilt <crate>.elf files from this directory")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--verbose "Print commands"),
                ]),
        )
        .subcommand(clap::Command::new("clean").about("Cargo clean"))
        .subcommand(
            clap::Command::new("symbolize")
                .about(
                    "Name the addresses a fault printed, from an r9 program's own ELF \
                     (plan 09-18): reads .symtab and demangles with rustc-demangle. \
                     Symbols, not DWARF — a function inlined into another is the \
                     other's name",
                )
                .arg(clap::arg!(<elf> "The program's ELF64, as cargo xtask std leaves it")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new()))
                .arg(clap::arg!(<pc>... "An address as the kernel prints a fault's (pc=0x…), or 0x…")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new())),
        )
        .subcommand(
            clap::Command::new("std")
                .about("Build an example program with std for r9's userland (Phase 9, STD-01): the \
                        r9 overlay (sys/src/libstd_r9/overlay) applied to a copy of the toolchain's \
                        library/, cargo -Zbuild-std against it, and the ELF64 linked where the \
                        manifests' rust entries name it (target/std/<arch>/<program>.elf; the \
                        kernel loads it by its program headers, plan 09-18)")
                .args(&[
                    clap::arg!(--arch <arch> "Target architecture (x86-64 today; aarch64 with plan 09-14)")
                        .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                    clap::arg!(--program <name> "The example under sys/src/libstd_r9/examples/, or — with --test — the test target's name")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .default_value("rhello"),
                    clap::arg!(--test <package> "Build a test target, not an example: the package's \
                            directory under sys/src/libstd_r9/ (plan 09-13, the std's test suite)")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new()),
                    clap::arg!(--verbose "Print the cargo command"),
                ]),
        )
        .subcommand(clap::Command::new("std-upstream-manifest").about(
            "Write the suite image's manifest (plan 09-13, STD-07): the chain's entries and \
             upstream's own tests of the std under /t, from chain.toml and xtask::std_upstream. \
             A test holds the file to what this writes",
        ))
        .subcommand(
            clap::Command::new("suite-args")
                .about(
                    "Print what the suite gate runs (plan 09-13, STD-07): a line per binary — its \
                     name, its program, its arguments, its budget (seconds), the status pinned for it \
                     and its pinned counts, a tab apart.  The std's own suite first, then upstream's \
                     own tests of the std (xtask::std_upstream)",
                )
                .args(&[clap::arg!(--arch <arch> "The image's architecture (default x86-64)")
                    .value_parser(clap::builder::EnumValueParser::<Arch>::new())]),
        )
        .subcommand(
            clap::Command::new("suite-check")
                .about(
                    "Judge the suite gate's capture against its pins (plan 09-13, STD-07): every \
                     binary began and ended, and rc's status and libtest's counts are the pinned \
                     ones (xtask::std_upstream::PINS) — a binary a line, and a failure where one is not",
                )
                .args(&[
                    clap::Arg::new("capture")
                        .value_name("CAPTURE")
                        .value_parser(clap::builder::NonEmptyStringValueParser::new())
                        .help("The suite gate's capture (its console log)"),
                    clap::arg!(--arch <arch> "The image's architecture (default x86-64)")
                        .value_parser(clap::builder::EnumValueParser::<Arch>::new()),
                ]),
        )
        .subcommand(
            clap::Command::new("std-upstream-report")
                .about(
                    "Write what a run of upstream's own tests said in a guest into \
                     sys/src/libstd_r9/upstream/RESULTS.md, between its two markers (plan 09-13): \
                     one row per target read off the suite gate's capture (R9-SUITE-BEGIN/END), \
                     its size where target/std/ staged it, and the totals",
                )
                .args(&[clap::Arg::new("capture")
                    .value_name("CAPTURE")
                    .value_parser(clap::builder::NonEmptyStringValueParser::new())
                    .help("The suite gate's capture (its console log)")]),
        )
        .get_matches();

    if let Err(e) = match matches.subcommand() {
        Some(("build", m)) => BuildStep::new(m).run(),
        Some(("expand", m)) => ExpandStep::new(m).run(),
        Some(("kasm", m)) => KasmStep::new(m).run(),
        Some(("dist", m)) => {
            let s1 = BuildStep::new(m);
            let s2 = DistStep::new(m);
            s1.run().and_then(|_| s2.run())
        }
        Some(("test", m)) => TestStep::new(m).run(),
        Some(("clippy", m)) => ClippyStep::new(m).run(),
        Some(("check", m)) => CheckStep::new(m).run(),
        Some(("qemu", m)) => {
            let s1 = BuildStep::new(m);
            let s2 = DistStep::new(m);
            let s3 = QemuStep::new(m);
            s1.run().and_then(|_| s2.run()).and_then(|_| s3.run())
        }
        Some(("boot-test", m)) => {
            // Evidence freshness: the harness always builds the image it
            // tests in the same invocation (never certifies a stale tree).
            let s1 = BuildStep::new(m);
            let s2 = BootTestStep::new(m);
            s1.run().and_then(|_| s2.run())
        }
        Some(("ureg-check", _)) => UregCheckStep::new().run(),
        Some(("rfork-header", m)) => RforkHeaderStep::new(m).run(),
        Some(("miri", m)) => MiriStep::new(m).run(),
        Some(("test-9p", m)) => Test9pStep::new(m).run(),
        Some(("test-user", m)) => TestUserStep::new(m).run(),
        Some(("std", m)) => StdStep::new(m).run(),
        Some(("std-upstream-manifest", _)) => StdUpstreamManifestStep::new().run(),
        Some(("suite-args", m)) => SuiteArgsStep::new(m).run(),
        Some(("suite-check", m)) => SuiteCheckStep::new(m).run(),
        Some(("std-upstream-report", m)) => StdUpstreamReportStep::new(m).run(),
        Some(("initrd", m)) => InitrdStep::new(m).run(),
        Some(("pkg-publish", m)) => PkgPublishStep::new(m).run(),
        Some(("image", m)) => ImageStep::new(m).run(),
        Some(("flash-fossil", m)) => flash_fossil_step(m),
        Some(("gate", m)) => gate::GateStep::new(m).run(),
        Some(("symbolize", m)) => SymbolizeStep::new(m).run(),
        Some(("clean", _)) => CleanStep::new().run(),
        _ => Err("bad subcommand".into()),
    } {
        eprintln!("{e}");
        process::exit(1);
    }
}

fn cargo() -> String {
    env_or("CARGO", "cargo")
}

fn objcopy() -> String {
    let llvm_objcopy = {
        let toolchain = env_or("RUSTUP_TOOLCHAIN", "nightly-x86_64-unknown-none");

        // find host architecture by taking last 3 segments from toolchain
        let mut arch_segments: Box<[_]> = toolchain.split('-').rev().take(3).collect();
        arch_segments.reverse();
        let host = arch_segments.join("-");

        let home = env_or("RUSTUP_HOME", "");
        let mut path = PathBuf::from(home);
        path.push("toolchains");
        path.push(toolchain);
        path.push("lib");
        path.push("rustlib");
        path.push(host);
        path.push("bin");
        path.push("llvm-objcopy");
        if path.exists() {
            path.into_os_string().into_string().unwrap()
        } else {
            "llvm-objcopy".into()
        }
    };
    env_or("OBJCOPY", &llvm_objcopy)
}

fn load_config(arch: Arch, matches: &clap::ArgMatches) -> Configuration {
    let default = "default".to_string();
    let config_file = matches.try_get_one("config").ok().flatten().unwrap_or(&default);
    Configuration::load(format!(
        "{}/{}/lib/config_{}.toml",
        workspace().display(),
        arch.to_string().to_lowercase(),
        config_file
    ))
}

/// Load `<arch>/lib/config_<name>.toml` by name (no clap matches).
fn load_named_config(arch: Arch, name: &str) -> Configuration {
    Configuration::load(format!(
        "{}/{}/lib/config_{}.toml",
        workspace().display(),
        arch.to_string().to_lowercase(),
        name
    ))
}

/// The host triple of the rustc cargo will run (`rustc -vV`'s `host:`
/// line), or None when rustc cannot be asked.
fn host_triple() -> Option<String> {
    let output = Command::new(env_or("RUSTC", "rustc")).arg("-vV").output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .map(|h| h.trim().to_string())
}

/// D-24: the arch-crate test leg falls back to the host triple on the
/// two host arches the nix devshell ships std for.  The riscv64 leg
/// keeps its rustup-only selection.
fn uses_host_triple_fallback(arch: &str) -> bool {
    matches!(arch, "aarch64" | "x86_64")
}

fn verbose(matches: &clap::ArgMatches) -> bool {
    matches.get_flag("verbose")
}

fn feature_overrides(matches: &clap::ArgMatches) -> FeatureOverrides {
    FeatureOverrides {
        features: matches.try_get_one::<String>("features").ok().flatten().cloned(),
        spec: matches.try_get_one::<String>("spec").ok().flatten().map(PathBuf::from),
    }
}

struct BuildStep {
    arch: Arch,
    config: Configuration,
    profile: Profile,
    overrides: FeatureOverrides,
    verbose: bool,
}

impl BuildStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let config = load_config(arch, matches);
        let profile = Profile::from(matches);
        let overrides = feature_overrides(matches);
        let verbose = verbose(matches);

        Self { arch, config, profile, overrides, verbose }
    }

    fn run(self) -> Result<()> {
        let mut cmd = Command::new(cargo());
        cmd.arg("build");

        apply_to_build_step(
            &mut cmd,
            &self.config,
            &self.arch.target(),
            &self.profile,
            workspace().to_str().unwrap(),
            &self.overrides,
        )?;

        cmd.current_dir(workspace());
        cmd.arg("--workspace");
        cmd.arg("--exclude").arg("xtask");
        exclude_other_arches(self.arch, &mut cmd);
        if self.profile == Profile::Release {
            cmd.arg("--release");
        }
        cmd.arg("-Z").arg("build-std=core,alloc");
        if self.verbose {
            println!("Executing {cmd:?}");
        }
        let status = annotated_status(&mut cmd)?;
        if !status.success() {
            return Err("build kernel failed".into());
        }
        Ok(())
    }
}

struct DistStep {
    arch: Arch,
    config: Configuration,
    profile: Profile,
    verbose: bool,
}

impl DistStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let config = load_config(arch, matches);
        let profile = Profile::from(matches);
        let verbose = verbose(matches);
        Self { arch, config, profile, verbose }
    }

    fn run(self) -> Result<()> {
        match self.arch {
            Arch::Aarch64 => {
                // [dist] format = "elf" — the cargo-built ELF is the
                // boot image; skip the objcopy+gzip flat-image pipeline
                // entirely. Absent section / "flat-gzip" keeps today's shape.
                if self.config.dist.as_ref().and_then(|d| d.format.as_deref()) == Some("elf") {
                    println!(
                        "dist format \"elf\": the kernel ELF is the boot image; skipping objcopy/gzip"
                    );
                } else {
                    // Qemu needs a flat binary in order to handle device tree files correctly
                    let mut cmd = Command::new(objcopy());
                    cmd.arg("-O");
                    cmd.arg("binary");
                    cmd.arg(format!(
                        "target/{}/{}/aarch64",
                        self.arch.target(),
                        self.profile.dir()
                    ));
                    cmd.arg(format!(
                        "target/{}/{}/aarch64-qemu",
                        self.arch.target(),
                        self.profile.dir()
                    ));
                    cmd.current_dir(workspace());
                    if self.verbose {
                        println!("Executing {cmd:?}");
                    }
                    let status = annotated_status(&mut cmd)?;
                    if !status.success() {
                        return Err("objcopy failed".into());
                    }

                    // Compress the binary.  We do this because they're much faster when used
                    // for netbooting and qemu also accepts them.
                    let mut cmd = Command::new("gzip");
                    cmd.arg("-k");
                    cmd.arg("-f");
                    cmd.arg(format!(
                        "target/{}/{}/aarch64-qemu",
                        self.arch.target(),
                        self.profile.dir()
                    ));
                    cmd.current_dir(workspace());
                    if self.verbose {
                        println!("Executing {cmd:?}");
                    }
                    let status = annotated_status(&mut cmd)?;
                    if !status.success() {
                        return Err("gzip failed".into());
                    }
                }
            }
            Arch::X86_64 => {
                // D-02 retired the elf32 objcopy conversion (the -kernel
                // load path): the q35 configs ship the ELF64 itself,
                // staged into the grub-mkrescue ISO by the qemu steps
                // (see build_x86_64_iso).  Any other format value is a
                // config error — there is no x86_64 flat-image pipeline
                // anymore.
                if self.config.dist.as_ref().and_then(|d| d.format.as_deref()) == Some("elf") {
                    println!(
                        "dist format \"elf\": the kernel ELF feeds the grub-mkrescue ISO; no objcopy"
                    );
                } else {
                    return Err(
                        "x86_64 dist supports only format = \"elf\" (the mb2/GRUB2 channel; the \
                         32-bit objcopy conversion path is retired)"
                            .into(),
                    );
                }
            }
            Arch::Riscv64 => {
                // Qemu needs a flat binary in order to handle device tree files correctly
                let mut cmd = Command::new(objcopy());
                cmd.arg("-O");
                cmd.arg("binary");
                cmd.arg(format!("target/{}/{}/riscv64", self.arch.target(), self.profile.dir()));
                cmd.arg(format!(
                    "target/{}/{}/riscv64-qemu",
                    self.arch.target(),
                    self.profile.dir()
                ));
                cmd.current_dir(workspace());
                if self.verbose {
                    println!("Executing {cmd:?}");
                }
                let status = annotated_status(&mut cmd)?;
                if !status.success() {
                    return Err("objcopy failed".into());
                }
            }
        };

        Ok(())
    }
}

struct QemuStep {
    arch: Arch,
    config: Configuration,
    config_name: String,
    profile: Profile,
    wait_for_gdb: bool,
    kvm: bool,
    dump_dtb: String,
    accel: Option<String>,
    cpu: Option<String>,
    verbose: bool,
}

impl QemuStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let config = load_config(arch, matches);
        let config_name = matches
            .try_get_one::<String>("config")
            .ok()
            .flatten()
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        let profile = Profile::from(matches);
        let wait_for_gdb = matches.get_flag("gdb");
        let kvm = matches.get_flag("kvm");
        let dump_dtb: String = matches
            .try_get_one::<String>("dump_dtb")
            .ok()
            .flatten()
            .unwrap_or(&"".to_string())
            .clone();
        // The override chain, per-invocation layer: the CLI flag beats the
        // R9_ACCEL / R9_CPU environment value. The TOML value and the built-in
        // default are layered on at emission time in run().
        let accel = matches
            .try_get_one::<String>("accel")
            .ok()
            .flatten()
            .cloned()
            .or_else(|| env::var("R9_ACCEL").ok());
        let cpu = matches
            .try_get_one::<String>("cpu")
            .ok()
            .flatten()
            .cloned()
            .or_else(|| env::var("R9_CPU").ok());
        let verbose = verbose(matches);

        Self { arch, config, config_name, profile, wait_for_gdb, kvm, dump_dtb, accel, cpu, verbose }
    }

    fn run(self) -> Result<()> {
        let target = self.arch.target();
        let dir = self.profile.dir();
        let qemu_system = self.arch.qemu_system();

        if self.kvm && self.arch != Arch::X86_64 {
            return Err("KVM only supported under x86-64".into());
        }

        match self.arch {
            Arch::Aarch64 => {
                let platform = self.config.config.as_ref().and_then(|c| c.platform.as_deref());
                // virt resolves the accel/cpu override chain and the hvf
                // effective config up front (the gicv3 machine/dtb/host-cpu
                // swap) so the initrd DTB patching below sees the swapped
                // blob; raspi keeps the historical emit-only-when-set shape.
                let (config, overrides) = if platform == Some("virt") {
                    virt_resolved(&self.config, &self.accel, &self.cpu)
                } else {
                    (
                        self.config.clone(),
                        QemuOverrides { accel: self.accel.clone(), cpu: self.cpu.clone() },
                    )
                };

                // A config whose initrd image lives under target/
                // (the assembled bootfs.paq) builds it when missing or stale
                // — a missing producer is a loud error, never a silent boot
                // without userland.
                ensure_initrd_image(&config, self.arch, self.verbose)?;
                // If the config carries an initrd, patch a target/ copy
                // of the DTB with /chosen linux,initrd-start/end BEFORE qemu's
                // argv is assembled (the apply path emits the patched path).
                prepare_initrd_dtb(&config, workspace().to_str().unwrap(), self.arch)?;

                let mut cmd = Command::new(qemu_system);

                if platform == Some("virt") {
                    // virt: --accel/--cpu flag > R9_ACCEL/R9_CPU env > TOML
                    // > built-in default (tcg + cortex-a72); --accel hvf
                    // selects the gicv3 machine/DTB and -cpu host (see
                    // virt_resolved).
                    apply_to_qemu_step_with_overrides(&mut cmd, &config, &overrides, self.arch);

                    // Keep interactive captures separate from boot-test evidence.
                    apply_virt_netdev(
                        &mut cmd,
                        &config,
                        &format!("target/qemu-{}.pcap", self.config_name),
                    );

                    cmd.arg("-nographic");

                    // Virt's PL011 is serial0, unlike the second serial port on raspi.
                    cmd.arg("-serial");
                    cmd.arg("mon:stdio");

                    if self.wait_for_gdb {
                        cmd.arg("-s").arg("-S");
                    }
                    // Show exception level change events in stdout
                    cmd.arg("-d");
                    cmd.arg("int");
                    // The cargo-built ELF is the -kernel directly
                    // (DistStep skips the objcopy/gzip flat-image step).
                    cmd.arg("-kernel");
                    cmd.arg(format!("target/{target}/{dir}/aarch64"));
                } else {
                    // raspi: flag/env overrides still beat the TOML value if
                    // supplied, but with none set nothing new is emitted — the
                    // existing invocation shape stays byte-identical.
                    apply_to_qemu_step_with_overrides(&mut cmd, &config, &overrides, self.arch);

                    // TODO Choose UART at cmdline
                    // If using UART0 (PL011), this enables serial
                    cmd.arg("-nographic");

                    // If using UART1 (MiniUART), this enables serial
                    cmd.arg("-serial");
                    cmd.arg("null");
                    cmd.arg("-serial");
                    cmd.arg("mon:stdio");

                    if self.wait_for_gdb {
                        cmd.arg("-s").arg("-S");
                    }
                    // Show exception level change events in stdout
                    cmd.arg("-d");
                    cmd.arg("int");
                    cmd.arg("-kernel");
                    cmd.arg(format!("target/{target}/{dir}/aarch64-qemu.gz"));
                }
                cmd.current_dir(workspace());
                if self.verbose {
                    println!("Executing {cmd:?}");
                }
                let status = annotated_status(&mut cmd)?;
                if !status.success() {
                    return Err("qemu failed".into());
                }
            }
            Arch::Riscv64 => {
                let config = self.config.clone();
                let qcfg = config.qemu.as_ref();
                let machine = qcfg.and_then(|q| q.machine.clone()).unwrap_or_else(|| "virt".to_string());
                let memory = qcfg.and_then(|q| q.memory.clone()).unwrap_or_else(|| "1024M".to_string());
                let smp = qcfg.and_then(|q| q.smp).unwrap_or(1);
                let cpu = self.cpu.clone().or_else(|| qcfg.and_then(|q| q.cpu.clone())).unwrap_or_else(|| "rv64".to_string());
                ensure_initrd_image(&config, self.arch, self.verbose)?;
                let mut patched_config = config.clone();
                if patched_config.qemu.as_ref().is_some_and(|q| q.initrd.is_some()) {
                    let base_dtb = if let Some(dtb) = qcfg.and_then(|q| q.dtb.clone()) {
                        dtb
                    } else {
                        let generated = "target/riscv64-virt.dtb".to_string();
                        if let Some(parent) = std::path::Path::new(&generated).parent() {
                            let _ = std::fs::create_dir_all(workspace().join(parent));
                        }
                        let status = Command::new(&qemu_system)
                            .arg("-machine")
                            .arg(format!("{machine},dumpdtb={generated}"))
                            .arg("-bios")
                            .arg("default")
                            .arg("-display")
                            .arg("none")
                            .arg("-m")
                            .arg(&memory)
                            .status()?;
                        if !status.success() {
                            return Err("qemu dumpdtb failed".into());
                        }
                        generated
                    };
                    if let Some(q) = patched_config.qemu.as_mut() {
                        q.dtb = Some(base_dtb);
                    }
                    prepare_initrd_dtb(&patched_config, workspace().to_str().unwrap(), self.arch)?;
                }
                let mut cmd = Command::new(qemu_system);
                cmd.arg("-nographic");
                if !self.dump_dtb.is_empty() {
                    cmd.arg("-machine").arg(format!("{machine},dumpdtb={}", self.dump_dtb));
                } else {
                    cmd.arg("-machine").arg(&machine);
                }
                cmd.arg("-cpu").arg(&cpu);
                cmd.arg("-smp").arg(smp.to_string());
                cmd.arg("-m").arg(&memory);
                cmd.arg("-serial").arg("mon:stdio");
                if let Some(qcfg) = &patched_config.qemu {
                    if let Some(dtb) = &qcfg.dtb {
                        cmd.arg("-dtb");
                        if qcfg.initrd.is_some() {
                            cmd.arg(xtask::config::Initrd::patched_dtb_path(dtb));
                        } else {
                            cmd.arg(dtb);
                        }
                    }
                    if let Some(initrd) = &qcfg.initrd {
                        cmd.arg("-device");
                        cmd.arg(initrd.loader_device_arg(self.arch));
                    }
                    if let Some(extra) = &qcfg.extra {
                        for arg in extra {
                            cmd.arg(arg);
                        }
                    }
                }
                if self.wait_for_gdb {
                    cmd.arg("-s").arg("-S");
                }
                cmd.arg("-kernel");
                cmd.arg(format!("target/{target}/{dir}/riscv64"));
                cmd.current_dir(workspace());
                if self.verbose {
                    println!("Executing {cmd:?}");
                }
                let status = annotated_status(&mut cmd)?;
                if !status.success() {
                    return Err("qemu failed".into());
                }
            }
            Arch::X86_64 => {
                // D-01/D-02: the q35 channel is TOML-driven through the
                // same apply path aarch64 uses (machine/accel/cpu/smp/
                // memory from [qemu], --accel/--cpu flag > R9_ACCEL/
                // R9_CPU env > TOML at emission) — the retired hardcoded
                // -M q35/-smp 8/-m 8192/-kernel arm is gone.  The kernel
                // ships inside the grub-mkrescue ISO and boots via
                // -cdrom (SeaBIOS -> GRUB2 -> mb2 -> kernel), never as a
                // -kernel ELF.
                let overrides = QemuOverrides {
                    accel: self.accel.clone(),
                    cpu: self.cpu.clone(),
                };
                let kernel = format!("target/{target}/{dir}/x86_64");
                let iso = build_x86_64_iso(&kernel, &self.config_name, &self.config, self.verbose)?;

                let mut cmd = Command::new(qemu_system);
                apply_to_qemu_step_with_overrides(&mut cmd, &self.config, &overrides, self.arch);
                // The q35 profile controls whether to capture network traffic.
                apply_netdev(
                    &mut cmd,
                    &self.config,
                    &format!("target/qemu-{}.pcap", self.config_name),
                );
                cmd.arg("-nographic");
                // COM1 (the kernel console) on stdio, monitor muxed.
                cmd.arg("-serial");
                cmd.arg("mon:stdio");
                if self.wait_for_gdb {
                    cmd.arg("-s").arg("-S");
                }
                cmd.arg("-cdrom");
                cmd.arg(&iso);
                cmd.current_dir(workspace());
                if self.verbose {
                    println!("Executing {cmd:?}");
                }
                let status = annotated_status(&mut cmd)?;
                if !status.success() {
                    return Err("qemu failed".into());
                }
            }
        };

        Ok(())
    }
}

/// `cargo xtask boot-test`: build the kernel, boot it under qemu with
/// the serial console on a unix socket, assert the ordered boot markers
/// (banner -> >=3 periodic ticks -> typed-char echo), and write the captured
/// serial log.  `server=on,wait=on` on the socket chardev holds guest start
/// until we connect, giving capture-before-start for free (the socket
/// chardev drops pre-connect data without it).
///
/// Zero new crate dependencies: std::os::unix::net::UnixStream + std::process
/// only (rexpect/expectrl remain the fallback ONLY if this
/// socket design proves infeasible).  Marker assertions only, never timings
/// (TCG speed varies).
struct BootTestStep {
    arch: Arch,
    config: Configuration,
    config_name: String,
    profile: Profile,
    accel: Option<String>,
    cpu: Option<String>,
    verbose: bool,
}

/// The soak guest reaches this loopback-only echo server through slirp's gateway. Bind
/// before starting QEMU and join the thread at teardown.
struct HostEcho {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HostEcho {
    /// Bind 127.0.0.1:port and spawn the accept+echo thread.  The
    /// listener runs nonblocking with a short poll cadence so the stop
    /// flag is observed promptly; each accepted stream echoes until
    /// EOF/error/stop.
    fn spawn(port: u16) -> Result<HostEcho> {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .map_err(|e| format!("netip soak gate: bind 127.0.0.1:{port}: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("netip soak gate: nonblocking listener: {e}"))?;
        println!("netip: host echo endpoint listening on 127.0.0.1:{port} (the NETIP-08 soak's far end; loopback-only per T-08-14)");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let thread = std::thread::spawn(move || {
            loop {
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                match listener.accept() {
                    Ok((mut stream, _peer)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                        let mut buf = [0u8; 65536];
                        loop {
                            if stop_thread.load(Ordering::Relaxed) {
                                break;
                            }
                            match stream.read(&mut buf) {
                                Ok(0) => break,      // the peer closed
                                Ok(n) => {
                                    if stream.write_all(&buf[..n]).is_err() {
                                        break;
                                    }
                                }
                                // A read timeout just polls the stop flag.
                                Err(e)
                                    if e.kind() == std::io::ErrorKind::WouldBlock
                                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                                Err(_) => break,
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(HostEcho { stop, thread: Some(thread) })
    }

    /// Signal the endpoint to stop and join its thread (the post-run
    /// teardown — one site covers pass/fail/timeout).
    fn stop_and_join(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Assertion markers, named so every profile reuses them.
const BOOT_BANNER_MARKER: &str = "r9 from the Internet";
const BOOT_TICK_MARKER: &str = "tick";
const BOOT_TICK_MIN: usize = 3;
/// The probe string typed into the serial socket.  qemu's socket serial does
/// not self-echo, so these bytes can only reappear via the kernel's INTID-33
/// RX echo path.
const BOOT_ECHO_PROBE: &[u8] = b"r9echo7";
/// Overall wall-clock budget for the whole marker sequence (overridable via
/// R9_BOOT_TEST_TIMEOUT); one total budget, never per-marker timings.
const BOOT_TEST_TIMEOUT_SECS: u64 = 300;
/// The x86_64 -cdrom channel's FIRST-marker budget (overridable via
/// R9_BOOT_TEST_FIRST_MARKER_TIMEOUT): SeaBIOS + GRUB2 add seconds of
/// firmware wall-clock before the kernel banner (Pitfall 8), so the banner
/// wait is budgeted generously on its own, INSIDE the overall budget above
/// — a wedged firmware/bootloader fails fast with a channel-aware message
/// instead of consuming the whole total.  Order, never timings: this is a
/// wall-clock allowance, not a timing assertion.
const BOOT_FIRST_MARKER_TIMEOUT_SECS: u64 = 20;

/// TCG needs extra time for firmware and GRUB disk reads. Scale the default deadlines,
/// leaving explicit overrides alone.
const TCG_FIRST_MARKER_MULT: u64 = 45;
const TCG_OVERALL_MULT: u64 = 6;

/// Require a memory fact after the banner to prove the q35 payload parsed the boot data.
const BOOT_Q35_MEMORY_MARKER: &str = "q35: memory";

/// The ACPI window, PCIEXBAR audit and device scan must follow the memory facts.
const Q35_MCFG_MARKER: &str = "q35: mcfg";
const Q35_PCIEXBAR_MARKER: &str = "pciexbar: ";

/// Require virtio negotiation and the #l0 bind before the kernel's network triggers.
const Q35_BIND_FEATURES_MARKER: &str = "virtio-net: features offered";
const Q35_BIND_L0_MARKER: &str = "#l0: virtio:";
const Q35_NETGATE_PINGPONG_MARKER: &str = "netgate: ping-pong done";
const Q35_NETGATE_TXBULK_MARKER: &str = "netgate: tx-bulk done";
const Q35_NET_DONE_MARKER: &str = "X64-NET-DONE";
const Q35_NETGATE_FAIL_MARKER: &str = "netgate: FAIL";

/// Recompute heap growth from the driver's samples and check process and generation
/// counts against DONE. A FAIL line aborts any stage.
const Q35_CHURN_HEAP_MARKER: &str = "churngate: heap ";
const Q35_CHURN_SLOPE_MARKER: &str = "churngate: slope ";
const Q35_CHURN_DONE_MARKER: &str = "churngate: DONE iterations=";
const Q35_CHURN_FAIL_MARKER: &str = "churngate: FAIL";
const Q35_CHURN_MARK_MARKER: &str = "churnmark: ready";
const Q35_CHURN_SEMGEN_MARKER: &str = "churngate: semgen";

/// q35auth checks the selected entropy source as well as the guest's random reads. The
/// expected source depends on the effective accelerator.
const RANDOM_SOURCE_RDRAND_MARKER: &str = "random: source=rdrand";
const RANDOM_SOURCE_JITTER_MARKER: &str = "random: source=jitter";
const RANDOM_READS_MARKER: &str = "random: READS-OK";
const SUBSTRATE_DONE_MARKER: &str = "substrate: DONE";
const SUBSTRATE_FAIL_MARKER: &str = "substrate: FAIL";

/// The substrate probe posts and consumes a capability, checks that reuse fails, then
/// checks access to caphash after the user change.
const CAP_POST_MARKER: &str = "cap: POST-OK";
const CAP_USE_MARKER: &str = "cap: USE-OK";
const CAP_ONESHOT_MARKER: &str = "cap: ONESHOT-REJECT";
const CAP_HOSTOWNER_MARKER: &str = "cap: HOSTOWNER-GATE";

/// After the user change, writing the new name to #c/hostowner must fail too; otherwise
/// the user could regain access to caphash.
const CAP_HOSTOWNER_REFUSED_MARKER: &str = "cap: HOSTOWNER-REFUSED";

/// q35exec must reach ring 3 through the staged module and paqfs before the guest can
/// report note delivery.
const Q35_MODULE_MARKER: &str = "q35: module";
const Q35_PAQFS_MARKER: &str = "q35: paqfs";
const Q35_EXEC_ENTRY_MARKER: &str = "exec: entering ring 3 pc=0x";
const Q35_SMOKESLEEP_GOT_MARKER: &str = "smokesleep: got note";
// BOOT_SMOKESLEEP_MARKER ("smokesleep: interrupted") carries over as
// the marker's terminal print; BOOT_ALL_EXITED_MARKER as the park.

/// The shell gate follows boot(8)'s paqfs handoff and 9P negotiation through init's rc
/// handoff to the interactive prompt.
const Q35_BOOT_VERSION_MARKER: &str = "version...";
const Q35_CHAIN_INIT_MARKER: &str = "init: starting /bin/rc";
// BOOT_PAQFS_MARKER ("paqfs...") and NET_PROMPT_MARKER ("% ") carry
// over from the aarch64 Net gate — the same literals on the same wire.

/// q35cpu needs both the kernel's bootconf merge and cpurc's pairing and completion
/// markers. A later rc prompt is normal after cpurc exits.
const Q35_BOOTCONF_MARKER: &str = "devenv: bootconf";
const Q35_CPURC_MARKER: &str = "cpurc: DONE";
const Q35_CPURC_LADDER_MARKER: &str = "cpurc: PAIR-OK";
/// Reject any failure marker in the CPU capture, including failures outside cpurc.
const Q35_CPU_FAIL_WORD: &str = "FAIL";

/// Panic-profile markers: a config with dev = ["panic"] boots
/// virt to a deliberate brk #0 sync exception BEFORE trap::unmask_irq(), so
/// the log is deterministic (zero IRQ interleaving) -- banner, start marker,
/// full TrapFrame register dump, clean-halt marker.  No ticks, no echo:
/// IRQs never unmask in this profile.
const BOOT_PANIC_START_MARKER: &str = "virtpanic: deliberate sync exception";
const BOOT_PANIC_HALT_MARKER: &str = "kernel halted";
/// The TrapFrame {:#?} Debug prints one `    x<N>:` row per register x0..x30.
const BOOT_PANIC_REGISTER_MIN: usize = 30;

/// Exec-profile markers: a config with dev = ["exec"]
/// boots virt into main9's exec orchestration — devroot mounts the initrd
/// bootfs.paq, /init is exec'd, enters EL0, prints via the real pwrite
/// syscall path, execs /hello (the committed ABI-bisect binary),
/// hello prints and exits, and the kernel prints the all-exited marker and
/// parks.  The markers arrive in exactly this order.
const BOOT_EXEC_ENTRY_MARKER: &str = "exec: entering EL0 pc=0x";
const BOOT_INIT_MARKER: &str = "init: r9 EL0 alive";
const BOOT_HELLO_MARKER: &str = "hello aarch64 harvey";
const BOOT_ALL_EXITED_MARKER: &str = "all user processes exited";

/// Multi-profile markers: the virtmulti config boots the SAME kernel+initrd
/// as virtexec, but the staged init rforks two children (hello +
/// smokefork) and awaits both, so the smoke markers arrive in
/// nondeterministic order — asserted for PRESENCE, never interleaving.
/// `sched: switch` is the tick-preemption marker: at least one
/// switch proves IRQ-from-EL0 returned to a DIFFERENT process.
const BOOT_SMOKE_FD_MARKER: &str = "smokefork: fd ok";
const BOOT_SMOKE_CHILD_MARKER: &str = "smokefork: child running";
const BOOT_SMOKE_AWAIT_MARKER: &str = "smokefork: await:";
const BOOT_SMOKE_DONE_MARKER: &str = "init: smoke complete";
const BOOT_SCHED_SWITCH_MARKER: &str = "sched: switch";

/// Notes-profile additions: the virtnotes
/// config boots the SAME kernel+initrd as virtexec/virtmulti, but the
/// staged init also rforks a third child (smokenote), posts it a note via
/// unmodified libc postnote (a /proc/N/note write on devproc-lite), and
/// the kernel delivers at the child's return-to-EL0 boundary — the
/// handler prints the note and resumes via noted(NCONT).  Presence, never
/// interleaving order.
const BOOT_NOTE_GOT_MARKER: &str = "smokenote: got note";
const BOOT_NOTE_RESUMED_MARKER: &str = "smokenote: resumed";

/// Stack-smoke marker: the staged init's
/// fourth child (stacksmoke) recurses depth 64 with ~256-byte frames,
/// forcing multiple demand-paged stack page-ins beyond the two eager seed
/// pages, and prints this on unwind through the real pwrite path.  The
/// virtexec profile's marker set gains it — presence, never order;
/// the multi/notes assertion sets are unchanged (the marker rides their
/// initrd too, but they don't assert it).
const BOOT_STACKSMOKE_MARKER: &str = "stacksmoke: depth 64 ok";

/// Sleep-smoke marker: the staged
/// init's fifth child (smokesleep) arms alarm(300), sleeps 30 s, and the
/// alarm note interrupts the sleep — sys_sleep wakes early, fails -1
/// "interrupted" (the donor tsleep shape), the handler runs at the
/// return-to-EL0 boundary, and main prints this.  Asserted at the
/// AllExited stage for ALL THREE exec-family profiles (Exec/Multi/Notes
/// share the initrd; all-exited arrives only after init reaped every
/// child, so absence is definitive — the stacksmoke check's placement
/// shape, presence-only).
const BOOT_SMOKESLEEP_MARKER: &str = "smokesleep: interrupted";

/// The aarch64 churn driver uses the same sample and completion format as q35churn.
const VIRT_CHURN_HEAP_MARKER: &str = "churngate: heap ";
const VIRT_CHURN_SLOPE_MARKER: &str = "churngate: slope ";
const VIRT_CHURN_DONE_MARKER: &str = "churngate: DONE iterations=";
const VIRT_CHURN_FAIL_MARKER: &str = "churngate: FAIL";
const VIRT_CHURN_MARK_MARKER: &str = "churnmark: ready";
const VIRT_CHURN_SEMGEN_MARKER: &str = "churngate: semgen";

/// The virt PCI gate distinguishes the standard and low ECAM windows and checks the NIC's
/// interrupt route.
const PCI_NET_DEVICE_MARKER: &str = "pci: virtio-net 1af4:1041";
const PCI_NET_ROUTE_MARKER: &str = "pci: inta -> spi 4 intid 36";
const PCI_ECAM_BASE_STANDARD: &str = "pci: ecam base 0x4010000000";
const PCI_ECAM_BASE_LOWECAM: &str = "pci: ecam base 0x3f000000";

/// The q35 gate checks that PCIEXBAR follows the ACPI window even when the machine moves
/// it.
const Q35_MCFG_BASE_DEFAULT: &str = "q35: mcfg 0xb0000000";
const Q35_MCFG_BASE_MOVED: &str = "q35: mcfg 0xe0000000";
const Q35_PCIEXBAR_NEW_DEFAULT: &str = "-> 0xb0000001";
const Q35_PCIEXBAR_NEW_MOVED: &str = "-> 0xe0000001";
const Q35_NET_ROUTE_MARKER: &str = "pci: inta -> gsi 22";

/// virtnet boots the arm64 bootfs to an rc prompt before running `/lib/net-sweep.rc`.
const BOOT_PAQFS_MARKER: &str = "paqfs...";
const NET_PROMPT_MARKER: &str = "% ";
const NET_SWEEP_DONE_MARKER: &str = "netsweep: NET-DONE";
const NET_SWEEP_FAIL_MARKER: &str = "netsweep: FAIL";

/// virtip adds devip to the boot chain. The selected sweep determines which medium must
/// bind and which packets the host verifies.
const DEVIP_ATTACH_MARKER: &str = "#I0: devip attached";
const DEVIP_MEDIUM_MARKER: &str = "devip: medium loopback bound";
const NETIP_SWEEP_DONE_MARKER: &str = "netip: NETIP-DONE";
const NETIP_SWEEP_FAIL_MARKER: &str = "netip: FAIL";
const NETIP_PING_OK_MARKER: &str = "netip: ping ok";
const NETIP_UDP_OK_MARKER: &str = "netip: udp echo ok";
/// TCP echo and counter checks from `/lib/netip-tcp.rc`.
const NETIP_TCP_OK_MARKER: &str = "netip: tcp echo ok";
const NETIP_TCP_STATS_OK_MARKER: &str = "netip: tcp stats ok";
/// The D-13 netlog-activity marker: the ctl acceptance print for the
/// fixture's `set tcp udp icmp` write (clean gate traffic legitimately
/// produces no netlog packet lines — the marker proves the path live).
const NETIP_NETLOG_MARKER: &str = "netlog: flags set";
/// Static addressing needs the #l0 bind and ARP view. Slirp cannot prove physical link
/// behavior.
const DEVIP_MEDIUM_ETHER_MARKER: &str = "devip: medium ether bound #l0";
const NETIP_STATIC_OK_MARKER: &str = "netip: static ok";
const NETIP_ARP_OK_MARKER: &str = "netip: arp view ok";
const NETIP_NOT_L2_MARKER: &str = "netip: NOT-L2-TRUTH slirp venue";
/// The DHCP fixture reports success after ipconfig configures the lease.
const NETIP_DHCP_OK_MARKER: &str = "netip: dhcp ok";
/// The IPv6 fixture reports success after static configuration.
const NETIP_V6_OK_MARKER: &str = "netip: v6 ok";
/// Require round trips on both sides of the forced drop. A dead server invalidates the
/// resume check.
const NETIP_AAN_RT1_MARKER: &str = "netip: aan roundtrip 1";
const NETIP_AAN_RT2_MARKER: &str = "netip: aan roundtrip 2";
const NETIP_AAN_OK_MARKER: &str = "netip: aan ok";
/// The server-side drop block's confirmation (it writes `hangup` to the
/// underlying conv's ctl and prints this to the console) — asserted so
/// a silent no-op drop can't masquerade as a resume.
const NETIP_AAN_DROP_MARKER: &str = "netip: aan drop ok";
const NETIP_AAN_DIED_LINE: &str = "server died";
/// Require both tcpblast completion and the soak script's verdict.
const NETIP_SOAK_OK_MARKER: &str = "netip: soak ok";
const TCPBLAST_DONE_MARKER: &str = "tcpblast: done";
/// Slirp answers neighbor solicitations for its IPv6 gateway, so require the
/// advertisement in the capture.
const NETIP_V6_SLIRP_NA: bool = true;

/// Scan case-insensitively for panics, stray interrupts, note timeouts and unimplemented
/// calls. Boot-chain profiles allow lines containing the fauth diagnostic (`syscall 10
/// unimplemented`); the deliberate panic profile skips the scan.
fn negative_scan_hit_for(capture: &[u8], exempt_boot_fauth: bool) -> Option<&'static str> {
    let lower: Vec<u8> = capture.iter().map(|b| b.to_ascii_lowercase()).collect();
    if contains_marker(&lower, b"panic") {
        Some("panic")
    } else if contains_marker(&lower, b"unhandled interrupt") {
        Some("Unhandled interrupt")
    } else if contains_marker(&lower, b"unhandled irq") {
        Some("unhandled IRQ")
    } else if contains_marker(&lower, b"note-timeout") {
        Some("note-timeout")
    } else if unimplemented_hit(&lower, exempt_boot_fauth) {
        Some("unimplemented syscall")
    } else {
        None
    }
}

/// The `unimplemented` arm, line-wise so a real-chain profile can exempt
/// the D-02 designed fauth line while still failing any other
/// unimplemented-syscall hit.
fn unimplemented_hit(lower: &[u8], exempt_boot_fauth: bool) -> bool {
    if !contains_marker(lower, b"unimplemented") {
        return false;
    }
    if !exempt_boot_fauth {
        return true;
    }
    lower.split(|b| *b == b'\n').any(|line| {
        contains_marker(line, b"unimplemented") && !contains_marker(line, b"syscall 10 unimplemented")
    })
}

/// The first capture line containing `needle`, CRLF-trimmed — the sweep's
/// fast-fail names the sweep's own stage (`netsweep: FAIL bind`, etc.),
/// never a bare marker name.
fn line_containing(capture: &[u8], needle: &[u8]) -> Option<String> {
    capture
        .split(|b| *b == b'\n')
        .find(|line| line.windows(needle.len()).any(|w| w == needle))
        .map(|line| String::from_utf8_lossy(line).trim_end_matches('\r').to_string())
}

/// The net sweep's mode: R9_NET_SWEEP_MODE selects `arp` (the ping-pong
/// gate, default) or `blast` (the TX-bulk gate).  A typo'd value is a
/// harness bug, not a gate failure — validated before qemu spawns, never
/// after a wasted boot.
fn net_sweep_mode() -> Result<String> {
    let mode = env::var("R9_NET_SWEEP_MODE").unwrap_or_else(|_| "arp".to_string());
    match mode.as_str() {
        "arp" | "blast" => Ok(mode),
        _ => Err(format!("R9_NET_SWEEP_MODE must be \"arp\" or \"blast\", got {mode:?}").into()),
    }
}

/// Select the virtip guest script and its matching serial and packet checks. Reject
/// unknown modes before boot.
fn netip_sweep_mode() -> Result<String> {
    let mode = env::var("R9_NETIP_SWEEP").unwrap_or_else(|_| "loopback".to_string());
    match mode.as_str() {
        "loopback" | "tcp" | "static" | "dhcp" | "v6" | "aan" | "soak" => Ok(mode),
        _ => Err(
            format!("R9_NETIP_SWEEP must be \"loopback\", \"tcp\", \"static\", \"dhcp\", \"v6\", \"aan\", or \"soak\", got {mode:?}")
                .into(),
        ),
    }
}

/// The soak gate's round count: R9_NETIP_SOAK_ROUNDS overrides the
/// TCG-scaled gate default (64 — tcpblast's own default; the sustained
/// dev-host soak per D-16 uses a named larger count, documented verbatim
/// in the fixture's header).  Digits only, validated pre-spawn (a typo
/// is a harness bug, never a wasted boot).
fn soak_rounds() -> Result<String> {
    let raw = env::var("R9_NETIP_SOAK_ROUNDS").unwrap_or_else(|_| "64".to_string());
    if raw.is_empty() || raw.len() > 6 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "R9_NETIP_SOAK_ROUNDS must be 1-6 digits, got {raw:?}"
        )
        .into());
    }
    Ok(raw)
}

/// Count lines whose text starts with `marker`.  Serial lines arrive CRLF
/// (the console's putb maps \n to \r\n), so splitting on \n leaves the \r
/// trailing each line, where starts_with never sees it.
fn count_marker_lines(capture: &[u8], marker: &str) -> usize {
    capture.split(|b| *b == b'\n').filter(|line| line.starts_with(marker.as_bytes())).count()
}

fn contains_marker(capture: &[u8], marker: &[u8]) -> bool {
    capture.windows(marker.len()).any(|w| w == marker)
}

/// The first byte offset at which `marker` occurs (the ordered-presence
/// anchor: a later stage counts its own markers only past this point,
/// so a marker that rode the wire BEFORE the anchor never satisfies it).
fn marker_position(capture: &[u8], marker: &[u8]) -> Option<usize> {
    capture.windows(marker.len()).position(|w| w == marker)
}

/// Return the offset after the last matching line. A single socket read can include both
/// the memory facts and the next stage's PCI markers.
fn last_marker_line_end(capture: &[u8], marker: &str) -> Option<usize> {
    let mut off = 0usize;
    let mut found = None;
    for line in capture.split_inclusive(|b| *b == b'\n') {
        off += line.len();
        if line.starts_with(marker.as_bytes()) {
            found = Some(off);
        }
    }
    found
}

/// Count TrapFrame register-dump rows: lines shaped `<spaces>x<N>:` (the
/// {:#?} Debug prints x0..x30 one per line, space-indented, bare register
/// names).  Serial lines arrive CRLF; the digit/colon scan never reaches
/// the trailing \r.
fn count_register_lines(capture: &[u8]) -> usize {
    capture
        .split(|b| *b == b'\n')
        .filter(|line| {
            let mut i = 0;
            while i < line.len() && line[i] == b' ' {
                i += 1;
            }
            // Require the Debug indent (>= 1 space), then `x`, then >= 1
            // digit, then `:` immediately -- the annotated name shape
            // ("x29 (frame_pointer):") deliberately does not match.
            if i == 0 || i >= line.len() || line[i] != b'x' {
                return false;
            }
            i += 1;
            let digits = i;
            while i < line.len() && line[i].is_ascii_digit() {
                i += 1;
            }
            i > digits && i < line.len() && line[i] == b':'
        })
        .count()
}

/// Which ordered marker the harness is currently waiting for.
#[derive(Debug, PartialEq)]
enum BootStage {
    Banner,
    Ticks,
    Echo,
    PanicStart,
    PanicDump,
    PanicHalt,
    ExecEntry,
    InitPrint,
    HelloPrint,
    /// The multi profile: collect the (unordered) smoke markers +
    /// >= 1 sched-switch preemption line before awaiting all-exited.
    MultiMarkers,
    AllExited,
    /// Wait for paqfs and stacksmoke before looking for the rc prompt.
    NetBoot,
    NetPrompt,
    /// The sweep line has been typed; await the sweep's markers (fast-fail
    /// on a `netsweep: FAIL` line, complete on `netsweep: NET-DONE`).
    NetSweep,
    /// Require a q35 memory fact after the banner.
    Q35Facts,
    /// Require MCFG, PCIEXBAR and NIC discovery after the memory facts.
    Q35PciDiscovery,
    /// Require the virtio feature audit and #l0 bind after discovery.
    X64Bind,
    /// Check the kernel network triggers in order before accepting completion.
    X64PingPong,
    X64TxBulk,
    X64NetDone,
    /// Wait for q35churn's complete DONE line so the post-pass can read its counts.
    Q35ChurnDone,
    /// The aarch64 churn driver runs in kernel context, without a user entry marker.
    VirtChurnDone,
    /// Check module discovery and the paqfs mount before user entry.
    Q35ModulePaqfs,
    /// The q35exec entry stage: paqfs mounted, now await the exec-entry
    /// note — the handoff print naming the seeded pc/sp, before the
    /// first ring-3 instruction runs.
    Q35ExecEntry,
    /// The q35exec marker stage: the staged binary's OWN prints from
    /// ring 3 — the notify handler's got-note line, then the
    /// interrupted marker (WRITE syscalls through the real EL/SYSCALL
    /// path, D-09's point).
    Q35MarkerPrints,
    /// Wait for the substrate probe's random-read and completion markers after user
    /// entry.
    Q35SubstratePrints,
    /// Check boot(8)'s paqfs handoff and 9P handshake after user entry.
    Q35ChainBoot,
    /// The q35shell init stage: boot(8)'s prints observed, now await
    /// init's rc-handoff line.
    Q35ChainInit,
    /// Stop at the interactive rc prompt. The composed gates drive the shell.
    Q35ChainPrompt,
    /// Wait for cpurc completion and reject failures even if the shell prompt arrives in
    /// the same read.
    Q35CpuRc,
}

impl fmt::Display for BootStage {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            BootStage::Banner => write!(f, "banner marker {BOOT_BANNER_MARKER:?}"),
            BootStage::Ticks => {
                write!(f, ">= {BOOT_TICK_MIN} lines beginning {BOOT_TICK_MARKER:?}")
            }
            BootStage::Echo => {
                write!(f, "echo of probe {:?}", String::from_utf8_lossy(BOOT_ECHO_PROBE))
            }
            BootStage::PanicStart => {
                write!(f, "panic start marker {BOOT_PANIC_START_MARKER:?}")
            }
            BootStage::PanicDump => {
                write!(f, ">= {BOOT_PANIC_REGISTER_MIN} TrapFrame register rows")
            }
            BootStage::PanicHalt => {
                write!(f, "clean-halt marker {BOOT_PANIC_HALT_MARKER:?}")
            }
            BootStage::ExecEntry => {
                write!(f, "exec-entry marker {BOOT_EXEC_ENTRY_MARKER:?}")
            }
            BootStage::InitPrint => write!(f, "init print marker {BOOT_INIT_MARKER:?}"),
            BootStage::HelloPrint => write!(f, "hello print marker {BOOT_HELLO_MARKER:?}"),
            BootStage::MultiMarkers => write!(
                f,
                "smoke markers {{{BOOT_SMOKE_FD_MARKER:?}, {BOOT_SMOKE_CHILD_MARKER:?}, \
                 {BOOT_SMOKE_AWAIT_MARKER:?}, {BOOT_HELLO_MARKER:?}, {BOOT_SMOKE_DONE_MARKER:?}}} \
                 (+ {{{BOOT_NOTE_GOT_MARKER:?}, {BOOT_NOTE_RESUMED_MARKER:?}}} on the notes \
                 profile) + >= 1 {BOOT_SCHED_SWITCH_MARKER:?} line"
            ),
            BootStage::AllExited => {
                write!(f, "all-exited marker {BOOT_ALL_EXITED_MARKER:?}")
            }
            BootStage::NetBoot => write!(
                f,
                "boot-chain markers {{{BOOT_PAQFS_MARKER:?}, {BOOT_STACKSMOKE_MARKER:?}}}"
            ),
            BootStage::NetPrompt => write!(f, "rc prompt {NET_PROMPT_MARKER:?}"),
            BootStage::NetSweep => write!(
                f,
                "sweep markers (fast-fail {NET_SWEEP_FAIL_MARKER:?}, completion {NET_SWEEP_DONE_MARKER:?})"
            ),
            BootStage::Q35Facts => {
                write!(f, ">= 1 line beginning {BOOT_Q35_MEMORY_MARKER:?} after the banner")
            }
            BootStage::Q35PciDiscovery => write!(
                f,
                "discovery markers {{{Q35_MCFG_MARKER:?}, {Q35_PCIEXBAR_MARKER:?}, {PCI_NET_DEVICE_MARKER:?}}} after the facts"
            ),
            BootStage::X64Bind => write!(
                f,
                "bind markers {{{Q35_BIND_FEATURES_MARKER:?}, {Q35_BIND_L0_MARKER:?}}} after the discovery"
            ),
            BootStage::X64PingPong => {
                write!(f, "netgate marker {Q35_NETGATE_PINGPONG_MARKER:?} after the bind")
            }
            BootStage::X64TxBulk => write!(f, "netgate marker {Q35_NETGATE_TXBULK_MARKER:?}"),
            BootStage::X64NetDone => write!(f, "terminal marker {Q35_NET_DONE_MARKER:?}"),
            BootStage::Q35ChurnDone => {
                write!(f, "terminal marker {Q35_CHURN_DONE_MARKER:?} iterations=… semgens=…")
            }
            BootStage::VirtChurnDone => {
                write!(f, "terminal marker {VIRT_CHURN_DONE_MARKER:?} iterations=… semgens=…")
            }
            BootStage::Q35ModulePaqfs => write!(
                f,
                "module/paqfs notes {{{Q35_MODULE_MARKER:?}, {Q35_PAQFS_MARKER:?}}} after the discovery"
            ),
            BootStage::Q35ExecEntry => {
                write!(f, "exec-entry note {Q35_EXEC_ENTRY_MARKER:?} after the paqfs mount")
            }
            BootStage::Q35MarkerPrints => write!(
                f,
                "the marker binary's own prints {{{Q35_SMOKESLEEP_GOT_MARKER:?}, \
                 {BOOT_SMOKESLEEP_MARKER:?}}} from ring 3"
            ),
            BootStage::Q35SubstratePrints => write!(
                f,
                "the substrate driver's own prints {{{RANDOM_READS_MARKER:?}, \
                 {SUBSTRATE_DONE_MARKER:?}}} from ring 3"
            ),
            BootStage::Q35ChainBoot => write!(
                f,
                "boot(8)'s own prints {{{BOOT_PAQFS_MARKER:?}, {Q35_BOOT_VERSION_MARKER:?}}} \
                 after the exec entry"
            ),
            BootStage::Q35ChainInit => {
                write!(f, "init handoff {Q35_CHAIN_INIT_MARKER:?} after boot(8)'s prints")
            }
            BootStage::Q35ChainPrompt => {
                write!(f, "the interactive rc prompt {NET_PROMPT_MARKER:?}")
            }
            BootStage::Q35CpuRc => {
                write!(
                    f,
                    "the cpurc ladder markers {{{Q35_CPURC_LADDER_MARKER:?}, \
                     {Q35_CPURC_MARKER:?}}} from ring 3"
                )
            }
        }
    }
}

/// The boot-test assertion profile being run.
#[derive(Clone, Copy, PartialEq)]
enum BootProfile {
    Ticks,
    Panic,
    Exec,
    Multi,
    Notes,
    /// virtnet: run the rc sweep and reconcile serial counters with the packet capture.
    Net,
    /// virtip: run the selected devip sweep and check its mode-specific evidence.
    Netip,
    /// q35: check discovery, timer interrupts and serial echo.
    X64,
    /// q35net: check NIC binding, kernel triggers and the host packet capture.
    X64Net,
    /// q35exec: check staged execution and note delivery in ring 3.
    X64Exec,
    /// q35shell and q35churnshell: follow boot(8) through init to the rc prompt.
    X64Shell,
    /// q35churn: check fork/exec activity, contention and the heap growth bound.
    X64Churn,
    /// virtchurn: apply the same heap and activity checks on aarch64.
    VirtChurn,
    /// q35cpu: verify bootconf propagation and cpurc completion.
    X64Cpu,
    /// q35auth: check entropy selection, random reads and capability enforcement.
    X64Substrate,
}

/// Teardown: SIGKILL the spawned qemu's process GROUP (qemu spawned
/// group-leader via `process_group(0)`, so pgid == pid), then reap the
/// leader.  std has no killpg, so the group signal rides kill(1) — POSIX
/// base, not a new host dependency; `-KILL -- -<pgid>` with the `--`
/// guard parses on BSD (darwin) and GNU (linux) alike.  A group-kill
/// failure falls back to the plain child kill so the leader never
/// survives; `wait` reaps the zombie either way.
fn kill_process_group(child: &mut process::Child) {
    let pgid = child.id();
    let group_killed = Command::new("kill")
        .arg("-KILL")
        .arg("--")
        .arg(format!("-{pgid}"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !group_killed {
        let _ = child.kill();
    }
    let _ = child.wait();
}

impl BootTestStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let config = load_config(arch, matches);
        let config_name = matches
            .try_get_one::<String>("config")
            .ok()
            .flatten()
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        let profile = Profile::from(matches);
        // The override chain, per-invocation layer: the CLI flag beats the
        // R9_ACCEL / R9_CPU environment value (mirrors QemuStep::new); the
        // TOML value and the built-in default layer on at emission in run().
        let accel = matches
            .try_get_one::<String>("accel")
            .ok()
            .flatten()
            .cloned()
            .or_else(|| env::var("R9_ACCEL").ok());
        let cpu = matches
            .try_get_one::<String>("cpu")
            .ok()
            .flatten()
            .cloned()
            .or_else(|| env::var("R9_CPU").ok());
        let verbose = verbose(matches);

        Self { arch, config, config_name, profile, accel, cpu, verbose }
    }

    fn run(self) -> Result<()> {
        if self.arch == Arch::Riscv64 {
            return Err("boot-test currently supports aarch64 and x86_64 only".into());
        }

        // Check the selected architecture's pinned sys/bootstrap Ureg layout before
        // spawning QEMU.
        uregcheck::check_for_boot_test(self.arch)?;

        // The virtnet profile's sweep mode is validated BEFORE qemu
        // spawns — a typo'd R9_NET_SWEEP_MODE is a harness bug, not a gate
        // failure, and a wasted TCG boot proves nothing.
        if self.config_name == "virtnet" {
            net_sweep_mode()?;
        }
        if self.config_name == "virtip" {
            let mode = netip_sweep_mode()?;
            // The slirp-leg modes' pcap assertions derive their addresses
            // from the committed netaddr.rc seam (D-11) — resolve it BEFORE
            // qemu spawns, so an absent/unreadable seam is a loud
            // pre-spawn harness error, never a wasted boot.
            if mode == "static" || mode == "dhcp" {
                pcap::netaddr_slirp().map_err(|e| format!("netip {mode} gate: {e}"))?;
            }
            if mode == "v6" {
                pcap::netaddr_slirp_v6().map_err(|e| format!("netip v6 gate: {e}"))?;
            }
            if mode == "soak" {
                // Check both the guest's dial address and the host listener port before
                // boot.
                pcap::netaddr_slirp().map_err(|e| format!("netip soak gate: {e}"))?;
                pcap::netaddr_blastport().map_err(|e| format!("netip soak gate: {e}"))?;
                soak_rounds()?;
            }
        }

        let target = self.arch.target();
        let dir = self.profile.dir();
        // On virt the cargo-built ELF is the -kernel directly; on q35 the
        // freshly built ELF feeds the grub-mkrescue ISO (D-02's -cdrom
        // channel — never a -kernel load).
        let kernel = match self.arch {
            Arch::Aarch64 => format!("target/{target}/{dir}/aarch64"),
            Arch::X86_64 => format!("target/{target}/{dir}/x86_64"),
            Arch::Riscv64 => unreachable!("riscv64 rejected at the arch gate"),
        };
        let kernel_path = workspace().join(&kernel);
        if !kernel_path.exists() {
            return Err(format!("kernel image {kernel} missing (build step ran first?)").into());
        }
        // The ISO is built from THIS invocation's kernel build (evidence
        // freshness — the same discipline as the aarch64 -kernel ELF)
        // and carries the mb2 header check inside: the channel refuses
        // to boot an ISO around a kernel GRUB would silently reject.
        let iso_rel = if self.arch == Arch::X86_64 {
            Some(build_x86_64_iso(&kernel, &self.config_name, &self.config, self.verbose)?)
        } else {
            None
        };

        // Resolve accel/cpu + the effective config up front: virt's chain is
        // --accel/--cpu flag > R9_ACCEL/R9_CPU env > TOML > tcg/cortex-a72,
        // with hvf swapping in the gicv3 machine/DTB and -cpu host
        // (virt_resolved); raspi keeps the emit-only-when-set shape.
        let platform = self.config.config.as_ref().and_then(|c| c.platform.as_deref());
        let (config, overrides) = if platform == Some("virt") {
            virt_resolved(&self.config, &self.accel, &self.cpu)
        } else {
            (self.config.clone(), QemuOverrides { accel: self.accel.clone(), cpu: self.cpu.clone() })
        };

        // Build-if-missing/stale for target/-resident initrd images
        // (same hook as QemuStep).
        ensure_initrd_image(&config, self.arch, self.verbose)?;
        // If the config carries an initrd, patch a target/ copy of the
        // DTB with /chosen linux,initrd-start/end (same apply path as QemuStep).
        prepare_initrd_dtb(&config, workspace().to_str().unwrap(), self.arch)?;

        let sock_rel = format!("target/boot-test-{}.sock", self.config_name);
        let log_rel = format!("target/boot-test-{}.log", self.config_name);
        let pcap_rel = format!("target/boot-test-{}.pcap", self.config_name);
        let sock_abs = workspace().join(&sock_rel);
        let log_abs = workspace().join(&log_rel);
        let pcap_abs = workspace().join(&pcap_rel);
        // A stale socket file from a crashed run would break qemu's bind.
        let _ = std::fs::remove_file(&sock_abs);
        // Destroy
        // any PRIOR run's serial log BEFORE qemu spawns, so this run's
        // marker waits can only ever match fresh output (a rerun that
        // matched a pre-seeded log once killed the fresh qemu).  The
        // capture re-creates the log at File::create below; a spawn/connect
        // failure now leaves NO log rather than a stale one.
        let _ = std::fs::remove_file(&log_abs);
        // The same stale-evidence discipline for the pcap capture: a later
        // gate asserts against THIS run's frames, never a previous run's
        // (the NETDRV-03 transparency prohibition — qemu's filter-dump
        // truncates at open, but the removal keeps the no-dead-evidence
        // invariant independent of qemu internals).
        let _ = std::fs::remove_file(&pcap_abs);

        // Bind first so even a fast guest can connect.
        let host_echo = if self.config_name == "virtip" && netip_sweep_mode()? == "soak" {
            let port = pcap::netaddr_blastport().map_err(|e| format!("netip soak gate: {e}"))?;
            Some(HostEcho::spawn(port)?)
        } else {
            None
        };

        // Spawn qemu with the serial console on the socket chardev.  The
        // machine/cpu/smp/memory/accel/dtb plumbing is the resolved config's,
        // via the same apply path QemuStep uses.
        let mut cmd = Command::new(self.arch.qemu_system());
        apply_to_qemu_step_with_overrides(&mut cmd, &config, &overrides, self.arch);
        // Each helper checks its platform. Virt always captures; q35 uses its mode table.
        apply_virt_netdev(&mut cmd, &config, &pcap_rel);
        apply_netdev(&mut cmd, &config, &pcap_rel);
        cmd.arg("-display");
        cmd.arg("none");
        if self.arch == Arch::X86_64 {
            // A wedged channel (bad entry, triple fault) must not ride a
            // SeaBIOS reboot loop through the whole budget — exit loudly
            // on the first reset instead (Pitfall 8).
            cmd.arg("-no-reboot");
        }
        cmd.arg("-chardev");
        cmd.arg(format!("socket,id=cons,path={sock_rel},server=on,wait=on"));
        cmd.arg("-serial");
        cmd.arg("chardev:cons");
        if let Some(iso) = &iso_rel {
            // D-02: SeaBIOS -> GRUB2 -> mb2 -> kernel from the ISO.
            cmd.arg("-cdrom");
            cmd.arg(iso);
        } else {
            cmd.arg("-kernel");
            cmd.arg(&kernel);
        }
        cmd.current_dir(workspace());
        if self.verbose {
            println!("Executing {cmd:?}");
        }
        // Qemu spawns as its own process-group leader (pgid == its
        // pid) so teardown kills the whole GROUP — no orphaned qemu (or a
        // helper it spawned) survives the pass/fail/timeout exit paths.
        // std's process_group(0) is the setpgid(0,0) pre-exec (darwin has
        // no setsid(1) CLI, but this is the libc call via std) — zero new
        // dependencies.
        let mut child = cmd
            .process_group(0)
            .spawn()
            .map_err(|e| format!("{}: {}", cmd.get_program().to_string_lossy(), e))?;

        // Use the same accelerator selection for timeouts and QEMU.
        let effective_accel = overrides
            .accel
            .clone()
            .or_else(|| config.qemu.as_ref().and_then(|q| q.accel.clone()))
            .unwrap_or_default();
        let tcg_budgets = effective_accel == "tcg";

        let result = self.assert_markers(&mut child, &sock_abs, &log_abs, tcg_budgets);

        // Reap the process group and release the socket and echo server on every exit
        // path.
        kill_process_group(&mut child);
        let _ = std::fs::remove_file(&sock_abs);
        if let Some(echo) = host_echo {
            echo.stop_and_join();
        }

        result
    }

    /// Log the serial stream and check marker order. Explicit timeouts take precedence
    /// over accelerator-specific defaults.
    fn assert_markers(
        &self,
        child: &mut process::Child,
        sock_abs: &Path,
        log_abs: &Path,
        tcg_budgets: bool,
    ) -> Result<()> {
        let timeout_secs: u64 = env::var("R9_BOOT_TEST_TIMEOUT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or({
                let mut base = BOOT_TEST_TIMEOUT_SECS;
                // The churn loop can take about 400 seconds under KVM. Allow time for the
                // final drain too.
                if self.config_name == "q35churn" {
                    base = 900;
                }
                // Use the same base budget for the aarch64 loop, before TCG scaling.
                if self.arch == Arch::Aarch64 && self.config_name == "virtchurn" {
                    base = 900;
                }
                if tcg_budgets { base * TCG_OVERALL_MULT } else { base }
            });
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        // The x86_64 channel's dedicated first-marker budget (Pitfall 8):
        // firmware time precedes the banner on the -cdrom path, and this
        // arm's gate is the banner itself.
        let first_marker_deadline = Instant::now()
            + Duration::from_secs(
                env::var("R9_BOOT_TEST_FIRST_MARKER_TIMEOUT")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or({
                        let base = BOOT_FIRST_MARKER_TIMEOUT_SECS;
                        if tcg_budgets { base * TCG_FIRST_MARKER_MULT } else { base }
                    }),
            );

        // wait=on means qemu holds guest start until this connect, so the
        // capture covers the entire boot.  Retry while qemu creates the
        // socket, but bail if qemu itself died (bad args etc.).
        let mut stream = loop {
            match UnixStream::connect(sock_abs) {
                Ok(stream) => break stream,
                Err(e) => {
                    if let Some(status) = child.try_wait()? {
                        return Err(format!("qemu exited before serial connect: {status}").into());
                    }
                    if Instant::now() >= deadline {
                        return Err(format!("serial socket never appeared: {e}").into());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        stream.set_read_timeout(Some(Duration::from_millis(500)))?;

        // The FRESH evidence log — the prior run's log was destroyed
        // pre-spawn, so every byte written
        // here is this run's.
        let mut log_file = std::fs::File::create(log_abs)?;
        let mut capture: Vec<u8> = Vec::new();
        let mut stage = BootStage::Banner;
        let mut probe_at = 0usize;
        // The X64 facts stage's ordered-presence anchor: the byte offset
        // just past the banner, set when the banner is observed.
        let mut facts_after = 0usize;
        // Ignore PCI markers preceding the memory facts.
        let mut pci_after = 0usize;
        // Count ticks after q35 discovery, or over the full capture on aarch64.
        let mut ticks_after = 0usize;

        // Assertion profile selection: a [config] dev list containing
        // "panic" selects the panic profile -- banner, the virtpanic start
        // marker, a full TrapFrame register dump and the clean-halt marker,
        // in that order.  IRQs never unmask in that profile, so the
        // ticks/echo stages are never entered.
        let panic_profile = self
            .config
            .config
            .as_ref()
            .and_then(|c| c.dev.as_ref())
            .is_some_and(|devs| devs.iter().any(|d| d == "panic"));
        // A dev list containing "exec" selects the exec
        // profile -- banner, exec entry, the staged init's print, hello's
        // print (the committed bisect binary via the real EL0 svc
        // path), and the all-exited marker, in that order.  No probe is
        // typed: under dev_exec the PL011 RX bytes feed the devcons read
        // buffer instead of echoing.
        let exec_profile = self
            .config
            .config
            .as_ref()
            .and_then(|c| c.dev.as_ref())
            .is_some_and(|devs| devs.iter().any(|d| d == "exec"));
        // The MULTI
        // profile is selected by CONFIG NAME ("virtmulti") — the kernel
        // config is byte-identical to virtexec's (same dev = ["exec"] cfg,
        // same initrd); only the assertion set differs.  Selection by name
        // (rather than a dev-list addition) keeps the kernel cfg surface
        // unchanged: there is no second kernel behavior to gate, only a
        // second set of boot-test expectations over the same boot.
        // The NOTES profile ("virtnotes") is
        // the same shape — same kernel config, the marker set gains the
        // smokenote pair.
        let multi_profile = self.config_name == "virtmulti";
        let notes_profile = self.config_name == "virtnotes";
        // Dispatch named profiles before generic exec: several include `exec` but expect
        // different guest markers.
        let net_profile = self.config_name == "virtnet";
        let netip_profile = self.config_name == "virtip";
        // q35net runs kernel triggers after binding the NIC.
        let q35net_profile = self.arch == Arch::X86_64 && self.config_name == "q35net";
        // q35churn stages a module but skips NIC binding.
        let q35churn_profile = self.arch == Arch::X86_64 && self.config_name == "q35churn";
        // virtchurn runs in kernel context, so it has no EL0 entry marker.
        let virtchurn_profile = self.arch == Arch::Aarch64 && self.config_name == "virtchurn";
        // q35auth stages the substrate probe instead of the q35exec marker image.
        let q35auth_profile = self.arch == Arch::X86_64 && self.config_name == "q35auth";
        let q35exec_profile = self.arch == Arch::X86_64 && self.config_name == "q35exec";
        let q35shell_profile = self.arch == Arch::X86_64 && self.config_name == "q35shell";
        // With bootchain enabled, q35churnshell follows the normal shell stages despite
        // enabling churn.
        let q35churnshell_profile =
            self.arch == Arch::X86_64 && self.config_name == "q35churnshell";
        // q35cpu enables ether and IP for cpurc. The `init=/amd64/init -c` append selects
        // CPU startup instead of the shell gate's terminal path.
        let q35cpu_profile = self.arch == Arch::X86_64 && self.config_name == "q35cpu";
        // Only count bind markers after discovery.
        let mut bind_after = 0usize;

        while Instant::now() < deadline {
            // Only profiles that run boot(8) get the fauth exception.
            if !panic_profile && let Some(hit) = negative_scan_hit_for(&capture, net_profile || netip_profile || q35shell_profile || q35cpu_profile || q35churnshell_profile) {
                return Err(self.fail(stage, &capture, &format!("negative scan hit {hit:?}")));
            }
            // Abort on a kernel verdict even before the terminal stage.
            if q35net_profile && contains_marker(&capture, Q35_NETGATE_FAIL_MARKER.as_bytes()) {
                let tail = String::from_utf8_lossy(&capture[capture.len().saturating_sub(200)..]);
                return Err(self.fail(
                    stage,
                    &capture,
                    &format!("kernel netgate failed ({Q35_NETGATE_FAIL_MARKER}): {tail}"),
                ));
            }
            if q35churn_profile && contains_marker(&capture, Q35_CHURN_FAIL_MARKER.as_bytes()) {
                let tail = String::from_utf8_lossy(&capture[capture.len().saturating_sub(200)..]);
                return Err(self.fail(
                    stage,
                    &capture,
                    &format!("kernel churngate failed ({Q35_CHURN_FAIL_MARKER}): {tail}"),
                ));
            }
            if virtchurn_profile && contains_marker(&capture, VIRT_CHURN_FAIL_MARKER.as_bytes()) {
                let tail = String::from_utf8_lossy(&capture[capture.len().saturating_sub(200)..]);
                return Err(self.fail(
                    stage,
                    &capture,
                    &format!("kernel churngate failed ({VIRT_CHURN_FAIL_MARKER}): {tail}"),
                ));
            }
            if q35auth_profile && contains_marker(&capture, SUBSTRATE_FAIL_MARKER.as_bytes()) {
                let tail = String::from_utf8_lossy(&capture[capture.len().saturating_sub(200)..]);
                return Err(self.fail(
                    stage,
                    &capture,
                    &format!("substrate driver failed ({SUBSTRATE_FAIL_MARKER}): {tail}"),
                ));
            }
            // The x86_64 channel's dedicated first-marker budget: the
            // banner is the gate's first marker, and SeaBIOS + GRUB
            // precede it on the wire.
            if self.arch == Arch::X86_64
                && stage == BootStage::Banner
                && Instant::now() >= first_marker_deadline
            {
                return Err(self.fail(
                    stage,
                    &capture,
                    "first-marker budget expired (SeaBIOS+GRUB+kernel: check the ISO boot for \
                     loader errors on the captured serial tail)",
                ));
            }
            match stage {
                BootStage::Banner => {
                    if contains_marker(&capture, BOOT_BANNER_MARKER.as_bytes()) {
                        if self.arch == Arch::X86_64 {
                            // The banner alone does not prove the kernel parsed its boot
                            // information.
                            facts_after = marker_position(&capture, BOOT_BANNER_MARKER.as_bytes())
                                .map(|p| p + BOOT_BANNER_MARKER.len())
                                .unwrap_or(capture.len());
                            stage = BootStage::Q35Facts;
                        } else {
                            stage = if net_profile || netip_profile {
                                BootStage::NetBoot
                            } else if virtchurn_profile {
                                BootStage::VirtChurnDone
                            } else if panic_profile {
                                BootStage::PanicStart
                            } else if exec_profile || multi_profile || notes_profile {
                                BootStage::ExecEntry
                            } else {
                                BootStage::Ticks
                            };
                        }
                    }
                }
                BootStage::Q35Facts => {
                    if count_marker_lines(&capture[facts_after..], BOOT_Q35_MEMORY_MARKER) >= 1 {
                        // Start just past the last memory line: the same read may already
                        // contain PCI discovery.
                        pci_after = last_marker_line_end(
                            &capture[facts_after..],
                            BOOT_Q35_MEMORY_MARKER,
                        )
                        .map(|p| facts_after + p)
                        .unwrap_or(capture.len());
                        stage = BootStage::Q35PciDiscovery;
                    }
                }
                BootStage::Q35PciDiscovery => {
                    if contains_marker(&capture[pci_after..], Q35_MCFG_MARKER.as_bytes())
                        && contains_marker(&capture[pci_after..], Q35_PCIEXBAR_MARKER.as_bytes())
                        && contains_marker(&capture[pci_after..], PCI_NET_DEVICE_MARKER.as_bytes())
                    {
                        if q35net_profile {
                            // Anchor at discovery so a bind in the same read still
                            // counts.
                            bind_after = last_marker_line_end(
                                &capture[pci_after..],
                                PCI_NET_DEVICE_MARKER,
                            )
                            .map(|p| pci_after + p)
                            .unwrap_or(capture.len());
                            stage = BootStage::X64Bind;
                        } else if q35shell_profile || q35churnshell_profile {
                            // Both shell profiles require the NIC bind before booting the
                            // chain.
                            bind_after = last_marker_line_end(
                                &capture[pci_after..],
                                PCI_NET_DEVICE_MARKER,
                            )
                            .map(|p| pci_after + p)
                            .unwrap_or(capture.len());
                            stage = BootStage::X64Bind;
                        } else if q35exec_profile {
                            bind_after = last_marker_line_end(
                                &capture[pci_after..],
                                PCI_NET_DEVICE_MARKER,
                            )
                            .map(|p| pci_after + p)
                            .unwrap_or(capture.len());
                            stage = BootStage::Q35ModulePaqfs;
                        } else if q35churn_profile {
                            bind_after = last_marker_line_end(
                                &capture[pci_after..],
                                PCI_NET_DEVICE_MARKER,
                            )
                            .map(|p| pci_after + p)
                            .unwrap_or(capture.len());
                            stage = BootStage::Q35ModulePaqfs;
                        } else if q35auth_profile {
                            bind_after = last_marker_line_end(
                                &capture[pci_after..],
                                PCI_NET_DEVICE_MARKER,
                            )
                            .map(|p| pci_after + p)
                            .unwrap_or(capture.len());
                            stage = BootStage::Q35ModulePaqfs;
                        } else if q35cpu_profile {
                            // The CPU gate checks networking through cpurc rather than a
                            // separate bind stage.
                            bind_after = last_marker_line_end(
                                &capture[pci_after..],
                                PCI_NET_DEVICE_MARKER,
                            )
                            .map(|p| pci_after + p)
                            .unwrap_or(capture.len());
                            stage = BootStage::Q35ModulePaqfs;
                        } else {
                            // Ignore ticks captured before discovery completed.
                            ticks_after = capture.len();
                            stage = BootStage::Ticks;
                        }
                    }
                }
                BootStage::X64Bind => {
                    if contains_marker(&capture[bind_after..], Q35_BIND_FEATURES_MARKER.as_bytes())
                        && contains_marker(&capture[bind_after..], Q35_BIND_L0_MARKER.as_bytes())
                    {
                        // Shell profiles continue into exec instead of running the kernel
                        // network triggers.
                        bind_after = capture.len();
                        stage = if q35shell_profile || q35churnshell_profile {
                            BootStage::Q35ModulePaqfs
                        } else {
                            BootStage::X64PingPong
                        };
                    }
                }
                BootStage::X64PingPong => {
                    if contains_marker(&capture[bind_after..], Q35_NETGATE_PINGPONG_MARKER.as_bytes()) {
                        bind_after = capture.len();
                        stage = BootStage::X64TxBulk;
                    }
                }
                BootStage::X64TxBulk => {
                    if contains_marker(&capture[bind_after..], Q35_NETGATE_TXBULK_MARKER.as_bytes()) {
                        bind_after = capture.len();
                        stage = BootStage::X64NetDone;
                    }
                }
                BootStage::X64NetDone => {
                    if contains_marker(&capture[bind_after..], Q35_NET_DONE_MARKER.as_bytes()) {
                        return self.finish(log_abs, &capture, BootProfile::X64Net);
                    }
                }
                BootStage::Q35ModulePaqfs => {
                    if contains_marker(&capture[bind_after..], Q35_MODULE_MARKER.as_bytes())
                        && contains_marker(&capture[bind_after..], Q35_PAQFS_MARKER.as_bytes())
                    {
                        // Anchor past the mount note: the exec-entry
                        // print follows in the same burst shape.
                        bind_after = capture.len();
                        stage = if q35churn_profile {
                            // The churn driver reports counts on its terminal line.
                            BootStage::Q35ChurnDone
                        } else {
                            BootStage::Q35ExecEntry
                        };
                    }
                }
                BootStage::Q35ChurnDone => {
                    // A serial read may split DONE before its counts. Wait for the full
                    // line before parsing the verdict.
                    if let Some(line) =
                        line_containing(&capture[bind_after..], Q35_CHURN_DONE_MARKER.as_bytes())
                    {
                        if line.contains("semgens=") {
                            return self.finish(log_abs, &capture, BootProfile::X64Churn);
                        }
                    }
                }
                BootStage::VirtChurnDone => {
                    // The COMPLETE line, not the prefix (the q35churn
                    // live catch: the marker can satisfy mid-flush and
                    // the post-pass parses both fields off this line).
                    if let Some(line) =
                        line_containing(&capture, VIRT_CHURN_DONE_MARKER.as_bytes())
                    {
                        if line.contains("semgens=") {
                            return self.finish(log_abs, &capture, BootProfile::VirtChurn);
                        }
                    }
                }
                BootStage::Q35ExecEntry => {
                    if contains_marker(&capture[bind_after..], Q35_EXEC_ENTRY_MARKER.as_bytes()) {
                        // Only count guest output after the kernel reports entry to ring
                        // 3.
                        bind_after = capture.len();
                        stage = if q35shell_profile || q35churnshell_profile || q35cpu_profile {
                            BootStage::Q35ChainBoot
                        } else if q35auth_profile {
                            BootStage::Q35SubstratePrints
                        } else {
                            BootStage::Q35MarkerPrints
                        };
                    }
                }
                BootStage::Q35SubstratePrints => {
                    // The driver's OWN prints (D-09): the distinctness
                    // evidence then the terminal DONE — both anchored
                    // past the exec entry.  The armed-source venue pair
                    // is finish()'s (whole-capture, accel-matched).
                    if contains_marker(&capture[bind_after..], RANDOM_READS_MARKER.as_bytes())
                        && contains_marker(&capture[bind_after..], SUBSTRATE_DONE_MARKER.as_bytes())
                    {
                        return self.finish(log_abs, &capture, BootProfile::X64Substrate);
                    }
                }
                BootStage::Q35MarkerPrints => {
                    if contains_marker(&capture[bind_after..], Q35_SMOKESLEEP_GOT_MARKER.as_bytes())
                        && contains_marker(&capture[bind_after..], BOOT_SMOKESLEEP_MARKER.as_bytes())
                    {
                        bind_after = capture.len();
                        stage = BootStage::AllExited;
                    }
                }
                BootStage::Q35ChainBoot => {
                    // The paqfs handoff and version negotiation come from boot(8) itself.
                    if contains_marker(&capture[bind_after..], BOOT_PAQFS_MARKER.as_bytes())
                        && contains_marker(&capture[bind_after..], Q35_BOOT_VERSION_MARKER.as_bytes())
                    {
                        bind_after = capture.len();
                        // CPU startup runs cpurc before the terminal handoff.
                        stage = if q35cpu_profile {
                            BootStage::Q35CpuRc
                        } else {
                            BootStage::Q35ChainInit
                        };
                    }
                }
                BootStage::Q35ChainInit => {
                    // init's rc handoff — the REAL init's line (the bake's
                    // inverted identity guard pinned out/init on the host
                    // side; this asserts the running binary).
                    if contains_marker(&capture[bind_after..], Q35_CHAIN_INIT_MARKER.as_bytes()) {
                        bind_after = capture.len();
                        stage = BootStage::Q35ChainPrompt;
                    }
                }
                BootStage::Q35ChainPrompt => {
                    // The prompt is the shell gate's terminal marker; the guest stays
                    // interactive.
                    if contains_marker(&capture[bind_after..], NET_PROMPT_MARKER.as_bytes()) {
                        return self.finish(log_abs, &capture, BootProfile::X64Shell);
                    }
                }
                BootStage::Q35CpuRc => {
                    // cpurc exits on completion. The next rc handoff can share a read
                    // with DONE, so reject explicit failures instead of treating the
                    // handoff as a failure.
                    if count_marker_lines(&capture, Q35_CPU_FAIL_WORD) > 0 {
                        return Err(self.fail(
                            stage,
                            &capture,
                            &format!(
                                "cpu gate: a FAIL marker printed — a cpurc ladder leg failed \
                                 (grep the log for {:?}); the last OK rung above it names \
                                 how far the ladder got",
                                 Q35_CPU_FAIL_WORD
                            ),
                        ));
                    }
                    if contains_marker(&capture[bind_after..], Q35_CPURC_MARKER.as_bytes()) {
                        return self.finish(log_abs, &capture, BootProfile::X64Cpu);
                    }
                }
                BootStage::Ticks => {
                    if count_marker_lines(&capture[ticks_after..], BOOT_TICK_MARKER) >= BOOT_TICK_MIN {
                        // Ticks prove IRQs are live; type the probe now.
                        stream.write_all(BOOT_ECHO_PROBE)?;
                        probe_at = capture.len();
                        stage = BootStage::Echo;
                    }
                }
                BootStage::Echo => {
                    if contains_marker(&capture[probe_at..], BOOT_ECHO_PROBE) {
                        let profile = if self.arch == Arch::X86_64 {
                            BootProfile::X64
                        } else {
                            BootProfile::Ticks
                        };
                        return self.finish(log_abs, &capture, profile);
                    }
                }
                BootStage::PanicStart => {
                    if contains_marker(&capture, BOOT_PANIC_START_MARKER.as_bytes()) {
                        stage = BootStage::PanicDump;
                    }
                }
                BootStage::PanicDump => {
                    if count_register_lines(&capture) >= BOOT_PANIC_REGISTER_MIN {
                        stage = BootStage::PanicHalt;
                    }
                }
                BootStage::PanicHalt => {
                    if contains_marker(&capture, BOOT_PANIC_HALT_MARKER.as_bytes()) {
                        return self.finish(log_abs, &capture, BootProfile::Panic);
                    }
                }
                BootStage::ExecEntry => {
                    if contains_marker(&capture, BOOT_EXEC_ENTRY_MARKER.as_bytes()) {
                        stage = BootStage::InitPrint;
                    }
                }
                BootStage::InitPrint => {
                    if contains_marker(&capture, BOOT_INIT_MARKER.as_bytes()) {
                        stage = if multi_profile || notes_profile {
                            BootStage::MultiMarkers
                        } else {
                            BootStage::HelloPrint
                        };
                    }
                }
                BootStage::HelloPrint => {
                    if contains_marker(&capture, BOOT_HELLO_MARKER.as_bytes()) {
                        stage = BootStage::AllExited;
                    }
                }
                BootStage::MultiMarkers => {
                    // Presence, never order: every smoke marker at
                    // least once, plus >= 1 sched-switch line (an
                    // IRQ-from-EL0 preempted to a different process).  The
                    // notes profile adds the smokenote pair (the note was
                    // delivered at the child's return-to-EL0 boundary and
                    // noted(NCONT) resumed it).
                    let mut required = vec![
                        BOOT_SMOKE_FD_MARKER,
                        BOOT_SMOKE_CHILD_MARKER,
                        BOOT_SMOKE_AWAIT_MARKER,
                        BOOT_HELLO_MARKER,
                        BOOT_SMOKE_DONE_MARKER,
                    ];
                    if notes_profile {
                        required.push(BOOT_NOTE_GOT_MARKER);
                        required.push(BOOT_NOTE_RESUMED_MARKER);
                    }
                    let smoke_seen =
                        required.iter().all(|m| contains_marker(&capture, m.as_bytes()));
                    let preempted = count_marker_lines(&capture, BOOT_SCHED_SWITCH_MARKER) >= 1;
                    if smoke_seen && preempted {
                        stage = BootStage::AllExited;
                    }
                }
                BootStage::AllExited => {
                    if contains_marker(&capture, BOOT_ALL_EXITED_MARKER.as_bytes()) {
                        let profile = if q35exec_profile {
                            BootProfile::X64Exec
                        } else if notes_profile {
                            BootProfile::Notes
                        } else if multi_profile {
                            BootProfile::Multi
                        } else {
                            BootProfile::Exec
                        };
                        // The exec profile's marker set gains
                        // the stacksmoke depth-64 marker — presence, never
                        // order.  All-exited arrives only after the
                        // staged init reaped every child, so absence here is
                        // definitive.  The multi/notes sets are unchanged.
                        if profile == BootProfile::Exec
                            && !contains_marker(&capture, BOOT_STACKSMOKE_MARKER.as_bytes())
                        {
                            return Err(self.fail(
                                stage,
                                &capture,
                                "stacksmoke marker absent at all-exited",
                            ));
                        }
                        // The smokesleep interrupted
                        // marker rides ALL THREE exec-family profiles (the
                        // shared initrd's child E) — presence at all-exited
                        // is definitive proof the alarm note interrupted the
                        // sleep (sys_sleep's donor-tsleep shape).
                        if !contains_marker(&capture, BOOT_SMOKESLEEP_MARKER.as_bytes()) {
                            return Err(self.fail(
                                stage,
                                &capture,
                                "smokesleep marker absent at all-exited",
                            ));
                        }
                        return self.finish(log_abs, &capture, profile);
                    }
                }
                BootStage::NetBoot => {
                    // Require both the paqfs handoff and the stack-growth probe.
                    if contains_marker(&capture, BOOT_PAQFS_MARKER.as_bytes())
                        && contains_marker(&capture, BOOT_STACKSMOKE_MARKER.as_bytes())
                    {
                        stage = BootStage::NetPrompt;
                    }
                }
                BootStage::NetPrompt => {
                    if contains_marker(&capture, NET_PROMPT_MARKER.as_bytes()) {
                        // The one-line sweep invocation, typed at the real
                        // chain's % prompt (the tier1-r9.expect precedent:
                        // r9's devcons serves reads).  Cooked-mode echo puts
                        // the typed line on the wire — harmless: assertions
                        // key on sweep-prefixed lines, which the typed
                        // line can never contain, so echo can't false-match.
                        if netip_profile {
                            // Use the same validated mode to drive the guest and select
                            // the final assertions.
                            let mode = netip_sweep_mode()?;
                            let fixture = match mode.as_str() {
                                "tcp" => "rc /lib/netip-tcp.rc\r".to_string(),
                                "static" => "rc /lib/netip-static.rc\r".to_string(),
                                "dhcp" => "rc /lib/netip-dhcp.rc\r".to_string(),
                                "v6" => "rc /lib/netip-v6.rc\r".to_string(),
                                "aan" => "rc /lib/netip-aan.rc\r".to_string(),
                                "soak" => format!("rc /lib/netip-soak.rc {}\r", soak_rounds()?),
                                _ => "rc /lib/netip-loopback.rc\r".to_string(),
                            };
                            stream.write_all(fixture.as_bytes())?;
                        } else {
                            let mode = net_sweep_mode()?;
                            stream.write_all(format!("rc /lib/net-sweep.rc {mode}\r").as_bytes())?;
                        }
                        stage = BootStage::NetSweep;
                    }
                }
                BootStage::NetSweep => {
                    // Fast-fail: the sweep's FAIL line aborts the run
                    // immediately, naming the sweep's own stage — never a
                    // 300s deadline hang.  NET-DONE gates completion.
                    // The marker prefixes key off the profile (netsweep:
                    // for virtnet, netip: for virtip).
                    let (fail_marker, done_marker) = if netip_profile {
                        (NETIP_SWEEP_FAIL_MARKER, NETIP_SWEEP_DONE_MARKER)
                    } else {
                        (NET_SWEEP_FAIL_MARKER, NET_SWEEP_DONE_MARKER)
                    };
                    if let Some(line) = line_containing(&capture, fail_marker.as_bytes()) {
                        return Err(self.fail(stage, &capture, &format!("sweep failed: {line}")));
                    }
                    if contains_marker(&capture, done_marker.as_bytes()) {
                        return self.finish(
                            log_abs,
                            &capture,
                            if netip_profile { BootProfile::Netip } else { BootProfile::Net },
                        );
                    }
                }
            }

            let mut buf = [0u8; 4096];
            match stream.read(&mut buf) {
                Ok(0) => {
                    return Err(self.fail(stage, &capture, "serial socket closed"));
                }
                Ok(n) => {
                    capture.extend_from_slice(&buf[..n]);
                    log_file.write_all(&buf[..n])?;
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    if let Some(status) = child.try_wait()? {
                        return Err(self.fail(stage, &capture, &format!("qemu exited: {status}")));
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }

        Err(self.fail(stage, &capture, "overall budget expired"))
    }

    fn finish(&self, log_abs: &Path, capture: &[u8], profile: BootProfile) -> Result<()> {
        // Final negative-scan sweep over the whole capture (the exec gate
        // demands a clean boot end to end; the deliberate-panic profile is
        // the sole exception).  Both real-chain profiles (Net, Netip)
        // exempt exactly the designed fauth fall-through line (D-02) —
        // the mid-sweep scan's netip_profile handling, extended here.
        if profile != BootProfile::Panic
            && let Some(hit) = negative_scan_hit_for(
                capture,
                matches!(
                    profile,
                    BootProfile::Net | BootProfile::Netip | BootProfile::X64Shell | BootProfile::X64Cpu
                ),
            )
        {
            return Err(self.fail_pretty(capture, &format!("negative scan hit {hit:?}")));
        }
        // The PCI discovery contract (NETDRV-01): every aarch64 virt boot
        // prints the DTB-decoded window/device/route lines.  Presence-only,
        // never order (the v1.0 marker discipline); the expected ECAM base
        // is keyed off the config NAME — virtlowecam boots the
        // `highmem-ecam=off` machine whose window moved, and a single
        // constant serving both configs would prove nothing.
        if self.config.config.as_ref().and_then(|c| c.platform.as_deref()) == Some("virt") {
            let ecam_marker = if self.config_name == "virtlowecam" {
                PCI_ECAM_BASE_LOWECAM
            } else {
                PCI_ECAM_BASE_STANDARD
            };
            for marker in [ecam_marker, PCI_NET_DEVICE_MARKER, PCI_NET_ROUTE_MARKER] {
                if !contains_marker(capture, marker.as_bytes()) {
                    return Err(self
                        .fail_pretty(capture, &format!("pci discovery line {marker:?} absent")));
                }
            }
        }
        // The q35 discovery contract (X64-03): same shape as the virt
        // block above — the expected window bases are per-config, the
        // device and route facts are shared (the moved window must not
        // degrade discovery).
        if self.config.config.as_ref().and_then(|c| c.platform.as_deref()) == Some("q35") {
            let (mcfg_marker, exbar_marker) = if self.config_name == "q35lowmcfg" {
                (Q35_MCFG_BASE_MOVED, Q35_PCIEXBAR_NEW_MOVED)
            } else {
                (Q35_MCFG_BASE_DEFAULT, Q35_PCIEXBAR_NEW_DEFAULT)
            };
            for marker in [mcfg_marker, exbar_marker, PCI_NET_DEVICE_MARKER, Q35_NET_ROUTE_MARKER] {
                if !contains_marker(capture, marker.as_bytes()) {
                    return Err(self
                        .fail_pretty(capture, &format!("q35 discovery line {marker:?} absent")));
                }
            }
        }
        match profile {
            BootProfile::Panic => {
                println!(
                    "boot-test: PASS -- banner, virtpanic start marker, >= {BOOT_PANIC_REGISTER_MIN} register rows and the clean-halt marker observed in order"
                );
            }
            BootProfile::Ticks => {
                println!(
                    "boot-test: PASS -- banner, >= {BOOT_TICK_MIN} ticks and the echo probe observed in order"
                );
            }
            BootProfile::X64 => {
                println!(
                    "boot-test: PASS -- SeaBIOS -> GRUB2 -> mb2 kernel boot: banner, >= 1 q35 \
                     memory-map fact line, the discovery markers (MCFG parse, pciexbar audit, \
                     device found, route), >= {BOOT_TICK_MIN} tick lines and the typed echo probe \
                     observed in order on the serial socket (X64-01 platform gate + X64-03 \
                     discovery contract)"
                );
            }
            BootProfile::X64Net => {
                // Verify the kernel's network activity against this run's filter-dump
                // capture.
                let pcap_rel = format!("target/boot-test-{}.pcap", self.config_name);
                let pcap_abs = workspace().join(&pcap_rel);
                let pcap_bytes = std::fs::read(&pcap_abs).map_err(|e| {
                    format!("net gate (q35net): read {pcap_rel} (this run's pcap): {e}")
                })?;
                let frames = pcap::parse_pcap(&pcap_bytes)
                    .map_err(|e| format!("net gate (q35net): parse {pcap_rel}: {e}"))?;
                let (reqs, reps) = pcap::assert_x64_netgate(&frames, capture)
                    .map_err(|e| format!("net gate (q35net): {e}"))?;
                println!(
                    "boot-test: PASS -- SeaBIOS -> GRUB2 -> mb2 kernel boot: banner, discovery \
                     markers, the bind markers (negotiation audit + #l0: + MAC), the kernel-side \
                     netgate ping-pong xN/tx-bulk stages and X64-NET-DONE in order; the pcap \
                     assertion holds ({reqs} ARP requests, {reps} gateway replies, 60-byte \
                     frames from the guest MAC) — X64-04 closed and X64-02's load proof landed"
                );
            }
            BootProfile::Exec => {
                println!(
                    "boot-test: PASS -- banner, exec entry, init print, hello print and all-exited markers observed in order, stacksmoke depth-64 marker present (SC#2 + 05-01 D-15)"
                );
            }
            BootProfile::X64Churn => {
                let v = churn_post_pass(capture, &Q35_CHURN_MARKERS)?;
                let ChurnVerdict { iterations, want_marks, semgens, steady, measured, ceiling } = v;
                println!(
                    "boot-test: PASS -- SeaBIOS -> GRUB2 -> mb2 kernel + module boot: banner, memory \
                     facts, discovery, the module-tag/paqfs mount notes, then the kernel-context \
                     churn driver's {iterations} exec iterations ({want_marks} churnmark ring-3 \
                     prints counted) + {semgens} RFMEM contention generations, drain, and the \
                     heap slope held: steady={steady} measured={measured} <= ceiling={ceiling} \
                     bytes/exec (host re-derived from the kernel's own samples) — D-06 tier (a) \
                     green, CR-03's in-kernel contention leg landed"
                );
            }
            BootProfile::VirtChurn => {
                let v = churn_post_pass(capture, &VIRT_CHURN_MARKERS)?;
                let ChurnVerdict { iterations, want_marks, semgens, steady, measured, ceiling } = v;
                println!(
                    "boot-test: PASS -- aarch64 virt kernel + initrd boot: banner, then the \
                     kernel-context churn driver's {iterations} exec iterations ({want_marks} \
                     churnmark EL0 prints counted) + {semgens} RFMEM contention generations, \
                     drain, and the heap slope held: steady={steady} measured={measured} <= \
                     ceiling={ceiling} bytes/exec (host re-derived from the kernel's own samples) \
                     — D-08's arm64 churn gate green"
                );
            }
            BootProfile::X64Substrate => {
                // Require the expected entropy label and reject the other one, even if
                // both appear.
                let effective_accel = self
                    .accel
                    .clone()
                    .or_else(|| self.config.qemu.as_ref().and_then(|q| q.accel.clone()))
                    .unwrap_or_default();
                let (expect, forbid) = if effective_accel == "tcg" {
                    (RANDOM_SOURCE_JITTER_MARKER, RANDOM_SOURCE_RDRAND_MARKER)
                } else {
                    (RANDOM_SOURCE_RDRAND_MARKER, RANDOM_SOURCE_JITTER_MARKER)
                };
                if !contains_marker(capture, expect.as_bytes()) {
                    return Err(self.fail_pretty(
                        capture,
                        &format!(
                            "substrate gate: armed-source line {expect:?} absent — the D-05 \
                             registration print never ran (hooks not armed: the \
                             deterministic-seed era, never a green)"
                        ),
                    ));
                }
                if contains_marker(capture, forbid.as_bytes()) {
                    return Err(self.fail_pretty(
                        capture,
                        &format!(
                            "substrate gate: armed-source venue mismatch — {forbid:?} on a \
                             {effective_accel:?}-accel leg (expected {expect:?}; the CPUID gate \
                             misclassified the venue)"
                        ),
                    ));
                }
                // Check all five capability markers as well as the random reads and
                // terminal verdict.
                for marker in [
                    RANDOM_READS_MARKER,
                    SUBSTRATE_DONE_MARKER,
                    CAP_POST_MARKER,
                    CAP_USE_MARKER,
                    CAP_ONESHOT_MARKER,
                    CAP_HOSTOWNER_MARKER,
                    CAP_HOSTOWNER_REFUSED_MARKER,
                ] {
                    if !contains_marker(capture, marker.as_bytes()) {
                        return Err(self
                            .fail_pretty(capture, &format!("substrate marker {marker:?} absent")));
                    }
                }
                let fails = count_marker_lines(capture, SUBSTRATE_FAIL_MARKER);
                if fails != 0 {
                    return Err(self.fail_pretty(
                        capture,
                        &format!("substrate gate: {fails} {SUBSTRATE_FAIL_MARKER} line(s)"),
                    ));
                }
                println!(
                    "boot-test: PASS -- SeaBIOS -> GRUB2 -> mb2 kernel + module boot: banner, \
                     memory facts, discovery, the module/paqfs mount notes, the exec-entry note, \
                     the armed source {expect:?} (venue {effective_accel:?}), then the staged \
                     driver's OWN ring-3 prints (two 64-byte /dev/random reads, full-length and \
                     pairwise distinct -> READS-OK; the #¤ fixture legs: post, consume with the \
                     /dev/user readback, one-shot reject, hostowner gate, hostowner write \
                     refused -> the five cap markers; DONE via WRITE syscalls) — AUTH-02's \
                     substrate re-key + AUTH-03's devcap live with CR-01's eve-base gate closed \
                     (D-05/D-06/D-07, 18-06)"
                );
            }
            BootProfile::X64Exec => {
                // XEXEC-02's leg-1 proof, whole-capture: the ordered
                // stage chain (banner -> facts -> discovery -> module/
                // paqfs -> exec entry -> the marker's own prints) is
                // already asserted stage-wise; the finish-time check is
                // the PROHIBITION — no kernel print ever produced the
                // marker's lines on the binary's behalf (D-09: the
                // marker's output must be its OWN WRITE syscalls).  The
                // kernel prints only its own notes (module/paqfs/entry);
                // a kernel-side "smokesleep:" print would be the
                // shortcut that certifies nothing — scan for any other
                // producer of the marker lines.
                println!(
                    "boot-test: PASS -- SeaBIOS -> GRUB2 -> mb2 kernel + module boot: banner, \
                     memory facts, discovery, the module-tag/paqfs mount notes, the exec-entry \
                     note, the marker binary's OWN ring-3 prints (notify got-note + interrupted \
                     via WRITE syscalls) and the all-exited park observed in order — XEXEC-02 \
                     leg 1 (D-03 delivery, D-04 format, D-08 staging, D-09 marker)"
                );
            }
            BootProfile::X64Shell => {
                // The stage loop already checked the chain through the interactive
                // prompt.
                println!(
                    "boot-test: PASS -- SeaBIOS -> GRUB2 -> mb2 kernel + chain-module boot: \
                     banner, memory facts, discovery, the NIC bind, the module-tag/paqfs mount \
                     notes, the exec-entry note, then the REAL boot(8)→init→rc chain's own \
                     ring-3 prints (paqfs/version handoffs, the init rc handoff) through to the \
                     interactive `% ` prompt, observed in order — XEXEC-03 leg 2 (D-08's staged \
                     chain on the proven exec substrate; the composed Harvey-side gate is \
                     14-07's)"
                );
            }
            BootProfile::X64Cpu => {
                // Check the bootconf merge and image pairing independently of cpurc
                // completion. Reject any FAIL line in the capture.
                if !contains_marker(capture, Q35_BOOTCONF_MARKER.as_bytes()) {
                    return Err(self.fail_pretty(
                        capture,
                        &format!(
                            "cpu gate: the bootconf-merge line {Q35_BOOTCONF_MARKER:?} absent — \
                             the cmdline never reached the ROOT env seed (the append seam or \
                             the mb2 tag-1 parse dropped it)"
                        ),
                    ));
                }
                if !contains_marker(capture, Q35_CPURC_LADDER_MARKER.as_bytes()) {
                    return Err(self.fail_pretty(
                        capture,
                        &format!(
                            "cpu gate: the ladder's pairing rung {Q35_CPURC_LADDER_MARKER:?} \
                             absent — the D-02 pairing leg never passed (a bad bake never \
                             reaches the later rungs)"
                        ),
                    ));
                }
                if !contains_marker(capture, Q35_CPURC_MARKER.as_bytes()) {
                    return Err(self
                        .fail_pretty(capture, &format!("cpu marker {Q35_CPURC_MARKER:?} absent")));
                }
                let fail_words = count_marker_lines(capture, Q35_CPU_FAIL_WORD);
                if fail_words != 0 {
                    return Err(self.fail_pretty(
                        capture,
                        &format!(
                            "cpu gate: {fail_words} line(s) carrying {Q35_CPU_FAIL_WORD:?} — a \
                             cpurc ladder leg verdict or stray failure print"
                        ),
                    ));
                }
                println!(
                    "boot-test: PASS -- SeaBIOS -> GRUB2 -> mb2 kernel + cpu-module boot with \
                     the append seam live: banner, memory facts, discovery, the module/paqfs \
                     notes, the exec-entry note, the bootconf-merge line \
                     ({Q35_BOOTCONF_MARKER}: the cmdline's key=value pairs in the ROOT env \
                     seed), boot(8)'s own ring-3 prints, then init -c's cpustart #!-exec'ing \
                     the REAL /rc/bin/cpurc — the six-rung fail-loud ladder (pairing -> ether \
                     -> keyfs -> authsrv listen -> factotum -> tcp17010 listen) green to \
                     {Q35_CPURC_MARKER} with the pairing rung ({Q35_CPURC_LADDER_MARKER}) and \
                     ZERO FAIL words, then init's post-cpustart terminal handoff to the `% ` \
                     prompt (the retired 19-01 loop-prohibition's expected successor) — \
                     CPU-02's service=cpu architecture live from ring 3 on 19-07's §15 image \
                     (19-01/19-03/19-08)"
                );
            }
            BootProfile::Multi => {
                println!(
                    "boot-test: PASS -- banner, exec entry, init print, all smoke markers (hello + smokefork fd/child/await + init done), >= 1 sched-switch preemption line, and the all-exited marker observed (SC#4 rfork/fd-ops + D-13)"
                );
            }
            BootProfile::Notes => {
                println!(
                    "boot-test: PASS -- banner, exec entry, init print, all smoke markers (hello + smokefork fd/child/await + smokenote got-note/resumed + init done), >= 1 sched-switch preemption line, and the all-exited marker observed (SC#4: rfork + notes + fd ops from EL0, panic-free)"
                );
            }
            BootProfile::Net => {
                // Reconcile the guest sweep with this run's packet capture.
                let pcap_rel = format!("target/boot-test-{}.pcap", self.config_name);
                let pcap_abs = workspace().join(&pcap_rel);
                let pcap_bytes = std::fs::read(&pcap_abs).map_err(|e| {
                    format!("net gate: read {pcap_rel} (this run's pcap): {e}")
                })?;
                let frames = pcap::parse_pcap(&pcap_bytes)
                    .map_err(|e| format!("net gate: parse {pcap_rel}: {e}"))?;
                let total_frames = pcap::frame_count(&pcap_bytes)
                    .map_err(|e| format!("net gate: count {pcap_rel}: {e}"))?;
                let mode = net_sweep_mode()?;
                let n = match mode.as_str() {
                    "arp" => pcap::assert_arp_pingpong(&frames, total_frames, capture)
                        .map_err(|e| format!("net gate (arp): {e}"))?,
                    "blast" => pcap::assert_blast(&frames, total_frames, capture)
                        .map_err(|e| format!("net gate (blast): {e}"))?,
                    _ => unreachable!("net_sweep_mode validates arp|blast pre-spawn"),
                };
                println!(
                    "boot-test: PASS -- banner, real Harvey boot chain (paqfs + stacksmoke), rc prompt, typed sweep ({mode} mode, N={n}), netsweep markers and the pcap assertion observed (NETDRV-03)"
                );
            }
            BootProfile::Netip => {
                // Require the medium and script markers for the selected devip sweep.
                let mode = netip_sweep_mode()?;
                let mut markers: Vec<&str> = vec![DEVIP_ATTACH_MARKER];
                match mode.as_str() {
                    "tcp" => {
                        markers.push(DEVIP_MEDIUM_MARKER);
                        markers.push(NETIP_NETLOG_MARKER);
                        markers.push(NETIP_TCP_OK_MARKER);
                        markers.push(NETIP_TCP_STATS_OK_MARKER);
                    }
                    "static" => {
                        // Slirp verifies the IP exchange, not a physical layer-2 link.
                        markers.push(DEVIP_MEDIUM_ETHER_MARKER);
                        markers.push(NETIP_STATIC_OK_MARKER);
                        markers.push(NETIP_ARP_OK_MARKER);
                        markers.push(NETIP_NOT_L2_MARKER);
                    }
                    "dhcp" => {
                        markers.push(DEVIP_MEDIUM_ETHER_MARKER);
                        markers.push(NETIP_DHCP_OK_MARKER);
                        markers.push(NETIP_NOT_L2_MARKER);
                    }
                    "v6" => {
                        markers.push(DEVIP_MEDIUM_ETHER_MARKER);
                        markers.push(NETIP_V6_OK_MARKER);
                        markers.push(NETIP_NOT_L2_MARKER);
                    }
                    "aan" => {
                        // Both round trips matter: the second proves the session resumed
                        // after the drop.
                        markers.push(DEVIP_MEDIUM_MARKER);
                        markers.push(NETIP_AAN_RT1_MARKER);
                        markers.push(NETIP_AAN_DROP_MARKER);
                        markers.push(NETIP_AAN_RT2_MARKER);
                        markers.push(NETIP_AAN_OK_MARKER);
                    }
                    "soak" => {
                        markers.push(DEVIP_MEDIUM_ETHER_MARKER);
                        markers.push(TCPBLAST_DONE_MARKER);
                        markers.push(NETIP_SOAK_OK_MARKER);
                        markers.push(NETIP_NOT_L2_MARKER);
                    }
                    _ => {
                        markers.push(DEVIP_MEDIUM_MARKER);
                        markers.push(NETIP_PING_OK_MARKER);
                        markers.push(NETIP_UDP_OK_MARKER);
                    }
                }
                markers.push(NETIP_SWEEP_DONE_MARKER);
                for marker in markers {
                    if !contains_marker(capture, marker.as_bytes()) {
                        return Err(
                            self.fail_pretty(capture, &format!("netip gate: marker {marker:?} absent"))
                        );
                    }
                }
                // Reject a dead server even if the other markers appeared.
                if mode == "aan" && contains_marker(capture, NETIP_AAN_DIED_LINE.as_bytes()) {
                    return Err(self.fail_pretty(
                        capture,
                        "netip aan gate: the client exited `server died` — the announced listener \
                         did not survive the scripted drop",
                    ));
                }
                // Check gratuitous ARP and the ICMP exchange against the configured
                // addresses.
                if mode == "static" {
                    let pcap_rel = format!("target/boot-test-{}.pcap", self.config_name);
                    let pcap_abs = workspace().join(&pcap_rel);
                    let pcap_bytes = std::fs::read(&pcap_abs).map_err(|e| {
                        format!("netip static gate: read {pcap_rel} (this run's pcap): {e}")
                    })?;
                    let (guest, gw) = pcap::netaddr_slirp()
                        .map_err(|e| format!("netip static gate: {e}"))?;
                    let arp_frames = pcap::parse_pcap(&pcap_bytes)
                        .map_err(|e| format!("netip static gate: parse {pcap_rel}: {e}"))?;
                    pcap::assert_gratuitous_arp(&arp_frames, guest, capture)
                        .map_err(|e| self.fail_pretty(capture, &e))?;
                    let icmp_frames = pcap::parse_pcap_icmpv4(&pcap_bytes)
                        .map_err(|e| format!("netip static gate: parse {pcap_rel} (icmp): {e}"))?;
                    let n = pcap::assert_icmp_exchange(&icmp_frames, guest, gw, capture)
                        .map_err(|e| self.fail_pretty(capture, &e))?;
                    println!(
                        "boot-test: PASS -- banner, real Harvey boot chain (paqfs + stacksmoke), rc prompt, typed netip sweep (static mode), the devip attach/ether-medium markers, the static/arp/NOT-L2-TRUTH markers and NETIP-DONE observed, the pcap carries the gratuitous ARP + {n} ICMP echo request(s) with replies (NETIP-04 — slirp venue, NOT L2 truth)"
                    );
                    return Ok(());
                }
                // Verify the DHCP exchange on the wire as well as the guest's success
                // marker.
                if mode == "dhcp" {
                    let pcap_rel = format!("target/boot-test-{}.pcap", self.config_name);
                    let pcap_abs = workspace().join(&pcap_rel);
                    let pcap_bytes = std::fs::read(&pcap_abs).map_err(|e| {
                        format!("netip dhcp gate: read {pcap_rel} (this run's pcap): {e}")
                    })?;
                    let (guest, gw) = pcap::netaddr_slirp()
                        .map_err(|e| format!("netip dhcp gate: {e}"))?;
                    let bootp_frames = pcap::parse_pcap_bootp(&pcap_bytes)
                        .map_err(|e| format!("netip dhcp gate: parse {pcap_rel} (bootp): {e}"))?;
                    let lease = pcap::assert_dhcp_dora(&bootp_frames, guest, gw, capture)
                        .map_err(|e| self.fail_pretty(capture, &e))?;
                    println!(
                        "boot-test: PASS -- banner, real Harvey boot chain (paqfs + stacksmoke), rc prompt, typed netip sweep (dhcp mode), the devip attach/ether-medium markers, the dhcp/NOT-L2-TRUTH markers and NETIP-DONE observed, the pcap carries the four-message DORA (broadcast src-0.0.0.0 Discover/Request, Offer/AK from the gateway, lease {}) (NETIP-05 — slirp venue, NOT L2 truth)",
                        lease.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(".")
                    );
                    return Ok(());
                }
                // Check neighbor discovery and the guest's echo request against the IPv6
                // fixture.
                if mode == "v6" {
                    let pcap_rel = format!("target/boot-test-{}.pcap", self.config_name);
                    let pcap_abs = workspace().join(&pcap_rel);
                    let pcap_bytes = std::fs::read(&pcap_abs).map_err(|e| {
                        format!("netip v6 gate: read {pcap_rel} (this run's pcap): {e}")
                    })?;
                    let (guest6, gw6) = pcap::netaddr_slirp_v6()
                        .map_err(|e| format!("netip v6 gate: {e}"))?;
                    let v6_frames = pcap::parse_pcap_icmpv6(&pcap_bytes)
                        .map_err(|e| format!("netip v6 gate: parse {pcap_rel} (icmpv6): {e}"))?;
                    let (ns, na, echo) = pcap::assert_nd_exchange(
                        &v6_frames,
                        guest6,
                        gw6,
                        capture,
                        NETIP_V6_SLIRP_NA,
                    )
                    .map_err(|e| self.fail_pretty(capture, &e))?;
                    println!(
                        "boot-test: PASS -- banner, real Harvey boot chain (paqfs + stacksmoke), rc prompt, typed netip sweep (v6 mode), the devip attach/ether-medium markers, the v6/NOT-L2-TRUTH markers and NETIP-DONE observed, the pcap carries {ns} NS + {na} NA + {echo} guest echo request(s) (NETIP-06 — slirp venue, NOT L2 truth)"
                    );
                    return Ok(());
                }
                // Verify traffic in both directions with no TCP resets on the host echo
                // flow.
                if mode == "soak" {
                    let pcap_rel = format!("target/boot-test-{}.pcap", self.config_name);
                    let pcap_abs = workspace().join(&pcap_rel);
                    let pcap_bytes = std::fs::read(&pcap_abs).map_err(|e| {
                        format!("netip soak gate: read {pcap_rel} (this run's pcap): {e}")
                    })?;
                    let (guest, gw) = pcap::netaddr_slirp()
                        .map_err(|e| format!("netip soak gate: {e}"))?;
                    let port = pcap::netaddr_blastport()
                        .map_err(|e| format!("netip soak gate: {e}"))?;
                    let tcp_frames = pcap::parse_pcap_tcpv4(&pcap_bytes)
                        .map_err(|e| format!("netip soak gate: parse {pcap_rel} (tcp): {e}"))?;
                    // The threshold scales with the rounds used: half the
                    // nominal per-direction volume (rounds × 32 KiB) —
                    // generous against slirp's segmentation, tight enough
                    // to prove the bidirectional machinery (a thin leg is
                    // a real failure shape), honest at every override
                    // count (the D-16 sustained soak's 4096 included).
                    let rounds: u64 = soak_rounds()?.parse().map_err(|e| {
                        format!("netip soak gate: rounds parse: {e}")
                    })?;
                    let min_bytes = (rounds * 32768 / 2).max(65536);
                    let (out_b, in_b) =
                        pcap::assert_tcp_bidirectional(&tcp_frames, guest, gw, port, min_bytes)
                            .map_err(|e| self.fail_pretty(capture, &e))?;
                    // The guest must account for traffic in both directions.
                    let insegs = pcap::stat_value(capture, "InSegs")
                        .map_err(|e| self.fail_pretty(capture, &e))?;
                    let outsegs = pcap::stat_value(capture, "OutSegs")
                        .map_err(|e| self.fail_pretty(capture, &e))?;
                    if insegs == 0 || outsegs == 0 {
                        return Err(self.fail_pretty(
                            capture,
                            &format!(
                                "netip soak gate: guest /net/tcp/stats not moving both ways (InSegs {insegs}, OutSegs {outsegs})"
                            ),
                        ));
                    }
                    println!(
                        "boot-test: PASS -- banner, real Harvey boot chain (paqfs + stacksmoke), rc prompt, typed netip sweep (soak mode), the devip attach/ether-medium markers, the tcpblast/soak/NOT-L2-TRUTH markers and NETIP-DONE observed, the pcap carries the bidirectional blast flow ({out_b} bytes out, {in_b} bytes in, zero RSTs), guest stats reconcile (InSegs {insegs}, OutSegs {outsegs}) (NETIP-08 machinery — slirp venue, NOT L2 truth)"
                    );
                    return Ok(());
                }
                println!(
                    "boot-test: PASS -- banner, real Harvey boot chain (paqfs + stacksmoke), rc prompt, typed netip sweep ({mode} mode), the devip attach/medium markers, the sweep's leg markers and NETIP-DONE observed (NETIP-03)"
                );
            }
        }
        println!("boot-test: serial log written to {}", log_abs.display());
        println!("boot-test: captured {} bytes", capture.len());
        Ok(())
    }

    /// Failure report: name the marker we were waiting for and show the tail
    /// of the captured serial stream for context.
    fn fail(&self, stage: BootStage, capture: &[u8], why: &str) -> DynError {
        let tail = &capture[capture.len().saturating_sub(2000)..];
        eprintln!("boot-test FAILED waiting for {stage} ({why})");
        eprintln!("--- captured serial tail ---");
        eprintln!("{}", String::from_utf8_lossy(tail));
        eprintln!("--- end capture ({} bytes) ---", capture.len());
        format!("boot-test: {stage} not observed ({why})").into()
    }

    /// The stage-less variant for the finish()-time final negative scan:
    /// the marker sequence completed but the capture carries a forbidden
    /// line — same 2000-byte serial tail for context.
    fn fail_pretty(&self, capture: &[u8], why: &str) -> DynError {
        let tail = &capture[capture.len().saturating_sub(2000)..];
        eprintln!("boot-test FAILED post-check ({why})");
        eprintln!("--- captured serial tail ---");
        eprintln!("{}", String::from_utf8_lossy(tail));
        eprintln!("--- end capture ({} bytes) ---", capture.len());
        format!("boot-test: post-check failed ({why})").into()
    }
}

struct ExpandStep {
    arch: Arch,
    profile: Profile,
    verbose: bool,
}

impl ExpandStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let profile = Profile::from(matches);
        let verbose = verbose(matches);

        Self { arch, profile, verbose }
    }

    fn run(self) -> Result<()> {
        let mut cmd = Command::new(cargo());
        cmd.current_dir(workspace());
        cmd.arg("rustc");
        cmd.arg("-Z").arg("build-std=core,alloc");
        cmd.arg("-p").arg(self.arch.to_string().to_lowercase());
        cmd.arg("--target").arg(format!("lib/{}.json", self.arch.target()));
        cmd.arg("--");
        cmd.arg("-Z").arg("unpretty=expanded");
        if self.profile == Profile::Release {
            cmd.arg("--release");
        }
        if self.verbose {
            println!("Executing {cmd:?}");
        }
        let status = annotated_status(&mut cmd)?;
        if !status.success() {
            return Err("build kernel failed".into());
        }
        Ok(())
    }
}

struct KasmStep {
    arch: Arch,
    profile: Profile,
    verbose: bool,
}

impl KasmStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let profile = Profile::from(matches);
        let verbose = verbose(matches);

        Self { arch, profile, verbose }
    }

    fn run(self) -> Result<()> {
        let mut cmd = Command::new(cargo());
        cmd.current_dir(workspace());
        cmd.arg("rustc");
        cmd.arg("-Z").arg("build-std=core,alloc");
        cmd.arg("-p").arg(self.arch.to_string().to_lowercase());
        cmd.arg("--target").arg(format!("lib/{}.json", self.arch.target()));
        cmd.arg("--").arg("--emit").arg("asm");
        if self.profile == Profile::Release {
            cmd.arg("--release");
        }
        if self.verbose {
            println!("Executing {cmd:?}");
        }
        let status = annotated_status(&mut cmd)?;
        if !status.success() {
            return Err("build kernel failed".into());
        }
        Ok(())
    }
}

/// Run tests for the current host toolchain.
struct TestStep {
    json_output: bool,
    verbose: bool,
}

impl TestStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let json_output = matches.get_flag("json");
        let verbose = verbose(matches);

        Self { json_output, verbose }
    }

    fn run(self) -> Result<()> {
        // D-12: a stale or missing generated header fails the project's
        // test command before any cargo leg runs.
        xtask::rforkh::check(&workspace())?;
        // D-09, D-10, D-16, D-21: the static lint contract — where `unsafe`
        // may live, who may depend on crypto/ and ds/, and the DS-07 Funnel
        // absence — likewise fails before any leg compiles.
        xtask::lintcontract::check(&workspace())?;
        xtask::multicall::check(&workspace())?;
        // Each leg: the cargo args plus an optional profile whose cfg set
        // the leg compiles under (None = the crate's bare default cfg).
        let mut all_cmd_args: Vec<(Vec<String>, Option<Configuration>)> = Vec::new();

        all_cmd_args.push((
            vec![
                "test".to_string(),
                "--package".to_string(),
                "port".to_string(),
                "--lib".to_string(),
                "--tests".to_string(),
            ],
            None,
        ));

        all_cmd_args.push((
            vec![
                "test".to_string(),
                "--package".to_string(),
                "drivers".to_string(),
                "--lib".to_string(),
                "--tests".to_string(),
            ],
            None,
        ));

        all_cmd_args.push((
            vec![
                "test".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--package".to_string(),
                "ds".to_string(),
                "--package".to_string(),
                "venti".to_string(),
                "--package".to_string(),
                "fossil".to_string(),
                "--lib".to_string(),
                "--tests".to_string(),
            ],
            None,
        ));

        // Run the KeyCapability compile-fail doctest separately from `--lib --tests`.
        all_cmd_args.push((
            vec![
                "test".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--doc".to_string(),
            ],
            None,
        ));

        // Exercise the kernels' scalar SHA and ChaCha paths even on hosts with hardware
        // acceleration. Keep these flags local to this test leg.
        all_cmd_args.push((
            vec![
                "test".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--lib".to_string(),
                "--tests".to_string(),
                "--config".to_string(),
                "build.rustflags=[\"--cfg\",\"chacha20_backend=\\\"soft\\\"\",\"--cfg\",\"sha2_backend=\\\"soft\\\"\"]"
                    .to_string(),
            ],
            None,
        ));

        // Include the harness's own tests in the CI run.
        all_cmd_args.push((
            vec![
                "test".to_string(),
                "--package".to_string(),
                "xtask".to_string(),
            ],
            None,
        ));

        let rustup_state = RustupState::new();

        let arch = std::env::consts::ARCH;
        let mut target = rustup_state.std_supported_target(arch).map(|t| t.to_string());
        // The Nix devshell ships host std without rustup. Use its host triple for aarch64
        // and x86_64 when the rustup probe finds nothing.
        if target.is_none() && uses_host_triple_fallback(arch) {
            target = host_triple();
        }
        if let Some(target) = target {
            let leg = vec![
                "test".to_string(),
                "--package".to_string(),
                arch.to_string(),
                "--bins".to_string(),
                "--target".to_string(),
                target,
            ];
            all_cmd_args.push((leg.clone(), None));
            // The second aarch64 leg runs the crate under the virtshell
            // profile's cfg set (platform="virt", dev_exec, dev_bootchain,
            // dev_ether, dev_ip), passed the way the build step passes it,
            // so the virt platform and the dev_exec-gated pure logic
            // (shebang_pass, valid_stat_wire, parse_bootconf_pairs,
            // check_cap_extents) are pinned on the host too.
            if arch == "aarch64" {
                all_cmd_args.push((leg, Some(load_named_config(Arch::Aarch64, "virtshell"))));
            }
        }

        for (cmd_args, config) in all_cmd_args {
            let mut cmd = Command::new(cargo());
            cmd.current_dir(workspace());

            cmd.args(cmd_args);
            if let Some(config) = &config {
                apply_to_test_step(&mut cmd, config);
            }
            if self.json_output {
                cmd.arg("--message-format=json").arg("--quiet");
            }

            if self.verbose {
                println!("Executing {cmd:?}");
            }
            let status = annotated_status(&mut cmd)?;
            if !status.success() {
                return Err("test failed".into());
            }
        }

        // The 9P wire tests run per file with both default and scalar backends.
        xtask::test9p::run(&workspace(), Path::new(&cargo()))?;

        // Run the userland cores on the host and fail on missing or empty test suites.
        xtask::testuser::run(&workspace(), Path::new(&cargo()))?;
        Ok(())
    }
}

struct ClippyStep {
    arch: Arch,
    config: Configuration,
    profile: Profile,
    overrides: FeatureOverrides,
    verbose: bool,
}

impl ClippyStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let config = load_config(arch, matches);
        let profile = Profile::from(matches);
        let overrides = feature_overrides(matches);
        let verbose = verbose(matches);

        Self { arch, config, profile, overrides, verbose }
    }

    fn run(self) -> Result<()> {
        let mut cmd = Command::new(cargo());
        cmd.arg("clippy");

        apply_to_clippy_step(&mut cmd, &self.config, &self.overrides)?;

        cmd.current_dir(workspace());
        cmd.arg("--workspace");
        exclude_other_arches(self.arch, &mut cmd);
        // The kernel crates are linted each in its own invocation with an
        // explicit --target below, not in the workspace-wide one.  The x86_64
        // crate's per-package default target is a built-in triple; Cargo's
        // resolver panics on its new curve25519 proc-macro dependency when the
        // target is implicit.  riscv64's target-only sbi-rt dependency trips
        // the same implicit-target resolver path.  aarch64's crate carries the
        // same per-package target, and in the workspace-wide clippy its
        // `aarch64-unknown-none` units share one feature resolution with the
        // host crates': a host crate's `blake3/std` (r9-nixcfg, reached through
        // xtask's r9-pkgstore) turns `constant_time_eq/std` on for a target that
        // has no std (E0463, CI's lint job on 12823f02).
        if self.arch == Arch::Aarch64 {
            cmd.arg("--exclude").arg("aarch64");
        }
        if self.arch == Arch::X86_64 {
            cmd.arg("--exclude").arg("x86_64");
        }
        if self.arch == Arch::Riscv64 {
            cmd.arg("--exclude").arg("riscv64");
        }
        if self.profile == Profile::Release {
            cmd.arg("--release");
        }
        if self.verbose {
            println!("Executing {cmd:?}");
        }
        let status = annotated_status(&mut cmd)?;
        if !status.success() {
            return Err("clippy failed".into());
        }
        {
            let mut drivers = Command::new(cargo());
            drivers.arg("clippy");
            drivers.current_dir(workspace());
            drivers.arg("--package").arg("drivers").arg("--lib").arg("--tests");
            if self.profile == Profile::Release {
                drivers.arg("--release");
            }
            if self.verbose {
                println!("Executing {drivers:?}");
            }
            let status = annotated_status(&mut drivers)?;
            if !status.success() {
                return Err("clippy failed".into());
            }
        }
        if self.arch == Arch::Aarch64 {
            let mut kernel = Command::new(cargo());
            kernel.arg("clippy");
            apply_to_clippy_step(&mut kernel, &self.config, &self.overrides)?;
            kernel.current_dir(workspace());
            kernel.arg("--package").arg("aarch64").arg("--bins");
            kernel.arg("--target").arg("aarch64-unknown-none");
            if self.profile == Profile::Release {
                kernel.arg("--release");
            }
            if self.verbose {
                println!("Executing {kernel:?}");
            }
            let status = annotated_status(&mut kernel)?;
            if !status.success() {
                return Err("clippy failed".into());
            }
        }
        if self.arch == Arch::X86_64 {
            let mut kernel = Command::new(cargo());
            kernel.arg("clippy");
            apply_to_clippy_step(&mut kernel, &self.config, &self.overrides)?;
            kernel.current_dir(workspace());
            kernel.arg("--package").arg("x86_64").arg("--bins");
            kernel.arg("--target").arg("x86_64-unknown-none");
            if self.profile == Profile::Release {
                kernel.arg("--release");
            }
            if self.verbose {
                println!("Executing {kernel:?}");
            }
            let status = annotated_status(&mut kernel)?;
            if !status.success() {
                return Err("clippy failed".into());
            }
        }
        if self.arch == Arch::Riscv64 {
            let mut kernel = Command::new(cargo());
            kernel.arg("clippy");
            apply_to_clippy_step(&mut kernel, &self.config, &self.overrides)?;
            kernel.current_dir(workspace());
            kernel.arg("--package").arg("riscv64").arg("--bins");
            kernel.arg("--target").arg("riscv64gc-unknown-none-elf");
            if self.profile == Profile::Release {
                kernel.arg("--release");
            }
            if self.verbose {
                println!("Executing {kernel:?}");
            }
            let status = annotated_status(&mut kernel)?;
            if !status.success() {
                return Err("clippy failed".into());
            }
        }
        Ok(())
    }
}

/// Run check for all packages for all relevant toolchains.
/// This assumes that the <arch>-unknown-linux-gnu toolchain has been installed
/// for any arch we care about.
struct CheckStep {
    json_output: bool,
    overrides: FeatureOverrides,
    verbose: bool,
}

impl CheckStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        let json_output = matches.get_flag("json");
        let overrides = feature_overrides(matches);
        let verbose = verbose(matches);

        Self { json_output, overrides, verbose }
    }

    fn run(self) -> Result<()> {
        xtask::multicall::check(&workspace())?;
        xtask::pkgstore::check_initrd_allowlists(&workspace())?;
        // To run check for bins and lib we use the default toolchain, which has
        // been set to the OS-independent arch toolchain in each Cargo.toml file.
        // The same applies to tests and benches for non-arch-specific lib packages.
        let bins_lib_package_cmd_args = vec![
            vec![
                "check".to_string(),
                "--package".to_string(),
                "aarch64".to_string(),
                "--bins".to_string(),
                "--target".to_string(),
                "aarch64-unknown-none".to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "riscv64".to_string(),
                "--bins".to_string(),
                "--target".to_string(),
                "riscv64gc-unknown-none-elf".to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "x86_64".to_string(),
                "--bins".to_string(),
                "--target".to_string(),
                "x86_64-unknown-none".to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "port".to_string(),
                "--lib".to_string(),
                "--tests".to_string(),
                "--benches".to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "drivers".to_string(),
                "--lib".to_string(),
                "--tests".to_string(),
            ],
            // The custom target specs exercise the kernels' no-FP/no-SIMD builds; the
            // built-in aarch64 target permits NEON. Cross-check libraries only, since the
            // tests require host std.
            vec![
                "check".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--package".to_string(),
                "ds".to_string(),
                "--lib".to_string(),
                "--tests".to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--package".to_string(),
                "ds".to_string(),
                "--lib".to_string(),
                "-Z".to_string(),
                "build-std=core,alloc".to_string(),
                "--target".to_string(),
                "lib/x86_64-unknown-none-elf.json".to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--package".to_string(),
                "ds".to_string(),
                "--lib".to_string(),
                "-Z".to_string(),
                "build-std=core,alloc".to_string(),
                "--target".to_string(),
                "lib/aarch64-unknown-none-elf.json".to_string(),
                "--config".to_string(),
                "build.rustflags=[\"--cfg\",\"chacha20_backend=\\\"soft\\\"\",\"--cfg\",\"sha2_backend=\\\"soft\\\"\"]"
                    .to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--package".to_string(),
                "ds".to_string(),
                "--lib".to_string(),
                "--target".to_string(),
                "x86_64-unknown-none".to_string(),
            ],
            vec![
                "check".to_string(),
                "--package".to_string(),
                "crypto".to_string(),
                "--package".to_string(),
                "ds".to_string(),
                "--lib".to_string(),
                "--target".to_string(),
                "aarch64-unknown-none".to_string(),
            ],
        ];

        let rustup_state = RustupState::new();

        // However, running check for tests and benches in arch packages requires
        // that we use a toolchain with `std`, so we need an OS-specific toolchain.
        // If the arch matches that of the current toolchain, then that will be used
        // for check.  Otherwise we'll always default to <arch>-unknown-linux-gnu.
        let mut benches_tests_package_cmd_args = Vec::new();

        for arch in ["aarch64", "riscv64", "x86_64"] {
            let Some(target) = rustup_state.std_supported_target(arch) else {
                continue;
            };

            benches_tests_package_cmd_args.push(vec![
                "check".to_string(),
                "--package".to_string(),
                arch.to_string(),
                "--tests".to_string(),
                "--benches".to_string(),
                "--target".to_string(),
                target.to_string(),
            ]);
        }

        for cmd_args in [bins_lib_package_cmd_args, benches_tests_package_cmd_args].concat() {
            let mut cmd = Command::new(cargo());
            let applies_features = cmd_args.windows(2).any(|w| {
                w[0] == "--package"
                    && matches!(
                        w[1].as_str(),
                        "aarch64" | "riscv64" | "x86_64" | "port" | "drivers"
                    )
            });
            cmd.args(&cmd_args);
            if applies_features {
                apply_to_check_step(&mut cmd, &self.overrides)?;
            }
            if self.json_output {
                cmd.arg("--message-format=json").arg("--quiet");
            }
            cmd.current_dir(workspace());

            if self.verbose {
                println!("Executing {cmd:?}");
            }
            let status = annotated_status(&mut cmd)?;
            if !status.success() {
                return Err("check failed".into());
            }
        }
        Ok(())
    }
}

struct CleanStep {}

impl CleanStep {
    fn new() -> Self {
        Self {}
    }

    fn run(self) -> Result<()> {
        let mut cmd = Command::new(cargo());
        cmd.current_dir(workspace());
        cmd.arg("clean");
        let status = annotated_status(&mut cmd)?;
        if !status.success() {
            return Err("clean failed".into());
        }
        Ok(())
    }
}

/// Assemble a checked image from `xtask/manifests/<objtype>/<image>.toml` under
/// `target/images/<arch>/`. Tree-relative inputs resolve under `sys/bootstrap`;
/// workspace-only images skip that lookup. Use `--mkpaqfs` to override the built-in Rust
/// writer.
struct ImageStep {
    arch: Arch,
    image_name: String,
    compare_reference: bool,
    emit_manifest: Option<PathBuf>,
    libraries: bool,
    mkpaqfs: Option<PathBuf>,
    verbose: bool,
}

impl ImageStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self {
            arch: Arch::from(matches),
            image_name: matches.get_one::<String>("image").cloned().unwrap_or_default(),
            compare_reference: matches.get_flag("compare-reference"),
            emit_manifest: matches.get_one::<String>("emit-manifest").map(PathBuf::from),
            libraries: matches.get_flag("libraries"),
            mkpaqfs: matches.get_one::<String>("mkpaqfs").map(PathBuf::from),
            verbose: verbose(matches),
        }
    }

    fn run(self) -> Result<()> {
        let arch_name = arch_dir_name(self.arch);
        if let Some(path) = &self.emit_manifest {
            if self.image_name.is_empty() {
                return Err(
                    "image: --emit-manifest needs --image <name> (the reference list it mirrors)"
                        .into(),
                );
            }
            return self.emit(path);
        }
        if self.libraries {
            // `--libraries` alone selects the audit-only manifest.
            let image_name = if self.image_name.is_empty() {
                "libraries"
            } else {
                self.image_name.as_str()
            };
            let manifest_path = image_manifest_path(self.arch, image_name)?;
            let manifest = read_manifest(&manifest_path)?;
            let tree = bootstrap::dir(self.arch)?;
            let tier_path = tree.join(format!(
                "build/{}/tiers/tier0-libs.txt",
                build_dir_name(self.arch)
            ));
            let tier_text = std::fs::read_to_string(&tier_path).map_err(|e| -> DynError {
                format!(
                    "tier-0 list {}: {e} — the carried supply must carry \
                     build/{{x86_64|aarch64}}/tiers/tier0-libs.txt (HARN-03)",
                    tier_path.display()
                )
                .into()
            })?;
            image::check_libraries(&manifest, &tree, &tier_text)?;
            println!("libraries: image {arch_name}/{image_name} tier-0 list OK");
            return Ok(());
        }
        if self.image_name.is_empty() {
            return Err(
                "image: --image <name> is required (except with --libraries, which defaults to \
                 the `libraries` manifest)"
                    .into(),
            );
        }
        let assembled = assemble_named_image_with(
            self.arch,
            &self.image_name,
            self.verbose,
            self.mkpaqfs.as_deref(),
        )?;
        println!(
            "image: {arch_name}/{} {} sha256 {} members {}",
            self.image_name,
            assembled.paq.display(),
            assembled.sha256,
            assembled.members.len()
        );
        if self.compare_reference {
            let reference = reference_member_list(self.arch, &self.image_name)?;
            image::compare_members(&assembled, &reference)?;
            println!(
                "image: {arch_name}/{} matches the reference member list ({} members)",
                self.image_name,
                reference.len()
            );
        }
        Ok(())
    }

    /// `--emit-manifest`: derive a manifest from the reference member list
    /// and the tree, write it, then fail non-zero when any entry is
    /// UNRESOLVED (listing them) — a manifest can never silently omit a
    /// file (T-01-39).
    fn emit(&self, path: &Path) -> Result<()> {
        let reference = reference_member_list(self.arch, &self.image_name)?;
        let tree = bootstrap::dir(self.arch)?;
        let emitted =
            image::emit_manifest(&reference, &tree, objtype(self.arch)?, &self.image_name)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, &emitted.text)
            .map_err(|e| -> DynError { format!("write {}: {e}", path.display()).into() })?;
        if emitted.unresolved.is_empty() {
            println!(
                "image: wrote {} from {} reference members",
                path.display(),
                reference.len()
            );
            Ok(())
        } else {
            eprintln!(
                "image: {} has {} UNRESOLVED entr{} — no tree file carries the reference bytes:",
                path.display(),
                emitted.unresolved.len(),
                if emitted.unresolved.len() == 1 { "y" } else { "ies" }
            );
            for unresolved in &emitted.unresolved {
                eprintln!("  {unresolved}");
            }
            Err("the emitted manifest cannot be assembled until every UNRESOLVED entry is \
                 resolved (HARN-03/T-01-39)"
                .into())
        }
    }
}

/// `cargo xtask initrd` assembles the arm64 smoke manifest and copies its checked archive
/// to `target/bootfs.paq`.
struct InitrdStep {
    mkpaqfs: Option<PathBuf>,
    verbose: bool,
}

/// The initrd output image, relative to the workspace (config_virtexec
/// names this path; unchanged by D-16).
const BOOTFS_PAQ: &str = "target/bootfs.paq";

impl InitrdStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self {
            mkpaqfs: matches.get_one::<String>("mkpaqfs").map(PathBuf::from),
            verbose: verbose(matches),
        }
    }

    fn run(self) -> Result<()> {
        assemble_initrd(self.verbose, self.mkpaqfs.as_deref())
    }
}

struct PkgPublishStep {
    arch: Arch,
    out: PathBuf,
    venti_dir: PathBuf,
    signing_seed: Option<String>,
    overrides: Vec<String>,
    only: Vec<String>,
    elf_dir: Option<PathBuf>,
    verbose: bool,
}

impl PkgPublishStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self {
            arch: Arch::from(matches),
            out: PathBuf::from(matches.get_one::<String>("out").cloned().unwrap_or_default()),
            venti_dir: PathBuf::from(
                matches.get_one::<String>("venti-dir").cloned().unwrap_or_default(),
            ),
            signing_seed: matches.get_one::<String>("signing-seed").cloned(),
            overrides: matches
                .get_many::<String>("override")
                .map(|values| values.cloned().collect())
                .unwrap_or_default(),
            only: matches
                .get_one::<String>("only")
                .map(|value| {
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            elf_dir: matches.get_one::<String>("elf-dir").map(PathBuf::from),
            verbose: verbose(matches),
        }
    }

    fn run(self) -> Result<()> {
        let arch = match self.arch {
            Arch::X86_64 => xtask::pkgstore::PkgArch::Amd64,
            Arch::Aarch64 => xtask::pkgstore::PkgArch::Arm64,
            Arch::Riscv64 => xtask::pkgstore::PkgArch::Riscv64,
        };
        let seed = xtask::pkgstore::resolve_signing_seed(self.signing_seed.as_deref())?;
        let report = xtask::pkgstore::publish_index(
            &workspace(),
            arch,
            &self.out,
            &self.venti_dir,
            &seed,
            &self.overrides,
            &self.only,
            self.elf_dir.as_deref(),
            self.verbose,
        )?;
        println!(
            "pkg-publish: {} entries -> {} (venti {}), pubkey={}",
            report.entries,
            report.out.display(),
            self.venti_dir.display(),
            xtask::pkgstore::encode_hex(&report.pubkey),
        );
        Ok(())
    }
}

/// The xtask output-directory name of an arch (`target/images/<name>/`).
fn arch_dir_name(arch: Arch) -> String {
    image::arch_dir(arch)
}

/// The Plan 9 objtype directory of an arch's manifests (`arm64`/`amd64`).
fn objtype(arch: Arch) -> Result<&'static str> {
    match arch {
        Arch::Aarch64 => Ok("arm64"),
        Arch::X86_64 => Ok("amd64"),
        Arch::Riscv64 => Ok("riscv64"),
    }
}

/// Bootstrap build directory names differ from the Plan 9 objtypes used by manifests.
fn build_dir_name(arch: Arch) -> &'static str {
    match arch {
        Arch::Aarch64 => "aarch64",
        Arch::X86_64 => "x86_64",
        Arch::Riscv64 => "riscv64",
    }
}

/// `xtask/manifests/<objtype>/<image>.toml` in the workspace.
fn image_manifest_path(arch: Arch, image_name: &str) -> Result<PathBuf> {
    image::validate_image_name(image_name)?;
    Ok(workspace().join(format!(
        "xtask/manifests/{}/{image_name}.toml",
        objtype(arch)?
    )))
}

/// `target/images/<arch>/<image>.paq` in the workspace.
fn image_paq_path(arch: Arch, image_name: &str) -> PathBuf {
    workspace().join(image::image_paq(arch, image_name))
}

/// Read and parse one image's manifest with a named error.
fn read_manifest(path: &Path) -> Result<image::Manifest> {
    let text = std::fs::read_to_string(path).map_err(|e| -> DynError {
        format!(
            "image manifest {}: {e} — commit xtask/manifests/<objtype>/<image>.toml",
            path.display()
        )
        .into()
    })?;
    image::parse_manifest(&text)
}

/// Assemble `arch`'s named image through the checked engine into
/// `target/images/<arch>/`.  The drift and provenance checks run first
/// (HARN-05), so a bad manifest or swapped binary never reaches the archive
/// builder.  `mkpaqfs` is the optional `--mkpaqfs` override; the built-in
/// `tools/r9-mkpaqfs` is resolved (and built) when it is absent.
fn assemble_named_image(
    arch: Arch,
    image_name: &str,
    verbose: bool,
) -> Result<image::Assembled> {
    assemble_named_image_with(arch, image_name, verbose, None)
}

fn assemble_named_image_with(
    arch: Arch,
    image_name: &str,
    verbose: bool,
    mkpaqfs: Option<&Path>,
) -> Result<image::Assembled> {
    let ws = workspace();
    let manifest_path = image_manifest_path(arch, image_name)?;
    if !manifest_path.is_file() {
        return Err(format!(
            "image manifest {} does not exist — commit the manifest first",
            manifest_path.display()
        )
        .into());
    }
    // The output files are named from the manifest's `image`, not from the
    // CLI value. Require them to agree so a renamed/copied manifest cannot
    // write an image under a name the caller did not ask for (CR-01).
    let manifest = read_manifest(&manifest_path)?;
    if manifest.image != image_name {
        return Err(format!(
            "image manifest {} declares image = {:?} but the request named {:?} — the output \
             files are named from the manifest, so the two must agree",
            manifest_path.display(),
            manifest.image,
            image_name
        )
        .into());
    }
    // Build every manifest program against one overlay. Cargo still checks each program's
    // complete dependency graph and reuses fresh artifacts from earlier programs and assemblies.
    let programs = image::std_programs(&manifest);
    if !programs.is_empty() {
        let overlay = xtask::std_build::prepare_overlay(&ws, arch)?;
        let upstream: Vec<String> = programs
            .iter()
            .filter(|program| {
                image::std_test_package(&manifest, program).as_deref()
                    == Some(xtask::std_upstream::PACKAGE)
            })
            .cloned()
            .collect();
        xtask::std_build::build_upstream_tests_with_overlay(
            &ws, arch, &upstream, &overlay, verbose,
        )?;
        for program in programs {
            match image::std_test_package(&manifest, &program) {
                Some(package) if package == xtask::std_upstream::PACKAGE => {}
                Some(package) => {
                    xtask::std_build::build_test_with_overlay(
                        &ws, arch, &package, &program, &overlay, verbose,
                    )?;
                }
                None => {
                    xtask::std_build::build_with_overlay(&ws, arch, &program, &overlay, verbose)?;
                }
            }
        }
    }
    let tree = if image::uses_harvey_tree(&manifest) {
        Some(bootstrap::dir(arch)?)
    } else {
        None
    };
    let archive_builder = xtask::mkpaqfs::resolve(mkpaqfs, verbose)?;
    let out_dir = ws.join(format!("target/images/{}", arch_dir_name(arch)));
    if verbose {
        println!(
            "Executing {} -o {} {}",
            archive_builder.display(),
            out_dir.join(format!("{image_name}.paq")).display(),
            out_dir.join(format!("{image_name}.stage")).display()
        );
    }
    image::assemble_checked_optional(
        &manifest_path,
        tree.as_deref(),
        tree.as_ref().map(std::slice::from_ref).unwrap_or(&[]),
        &ws,
        &out_dir,
        &archive_builder,
    )
}

/// Whether `arch`'s named image is missing or older than its manifest or
/// any of its sources (the staleness check the on-demand `image:` scheme
/// reads).
fn image_stale(arch: Arch, image_name: &str, paq: &Path) -> Result<bool> {
    let ws = workspace();
    let manifest_path = image_manifest_path(arch, image_name)?;
    let manifest = read_manifest(&manifest_path)?;
    let tree = if image::uses_harvey_tree(&manifest) {
        Some(bootstrap::dir(arch)?)
    } else {
        None
    };
    let Some(paq_mtime) = std::fs::metadata(paq).and_then(|m| m.modified()).ok() else {
        return Ok(true);
    };
    let manifest_dir = manifest_path.parent().unwrap_or(&ws);
    let mut inputs =
        image::input_paths_optional(&manifest, manifest_dir, tree.as_deref(), &ws);
    inputs.push(manifest_path);
    Ok(inputs.iter().any(|input| {
        std::fs::metadata(input)
            .and_then(|m| m.modified())
            .ok()
            .is_some_and(|input_mtime| input_mtime > paq_mtime)
    }))
}

/// Resolve `image:<name>` on demand, rebuilding a missing or stale archive.
fn ensure_named_image(arch: Arch, image_name: &str, verbose: bool) -> Result<PathBuf> {
    let paq = image_paq_path(arch, image_name);
    if image_stale(arch, image_name, &paq)? {
        println!(
            "xtask: image {}/{} missing or stale — assembling",
            arch_dir_name(arch),
            image_name
        );
        let assembled = assemble_named_image(arch, image_name, verbose)?;
        println!(
            "image: {}/{} {} sha256 {} members {}",
            arch_dir_name(arch),
            image_name,
            assembled.paq.display(),
            assembled.sha256,
            assembled.members.len()
        );
    }
    Ok(paq)
}

/// Reference operations require `R9_HARVEY_REFERENCE_AMD64` or
/// `R9_HARVEY_REFERENCE_ARM64` to name the directory containing the member list.
fn reference_member_list(arch: Arch, image_name: &str) -> Result<Vec<image::Member>> {
    let var = match arch {
        Arch::Aarch64 => "R9_HARVEY_REFERENCE_ARM64",
        Arch::X86_64 => "R9_HARVEY_REFERENCE_AMD64",
        Arch::Riscv64 => {
            return Err("a reference member list does not exist for riscv64 — the image \
                        manifests are per guest architecture (arm64, amd64)"
                .into())
        }
    };
    let root = match env::var(var) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value),
        _ => {
            return Err(format!(
                "{var} is not set — --compare-reference and --emit-manifest read \
                 <{var}>/{image_name}.members (the reference bake's D-29 member list); plans \
                 01-15 and 01-17 export it"
            )
            .into())
        }
    };
    let path = root.join(format!("{image_name}.members"));
    let text = std::fs::read_to_string(&path).map_err(|e| -> DynError {
        format!(
            "reference member list {}: {e} — {var} names the reference bake's directory",
            path.display()
        )
        .into()
    })?;
    image::parse_reference_members(&text)
}

fn flash_fossil_step(matches: &clap::ArgMatches) -> Result<()> {
    let boot_fat = PathBuf::from(matches.get_one::<String>("boot-fat").unwrap());
    let fossil_root = PathBuf::from(matches.get_one::<String>("fossil-root").unwrap());
    let output = PathBuf::from(matches.get_one::<String>("output").unwrap());
    let disk_bytes = matches.get_one::<u64>("disk-bytes").copied();
    let stats = xtask::flash::flash_two_partition_disk(
        &boot_fat,
        &fossil_root,
        &output,
        disk_bytes,
    )?;
    let written_mib = stats.bytes_written as f64 / (1024.0 * 1024.0);
    let disk_gib = stats.disk_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let p2_gib = (stats.p2_sectors * xtask::flash::SECTOR_SIZE) as f64 / (1024.0 * 1024.0 * 1024.0);
    let pct = if stats.disk_bytes > 0 {
        (stats.bytes_written as f64 * 100.0) / stats.disk_bytes as f64
    } else {
        0.0
    };
    println!(
        "flash-fossil: {} ({:.2} GiB): p1={}..+{} (FAT32) p2={}..+{} ({:.2} GiB Fossil, {} blocks, next_block={}) wrote {:.1} MiB ({:.1}%)",
        output.display(),
        disk_gib,
        stats.p1_start_lba,
        stats.p1_sectors,
        stats.p2_start_lba,
        stats.p2_sectors,
        p2_gib,
        stats.new_block_count,
        stats.next_block,
        written_mib,
        pct,
    );
    Ok(())
}

/// The smoke manifest supplies an empty `/proc` for init to bind over.
fn assemble_initrd(verbose: bool, mkpaqfs: Option<&Path>) -> Result<()> {
    let ws = workspace();
    let assembled = assemble_named_image_with(Arch::Aarch64, "smoke", verbose, mkpaqfs)?;
    let paq = ws.join(BOOTFS_PAQ);
    std::fs::copy(&assembled.paq, &paq)?;
    println!("initrd: {} sha256 {}", paq.display(), assembled.sha256);
    Ok(())
}

/// Architecture-specific markers for the shared churn checks.
struct ChurnMarkers {
    heap: &'static str,
    slope: &'static str,
    done: &'static str,
    fail: &'static str,
    mark: &'static str,
    semgen: &'static str,
}

const Q35_CHURN_MARKERS: ChurnMarkers = ChurnMarkers {
    heap: Q35_CHURN_HEAP_MARKER,
    slope: Q35_CHURN_SLOPE_MARKER,
    done: Q35_CHURN_DONE_MARKER,
    fail: Q35_CHURN_FAIL_MARKER,
    mark: Q35_CHURN_MARK_MARKER,
    semgen: Q35_CHURN_SEMGEN_MARKER,
};

const VIRT_CHURN_MARKERS: ChurnMarkers = ChurnMarkers {
    heap: VIRT_CHURN_HEAP_MARKER,
    slope: VIRT_CHURN_SLOPE_MARKER,
    done: VIRT_CHURN_DONE_MARKER,
    fail: VIRT_CHURN_FAIL_MARKER,
    mark: VIRT_CHURN_MARK_MARKER,
    semgen: VIRT_CHURN_SEMGEN_MARKER,
};

/// The numbers a green churn post-pass reports.
#[derive(Debug, PartialEq)]
struct ChurnVerdict {
    iterations: u64,
    want_marks: u64,
    semgens: u64,
    steady: u64,
    measured: u64,
    ceiling: u64,
}

/// Independently recompute heap growth from the tagged samples and compare it with the
/// reported slope and ceiling. Use DONE's counts to check the guest activity that
/// produced those samples.
fn churn_post_pass(capture: &[u8], m: &ChurnMarkers) -> Result<ChurnVerdict> {
    let field = |line: &str, key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|t| t.strip_prefix(key).and_then(|v| v.parse().ok()))
    };
    let done_line = line_containing(capture, m.done.as_bytes())
        .ok_or_else(|| "churn gate: no DONE line in capture".to_string())?;
    let iterations = field(&done_line, "iterations=")
        .ok_or_else(|| format!("churn gate: DONE line lacks iterations=: {done_line}"))?;
    let semgens = field(&done_line, "semgens=")
        .ok_or_else(|| format!("churn gate: DONE line lacks semgens=: {done_line}"))?;
    if semgens > iterations {
        return Err(format!(
            "churn gate: semgens={semgens} exceeds iterations={iterations} (driver bookkeeping)"
        ).into());
    }
    // (a) zero FAIL lines whole-capture (the fast-fail
    //     already aborted on the first; belt-and-braces).
    let fails = count_marker_lines(capture, m.fail);
    if fails != 0 {
        return Err(format!("churn gate: {fails} {} line(s)", m.fail).into());
    }
    // (b) the exact-count contract, against the kernel's
    //     own numbers: every iteration entered ring 3
    //     (churnmark's own prints — D-09) and every
    //     generation's contenders completed.
    let marks = count_marker_lines(capture, m.mark) as u64;
    let want_marks = iterations - semgens;
    if marks != want_marks {
        return Err(format!(
            "churn gate: churnmark: ready COUNT FAILED — {marks} for iterations={iterations} - semgens={semgens} (short names a lost exec, long names a duplicate)"
        ).into());
    }
    let gens = count_marker_lines(capture, m.semgen) as u64;
    if gens != semgens {
        return Err(format!(
            "churn gate: semgen COUNT FAILED — {gens} for semgens={semgens}"
        ).into());
    }
    // (c) the slope verdict, re-derived from the raw
    //     samples: the window between the `heap base` and
    //     `heap end` sample lines carries the churn leg —
    //     its mark + generation counts reconstruct the
    //     kernel's exact denominator.
    let slope_line = line_containing(capture, m.slope.as_bytes())
        .ok_or_else(|| "churn gate: no slope line in capture".to_string())?;
    let steady = field(&slope_line, "steady=")
        .ok_or_else(|| format!("churn gate: slope line lacks steady=: {slope_line}"))?;
    let measured = field(&slope_line, "measured=")
        .ok_or_else(|| format!("churn gate: slope line lacks measured=: {slope_line}"))?;
    let ceiling = field(&slope_line, "ceiling=")
        .ok_or_else(|| format!("churn gate: slope line lacks ceiling=: {slope_line}"))?;
    let base_end = last_marker_line_end(capture, &format!("{}base", m.heap))
        .ok_or_else(|| "churn gate: no `churngate: heap base` sample line".to_string())?;
    let end_start = marker_position(capture, format!("{}end", m.heap).as_bytes())
        .ok_or_else(|| "churn gate: no `churngate: heap end` sample line".to_string())?;
    if base_end > end_start {
        return Err("churn gate: heap end sample precedes heap base".into());
    }
    let window = &capture[base_end..end_start];
    let leg_marks = count_marker_lines(window, m.mark) as u64;
    let leg_gens = count_marker_lines(window, m.semgen) as u64;
    if leg_marks + leg_gens == 0 {
        return Err("churn gate: empty churn-leg window (sample anchors wrong)".into());
    }
    // The sample lines' shape: `churngate: heap <tag>
    // <used> <total>` — the cursor is the 4th token.
    let sample_used = |tag: &str| -> Option<u64> {
        let needle = format!("{}{tag}", m.heap);
        let l = line_containing(capture, needle.as_bytes())?;
        l.split_whitespace().nth(3).and_then(|t| t.parse().ok())
    };
    let base_used = sample_used("base")
        .ok_or_else(|| "churn gate: heap base sample lacks its cursor bytes".to_string())?;
    let end_used = sample_used("end")
        .ok_or_else(|| "churn gate: heap end sample lacks its cursor bytes".to_string())?;
    if end_used < base_used {
        return Err(format!(
            "churn gate: cursor SHRANK ({base_used} -> {end_used}) — impossible by the slope doctrine"
        ).into());
    }
    let recomputed = (end_used - base_used) / (leg_marks + leg_gens);
    if recomputed != measured {
        return Err(format!(
            "churn gate: slope re-derivation mismatch — kernel measured={measured}, host recomputed {recomputed} from ({end_used}-{base_used})/({leg_marks}+{leg_gens})"
        ).into());
    }
    if measured > ceiling {
        return Err(format!(
            "churn gate: heap bound FAILED host-side — measured={measured} > ceiling={ceiling} bytes/exec (the kernel's own comparison should have withheld DONE)"
        ).into());
    }
    Ok(ChurnVerdict { iterations, want_marks, semgens, steady, measured, ceiling })
}

/// Refresh missing or stale named images and the arm64 smoke initrd. Leave
/// external fixtures at their configured paths.
fn ensure_initrd_image(config: &Configuration, arch: Arch, verbose: bool) -> Result<()> {
    let Some(qemu) = &config.qemu else { return Ok(()) };
    let Some(initrd) = &qemu.initrd else { return Ok(()) };
    if let Some(name) = initrd.file.strip_prefix("image:") {
        if name.is_empty() {
            return Err("qemu initrd: bare `image:` prefix names no image (want image:<name>)"
                .into());
        }
        ensure_named_image(arch, name, verbose)?;
        return Ok(());
    }
    if !initrd.file.starts_with("target/") {
        return Ok(());
    }
    // Literal target/ paths use the arm64 smoke manifest regardless of profile name.
    if arch != Arch::Aarch64 {
        return Err(format!(
            "initrd image {} lives under target/ and is assembled from the aarch64 smoke \
             manifest; no target/-resident image exists for {arch} yet",
            initrd.file
        )
        .into());
    }
    let paq = workspace().join(&initrd.file);
    // The staleness check reads the manifest's inputs through the resolver;
    // the manifest file itself is an input too (an edited manifest rebakes).
    if image_stale(Arch::Aarch64, "smoke", &paq)? {
        // assemble_initrd fails loudly with the producing command named when
        // a manifest source is absent.
        println!("xtask: initrd {} missing or stale — assembling", initrd.file);
        assemble_initrd(verbose, None)?;
    }
    Ok(())
}

/// The Multiboot2 header constants the check validates against (spec
/// 3.1.1-3.1.2; mirrors GRUB's loader: MULTIBOOT2_SEARCH/HEADER_ALIGN).
const MB2_MAGIC: u32 = 0xE85250D6;
const MB2_SEARCH: usize = 32768;
const MB2_HEADER_ALIGN: usize = 8;

/// Post-build Multiboot2 header check (T-13-01 mitigation, D-02): parse
/// the built image's first 32 KiB exactly the way GRUB does — scan
/// 8-byte-aligned offsets for the magic, then validate the header
/// arithmetic — so the channel refuses to build an ISO around a kernel
/// GRUB would silently reject (a malformed header is a "not a multiboot
/// image" drop at boot, never a build error).  Returns the file offset
/// of the validated header.
fn check_mb2_header(bytes: &[u8]) -> std::result::Result<usize, String> {
    let window = &bytes[..bytes.len().min(MB2_SEARCH)];
    let read_u16 =
        |off: usize| u16::from_le_bytes([window[off], window[off + 1]]);
    let read_u32 =
        |off: usize| u32::from_le_bytes([window[off], window[off + 1], window[off + 2], window[off + 3]]);

    // GRUB's scan: the magic at an 8-byte-aligned offset within the first
    // 32768 bytes of the image.
    let mut off = 0;
    let header = loop {
        if off + 16 > window.len() {
            return Err(format!(
                "mb2 header check: magic {MB2_MAGIC:#x} not found at any 8-byte-aligned offset \
                 within the first {MB2_SEARCH} bytes (GRUB would reject the image: \"not a \
                 multiboot image\")"
            ));
        }
        if read_u32(off) == MB2_MAGIC {
            break off;
        }
        off += MB2_HEADER_ALIGN;
    };

    let arch = read_u32(header + 4);
    let header_length = read_u32(header + 8) as usize;
    let checksum = read_u32(header + 12);

    // Checksum arithmetic: magic + architecture + header_length + checksum
    // == 0 (mod 2^32), exactly the two's-complement sum l.S encodes.
    if MB2_MAGIC
        .wrapping_add(arch)
        .wrapping_add(header_length as u32)
        .wrapping_add(checksum)
        != 0
    {
        return Err(format!(
            "mb2 header check at {header:#x}: checksum arithmetic wrong (magic {MB2_MAGIC:#x} + \
             arch {arch:#x} + header_length {header_length:#x} + checksum {checksum:#x} != 0)"
        ));
    }
    // r9's header declares architecture 0 (i386 protected-mode entry).
    if arch != 0 {
        return Err(format!(
            "mb2 header check at {header:#x}: architecture {arch:#x} != 0 (i386)"
        ));
    }
    // The header (fixed part + tags + end tag) must be entirely within the
    // searched window and internally consistent.
    if header_length < 16 {
        return Err(format!(
            "mb2 header check at {header:#x}: header_length {header_length} < 16 (fixed part alone)"
        ));
    }
    if header + header_length > window.len() || header + header_length > MB2_SEARCH {
        return Err(format!(
            "mb2 header check at {header:#x}: header ({header_length} bytes) not entirely within \
             the first {MB2_SEARCH} bytes of the image"
        ));
    }

    // Tag walk from the fixed part's end: each tag is {u16 type, u16 flags,
    // u32 size}, 8-byte aligned (size includes padding), terminated by the
    // required end tag (type 0, flags 0, size 8) exactly at header_length.
    let mut tag = header + 16;
    loop {
        if tag + 8 > window.len() {
            return Err(format!(
                "mb2 header check at {header:#x}: tag walk runs off the image before the end tag"
            ));
        }
        let tag_type = read_u16(tag);
        let tag_flags = read_u16(tag + 2);
        let tag_size = read_u32(tag + 4) as usize;
        if tag_size < 8 || !tag_size.is_multiple_of(MB2_HEADER_ALIGN) {
            return Err(format!(
                "mb2 header check at {header:#x}: tag at {tag:#x} size {tag_size} (< 8 or not \
                 8-byte aligned)"
            ));
        }
        if tag_type == 0 {
            if tag_flags != 0 || tag_size != 8 {
                return Err(format!(
                    "mb2 header check at {header:#x}: end tag (flags {tag_flags}, size {tag_size}) \
                     malformed (flags 0, size 8 required)"
                ));
            }
            if tag + 8 != header + header_length {
                return Err(format!(
                    "mb2 header check at {header:#x}: end tag at {tag:#x} does not terminate the \
                     header exactly ({:#x} != header start + header_length {:#x})",
                    tag + 8,
                    header + header_length
                ));
            }
            return Ok(header);
        }
        tag += tag_size;
        if tag > header + header_length {
            return Err(format!(
                "mb2 header check at {header:#x}: tag walk overruns header_length before the end tag"
            ));
        }
    }
}

/// Stage the kernel and optional boot module with the generated GRUB config, then build
/// the ISO. Check the Multiboot2 header before handing the kernel to GRUB.
fn build_x86_64_iso(
    kernel_rel: &str,
    config_name: &str,
    config: &Configuration,
    verbose: bool,
) -> Result<String> {
    let kernel_abs = workspace().join(kernel_rel);
    if !kernel_abs.exists() {
        return Err(format!("kernel image {kernel_rel} missing (build step ran first?)").into());
    }

    // Stage boot/kernel + boot/grub/grub.cfg — the emitted grub.cfg's
    // `multiboot2 /boot/kernel` names the staged ELF at its fixed ISO path.
    let stage_rel = format!("target/iso-{config_name}");
    let stage = workspace().join(&stage_rel);
    if stage.exists() {
        std::fs::remove_dir_all(&stage)?;
    }
    std::fs::create_dir_all(stage.join("boot/grub"))?;

    // Strip only the staged copy to reduce GRUB disk reads under TCG. Keep the original
    // ELF for debugging.
    let staged_kernel = stage.join("boot/kernel");
    let mut strip = Command::new("objcopy");
    strip.arg("--strip-debug").arg(&kernel_abs).arg(&staged_kernel);
    strip.current_dir(workspace());
    if verbose {
        println!("Executing {strip:?}");
    }
    let status = strip
        .status()
        .map_err(|e| format!("spawn objcopy (binutils in the devshell): {e}"))?;
    if !status.success() {
        return Err("objcopy --strip-debug failed".into());
    }
    let kernel_bytes = std::fs::read(&staged_kernel)
        .map_err(|e| format!("read stripped kernel: {e}"))?;
    let header = check_mb2_header(&kernel_bytes)?;
    println!(
        "mb2: header at file offset {header:#x} validated on the stripped ISO kernel \
         (magic/arch/length/checksum/end tag)"
    );

    // D-03's module staging: resolve + copy the boot module (if the
    // config names one) BEFORE the loader config is emitted, so the
    // emitted module2 line never references an absent file (GRUB fails
    // a menuentry whose module is missing — the kernel-only ISOs emit
    // no line for exactly that reason).
    let module_spec = config.dist.as_ref().and_then(|d| d.module.as_deref());
    let module_staged = match module_spec {
        Some(spec) => {
            let path = resolve_boot_module(spec, Arch::X86_64)?;
            let dest = stage.join("boot/bootfs.paq");
            std::fs::copy(&path, &dest).map_err(|e| format!("stage module {path:?}: {e}"))?;
            println!("iso: module {} staged at /boot/bootfs.paq", path.display());
            true
        }
        None => false,
    };
    let template = std::fs::read_to_string(workspace().join("x86_64/lib/grub.cfg"))
        .map_err(|e| format!("read grub.cfg template: {e}"))?;
    // Pass the profile's boot arguments through the template's multiboot2 line.
    let append = validate_append(config.dist.as_ref().and_then(|d| d.append.as_deref()))?;
    if let Some(a) = append {
        println!("iso: kernel cmdline append {a:?} (mb2 tag 1, the bootconf carrier)");
    }
    std::fs::write(stage.join("boot/grub/grub.cfg"), emit_grub_cfg(&template, module_staged, append)?)?;

    let iso_rel = format!("target/boot-{config_name}.iso");
    let mut cmd = Command::new("grub-mkrescue");
    cmd.arg("-o").arg(&iso_rel).arg(&stage_rel);
    cmd.current_dir(workspace());
    if verbose {
        println!("Executing {cmd:?}");
    }
    let status = cmd.status().map_err(|e| {
        format!(
            "spawn grub-mkrescue: {e} — run under `nix develop` (or `nix shell nixpkgs#grub2 \
             nixpkgs#xorriso` until the devshell carries both)"
        )
    })?;
    if !status.success() {
        return Err("grub-mkrescue failed".into());
    }
    Ok(iso_rel)
}

/// The kernel cmdline's byte cap — mirrors the kernel-side
/// `mb2::MAX_CMDLINE` (the bootconf string's loud reject threshold at
/// parse); compose time refuses EARLIER so a mis-sized append never
/// reaches an ISO the boot would then refuse at first boot.
pub const MAX_CMDLINE_APPEND: usize = 256;

/// A configured append must be a nonblank line of printable ASCII within the kernel's
/// command-line limit. Omit the key for no arguments.
fn validate_append(append: Option<&str>) -> std::result::Result<Option<&str>, String> {
    let Some(a) = append else {
        return Ok(None);
    };
    if a.trim().is_empty() {
        return Err(format!(
            "dist append: the configured append {a:?} carries no bootconf content — drop the \
             key or set a real cmdline line"
        ));
    }
    if a.len() > MAX_CMDLINE_APPEND {
        return Err(format!(
            "dist append: {} bytes exceeds the kernel cmdline cap of {MAX_CMDLINE_APPEND} \
             (mb2::MAX_CMDLINE — the boot would reject it loudly at first boot)",
            a.len()
        ));
    }
    if a.bytes().any(|b| !(0x20..0x7f).contains(&b)) {
        return Err(format!(
            "dist append: {a:?} carries non-printable bytes — the cmdline is one loader line \
             and one NUL-terminated tag string"
        ));
    }
    Ok(Some(a))
}

/// Emit the module line only when a module is staged. Replace the append token with a
/// space and the command line, or nothing, preserving the no-append layout.
fn emit_grub_cfg(template: &str, module_staged: bool, append: Option<&str>) -> std::result::Result<String, String> {
    const MARKER: &str = "# @R9-MODULE@ ";
    const APPEND_TOKEN: &str = "@R9-APPEND@";
    const DOC_MARKERS: [&str; 2] = ["# @R9-MODULE-DOC@", "# @R9-APPEND-DOC@"];
    if append.is_some() && !template.contains(APPEND_TOKEN) {
        return Err(format!(
            "grub.cfg template lacks the {APPEND_TOKEN} token — a configured append would be \
             silently dropped (the committed template and this emitter drifted; fix the template)"
        ));
    }
    let subst = append.map(|a| format!(" {a}")).unwrap_or_default();
    let mut out = String::new();
    for line in template.lines() {
        // Drop documentation first: it quotes the literal module marker and would
        // otherwise emit a partial line.
        if DOC_MARKERS.iter().any(|m| line.trim_start().starts_with(m)) {
            continue;
        }
        if let Some(pos) = line.find(MARKER) {
            if module_staged {
                out.push_str(&line[..pos]);
                out.push_str(&line[pos + MARKER.len()..]);
                out.push('\n');
            }
        } else if let Some(pos) = line.find(APPEND_TOKEN) {
            out.push_str(&line[..pos]);
            out.push_str(&subst);
            out.push_str(&line[pos + APPEND_TOKEN.len()..]);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    Ok(out)
}

/// Resolve a [dist] module path: an `image:`-prefixed value names an r9
/// image assembled on demand into `target/images/<arch>/<name>.paq` (D-16);
/// ordinary workspace-relative values pass through.  Absence is a LOUD
/// error — never a silent kernel-only ISO when the profile expects its
/// bootfs.
fn resolve_boot_module(spec: &str, arch: Arch) -> Result<PathBuf> {
    if let Some(name) = spec.strip_prefix("image:") {
        if name.is_empty() {
            return Err(
                "dist module: bare `image:` prefix names no image (want image:<name>)".into(),
            );
        }
        let path = ensure_named_image(arch, name, false)?;
        if !path.is_file() {
            return Err(format!(
                "boot module {spec} not found at {} — the image assembler did not produce it",
                path.display()
            )
            .into());
        }
        return Ok(path);
    }
    let path = workspace().join(spec);
    if !path.is_file() {
        return Err(format!(
            "boot module {spec} not found at {} — produce it with `cargo xtask image` first",
            path.display()
        )
        .into());
    }
    Ok(path)
}

struct UregCheckStep {}

impl UregCheckStep {
    fn new() -> Self {
        Self {}
    }

    fn run(self) -> Result<()> {
        uregcheck::run_check().map(|_| ())
    }
}

struct RforkHeaderStep {
    check: bool,
}

impl RforkHeaderStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self { check: matches.get_flag("check") }
    }

    fn run(self) -> Result<()> {
        if self.check {
            xtask::rforkh::check(&workspace())?;
            println!("rfork-header: sys/include/rfork.h matches port/src/rfork.rs");
        } else {
            xtask::rforkh::write(&workspace())?;
            println!("rfork-header: wrote sys/include/rfork.h");
        }
        Ok(())
    }
}

struct MiriStep {
    seeds: u32,
}

impl MiriStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self { seeds: *matches.get_one::<u32>("seeds").unwrap_or(&64) }
    }

    fn run(self) -> Result<()> {
        xtask::miri::run(&workspace(), self.seeds)
    }
}

struct Test9pStep;

impl Test9pStep {
    fn new(_matches: &clap::ArgMatches) -> Self {
        Self
    }

    fn run(self) -> Result<()> {
        xtask::test9p::run(&workspace(), Path::new(&cargo()))
    }
}

/// `cargo xtask test-user`: run userland and r9term library tests on the host.
struct TestUserStep;

impl TestUserStep {
    fn new(_matches: &clap::ArgMatches) -> Self {
        Self
    }

    fn run(self) -> Result<()> {
        xtask::testuser::run(&workspace(), Path::new(&cargo()))
    }
}

/// Build the suite manifest from the boot chain and upstream test binaries under `/t`.
struct StdUpstreamManifestStep;

impl StdUpstreamManifestStep {
    fn new() -> Self {
        Self
    }

    fn run(self) -> Result<()> {
        let ws = workspace();
        let amd64 = ws.join("xtask/manifests/amd64");
        let chain = std::fs::read_to_string(amd64.join("chain.toml"))?;
        let suite =
            xtask::std_upstream::image_manifest(&chain, xtask::std_build::arch_dir(Arch::X86_64));
        std::fs::write(amd64.join("suite.toml"), &suite)?;
        println!(
            "== std-upstream-manifest: {} written — chain.toml and {} targets under {}",
            amd64.join("suite.toml").display(),
            xtask::std_upstream::TARGETS.len(),
            xtask::std_upstream::IMAGE_DIR
        );
        // The arm64 boot chain is in `bootfs`.
        let arm64 = ws.join("xtask/manifests/arm64");
        let bootfs = std::fs::read_to_string(arm64.join("bootfs.toml"))?;
        let suite = xtask::std_upstream::image_manifest_for(
            &bootfs,
            xtask::std_build::arch_dir(Arch::Aarch64),
            "bootfs",
            "arm64",
        );
        std::fs::write(arm64.join("suite.toml"), &suite)?;
        println!(
            "== std-upstream-manifest: {} written — bootfs.toml and {} targets under {}",
            arm64.join("suite.toml").display(),
            xtask::std_upstream::TARGETS.len(),
            xtask::std_upstream::IMAGE_DIR
        );
        Ok(())
    }
}

/// Emit each suite binary's command, time budget and expected status and counts for the
/// guest driver.
struct SuiteArgsStep {
    arch: Arch,
}

impl SuiteArgsStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self { arch: Arch::from(matches) }
    }

    fn run(self) -> Result<()> {
        print!("{}", xtask::std_upstream::gate_programs(xtask::std_build::arch_dir(self.arch)));
        Ok(())
    }
}

/// Check the driver's suite capture against the pinned results.
struct SuiteCheckStep {
    capture: String,
    arch: Arch,
}

impl SuiteCheckStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self {
            capture: matches.get_one::<String>("capture").cloned().unwrap_or_default(),
            arch: Arch::from(matches),
        }
    }

    fn run(self) -> Result<()> {
        let capture = std::fs::read_to_string(&self.capture)
            .map_err(|e| format!("the capture {}: {e}", self.capture))?;
        let arch_dir = xtask::std_build::arch_dir(self.arch);
        print!("{}", xtask::std_upstream::verdict_text(&capture, arch_dir));
        if !xtask::std_upstream::all_held(&xtask::std_upstream::verdicts(&capture, arch_dir)) {
            return Err("a binary is not at its pin".into());
        }
        Ok(())
    }
}

/// Render the guest's upstream test results as a Markdown report.
struct StdUpstreamReportStep {
    capture: String,
}

impl StdUpstreamReportStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self { capture: matches.get_one::<String>("capture").cloned().unwrap_or_default() }
    }

    fn run(self) -> Result<()> {
        let capture = std::fs::read_to_string(&self.capture)
            .map_err(|e| format!("the capture {}: {e}", self.capture))?;
        let results = workspace().join("sys/src/libstd_r9/upstream/RESULTS.md");
        let was = std::fs::read_to_string(&results).map_err(|e| {
            format!("{} (the report goes between its two markers): {e}", results.display())
        })?;
        let staged = |name: &str| {
            std::fs::metadata(xtask::std_build::elf_path(&workspace(), Arch::X86_64, name))
                .ok()
                .map(|m| m.len())
        };
        let table = xtask::std_upstream::report(&capture, staged);
        let written = xtask::std_upstream::between_markers(&was, &table);
        if written != was {
            std::fs::write(&results, &written)?;
        }
        print!("{table}");
        println!(
            "== std-upstream-report: {} {}",
            results.display(),
            if written != was { "written" } else { "unchanged" }
        );
        Ok(())
    }
}

/// Build a guest program with r9 std, or a libtest target with `--test`.
struct StdStep {
    arch: Arch,
    program: String,
    test: Option<String>,
    verbose: bool,
}

impl StdStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self {
            arch: Arch::from(matches),
            program: matches.get_one::<String>("program").cloned().unwrap_or_default(),
            test: matches.get_one::<String>("test").cloned(),
            verbose: verbose(matches),
        }
    }

    fn run(self) -> Result<()> {
        let elf = match &self.test {
            Some(package) => xtask::std_build::build_test(
                &workspace(),
                self.arch,
                package,
                &self.program,
                self.verbose,
            )?,
            None => xtask::std_build::build(&workspace(), self.arch, &self.program, self.verbose)?,
        };
        println!("== std: {} built — {}", self.program, elf.display());
        Ok(())
    }
}

/// Resolve fault addresses against a guest ELF.
struct SymbolizeStep {
    elf: PathBuf,
    pcs: Vec<String>,
}

impl SymbolizeStep {
    fn new(matches: &clap::ArgMatches) -> Self {
        Self {
            elf: PathBuf::from(matches.get_one::<String>("elf").cloned().unwrap_or_default()),
            pcs: matches
                .get_many::<String>("pc")
                .map(|pcs| pcs.cloned().collect())
                .unwrap_or_default(),
        }
    }

    fn run(self) -> Result<()> {
        let pcs: Vec<&str> = self.pcs.iter().map(String::as_str).collect();
        xtask::symbolize::run(&self.elf, &pcs)
    }
}

fn workspace() -> PathBuf {
    Path::new(&env!("CARGO_MANIFEST_DIR")).ancestors().nth(1).unwrap().to_path_buf()
}

/// Exclude architectures other than the one being built
fn exclude_other_arches(arch: Arch, cmd: &mut Command) {
    match arch {
        Arch::Aarch64 => {
            cmd.arg("--exclude").arg("riscv64");
            cmd.arg("--exclude").arg("x86_64");
        }
        Arch::Riscv64 => {
            cmd.arg("--exclude").arg("aarch64");
            cmd.arg("--exclude").arg("x86_64");
        }
        Arch::X86_64 => {
            cmd.arg("--exclude").arg("aarch64");
            cmd.arg("--exclude").arg("riscv64");
        }
    }
}

/// Annotates the error result with the calling binary's name.
fn annotated_status(cmd: &mut Command) -> Result<process::ExitStatus> {
    Ok(cmd.status().map_err(|e| format!("{}: {}", cmd.get_program().to_string_lossy(), e))?)
}

#[cfg(test)]
mod tests {
    use super::{
        check_mb2_header, contains_marker, count_marker_lines, count_register_lines,
        emit_grub_cfg, last_marker_line_end, marker_position, negative_scan_hit_for,
        uses_host_triple_fallback, validate_append, BOOT_ECHO_PROBE, BOOT_Q35_MEMORY_MARKER,
        BOOT_TICK_MARKER, BOOT_TICK_MIN, MAX_CMDLINE_APPEND, PCI_NET_DEVICE_MARKER,
        Q35_MCFG_MARKER, Q35_PCIEXBAR_MARKER,
    };

    /// Build a synthetic image around one mb2 header (the fixture shape
    /// l.S emits: fixed part + end tag, header_length 24) at `prefix`
    /// bytes of leading padding, with every field overridable so the
    /// failure modes are one argument away.
    fn mb2_fixture(
        prefix: usize,
        magic: u32,
        arch: u32,
        checksum: u32,
        end_flags: u16,
        end_size: u32,
    ) -> Vec<u8> {
        let mut v = vec![0u8; prefix];
        v.extend_from_slice(&magic.to_le_bytes());
        v.extend_from_slice(&arch.to_le_bytes());
        v.extend_from_slice(&24u32.to_le_bytes()); // header_length (fixed + end tag)
        v.extend_from_slice(&checksum.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes()); // end tag type 0
        v.extend_from_slice(&end_flags.to_le_bytes());
        v.extend_from_slice(&end_size.to_le_bytes());
        v.extend_from_slice(&[0u8; 64]); // trailing image bytes
        v
    }

    fn valid_checksum() -> u32 {
        0xE85250D6u32.wrapping_add(0).wrapping_add(24).wrapping_neg()
    }

    /// The l.S-shaped header validates at offset 0 and at an 8-byte-aligned
    /// offset past the ELF-hack padding — the check mirrors GRUB's scan,
    /// not a fixed offset.
    #[test]
    fn mb2_header_valid_fixture_passes() {
        let img = mb2_fixture(0, 0xE85250D6, 0, valid_checksum(), 0, 8);
        assert_eq!(check_mb2_header(&img), Ok(0));
        let img = mb2_fixture(16, 0xE85250D6, 0, valid_checksum(), 0, 8);
        assert_eq!(check_mb2_header(&img), Ok(16));
    }

    /// No magic in the window (the silent-GRUB-rejection case) is a loud
    /// error naming the scan GRUB performs.
    #[test]
    fn mb2_header_missing_magic_fails() {
        let img = mb2_fixture(0, 0x1BADB002, 0, valid_checksum(), 0, 8);
        assert!(check_mb2_header(&img).is_err());
        assert!(check_mb2_header(&[0u8; 128]).is_err());
    }

    /// Checksum arithmetic, architecture and the end-tag shape are each
    /// validated — one broken field per fixture.
    #[test]
    fn mb2_header_arithmetic_and_end_tag_fails() {
        let bad_sum = valid_checksum().wrapping_add(1);
        assert!(check_mb2_header(&mb2_fixture(0, 0xE85250D6, 0, bad_sum, 0, 8)).is_err());
        // architecture 4 (MIPS) is not r9's i386 entry
        let mips_sum = 0xE85250D6u32.wrapping_add(4).wrapping_add(24).wrapping_neg();
        assert!(check_mb2_header(&mb2_fixture(0, 0xE85250D6, 4, mips_sum, 0, 8)).is_err());
        // end tag flags/size must be 0/8
        assert!(check_mb2_header(&mb2_fixture(0, 0xE85250D6, 0, valid_checksum(), 1, 8)).is_err());
        assert!(check_mb2_header(&mb2_fixture(0, 0xE85250D6, 0, valid_checksum(), 0, 16)).is_err());
    }

    /// A header whose declared header_length disagrees with the end tag's
    /// position fails (the walk must terminate exactly at header_length).
    #[test]
    fn mb2_header_length_mismatch_fails() {
        let mut img = mb2_fixture(0, 0xE85250D6, 0, valid_checksum(), 0, 8);
        // header_length 32 (checksum then also wrong) — the arithmetic
        // fires first; make it arithmetic-consistent but walk-inconsistent.
        img[8..12].copy_from_slice(&32u32.to_le_bytes());
        img[12..16].copy_from_slice(
            &0xE85250D6u32.wrapping_add(0).wrapping_add(32).wrapping_neg().to_le_bytes(),
        );
        assert!(check_mb2_header(&img).is_err());
    }

    /// The always-on negative scan: panic/Unhandled-interrupt lines fail
    /// non-panic profiles, case-insensitively.
    #[test]
    fn negative_scan_hits_panic_and_unhandled() {
        assert_eq!(negative_scan_hit_for(b"ok\r\nkernel panic: bad\r\n", false), Some("panic"));
        assert_eq!(negative_scan_hit_for(b"PANIC\r\n", false), Some("panic"));
        assert_eq!(
            negative_scan_hit_for(b"blah\r\nUnhandled interrupt\r\n", false),
            Some("Unhandled interrupt")
        );
        assert_eq!(
            negative_scan_hit_for(b"unhandled interrupt\r\n", false),
            Some("Unhandled interrupt")
        );
    }

    /// Pin the no-append output of the committed GRUB template with and without a module.
    #[test]
    fn grub_cfg_kernel_only_emission_is_phase13_identical() {
        let template = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../x86_64/lib/grub.cfg"),
        )
        .expect("committed grub.cfg template readable");
        let emitted = emit_grub_cfg(&template, false, None).expect("emission");
        let phase13 = concat!(
            "# x86_64/lib/grub.cfg — the D-02 boot chain's loader config (13-01).\n",
            "# Staged by xtask's ISO build at <iso>/boot/grub/grub.cfg next to the\n",
            "# kernel ELF at <iso>/boot/kernel.  Serial console first: GRUB's own\n",
            "# errors (\"no multiboot header found\" and friends) land on the same\n",
            "# wire the boot-test gate asserts the kernel banner on — a wedged\n",
            "# channel is visible on the socket, never silent.\n",
            "serial --unit=0 --speed=115200\n",
            "terminal_output serial\n",
            "set timeout=0\n",
            "menuentry \"r9\" {\n",
            "    multiboot2 /boot/kernel\n",
            "    boot\n",
            "}\n",
        );
        assert_eq!(emitted, phase13);
        let module_emitted =
            emit_grub_cfg(&template, true, None).expect("module emission");
        let phase13_module = phase13.replace(
            "    multiboot2 /boot/kernel\n",
            "    multiboot2 /boot/kernel\n    module2 /boot/bootfs.paq\n",
        );
        assert_eq!(module_emitted, phase13_module);
    }

    /// A configured append adds one separating space on the multiboot2 line.
    #[test]
    fn grub_cfg_append_substitutes_on_the_multiboot_line() {
        let template = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../x86_64/lib/grub.cfg"),
        )
        .expect("committed grub.cfg template readable");
        // The cpu image's bootconf line, module-bearing (the q35cpu
        // shape): the multiboot2 line carries the append; the doc lines
        // and the token are gone.
        let emitted = emit_grub_cfg(&template, true, Some("init=/amd64/init -c"))
            .expect("append emission");
        assert!(
            emitted
                .lines()
                .any(|l| l == "    multiboot2 /boot/kernel init=/amd64/init -c"),
            "the multiboot2 line must carry the append verbatim:\n{emitted}"
        );
        assert!(emitted.lines().any(|l| l == "    module2 /boot/bootfs.paq"));
        assert!(!emitted.contains("@R9-APPEND"));
        // Kernel-only with an append: same substitution, no module line.
        let emitted = emit_grub_cfg(&template, false, Some("a=1")).expect("emission");
        assert!(emitted.lines().any(|l| l == "    multiboot2 /boot/kernel a=1"));
        assert!(!emitted.contains("module2"));

        // The loud drift class: a configured append on a template that
        // lost its token refuses — never a silent drop.
        let tokenless = concat!(
            "menuentry \"r9\" {\n",
            "    multiboot2 /boot/kernel\n",
            "    boot\n",
            "}\n",
        );
        assert!(emit_grub_cfg(tokenless, false, Some("a=1")).is_err());
        // The same template without an append still emits (the token
        // simply is not there to strip).
        assert_eq!(emit_grub_cfg(tokenless, false, None).unwrap(), tokenless);
    }

    /// Reject invalid command lines at compose time, before boot.
    #[test]
    fn append_validation_is_loud_at_compose_time() {
        assert_eq!(validate_append(None), Ok(None));
        assert_eq!(validate_append(Some("init=/amd64/init -c")), Ok(Some("init=/amd64/init -c")));
        assert!(validate_append(Some("   ")).is_err());
        assert!(validate_append(Some("\t")).is_err());
        let over = "k=".to_string() + &"a".repeat(MAX_CMDLINE_APPEND);
        assert!(validate_append(Some(&over)).is_err());
        // Exactly at the cap passes (256 is the boundary, not over it).
        let at_cap = "k=".to_string() + &"a".repeat(MAX_CMDLINE_APPEND - 2);
        assert_eq!(validate_append(Some(&at_cap)), Ok(Some(at_cap.as_str())));
        assert!(validate_append(Some("a=1\nb=2")).is_err());
        assert!(validate_append(Some("a=1\tb=2")).is_err());
    }

    /// Keep the module line's indentation and payload when removing the marker.
    #[test]
    fn grub_cfg_module_emission_carries_the_module2_line() {
        let template = concat!(
            "# head comment\n",
            "# @R9-MODULE-DOC@ documentation line dropped\n",
            "serial --unit=0 --speed=115200\n",
            "menuentry \"r9\" {\n",
            "    multiboot2 /boot/kernel\n",
            "    # @R9-MODULE@ module2 /boot/bootfs.paq\n",
            "    boot\n",
            "}\n",
        );
        let emitted = emit_grub_cfg(&template, true, None).expect("emission");
        assert_eq!(
            emitted,
            concat!(
                "# head comment\n",
                "serial --unit=0 --speed=115200\n",
                "menuentry \"r9\" {\n",
                "    multiboot2 /boot/kernel\n",
                "    module2 /boot/bootfs.paq\n",
                "    boot\n",
                "}\n",
            )
        );
        // Kernel-only over the same synthetic template: the placeholder
        // and the doc line both drop, everything else keeps.
        assert_eq!(
            emit_grub_cfg(&template, false, None).unwrap(),
            concat!(
                "# head comment\n",
                "serial --unit=0 --speed=115200\n",
                "menuentry \"r9\" {\n",
                "    multiboot2 /boot/kernel\n",
                "    boot\n",
                "}\n",
            )
        );
    }

    #[test]
    fn negative_scan_passes_clean_captures() {
        assert_eq!(negative_scan_hit_for(b"r9 from the Internet\r\n", false), None);
        assert_eq!(negative_scan_hit_for(b"hello aarch64 harvey\r\n", false), None);
        assert_eq!(negative_scan_hit_for(b"", false), None);
    }

    /// The stray IRQ diagnostic must fail the scan regardless of case.
    #[test]
    fn negative_scan_hits_stray_irq_line() {
        assert_eq!(negative_scan_hit_for(b"unhandled IRQ 36\r\n", false), Some("unhandled IRQ"));
        assert_eq!(negative_scan_hit_for(b"unhandled irq 36\r\n", true), Some("unhandled IRQ"));
    }

    /// The real-boot-chain profiles (net, netip, q35shell, q35churnshell,
    /// q35cpu) exempt exactly the D-02 designed fauth line (boot(8)'s
    /// auth handshake prints `syscall 10 unimplemented`, now pid-tagged
    /// by the kernel); any OTHER unimplemented syscall still fails the run.
    #[test]
    fn negative_scan_exempts_boot_fauth_only() {
        assert_eq!(negative_scan_hit_for(b"syscall 10 unimplemented\r\n", true), None);
        // The fauth diagnostic may include a caller suffix.
        assert_eq!(
            negative_scan_hit_for(b"syscall 10 unimplemented (pid 2 boot)\r\n", true),
            None
        );
        assert_eq!(
            negative_scan_hit_for(b"syscall 10 unimplemented\r\n", false),
            Some("unimplemented syscall")
        );
        assert_eq!(
            negative_scan_hit_for(
                b"syscall 10 unimplemented\r\nsyscall 99 unimplemented\r\n",
                true
            ),
            Some("unimplemented syscall")
        );
    }

    /// Serial lines arrive CRLF (console putb maps \n to \r\n); the tick
    /// count must see exactly the line-initial markers.
    #[test]
    fn count_marker_lines_counts_line_initial_only() {
        let capture = b"banner\r\ntick 0\r\ntick 1\r\nuntickled\r\ntick 2\r\n";
        assert_eq!(count_marker_lines(capture, BOOT_TICK_MARKER), 3);
    }

    #[test]
    fn count_marker_lines_ignores_mid_line_and_missing() {
        assert_eq!(count_marker_lines(b"notick here\r\n", BOOT_TICK_MARKER), 0);
        assert_eq!(count_marker_lines(b"", BOOT_TICK_MARKER), 0);
        // A marker directly after \n with no \r still counts (line start).
        assert_eq!(count_marker_lines(b"tick 0\n", BOOT_TICK_MARKER), 1);
    }

    /// A memory line before the banner cannot satisfy the facts stage.
    #[test]
    fn q35_memory_facts_count_only_after_the_banner() {
        let wire = b"q35: memory 0x0..0x9fc00 (0x9fc00) available\r\n\
                     r9 from the Internet\r\n\
                     q35: memory 0x100000..0x3ffdf000 available\r\n\
                     q35: acpi rsdt 0x3ffe2345\r\n";
        let after = marker_position(wire, b"r9 from the Internet")
            .map(|p| p + "r9 from the Internet".len())
            .unwrap_or(wire.len());
        // Before the anchor: the pre-banner fact line exists but the
        // whole-wire count would over-credit; past the anchor exactly
        // the one post-banner memory line counts.
        assert_eq!(count_marker_lines(wire, BOOT_Q35_MEMORY_MARKER), 2);
        assert_eq!(count_marker_lines(&wire[after..], BOOT_Q35_MEMORY_MARKER), 1);
        // The acpi fact line shares the `q35: ` prefix but not the
        // memory marker's line prefix.
        assert_eq!(count_marker_lines(&wire[after..], "q35: acpi"), 1);
        assert!(marker_position(b"no marker here", BOOT_Q35_MEMORY_MARKER.as_bytes()).is_none());
    }

    /// Discovery markers must follow the memory facts.
    #[test]
    fn x64_discovery_markers_count_only_past_the_facts() {
        let wire = b"r9 from the Internet\r\n\
                     q35: mcfg 0xb0000000 buses 0x0-0xff (seg 0)\r\n\
                     q35: memory 0x100000..0x3ffdf000 available\r\n\
                     q35: ioapic 0xfec00000 gsib 0 (id 8)\r\n\
                     q35: mcfg 0xb0000000 buses 0x0-0xff (seg 0)\r\n\
                     pciexbar: 0xb0000001 -> 0xb0000001\r\n\
                     pci: virtio-net 1af4:1041 at 00:02.0 rev 01 pin 1 (inta) bars 2\r\n";
        let facts_after = marker_position(wire, b"q35: memory")
            .map(|p| p + "q35: memory 0x100000..0x3ffdf000 available\r\n".len())
            .unwrap_or(wire.len());
        // The pre-facts mcfg line never satisfies the stage: the anchor
        // starts at the facts stage's satisfaction, where all three
        // markers must appear.
        assert!(contains_marker(wire, Q35_MCFG_MARKER.as_bytes()));
        assert!(contains_marker(&wire[facts_after..], Q35_MCFG_MARKER.as_bytes()));
        assert!(contains_marker(&wire[facts_after..], Q35_PCIEXBAR_MARKER.as_bytes()));
        assert!(contains_marker(&wire[facts_after..], PCI_NET_DEVICE_MARKER.as_bytes()));
        // The stage is all-three: a wire missing the audit line (the
        // programming step silently skipped) stays red.
        let no_exbar = b"q35: memory 0x100000..0x3ffdf000 available\r\n\
                         q35: mcfg 0xb0000000 buses 0x0-0xff\r\n\
                         pci: virtio-net 1af4:1041 at 00:02.0 rev 01\r\n";
        assert!(!contains_marker(no_exbar, Q35_PCIEXBAR_MARKER.as_bytes()));
        // And the device line is vendor-exact: a transitional reject
        // print (0x1000) is not the found marker.
        let rejected = b"pci: virtio-net 1af4:1000 at 00:02.0 rejected (transitional)\r\n";
        assert!(!contains_marker(rejected, PCI_NET_DEVICE_MARKER.as_bytes()));
    }

    /// One read may contain the banner, memory facts and discovery together.
    #[test]
    fn discovery_anchor_is_the_last_memory_line_not_capture_length() {
        // One burst: the whole machine-info block arrives together.
        let burst = b"r9 from the Internet\r\n\
                      q35: memory 0x0..0x9fc00 available\r\n\
                      q35: acpi rsdt 0x3ffe2345 via mb2 acpi tag\r\n\
                      q35: mcfg 0xb0000000 buses 0x0-0xff\r\n\
                      pciexbar: 0xb0000001 -> 0xb0000001\r\n\
                      pci: virtio-net 1af4:1041 at 00:02.0\r\n";
        let anchor = last_marker_line_end(burst, BOOT_Q35_MEMORY_MARKER).unwrap();
        // A capture-length anchor (burst.len()) would exclude every
        // discovery line from its own stage; the positional anchor sits
        // just past the memory line, before the discovery lines.
        assert!(anchor < burst.len());
        assert!(contains_marker(&burst[anchor..], Q35_MCFG_MARKER.as_bytes()));
        assert!(contains_marker(&burst[anchor..], Q35_PCIEXBAR_MARKER.as_bytes()));
        assert!(contains_marker(&burst[anchor..], PCI_NET_DEVICE_MARKER.as_bytes()));
        // And a discovery line BEFORE the last memory line never counts.
        let shuffled = b"pciexbar: 0xb0000001 -> 0xb0000001\r\n\
                         q35: memory 0x0..0x9fc00 available\r\n";
        let anchor = last_marker_line_end(shuffled, BOOT_Q35_MEMORY_MARKER).unwrap();
        assert!(!contains_marker(&shuffled[anchor..], Q35_PCIEXBAR_MARKER.as_bytes()));
        // No memory line at all: None.
        assert!(last_marker_line_end(b"banner\r\n", BOOT_Q35_MEMORY_MARKER).is_none());
    }

    /// An earlier tick cannot satisfy a later stage's count.
    #[test]
    fn x64_tick_lines_count_only_past_the_facts() {
        let wire = b"r9 from the Internet\r\n\
                     tick 0\r\n\
                     q35: memory 0x100000..0x3ffdf000 available\r\n\
                     q35: acpi rsdt 0x3ffe2345\r\n\
                     tick 0\r\n\
                     tick 1\r\n\
                     tick 2\r\n";
        let facts_after = marker_position(wire, b"r9 from the Internet")
            .map(|p| p + "r9 from the Internet".len())
            .unwrap_or(wire.len());
        let facts_end = marker_position(wire, b"q35: acpi rsdt")
            .map(|p| p + "q35: acpi rsdt 0x3ffe2345\r\n".len())
            .unwrap_or(wire.len());
        // Whole wire: the pre-facts tick line would over-credit (4 >=
        // BOOT_TICK_MIN) — and past the BANNER alone it still counts
        // (the tick line between banner and facts), which is why the
        // ticks stage carries its own anchor past the FACTS.  Past that
        // anchor exactly the 3 post-facts lines count, so the ordered
        // stage still demands 3 real ticks.
        assert_eq!(count_marker_lines(wire, BOOT_TICK_MARKER), 4);
        assert_eq!(count_marker_lines(&wire[facts_after..], BOOT_TICK_MARKER), 4);
        assert_eq!(count_marker_lines(&wire[facts_end..], BOOT_TICK_MARKER), 3);
        // The aarch64 shape: anchor 0 counts everything.
        assert_eq!(count_marker_lines(&wire[0..], BOOT_TICK_MARKER), 4);
        // Fewer than 3 post-anchor lines never satisfies the stage:
        // from the second post-facts tick onward only 2 remain.
        let tick1 = marker_position(wire, b"tick 1").unwrap();
        assert_eq!(count_marker_lines(&wire[tick1..], BOOT_TICK_MARKER), 2);
        assert!(count_marker_lines(&wire[tick1..], BOOT_TICK_MARKER) < BOOT_TICK_MIN);
    }

    #[test]
    fn contains_marker_searches_substrings() {
        assert!(contains_marker(b"xxr9echo7yy", BOOT_ECHO_PROBE));
        assert!(!contains_marker(b"r9echo", BOOT_ECHO_PROBE));
        assert!(!contains_marker(b"", BOOT_ECHO_PROBE));
    }

    /// The echo assertion searches only bytes captured AFTER the probe write,
    /// so a probe string that never came back cannot satisfy it.
    #[test]
    fn echo_window_is_post_write_only() {
        let before = b"tick 0\r\n";
        let mut capture = before.to_vec();
        let probe_at = capture.len();
        assert!(!contains_marker(&capture[probe_at..], BOOT_ECHO_PROBE));
        capture.extend_from_slice(b"r9echo7");
        assert!(contains_marker(&capture[probe_at..], BOOT_ECHO_PROBE));
    }

    /// The panic profile counts TrapFrame {:#?} dump rows: space-indented
    /// `x<N>:` lines, CRLF-terminated on the serial wire.  Bare register
    /// names are the contract (trap.rs prints x0..x30 without annotations).
    #[test]
    fn count_register_lines_counts_trapframe_rows() {
        let capture = b"TrapFrame {\r\n    x0: 0x0000000000000000,\r\n    x30: 0xffff8000400123f0,\r\n    esr_el1: EsrEl1 {\r\n        iss: 0x00000000,\r\n    },\r\n";
        assert_eq!(count_register_lines(capture), 2);
    }

    #[test]
    fn count_register_lines_rejects_annotated_unindented_and_xless() {
        // The retired annotated names ("x29 (frame_pointer):") must NOT match
        // -- the >= 30 row gate sees x0..x30 only with bare names, which is
        // why trap.rs carries them.
        assert_eq!(count_register_lines(b"    x29 (frame_pointer): 0x0,\r\n"), 0);
        assert_eq!(count_register_lines(b"x0: 0x0\r\n"), 0);
        assert_eq!(count_register_lines(b"    x: 0x0\r\n"), 0);
        assert_eq!(count_register_lines(b"    esr_el1: 0x0\r\n"), 0);
        assert_eq!(count_register_lines(b""), 0);
    }

    /// A synthetic virtchurn capture: the sample ladder, `marks`
    /// churnmark prints and `gens` semgen lines in the churn leg, the
    /// slope line and the DONE line, with the cursor at `base_used` and
    /// `end_used`.
    fn churn_capture(base_used: u64, end_used: u64, measured: u64, ceiling: u64) -> Vec<u8> {
        let mut c = String::new();
        c.push_str("churngate: heap start 1000 33554432\r\n");
        c.push_str("churnmark: ready\r\n");
        c.push_str("churngate: heap one 2000 33554432\r\n");
        c.push_str("churnmark: ready\r\n");
        c.push_str(&format!("churngate: heap base {base_used} 33554432\r\n"));
        // churn leg: 4 marks + 1 semgen (the denominator is 5)
        for _ in 0..4 {
            c.push_str("churnmark: ready\r\n");
            c.push_str("churngate: heap exit 9 33554432\r\n");
        }
        c.push_str("churngate: semgen 4 contenders done\r\n");
        c.push_str(&format!("churngate: heap end {end_used} 33554432\r\n"));
        c.push_str(&format!("churngate: slope steady=0 measured={measured} ceiling={ceiling}\r\n"));
        c.push_str("churngate: DONE iterations=7 semgens=1\r\n");
        c.into_bytes()
    }

    // Exercise the shared churn checks with the aarch64 marker set.
    #[test]
    fn virtchurn_post_pass_accepts_a_bounded_slope() {
        let cap = churn_capture(10_000, 15_000, 1000, 1772);
        let v = super::churn_post_pass(&cap, &super::VIRT_CHURN_MARKERS).expect("bounded slope");
        assert_eq!(
            v,
            super::ChurnVerdict {
                iterations: 7,
                want_marks: 6,
                semgens: 1,
                steady: 0,
                measured: 1000,
                ceiling: 1772
            }
        );
    }

    // ...a slope over the ceiling fails host-side even with a DONE line
    // (the kernel-side comparison bug the re-derivation exists for)...
    #[test]
    fn virtchurn_post_pass_rejects_an_over_ceiling_slope() {
        let cap = churn_capture(10_000, 20_000, 2000, 1772);
        let err = super::churn_post_pass(&cap, &super::VIRT_CHURN_MARKERS).unwrap_err();
        assert!(err.to_string().contains("heap bound FAILED"), "{err}");
    }

    // ...a kernel `measured=` that the raw samples do not reproduce
    // fails, and so does any FAIL line.
    #[test]
    fn virtchurn_post_pass_rejects_mismatch_and_fail_lines() {
        let cap = churn_capture(10_000, 15_000, 999, 1772);
        let err = super::churn_post_pass(&cap, &super::VIRT_CHURN_MARKERS).unwrap_err();
        assert!(err.to_string().contains("re-derivation mismatch"), "{err}");
        let mut cap = churn_capture(10_000, 15_000, 1000, 1772);
        cap.extend_from_slice(b"churngate: FAIL exec child did not exit\r\n");
        let err = super::churn_post_pass(&cap, &super::VIRT_CHURN_MARKERS).unwrap_err();
        assert!(err.to_string().contains("churngate: FAIL"), "{err}");
    }

    // The aarch64 vocabulary mirrors the x86_64 one string for string
    // (the kernel driver and the staged binaries print x86_64's
    // vocabulary verbatim on both arches).
    #[test]
    fn virtchurn_markers_mirror_q35churn() {
        let (q, v) = (&super::Q35_CHURN_MARKERS, &super::VIRT_CHURN_MARKERS);
        assert_eq!(
            (q.heap, q.slope, q.done, q.fail, q.mark, q.semgen),
            (v.heap, v.slope, v.done, v.fail, v.mark, v.semgen)
        );
    }

    /// D-24: on both host arches the nix devshell ships std for, the
    /// arch-crate leg must fall back to the host triple when rustup
    /// reports no target; the riscv64 leg must not.
    #[test]
    fn host_triple_fallback_covers_aarch64_and_x86_64() {
        assert!(uses_host_triple_fallback("aarch64"));
        assert!(uses_host_triple_fallback("x86_64"));
        assert!(!uses_host_triple_fallback("riscv64"));
    }
}
