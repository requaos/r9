//! Canonical `r9pkgs` catalog, mirrored 1:1 by `nix/pkgs/r9pkgs.nix`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::error::SourceSpan;
use crate::value::{AnnotatedValue, NixValue};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageRecord {
    pub name: &'static str,
    pub binary_crate: Option<&'static str>,
    pub allowed_layers: &'static [&'static str],
    pub bins: &'static [&'static str],
    pub sysroot_files: &'static [&'static str],
}

const INITRD_LAYERS: &[&str] = &["initrd", "system"];
const SYSTEM_LAYERS: &[&str] = &["system"];
const SOURCE_LAYERS: &[&str] = &["source"];

const GUI_ALIASES: &[&str] = &[
    "stats", "clock", "mclock", "colors", "winwatch", "faces", "lens", "page", "vt", "gview",
    "abaco", "png", "jpg", "gif", "bmp", "tga", "ico", "ppm", "topng", "toppm", "togif", "toico",
    "awd", "vncs", "vncv", "astro", "crop", "getmap", "graph", "kbmap", "map", "mug", "plot",
    "resample", "scat", "screenlock", "tweak", "v210", "yuv",
];

const GUI_BINS: &[&str] = &[
    "/<objtype>/bin/guitools",
    "/<objtype>/bin/stats",
    "/<objtype>/bin/clock",
    "/<objtype>/bin/mclock",
    "/<objtype>/bin/colors",
    "/<objtype>/bin/winwatch",
    "/<objtype>/bin/faces",
    "/<objtype>/bin/lens",
    "/<objtype>/bin/page",
    "/<objtype>/bin/vt",
    "/<objtype>/bin/gview",
    "/<objtype>/bin/abaco",
    "/<objtype>/bin/png",
    "/<objtype>/bin/jpg",
    "/<objtype>/bin/gif",
    "/<objtype>/bin/bmp",
    "/<objtype>/bin/tga",
    "/<objtype>/bin/ico",
    "/<objtype>/bin/ppm",
    "/<objtype>/bin/topng",
    "/<objtype>/bin/toppm",
    "/<objtype>/bin/togif",
    "/<objtype>/bin/toico",
    "/<objtype>/bin/awd",
    "/<objtype>/bin/vncs",
    "/<objtype>/bin/vncv",
    "/<objtype>/bin/astro",
    "/<objtype>/bin/crop",
    "/<objtype>/bin/getmap",
    "/<objtype>/bin/graph",
    "/<objtype>/bin/kbmap",
    "/<objtype>/bin/map",
    "/<objtype>/bin/mug",
    "/<objtype>/bin/plot",
    "/<objtype>/bin/resample",
    "/<objtype>/bin/scat",
    "/<objtype>/bin/screenlock",
    "/<objtype>/bin/tweak",
    "/<objtype>/bin/v210",
    "/<objtype>/bin/yuv",
];

const GAMES_ALIASES: &[&str] = &[
    "4s", "5s", "ana", "blabs", "catclock", "festoon", "jukebox", "jukefs", "juggle", "life",
    "mahjongg", "memo", "mp3dec", "mp3enc", "playlistfs", "sokoban", "sudoku", "xs",
];

const GAMES_BINS: &[&str] = &[
    "/<objtype>/bin/games/4s",
    "/<objtype>/bin/games/5s",
    "/<objtype>/bin/games/ana",
    "/<objtype>/bin/games/blabs",
    "/<objtype>/bin/games/catclock",
    "/<objtype>/bin/games/festoon",
    "/<objtype>/bin/games/jukebox",
    "/<objtype>/bin/games/jukefs",
    "/<objtype>/bin/games/juggle",
    "/<objtype>/bin/games/life",
    "/<objtype>/bin/games/mahjongg",
    "/<objtype>/bin/games/memo",
    "/<objtype>/bin/games/mp3dec",
    "/<objtype>/bin/games/mp3enc",
    "/<objtype>/bin/games/playlistfs",
    "/<objtype>/bin/games/sokoban",
    "/<objtype>/bin/games/sudoku",
    "/<objtype>/bin/games/xs",
];

const RUSTC_SYSROOT_FILES: &[&str] = &[
    "lib/rustlib/<triple>/lib/*.rlib",
    "lib/rustlib/<triple>/ld/<arch>-r9-user.ld",
    "lib/rustlib/<triple>/<triple>.json",
];

const APEX_SYSROOT_FILES: &[&str] = &[
    "sys/lib/apex/include",
    "sys/lib/apex/include/c++/v1",
    "sys/lib/apex/lib/libapex.a",
    "sys/lib/apex/lib/libc++.a",
    "sys/lib/apex/lib/libc++abi.a",
    "sys/lib/apex/lib/libclang_rt.builtins.a",
    "sys/lib/apex/ld/<arch>-r9-user.ld",
];

const fn pkg(
    name: &'static str,
    binary_crate: Option<&'static str>,
    allowed_layers: &'static [&'static str],
    bins: &'static [&'static str],
    sysroot_files: &'static [&'static str],
) -> PackageRecord {
    PackageRecord { name, binary_crate, allowed_layers, bins, sysroot_files }
}

macro_rules! sys_pkg {
    ($name:literal) => {
        pkg($name, Some($name), SYSTEM_LAYERS, &[concat!("/<objtype>/bin/", $name)], &[])
    };
}

macro_rules! initrd_pkg {
    ($name:literal) => {
        pkg($name, Some($name), INITRD_LAYERS, &[concat!("/<objtype>/bin/", $name)], &[])
    };
}

macro_rules! gui_pkg {
    ($name:literal) => {
        pkg($name, Some("guitools"), SYSTEM_LAYERS, &[concat!("/<objtype>/bin/", $name)], &[])
    };
}

macro_rules! game_pkg {
    ($name:literal) => {
        pkg($name, Some("games"), SYSTEM_LAYERS, &[concat!("/<objtype>/bin/games/", $name)], &[])
    };
}

macro_rules! src_pkg {
    ($name:literal) => {
        pkg($name, None, SOURCE_LAYERS, &[], &[])
    };
}

pub const CATALOG: &[PackageRecord] = &[
    initrd_pkg!("boot"),
    initrd_pkg!("fossilsrv"),
    initrd_pkg!("ventisrv"),
    initrd_pkg!("paqfs"),
    pkg(
        "factotum",
        Some("factotum"),
        INITRD_LAYERS,
        &["/<objtype>/bin/factotum", "/<objtype>/bin/session"],
        &[],
    ),
    pkg(
        "ipconfig",
        Some("nettools"),
        INITRD_LAYERS,
        &["/<objtype>/bin/ip/ipconfig", "/<objtype>/bin/ipconfig"],
        &[],
    ),
    initrd_pkg!("mount"),
    initrd_pkg!("bind"),
    initrd_pkg!("rc"),
    initrd_pkg!("cat"),
    initrd_pkg!("ramfs"),
    initrd_pkg!("inst"),
    pkg("init", Some("init"), SYSTEM_LAYERS, &["/<objtype>/init"], &[]),
    sys_pkg!("echo"),
    sys_pkg!("ls"),
    sys_pkg!("wc"),
    sys_pkg!("coreutils"),
    sys_pkg!("archivetools"),
    sys_pkg!("auxtools"),
    sys_pkg!("devtools"),
    sys_pkg!("doctools"),
    sys_pkg!("fstools"),
    sys_pkg!("nettools"),
    pkg(
        "cpusrv",
        Some("cpusrv"),
        SYSTEM_LAYERS,
        &["/<objtype>/bin/cpusrv", "/<objtype>/bin/cpu", "/<objtype>/bin/import"],
        &[],
    ),
    sys_pkg!("exportfs"),
    sys_pkg!("migd"),
    sys_pkg!("migctl"),
    sys_pkg!("r9-cc"),
    sys_pkg!("r9-rebuild"),
    sys_pkg!("beacon"),
    sys_pkg!("discover"),
    sys_pkg!("domctl"),
    sys_pkg!("enroll"),
    sys_pkg!("enrollsrv"),
    sys_pkg!("roadssrv"),
    sys_pkg!("crlsync"),
    sys_pkg!("upas"),
    sys_pkg!("upas-tools"),
    sys_pkg!("audiomux"),
    sys_pkg!("r9sl"),
    sys_pkg!("r9-infer"),
    pkg(
        "r9-git",
        Some("r9-git"),
        SYSTEM_LAYERS,
        &["/<objtype>/bin/r9-git", "/bin/git"],
        &[],
    ),
    pkg(
        "r9-starship",
        Some("r9-starship"),
        SYSTEM_LAYERS,
        &["/<objtype>/bin/r9-starship", "/bin/starship"],
        &[],
    ),
    sys_pkg!("gfx05"),
    sys_pkg!("rio"),
    sys_pkg!("acme"),
    pkg(
        "sam",
        Some("sam"),
        SYSTEM_LAYERS,
        &["/<objtype>/bin/sam", "/<objtype>/bin/aux/samterm"],
        &[],
    ),
    sys_pkg!("plumber"),
    sys_pkg!("plumb"),
    sys_pkg!("fbcons"),
    sys_pkg!("chat-rs"),
    pkg("games", Some("games"), SYSTEM_LAYERS, GAMES_BINS, &[]),
    sys_pkg!("bar"),
    sys_pkg!("paint"),
    sys_pkg!("netmgr"),
    sys_pkg!("vwhois"),
    sys_pkg!("webfs"),
    pkg("cpu", Some("cpusrv"), SYSTEM_LAYERS, &["/<objtype>/bin/cpu"], &[]),
    pkg("import", Some("cpusrv"), SYSTEM_LAYERS, &["/<objtype>/bin/import"], &[]),
    pkg("samterm", Some("sam"), SYSTEM_LAYERS, &["/<objtype>/bin/aux/samterm"], &[]),
    pkg(
        "rust-lld",
        Some("rust-lld"),
        SYSTEM_LAYERS,
        &["/<objtype>/bin/rust-lld"],
        &["lib/rustlib/<triple>/bin/rust-lld"],
    ),
    pkg(
        "rustc",
        Some("rustc"),
        SYSTEM_LAYERS,
        &["/<objtype>/bin/rustc"],
        RUSTC_SYSROOT_FILES,
    ),
    sys_pkg!("r9-build"),
    pkg("apex-sysroot", None, SYSTEM_LAYERS, &[], APEX_SYSROOT_FILES),
    sys_pkg!("clang"),
    pkg(
        "rustc-llvm",
        Some("rustc-llvm"),
        SYSTEM_LAYERS,
        &["/<objtype>/bin/rustc"],
        RUSTC_SYSROOT_FILES,
    ),
    sys_pkg!("cargo"),
    pkg("guitools", Some("guitools"), SYSTEM_LAYERS, GUI_BINS, &[]),
    gui_pkg!("stats"),
    gui_pkg!("clock"),
    gui_pkg!("mclock"),
    gui_pkg!("colors"),
    gui_pkg!("winwatch"),
    gui_pkg!("faces"),
    gui_pkg!("lens"),
    gui_pkg!("page"),
    gui_pkg!("vt"),
    gui_pkg!("gview"),
    gui_pkg!("abaco"),
    gui_pkg!("png"),
    gui_pkg!("jpg"),
    gui_pkg!("gif"),
    gui_pkg!("bmp"),
    gui_pkg!("tga"),
    gui_pkg!("ico"),
    gui_pkg!("ppm"),
    gui_pkg!("topng"),
    gui_pkg!("toppm"),
    gui_pkg!("togif"),
    gui_pkg!("toico"),
    gui_pkg!("awd"),
    gui_pkg!("vncs"),
    gui_pkg!("vncv"),
    gui_pkg!("astro"),
    gui_pkg!("crop"),
    gui_pkg!("getmap"),
    gui_pkg!("graph"),
    gui_pkg!("kbmap"),
    gui_pkg!("map"),
    gui_pkg!("mug"),
    gui_pkg!("plot"),
    gui_pkg!("resample"),
    gui_pkg!("scat"),
    gui_pkg!("screenlock"),
    gui_pkg!("tweak"),
    gui_pkg!("v210"),
    gui_pkg!("yuv"),
    game_pkg!("4s"),
    game_pkg!("5s"),
    game_pkg!("ana"),
    game_pkg!("blabs"),
    game_pkg!("catclock"),
    game_pkg!("festoon"),
    game_pkg!("jukebox"),
    game_pkg!("jukefs"),
    game_pkg!("juggle"),
    game_pkg!("life"),
    game_pkg!("mahjongg"),
    game_pkg!("memo"),
    game_pkg!("mp3dec"),
    game_pkg!("mp3enc"),
    game_pkg!("playlistfs"),
    game_pkg!("sokoban"),
    game_pkg!("sudoku"),
    game_pkg!("xs"),
    src_pkg!("r9-src"),
    src_pkg!("libstd-r9-src"),
    src_pkg!("r9-man"),
    src_pkg!("r9-fonts"),
    src_pkg!("r9-nerd-fonts"),
    src_pkg!("r9-wallpapers"),
];

pub const INITRD_PROFILE_BASE: &[&str] =
    &["boot", "fossilsrv", "paqfs", "mount", "bind", "rc", "cat"];
pub const INITRD_NET_EXTRA: &[&str] = &["factotum", "ipconfig"];
pub const INITRD_INSTALL_EXTRA: &[&str] = &["inst", "r9-rebuild", "ramfs", "ventisrv"];

pub const BASE_SYSTEM_PACKAGES: &[&str] =
    &["coreutils", "archivetools", "auxtools", "devtools", "doctools", "fstools", "nettools"];

pub const DESKTOP_SYSTEM_PACKAGES: &[&str] = &[
    "rio", "acme", "sam", "plumber", "plumb", "stats", "clock", "winwatch", "colors", "bar",
    "paint", "netmgr", "vwhois", "webfs",
];

pub const DESKTOP_SOURCE_TREES: &[&str] = &["r9-fonts"];
pub const NERD_FONT_SOURCE_TREE: &str = "r9-nerd-fonts";

pub const TOOLCHAIN_CRANELIFT_PACKAGES: &[&str] = &["rustc", "rust-lld", "r9-build"];
pub const TOOLCHAIN_LLVM_PACKAGES: &[&str] = &["rustc-llvm", "rust-lld", "cargo"];
pub const CLANG_TOOLCHAIN_PACKAGES: &[&str] = &["clang", "apex-sysroot", "rust-lld"];

pub const GUI_ALIAS_NAMES: &[&str] = GUI_ALIASES;
pub const GAME_ALIAS_NAMES: &[&str] = GAMES_ALIASES;

/// Toolchain packages auto-wired into `environment.systemPackages`, mirrored
/// by `toolchain_system_packages` in `nix/pkgs/r9pkgs.nix`.
pub fn toolchain_system_packages(
    enable: bool,
    rustc_backend: &str,
    clang_enable: bool,
) -> Vec<String> {
    if !enable {
        return Vec::new();
    }
    let rust_packages = match rustc_backend {
        "llvm" => TOOLCHAIN_LLVM_PACKAGES,
        "cranelift" => TOOLCHAIN_CRANELIFT_PACKAGES,
        _ => &[],
    };
    let mut packages: Vec<String> =
        rust_packages.iter().map(|name| (*name).to_owned()).collect();
    if clang_enable {
        packages.extend(CLANG_TOOLCHAIN_PACKAGES.iter().map(|name| (*name).to_owned()));
    }
    packages
}

/// Configuration flags that auto-wire role daemons into
/// `environment.systemPackages`, mirrored by `role_system_packages` in
/// `nix/pkgs/r9pkgs.nix`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoleAutoWire {
    pub cpu: bool,
    pub cpu_migration: bool,
    pub gpu_infer: bool,
    pub venti: bool,
    pub fossil: bool,
    pub desktop: bool,
    pub desktop_plumber: bool,
    pub roads: bool,
    pub enrollsrv: bool,
    pub crlsync: bool,
    pub webfs: bool,
    pub upas: bool,
    pub desktop_bar: bool,
    pub desktop_fbcons: bool,
    pub audio_mux: bool,
    pub chat: bool,
    pub r9sl: bool,
    pub cc_agent_always: bool,
    pub auto_upgrade: bool,
    pub git: bool,
    pub starship: bool,
    pub gfx05: bool,
    pub user_packages: Vec<String>,
}

pub fn role_system_packages(selection: &RoleAutoWire) -> Vec<String> {
    let mut packages: Vec<String> = Vec::new();
    fn add(packages: &mut Vec<String>, name: &str) {
        packages.push(name.to_owned());
    }
    if selection.cpu {
        add(&mut packages, "cpusrv");
        add(&mut packages, "exportfs");
        add(&mut packages, "beacon");
    }
    if selection.cpu_migration {
        add(&mut packages, "migd");
        add(&mut packages, "migctl");
    }
    if selection.gpu_infer {
        add(&mut packages, "r9-infer");
    }
    if selection.venti {
        add(&mut packages, "ventisrv");
    }
    if selection.fossil {
        add(&mut packages, "fossilsrv");
    }
    if selection.desktop {
        packages.extend(DESKTOP_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()));
    }
    if selection.desktop_plumber {
        add(&mut packages, "plumber");
        add(&mut packages, "plumb");
    }
    if selection.roads {
        add(&mut packages, "roadssrv");
    }
    if selection.enrollsrv {
        add(&mut packages, "enrollsrv");
    }
    if selection.crlsync {
        add(&mut packages, "crlsync");
    }
    if selection.webfs {
        add(&mut packages, "webfs");
    }
    if selection.upas {
        add(&mut packages, "upas");
        add(&mut packages, "upas-tools");
    }
    if selection.desktop_bar {
        add(&mut packages, "bar");
    }
    if selection.desktop_fbcons {
        add(&mut packages, "fbcons");
    }
    if selection.audio_mux {
        add(&mut packages, "audiomux");
    }
    if selection.chat {
        add(&mut packages, "chat-rs");
    }
    if selection.r9sl {
        add(&mut packages, "r9sl");
    }
    if selection.cc_agent_always {
        add(&mut packages, "r9-cc");
    }
    if selection.auto_upgrade {
        add(&mut packages, "r9-rebuild");
    }
    if selection.git {
        add(&mut packages, "r9-git");
    }
    if selection.starship {
        add(&mut packages, "r9-starship");
    }
    if selection.gfx05 {
        add(&mut packages, "gfx05");
    }
    for name in &selection.user_packages {
        if has_package(name) {
            packages.push(name.clone());
        }
    }
    packages
}

/// Source/asset bundles auto-wired into `environment.sourceTrees`, mirrored
/// by `role_source_trees` in `nix/pkgs/r9pkgs.nix`.
pub fn role_source_trees(desktop: bool, ttf_font: bool, starship: bool) -> Vec<String> {
    let mut trees = Vec::new();
    if desktop {
        trees.extend(DESKTOP_SOURCE_TREES.iter().map(|name| (*name).to_owned()));
        if ttf_font || starship {
            trees.push(NERD_FONT_SOURCE_TREE.to_owned());
        }
    }
    trees
}

pub fn lookup(name: &str) -> Option<&'static PackageRecord> {
    CATALOG.iter().find(|record| record.name == name)
}

pub fn has_package(name: &str) -> bool {
    lookup(name).is_some()
}

pub fn allowed_in_layer(name: &str, layer: &str) -> bool {
    lookup(name).is_some_and(|record| record.allowed_layers.contains(&layer))
}

pub fn is_initrd_package(name: &str) -> bool {
    allowed_in_layer(name, "initrd")
}

pub fn is_source_package(name: &str) -> bool {
    allowed_in_layer(name, "source")
}

pub fn initrd_profile_packages(profile: &str) -> Option<Vec<String>> {
    let mut packages: Vec<String> =
        INITRD_PROFILE_BASE.iter().map(|name| (*name).to_owned()).collect();
    match profile {
        "local" => {}
        "net" => packages.extend(INITRD_NET_EXTRA.iter().map(|name| (*name).to_owned())),
        "install" => packages.extend(INITRD_INSTALL_EXTRA.iter().map(|name| (*name).to_owned())),
        _ => return None,
    }
    Some(packages)
}

pub fn pkgs_attrset() -> BTreeMap<String, AnnotatedValue> {
    let span = SourceSpan::synthetic("<pkgs>");
    CATALOG
        .iter()
        .map(|record| {
            (
                record.name.to_owned(),
                AnnotatedValue { value: NixValue::Str(record.name.to_owned()), span: span.clone() },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_locked_names() {
        for name in [
            "boot",
            "fossilsrv",
            "ventisrv",
            "paqfs",
            "factotum",
            "ipconfig",
            "mount",
            "bind",
            "rc",
            "cat",
            "ramfs",
            "inst",
            "migd",
            "migctl",
            "r9-git",
            "r9-starship",
            "gfx05",
            "stats",
            "bar",
            "paint",
            "netmgr",
            "vwhois",
            "webfs",
            "audiomux",
            "chat-rs",
            "upas",
            "doctools",
            "r9-src",
            "libstd-r9-src",
            "r9-man",
            "r9-fonts",
            "r9-nerd-fonts",
            "r9-wallpapers",
        ] {
            assert!(has_package(name), "missing catalog package {name}");
        }
    }

    #[test]
    fn r9_starship_and_nerd_fonts_catalog_entries_match_contract() {
        let starship = lookup("r9-starship").unwrap();
        assert_eq!(starship.binary_crate, Some("r9-starship"));
        assert_eq!(starship.allowed_layers, SYSTEM_LAYERS);
        assert_eq!(starship.bins, &["/<objtype>/bin/r9-starship", "/bin/starship"]);
        assert!(starship.sysroot_files.is_empty());
        assert!(allowed_in_layer("r9-starship", "system"));
        assert!(!is_source_package("r9-starship"));
        assert!(!is_initrd_package("r9-starship"));

        let fonts = lookup("r9-nerd-fonts").unwrap();
        assert_eq!(fonts.binary_crate, None);
        assert_eq!(fonts.allowed_layers, SOURCE_LAYERS);
        assert!(fonts.bins.is_empty());
        assert!(fonts.sysroot_files.is_empty());
        assert!(is_source_package("r9-nerd-fonts"));
        assert!(!is_initrd_package("r9-nerd-fonts"));
    }

    #[test]
    fn gfx05_catalog_entry_and_role_auto_wiring_match_contract() {
        // Plan 14-02's T7 (D-07): one binary, by the program's own name.
        let gfx05 = lookup("gfx05").unwrap();
        assert_eq!(gfx05.binary_crate, Some("gfx05"));
        assert_eq!(gfx05.allowed_layers, SYSTEM_LAYERS);
        assert_eq!(gfx05.bins, &["/<objtype>/bin/gfx05"]);
        assert!(gfx05.sysroot_files.is_empty());
        assert!(allowed_in_layer("gfx05", "system"));
        assert!(!is_source_package("gfx05"));
        assert!(!is_initrd_package("gfx05"));

        let selection = RoleAutoWire { gfx05: true, ..RoleAutoWire::default() };
        assert_eq!(role_system_packages(&selection), vec!["gfx05"]);
    }

    #[test]
    fn starship_and_fonts_role_auto_wiring_cases() {
        let selection = RoleAutoWire { starship: true, ..RoleAutoWire::default() };
        assert_eq!(role_system_packages(&selection), vec!["r9-starship"]);
        assert!(role_system_packages(&RoleAutoWire::default()).is_empty());

        assert!(role_source_trees(false, true, true).is_empty());
        assert_eq!(role_source_trees(true, false, false), vec!["r9-fonts"]);
        assert_eq!(role_source_trees(true, true, false), vec!["r9-fonts", "r9-nerd-fonts"]);
        assert_eq!(role_source_trees(true, false, true), vec!["r9-fonts", "r9-nerd-fonts"]);
        assert_eq!(role_source_trees(true, true, true), vec!["r9-fonts", "r9-nerd-fonts"]);
    }

    #[test]
    fn guitools_aliases_point_at_guitools_crate() {
        for alias in GUI_ALIASES {
            let record = lookup(alias).unwrap();
            assert_eq!(record.binary_crate, Some("guitools"));
            assert_eq!(record.bins.len(), 1);
            assert!(record.bins[0].ends_with(alias));
        }
    }

    #[test]
    fn games_aliases_point_at_games_crate() {
        let games = lookup("games").unwrap();
        assert_eq!(games.binary_crate, Some("games"));
        assert!(!games.bins.contains(&"/<objtype>/bin/games"));
        assert_eq!(games.bins.len(), GAME_ALIAS_NAMES.len());
        for alias in GAME_ALIAS_NAMES {
            let record = lookup(alias).unwrap();
            assert_eq!(record.binary_crate, Some("games"));
            assert_eq!(record.bins.len(), 1);
            assert!(record.bins[0].starts_with("/<objtype>/bin/games/"));
            assert!(record.bins[0].ends_with(alias));
            assert!(games.bins.contains(&record.bins[0]));
        }
        assert!(lookup("guitools").unwrap().bins.contains(&"/<objtype>/bin/guitools"));
        assert!(lookup("factotum").unwrap().bins.contains(&"/<objtype>/bin/session"));
        assert!(lookup("ipconfig").unwrap().bins.contains(&"/<objtype>/bin/ipconfig"));
    }

    #[test]
    fn r9_git_exposes_git_alias_in_system_layer() {
        let record = lookup("r9-git").unwrap();
        assert_eq!(record.binary_crate, Some("r9-git"));
        assert_eq!(record.allowed_layers, SYSTEM_LAYERS);
        assert_eq!(record.bins, &["/<objtype>/bin/r9-git", "/bin/git"]);
    }

    #[test]
    fn toolchain_catalog_entries_carry_bins_and_sysroot_layouts() {
        let sysroot = &[
            "lib/rustlib/<triple>/lib/*.rlib",
            "lib/rustlib/<triple>/ld/<arch>-r9-user.ld",
            "lib/rustlib/<triple>/<triple>.json",
        ];
        for name in ["rust-lld", "rustc", "r9-build", "apex-sysroot", "clang", "rustc-llvm", "cargo"] {
            let record = lookup(name).unwrap_or_else(|| panic!("missing toolchain package {name}"));
            assert_eq!(record.allowed_layers, SYSTEM_LAYERS, "{name}");
            assert!(!is_initrd_package(name), "{name} must stay out of initrd");
            assert!(!is_source_package(name), "{name} must stay out of sourceTrees");
        }
        assert_eq!(lookup("rust-lld").unwrap().bins, &["/<objtype>/bin/rust-lld"]);
        assert_eq!(
            lookup("rust-lld").unwrap().sysroot_files,
            &["lib/rustlib/<triple>/bin/rust-lld"]
        );
        for name in ["rustc", "rustc-llvm"] {
            let record = lookup(name).unwrap();
            assert_eq!(record.bins, &["/<objtype>/bin/rustc"], "{name}");
            assert_eq!(record.sysroot_files, sysroot, "{name}");
        }
        for name in ["r9-build", "clang", "cargo"] {
            let record = lookup(name).unwrap();
            assert_eq!(record.bins.len(), 1, "{name}");
            assert_eq!(record.bins[0], format!("/<objtype>/bin/{name}"), "{name}");
            assert!(record.sysroot_files.is_empty(), "{name}");
        }
        let apex = lookup("apex-sysroot").unwrap();
        assert_eq!(apex.binary_crate, None);
        assert!(apex.bins.is_empty());
        assert!(apex.sysroot_files.contains(&"sys/lib/apex/lib/libapex.a"));
        assert!(apex.sysroot_files.iter().any(|path| path.ends_with("-r9-user.ld")));
    }

    #[test]
    fn toolchain_auto_wiring_matches_backend_and_clang_selection() {
        assert!(toolchain_system_packages(false, "cranelift", true).is_empty());
        assert_eq!(
            toolchain_system_packages(true, "cranelift", false),
            vec!["rustc", "rust-lld", "r9-build"]
        );
        assert_eq!(
            toolchain_system_packages(true, "llvm", false),
            vec!["rustc-llvm", "rust-lld", "cargo"]
        );
        assert_eq!(
            toolchain_system_packages(true, "cranelift", true),
            vec!["rustc", "rust-lld", "r9-build", "clang", "apex-sysroot", "rust-lld"]
        );
        assert_eq!(
            toolchain_system_packages(true, "llvm", true),
            vec!["rustc-llvm", "rust-lld", "cargo", "clang", "apex-sysroot", "rust-lld"]
        );
        assert!(toolchain_system_packages(true, "unknown", false).is_empty());
    }

    #[test]
    fn layer_allowlists_are_enforced() {
        assert!(is_initrd_package("boot"));
        assert!(is_initrd_package("fossilsrv"));
        assert!(!is_initrd_package("rio"));
        assert!(!is_initrd_package("migd"));
        assert!(!is_initrd_package("r9-src"));
        assert!(is_source_package("r9-src"));
        assert!(!is_source_package("migd"));
        assert!(!has_package("not-a-real-package"));
    }

    #[test]
    fn profile_packages_extend_local_base() {
        assert_eq!(
            initrd_profile_packages("local").unwrap(),
            vec!["boot", "fossilsrv", "paqfs", "mount", "bind", "rc", "cat"]
        );
        assert_eq!(
            initrd_profile_packages("net").unwrap(),
            vec![
                "boot",
                "fossilsrv",
                "paqfs",
                "mount",
                "bind",
                "rc",
                "cat",
                "factotum",
                "ipconfig"
            ]
        );
        assert!(initrd_profile_packages("install").unwrap().contains(&"ventisrv".to_owned()));
        assert!(initrd_profile_packages("bogus").is_none());
    }

    #[test]
    fn pkgs_attrset_maps_names_to_canonical_strings() {
        let pkgs = pkgs_attrset();
        assert_eq!(pkgs.len(), CATALOG.len());
        assert!(
            matches!(pkgs.get("stats").map(|a| &a.value), Some(NixValue::Str(s)) if s == "stats")
        );
    }
}
