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
}

const INITRD_LAYERS: &[&str] = &["initrd", "system"];
const SYSTEM_LAYERS: &[&str] = &["system"];
const SOURCE_LAYERS: &[&str] = &["source"];

const GUI_ALIASES: &[&str] = &[
    "stats", "clock", "mclock", "colors", "winwatch", "faces", "lens", "page", "vt", "gview",
    "abaco", "png", "jpg", "gif", "bmp", "tga", "ico", "ppm", "topng", "toppm", "togif", "toico",
    "awd", "vncs", "vncv",
];

const GUI_BINS: &[&str] = &[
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
];

const fn pkg(
    name: &'static str,
    binary_crate: Option<&'static str>,
    allowed_layers: &'static [&'static str],
    bins: &'static [&'static str],
) -> PackageRecord {
    PackageRecord { name, binary_crate, allowed_layers, bins }
}

macro_rules! sys_pkg {
    ($name:literal) => {
        pkg($name, Some($name), SYSTEM_LAYERS, &[concat!("/<objtype>/bin/", $name)])
    };
}

macro_rules! initrd_pkg {
    ($name:literal) => {
        pkg($name, Some($name), INITRD_LAYERS, &[concat!("/<objtype>/bin/", $name)])
    };
}

macro_rules! gui_pkg {
    ($name:literal) => {
        pkg($name, Some("guitools"), SYSTEM_LAYERS, &[concat!("/<objtype>/bin/", $name)])
    };
}

macro_rules! src_pkg {
    ($name:literal) => {
        pkg($name, None, SOURCE_LAYERS, &[])
    };
}

pub const CATALOG: &[PackageRecord] = &[
    initrd_pkg!("boot"),
    initrd_pkg!("fossilsrv"),
    initrd_pkg!("ventisrv"),
    initrd_pkg!("paqfs"),
    initrd_pkg!("factotum"),
    pkg("ipconfig", Some("nettools"), INITRD_LAYERS, &["/<objtype>/bin/ip/ipconfig"]),
    initrd_pkg!("mount"),
    initrd_pkg!("bind"),
    initrd_pkg!("rc"),
    initrd_pkg!("cat"),
    initrd_pkg!("ramfs"),
    initrd_pkg!("inst"),
    sys_pkg!("coreutils"),
    sys_pkg!("archivetools"),
    sys_pkg!("auxtools"),
    sys_pkg!("devtools"),
    sys_pkg!("doctools"),
    sys_pkg!("fstools"),
    sys_pkg!("nettools"),
    sys_pkg!("cpusrv"),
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
    ),
    sys_pkg!("rio"),
    sys_pkg!("acme"),
    sys_pkg!("sam"),
    sys_pkg!("plumber"),
    sys_pkg!("plumb"),
    sys_pkg!("fbcons"),
    sys_pkg!("chat-rs"),
    sys_pkg!("games"),
    sys_pkg!("bar"),
    sys_pkg!("paint"),
    sys_pkg!("vwhois"),
    sys_pkg!("webfs"),
    pkg("guitools", Some("guitools"), SYSTEM_LAYERS, GUI_BINS),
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
    src_pkg!("r9-src"),
    src_pkg!("libstd-r9-src"),
    src_pkg!("r9-man"),
    src_pkg!("r9-fonts"),
    src_pkg!("r9-wallpapers"),
];

pub const INITRD_PROFILE_BASE: &[&str] =
    &["boot", "fossilsrv", "paqfs", "mount", "bind", "rc", "cat"];
pub const INITRD_NET_EXTRA: &[&str] = &["factotum", "ipconfig"];
pub const INITRD_INSTALL_EXTRA: &[&str] = &["inst", "r9-rebuild", "ramfs", "ventisrv"];

pub const BASE_SYSTEM_PACKAGES: &[&str] =
    &["coreutils", "archivetools", "auxtools", "devtools", "doctools", "fstools", "nettools"];

pub const DESKTOP_SYSTEM_PACKAGES: &[&str] = &[
    "rio", "acme", "sam", "plumber", "stats", "clock", "winwatch", "colors", "bar", "paint",
    "vwhois", "webfs",
];

pub const DESKTOP_SOURCE_TREES: &[&str] = &["r9-fonts"];

pub const GUI_ALIAS_NAMES: &[&str] = GUI_ALIASES;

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
            "stats",
            "bar",
            "paint",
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
            "r9-wallpapers",
        ] {
            assert!(has_package(name), "missing catalog package {name}");
        }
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
    fn r9_git_exposes_git_alias_in_system_layer() {
        let record = lookup("r9-git").unwrap();
        assert_eq!(record.binary_crate, Some("r9-git"));
        assert_eq!(record.allowed_layers, SYSTEM_LAYERS);
        assert_eq!(record.bins, &["/<objtype>/bin/r9-git", "/bin/git"]);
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
