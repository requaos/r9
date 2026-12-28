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

const COREUTILS_BINS: &[&str] = &[
    "/<objtype>/bin/coreutils",
    "/<objtype>/bin/cp", "/<objtype>/bin/mv", "/<objtype>/bin/rm", "/<objtype>/bin/mkdir",
    "/<objtype>/bin/grep", "/<objtype>/bin/sed", "/<objtype>/bin/sort", "/<objtype>/bin/uniq",
    "/<objtype>/bin/head", "/<objtype>/bin/tail", "/<objtype>/bin/tr", "/<objtype>/bin/seq",
    "/<objtype>/bin/sleep", "/<objtype>/bin/date", "/<objtype>/bin/ps", "/<objtype>/bin/kill",
    "/<objtype>/bin/ns", "/<objtype>/bin/diff", "/<objtype>/bin/unmount", "/<objtype>/bin/chgrp",
    "/<objtype>/bin/chmod", "/<objtype>/bin/cleanname", "/<objtype>/bin/pwd", "/<objtype>/bin/pbd",
    "/<objtype>/bin/walk", "/<objtype>/bin/test", "/<objtype>/bin/tee", "/<objtype>/bin/touch",
    "/<objtype>/bin/read", "/<objtype>/bin/srv", "/<objtype>/bin/mntgen", "/<objtype>/bin/syscall",
    "/<objtype>/bin/lock", "/<objtype>/bin/mtime", "/<objtype>/bin/seconds", "/<objtype>/bin/time",
    "/<objtype>/bin/ecp", "/<objtype>/bin/fcp", "/<objtype>/bin/pump", "/<objtype>/bin/dd",
    "/<objtype>/bin/du", "/<objtype>/bin/cmp", "/<objtype>/bin/comm", "/<objtype>/bin/basename",
    "/<objtype>/bin/split", "/<objtype>/bin/bsplit", "/<objtype>/bin/strings", "/<objtype>/bin/sum",
    "/<objtype>/bin/md5sum", "/<objtype>/bin/sha1sum", "/<objtype>/bin/xd", "/<objtype>/bin/file",
    "/<objtype>/bin/idiff", "/<objtype>/bin/iconv", "/<objtype>/bin/awk", "/<objtype>/bin/ed",
    "/<objtype>/bin/bc", "/<objtype>/bin/dc", "/<objtype>/bin/cal", "/<objtype>/bin/calendar",
    "/<objtype>/bin/units", "/<objtype>/bin/fmt", "/<objtype>/bin/join", "/<objtype>/bin/look",
    "/<objtype>/bin/pr", "/<objtype>/bin/col", "/<objtype>/bin/mc", "/<objtype>/bin/p",
    "/<objtype>/bin/ascii", "/<objtype>/bin/unicode", "/<objtype>/bin/factor",
    "/<objtype>/bin/primes", "/<objtype>/bin/freq", "/<objtype>/bin/histogram",
    "/<objtype>/bin/fortune", "/<objtype>/bin/random",
];

const ARCHIVETOOLS_BINS: &[&str] = &[
    "/<objtype>/bin/archivetools",
    "/<objtype>/bin/gzip", "/<objtype>/bin/gunzip", "/<objtype>/bin/bzip2",
    "/<objtype>/bin/bunzip2", "/<objtype>/bin/lzip", "/<objtype>/bin/compress",
    "/<objtype>/bin/uncompress", "/<objtype>/bin/tar", "/<objtype>/bin/tarsplit",
    "/<objtype>/bin/vac", "/<objtype>/bin/unvac", "/<objtype>/bin/vacfs",
    "/<objtype>/bin/tarfs", "/<objtype>/bin/zipfs", "/<objtype>/bin/cpiofs",
    "/<objtype>/bin/v6fs", "/<objtype>/bin/v10fs", "/<objtype>/bin/32vfs",
    "/<objtype>/bin/tpfs", "/<objtype>/bin/tapfs",
];

const AUXTOOLS_BINS: &[&str] = &[
    "/<objtype>/bin/auxtools",
    "/<objtype>/bin/9pcon", "/<objtype>/bin/antiword", "/<objtype>/bin/audio",
    "/<objtype>/bin/clog", "/<objtype>/bin/consolefs", "/<objtype>/bin/cron",
    "/<objtype>/bin/data2s", "/<objtype>/bin/depend", "/<objtype>/bin/disk",
    "/<objtype>/bin/disksim", "/<objtype>/bin/ether", "/<objtype>/bin/flashfs",
    "/<objtype>/bin/getflags", "/<objtype>/bin/gpsfs", "/<objtype>/bin/htmlsanitize",
    "/<objtype>/bin/kb", "/<objtype>/bin/lines", "/<objtype>/bin/mklatinkbd",
    "/<objtype>/bin/mkflashfs", "/<objtype>/bin/mouse", "/<objtype>/bin/msexceltables",
    "/<objtype>/bin/mswordstrings", "/<objtype>/bin/newns", "/<objtype>/bin/olefs",
    "/<objtype>/bin/portmap", "/<objtype>/bin/print", "/<objtype>/bin/rdwr",
    "/<objtype>/bin/reboot", "/<objtype>/bin/searchfs", "/<objtype>/bin/secstore",
    "/<objtype>/bin/secstored", "/<objtype>/bin/serial", "/<objtype>/bin/statusbar",
    "/<objtype>/bin/stub", "/<objtype>/bin/timesync", "/<objtype>/bin/usbd",
    "/<objtype>/bin/usb/audio", "/<objtype>/bin/usb/disk", "/<objtype>/bin/usb/ether",
    "/<objtype>/bin/usb/kb", "/<objtype>/bin/usb/print", "/<objtype>/bin/usb/serial",
    "/<objtype>/bin/usb/usbd", "/<objtype>/bin/zero",
];

const DEVTOOLS_BINS: &[&str] = &[
    "/<objtype>/bin/devtools",
    "/<objtype>/bin/cpp", "/<objtype>/bin/mk", "/<objtype>/bin/yacc", "/<objtype>/bin/lex",
    "/<objtype>/bin/cb", "/<objtype>/bin/calls", "/<objtype>/bin/ar", "/<objtype>/bin/nm",
    "/<objtype>/bin/size", "/<objtype>/bin/strip", "/<objtype>/bin/hoc", "/<objtype>/bin/ratrace",
    "/<objtype>/bin/iostats", "/<objtype>/bin/snap", "/<objtype>/bin/acid", "/<objtype>/bin/db",
    "/<objtype>/bin/prof", "/<objtype>/bin/tprof", "/<objtype>/bin/kprof", "/<objtype>/bin/ktrace",
    "/<objtype>/bin/trace", "/<objtype>/bin/rdbfs", "/<objtype>/bin/spin",
];

const DOCTOOLS_BINS: &[&str] = &[
    "/<objtype>/bin/doctools",
    "/<objtype>/bin/deroff", "/<objtype>/bin/dict", "/<objtype>/bin/eqn", "/<objtype>/bin/grap",
    "/<objtype>/bin/html2ms", "/<objtype>/bin/htmlfmt", "/<objtype>/bin/htmlroff",
    "/<objtype>/bin/lpdaemon", "/<objtype>/bin/lpdsend", "/<objtype>/bin/lpsend",
    "/<objtype>/bin/ms2html", "/<objtype>/bin/p9bitpost", "/<objtype>/bin/pic",
    "/<objtype>/bin/postprint", "/<objtype>/bin/postreverse", "/<objtype>/bin/proof",
    "/<objtype>/bin/spell", "/<objtype>/bin/tbl", "/<objtype>/bin/tcs",
    "/<objtype>/bin/text2post", "/<objtype>/bin/tonet", "/<objtype>/bin/tr2post",
    "/<objtype>/bin/troff", "/<objtype>/bin/troff2html",
];

const FSTOOLS_BINS: &[&str] = &[
    "/<objtype>/bin/fstools",
    "/<objtype>/bin/fdisk", "/<objtype>/bin/prep", "/<objtype>/bin/partfs", "/<objtype>/bin/mbr",
    "/<objtype>/bin/format", "/<objtype>/bin/mkfs", "/<objtype>/bin/mkext", "/<objtype>/bin/exsort",
    "/<objtype>/bin/dump9660", "/<objtype>/bin/mk9660", "/<objtype>/bin/9660srv",
    "/<objtype>/bin/dossrv", "/<objtype>/bin/ext2srv", "/<objtype>/bin/srvfs",
    "/<objtype>/bin/pipefile", "/<objtype>/bin/archfs", "/<objtype>/bin/lnfs",
    "/<objtype>/bin/unlnfs", "/<objtype>/bin/wikifs", "/<objtype>/bin/history",
    "/<objtype>/bin/cdfs", "/<objtype>/bin/cfs", "/<objtype>/bin/cifs", "/<objtype>/bin/aquarela",
    "/<objtype>/bin/cwfs", "/<objtype>/bin/fscfs", "/<objtype>/bin/ramcfs", "/<objtype>/bin/ratfs",
    "/<objtype>/bin/srvold9p", "/<objtype>/bin/9nfs", "/<objtype>/bin/nfs",
    "/<objtype>/bin/applychanges", "/<objtype>/bin/applylog", "/<objtype>/bin/compactdb",
    "/<objtype>/bin/updatedb",
];

const NETTOOLS_BINS: &[&str] = &[
    "/<objtype>/bin/nettools",
    "/<objtype>/bin/dhcpclient", "/<objtype>/bin/dhcpd", "/<objtype>/bin/dhcpleases",
    "/<objtype>/bin/linklocal", "/<objtype>/bin/ping", "/<objtype>/bin/gping",
    "/<objtype>/bin/traceroute", "/<objtype>/bin/udpecho", "/<objtype>/bin/hogports",
    "/<objtype>/bin/wol", "/<objtype>/bin/snoopy", "/<objtype>/bin/netstat",
    "/<objtype>/bin/rarpd", "/<objtype>/bin/6in4", "/<objtype>/bin/ppp", "/<objtype>/bin/pppoe",
    "/<objtype>/bin/pptp", "/<objtype>/bin/pptpd", "/<objtype>/bin/query",
    "/<objtype>/bin/ipquery", "/<objtype>/bin/mkdb", "/<objtype>/bin/mkhash",
    "/<objtype>/bin/mkhosts", "/<objtype>/bin/inform", "/<objtype>/bin/csquery",
    "/<objtype>/bin/dnsquery", "/<objtype>/bin/dnsdebug", "/<objtype>/bin/cs",
    "/<objtype>/bin/dns", "/<objtype>/bin/dnstcp", "/<objtype>/bin/listen",
    "/<objtype>/bin/listen1", "/<objtype>/bin/aan", "/<objtype>/bin/rx", "/<objtype>/bin/rexexec",
    "/<objtype>/bin/telnet", "/<objtype>/bin/telnetd", "/<objtype>/bin/rlogind",
    "/<objtype>/bin/con", "/<objtype>/bin/hayes", "/<objtype>/bin/xms", "/<objtype>/bin/xmr",
    "/<objtype>/bin/at", "/<objtype>/bin/drain", "/<objtype>/bin/expect", "/<objtype>/bin/pass",
    "/<objtype>/bin/tlsclient", "/<objtype>/bin/tlssrv", "/<objtype>/bin/ssh2",
    "/<objtype>/bin/hget", "/<objtype>/bin/httpfile", "/<objtype>/bin/webfsget",
    "/<objtype>/bin/webcookies", "/<objtype>/bin/httpd", "/<objtype>/bin/imagemap",
    "/<objtype>/bin/man2html", "/<objtype>/bin/webls", "/<objtype>/bin/websocket",
    "/<objtype>/bin/save", "/<objtype>/bin/wikipost", "/<objtype>/bin/netlib_find",
    "/<objtype>/bin/netlib_history", "/<objtype>/bin/ftpd", "/<objtype>/bin/ftpfs",
    "/<objtype>/bin/tftpd", "/<objtype>/bin/iscsisrv",
];

const UPAS_TOOLS_BINS: &[&str] = &[
    "/<objtype>/bin/upas-tools",
    "/<objtype>/bin/addhash", "/<objtype>/bin/aliasmail", "/<objtype>/bin/bayes",
    "/<objtype>/bin/deliver", "/<objtype>/bin/filter", "/<objtype>/bin/imap4d",
    "/<objtype>/bin/list", "/<objtype>/bin/marshal", "/<objtype>/bin/mlmgr",
    "/<objtype>/bin/mlowner", "/<objtype>/bin/msgtok", "/<objtype>/bin/nedmail",
    "/<objtype>/bin/news", "/<objtype>/bin/nntpfs", "/<objtype>/bin/pop3",
    "/<objtype>/bin/qer", "/<objtype>/bin/runq", "/<objtype>/bin/scanmail",
    "/<objtype>/bin/send", "/<objtype>/bin/smtp", "/<objtype>/bin/smtpd",
    "/<objtype>/bin/token", "/<objtype>/bin/unesc", "/<objtype>/bin/vf",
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
    pkg("coreutils", Some("coreutils"), SYSTEM_LAYERS, COREUTILS_BINS, &[]),
    pkg("archivetools", Some("archivetools"), SYSTEM_LAYERS, ARCHIVETOOLS_BINS, &[]),
    pkg("auxtools", Some("auxtools"), SYSTEM_LAYERS, AUXTOOLS_BINS, &[]),
    pkg("devtools", Some("devtools"), SYSTEM_LAYERS, DEVTOOLS_BINS, &[]),
    pkg("doctools", Some("doctools"), SYSTEM_LAYERS, DOCTOOLS_BINS, &[]),
    pkg("fstools", Some("fstools"), SYSTEM_LAYERS, FSTOOLS_BINS, &[]),
    pkg("nettools", Some("nettools"), SYSTEM_LAYERS, NETTOOLS_BINS, &[]),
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
    pkg("domd", None, SYSTEM_LAYERS, &["/<objtype>/bin/domd"], &[]),
    pkg("dmz-web", None, SYSTEM_LAYERS, &["/<objtype>/bin/dmz-web"], &[]),
    pkg("dmz-enroll", None, SYSTEM_LAYERS, &["/<objtype>/bin/dmz-enroll"], &[]),
    pkg("dmz-edge", None, SYSTEM_LAYERS, &["/<objtype>/bin/dmz-edge"], &[]),
    sys_pkg!("domctl"),
    sys_pkg!("enroll"),
    sys_pkg!("enrollsrv"),
    sys_pkg!("meshsetup"),
    sys_pkg!("roadssrv"),
    sys_pkg!("crlsync"),
    sys_pkg!("upas"),
    pkg("upas-tools", Some("upas-tools"), SYSTEM_LAYERS, UPAS_TOOLS_BINS, &[]),
    sys_pkg!("audiomux"),
    sys_pkg!("r9sl"),
    sys_pkg!("r9-infer"),
    sys_pkg!("meshviz"),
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
    "paint", "meshviz", "netmgr", "vwhois", "webfs",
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContributorKind {
    Mesh,
    Service,
    Program,
    AutoStart,
    Option,
}

/// How a contributor's default enable state is derived by the wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultBehavior {
    /// Off unless explicitly selected.
    Explicit,
    /// On unless explicitly deselected (schema default true).
    DefaultOn,
    /// Follows another contributor when the user has not explicitly chosen.
    Follows(&'static str),
    /// Set by the wizard topology preset.
    TopologyPreset,
    /// Set by the wizard hardware preset.
    HardwarePreset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConditionalSourceTree {
    pub tree: &'static str,
    /// Contributor that must also be enabled for this tree to be required.
    pub requires: &'static str,
}

/// One authoritative catalog record for a service, program, mesh feature,
/// auto-start app, or package-shaping option.  Both the installer model and
/// `role_system_packages`/`RoleAutoWire` consume these records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContributorRecord {
    pub id: &'static str,
    pub nix_option: &'static str,
    pub kind: ContributorKind,
    pub display_name: &'static str,
    pub description: &'static str,
    pub arches: &'static [&'static str],
    pub hardware: &'static [&'static str],
    pub required_packages: &'static [&'static str],
    pub optional_packages: &'static [&'static str],
    pub required_source_trees: &'static [&'static str],
    pub conditional_source_trees: &'static [ConditionalSourceTree],
    pub conflicts: &'static [&'static str],
    pub requires: &'static [&'static str],
    pub default: DefaultBehavior,
    pub selectable: bool,
    pub topology: &'static [&'static str],
    pub unit_binaries: &'static [&'static str],
    pub startup_commands: &'static [&'static str],
    pub launch_assets: &'static [&'static str],
    pub initrd_packages: &'static [&'static str],
}

pub const ALL_ARCHES: &[&str] = &["x86_64", "aarch64"];

pub const CONTRIBUTORS: &[ContributorRecord] = &[
    ContributorRecord {
        id: "mesh-authority",
        nix_option: "mesh.authority.enable",
        kind: ContributorKind::Mesh,
        display_name: "Mesh domain authority",
        description: "Hosts the domain CA/CRL and node identities for a created domain.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["domd", "exportfs", "beacon"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &["mesh-join"],
        requires: &[],
        default: DefaultBehavior::TopologyPreset,
        selectable: false,
        topology: &["company-seed", "standalone"],
        unit_binaries: &["/bin/domd", "/bin/exportfs", "/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "mesh-join",
        nix_option: "mesh.join.enable",
        kind: ContributorKind::Mesh,
        display_name: "Join existing domain",
        description: "Joins an authority-issued domain; no local CA is generated.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &[],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &["mesh-authority"],
        requires: &[],
        default: DefaultBehavior::TopologyPreset,
        selectable: false,
        topology: &["join-existing"],
        unit_binaries: &[],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "mesh-discover",
        nix_option: "mesh.discover.enable",
        kind: ContributorKind::Mesh,
        display_name: "Mesh discovery",
        description: "Runs the mesh discovery daemon and optional domain auto-mount.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["discover"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::DefaultOn,
        selectable: true,
        topology: &["company-seed", "standalone", "join-existing"],
        unit_binaries: &["/bin/discover"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "venti",
        nix_option: "services.venti.enable",
        kind: ContributorKind::Service,
        display_name: "Venti",
        description: "Immutable BLAKE3 content-addressed archive store.",
        arches: ALL_ARCHES,
        hardware: &["disk"],
        required_packages: &["ventisrv", "beacon"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::TopologyPreset,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/ventisrv", "/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "fossil",
        nix_option: "services.fossil.enable",
        kind: ContributorKind::Service,
        display_name: "Fossil",
        description: "Snapshot file server rooted on a local or mesh Venti.",
        arches: ALL_ARCHES,
        hardware: &["disk"],
        required_packages: &["fossilsrv", "beacon"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::TopologyPreset,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/fossilsrv", "/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &["fossilsrv"],
    },
    ContributorRecord {
        id: "cpu",
        nix_option: "services.cpu.enable",
        kind: ContributorKind::Service,
        display_name: "CPU server",
        description: "Exportfs compute worker with remote CPU sessions.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["cpusrv", "exportfs", "beacon"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::TopologyPreset,
        selectable: true,
        topology: &["company-seed", "standalone", "join-existing"],
        unit_binaries: &["/bin/cpusrv", "/bin/exportfs", "/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "cpu-migration",
        nix_option: "services.cpu.migration.enable",
        kind: ContributorKind::Service,
        display_name: "CPU live migration",
        description: "migd/migctl live migration; independently selectable from CPU.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["migd", "migctl"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::DefaultOn,
        selectable: true,
        topology: &["company-seed", "standalone", "join-existing"],
        unit_binaries: &["/bin/migd", "/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "gpu",
        nix_option: "services.gpu.enable",
        kind: ContributorKind::Service,
        display_name: "GPU compute",
        description: "Venus GPU sharing advertised through the gpu beacon.",
        arches: ALL_ARCHES,
        hardware: &["gpu"],
        required_packages: &["beacon"],
        optional_packages: &["r9-infer"],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::HardwarePreset,
        selectable: true,
        topology: &["standalone", "join-existing"],
        unit_binaries: &["/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "gpu-infer",
        nix_option: "services.gpu.inferDaemon.enable",
        kind: ContributorKind::Service,
        display_name: "GPU inference daemon",
        description: "Runs r9-infer sharing the GPU compute socket.",
        arches: ALL_ARCHES,
        hardware: &["gpu"],
        required_packages: &["r9-infer"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["gpu"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone", "join-existing"],
        unit_binaries: &["/bin/r9-infer"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "desktop",
        nix_option: "services.desktop.enable",
        kind: ContributorKind::Service,
        display_name: "Desktop",
        description: "Rio desktop session with fonts, plumber, webfs and base apps.",
        arches: ALL_ARCHES,
        hardware: &["gpu-or-draw"],
        required_packages: DESKTOP_SYSTEM_PACKAGES,
        optional_packages: &["r9-nerd-fonts", "r9-wallpapers"],
        required_source_trees: DESKTOP_SOURCE_TREES,
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::HardwarePreset,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/rio"],
        startup_commands: &[],
        launch_assets: &["/lib/font", "/lib/font/ttf", "/lib/wallpaper"],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "desktop-font-ttf",
        nix_option: "services.desktop.shell.font.source",
        kind: ContributorKind::Option,
        display_name: "TTF font support",
        description: "TTF shell font selected; inherits the Nerd Font tree when desktop is on.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &[],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[ConditionalSourceTree {
            tree: NERD_FONT_SOURCE_TREE,
            requires: "desktop",
        }],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: false,
        topology: &[],
        unit_binaries: &[],
        startup_commands: &[],
        launch_assets: &["/lib/font/ttf"],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "desktop-wallpaper",
        nix_option: "services.desktop.background.image",
        kind: ContributorKind::Option,
        display_name: "Wallpaper assets",
        description: "Wallpaper under /lib/wallpaper requires the r9-wallpapers tree.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &[],
        optional_packages: &[],
        required_source_trees: &["r9-wallpapers"],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["desktop"],
        default: DefaultBehavior::Explicit,
        selectable: false,
        topology: &[],
        unit_binaries: &[],
        startup_commands: &[],
        launch_assets: &["/lib/wallpaper"],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "desktop-plumber",
        nix_option: "services.desktop.plumber.enable",
        kind: ContributorKind::Service,
        display_name: "Plumber",
        description: "Rio plumbing rule server and plumb client.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["plumber", "plumb"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["desktop"],
        default: DefaultBehavior::Follows("desktop"),
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/plumber"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "desktop-bar",
        nix_option: "services.desktop.bar.enable",
        kind: ContributorKind::Service,
        display_name: "Desktop bar",
        description: "Top/bottom desktop bar with date and system stats.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["bar"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["desktop"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/bar"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "desktop-fbcons",
        nix_option: "services.desktop.fbcons.enable",
        kind: ContributorKind::Service,
        display_name: "Framebuffer console",
        description: "Fbcons console window service.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["fbcons"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["desktop"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/fbcons"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "desktop-export-rio",
        nix_option: "services.desktop.exportRemoteRio",
        kind: ContributorKind::Service,
        display_name: "Export remote rio",
        description: "Advertise and export the rio desktop over the mesh.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["beacon"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["desktop"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "audio",
        nix_option: "services.audio.enable",
        kind: ContributorKind::Service,
        display_name: "Audio",
        description: "Audio server; defaults on with desktop.",
        arches: ALL_ARCHES,
        hardware: &["audio"],
        required_packages: &[],
        optional_packages: &["audiomux"],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Follows("desktop"),
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &[],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "audio-mux",
        nix_option: "services.audio.mux.enable",
        kind: ContributorKind::Service,
        display_name: "Audio mux",
        description: "Audiomux mixer daemon; defaults on with audio.",
        arches: ALL_ARCHES,
        hardware: &["audio"],
        required_packages: &["audiomux"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Follows("audio"),
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/audiomux"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "audio-export",
        nix_option: "services.audio.exportSink",
        kind: ContributorKind::Service,
        display_name: "Audio export sink",
        description: "Advertise the audio sink beacon for remote playback.",
        arches: ALL_ARCHES,
        hardware: &["audio"],
        required_packages: &["beacon"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["audio"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/beacon"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "webfs",
        nix_option: "services.webfs.enable",
        kind: ContributorKind::Service,
        display_name: "WebFS",
        description: "HTTP/HTTPS filesystem; defaults on with desktop.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["webfs"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Follows("desktop"),
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/webfs"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "upas",
        nix_option: "services.upas.enable",
        kind: ContributorKind::Service,
        display_name: "UPAS mail",
        description: "Mail delivery tools and IMAP/SMTP server.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["upas", "upas-tools"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/upas"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "upas-imap",
        nix_option: "services.upas.imap.enable",
        kind: ContributorKind::Service,
        display_name: "UPAS IMAP",
        description: "IMAP listener sharing the upas binary.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &[],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["upas"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/upas"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "r9sl",
        nix_option: "services.r9sl.enable",
        kind: ContributorKind::Service,
        display_name: "r9sl microVM",
        description: "Waybridge microVM runtime requiring /dev/vm (#V).",
        arches: ALL_ARCHES,
        hardware: &["vmm"],
        required_packages: &["r9sl"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone", "join-existing"],
        unit_binaries: &["/bin/r9sl"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "dmz-web",
        nix_option: "services.dmz.web.enable",
        kind: ContributorKind::Service,
        display_name: "DMZ web",
        description: "DMZ web front-end role.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["dmz-web"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &["mesh-join"],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["company-seed"],
        unit_binaries: &["/bin/dmz-web"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "dmz-enroll",
        nix_option: "services.dmz.enroll.enable",
        kind: ContributorKind::Service,
        display_name: "DMZ enrollment",
        description: "Subordinate onboarding authority; requires attenuated groups.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["dmz-enroll"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &["mesh-join"],
        requires: &["mesh-authority"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["company-seed"],
        unit_binaries: &["/bin/dmz-enroll"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "dmz-edge",
        nix_option: "services.dmz.edge.enable",
        kind: ContributorKind::Service,
        display_name: "DMZ edge",
        description: "DMZ edge proxy role.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["dmz-edge"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &["mesh-join"],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["company-seed"],
        unit_binaries: &["/bin/dmz-edge"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "roads",
        nix_option: "services.roads.enable",
        kind: ContributorKind::Service,
        display_name: "Roads issuer",
        description: "OIDC-style issuer service; needs an issuer URL.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["roadssrv"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone", "company-seed"],
        unit_binaries: &["/bin/roadssrv"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "enrollsrv",
        nix_option: "services.enrollsrv.enable",
        kind: ContributorKind::Service,
        display_name: "Enrollment server",
        description: "Serves online/offline enrollment tickets; follows DMZ enroll.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["enrollsrv"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Follows("dmz-enroll"),
        selectable: true,
        topology: &["company-seed"],
        unit_binaries: &["/bin/enrollsrv"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "crlsync",
        nix_option: "services.crlsync.enable",
        kind: ContributorKind::Service,
        display_name: "CRL sync",
        description: "Pulls revoked certificates; defaults on for joined nodes.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["crlsync"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Follows("mesh-join"),
        selectable: true,
        topology: &["join-existing"],
        unit_binaries: &["/bin/crlsync"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "chat",
        nix_option: "services.chat.enable",
        kind: ContributorKind::Service,
        display_name: "Chat",
        description: "Chat service.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["chat-rs"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &["/bin/chat-rs"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "cc-agent-always",
        nix_option: "services.ccAgent.enable",
        kind: ContributorKind::Option,
        display_name: "Claude Code agent always",
        description: "Run the r9-cc agent continuously (services.ccAgent.enable = \"always\").",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["r9-cc"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone", "company-seed", "join-existing"],
        unit_binaries: &["/bin/r9-cc"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "auto-upgrade",
        nix_option: "system.autoUpgrade.enable",
        kind: ContributorKind::Service,
        display_name: "Auto upgrade",
        description: "Fleet pull agent watching the node configuration; defaults on join.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["r9-rebuild"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Follows("mesh-join"),
        selectable: true,
        topology: &["join-existing"],
        unit_binaries: &["/bin/r9-rebuild"],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "programs-git",
        nix_option: "programs.git.enable",
        kind: ContributorKind::Program,
        display_name: "Git",
        description: "r9-git and git config generation.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["r9-git"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::DefaultOn,
        selectable: true,
        topology: &["company-seed", "standalone", "join-existing"],
        unit_binaries: &[],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "programs-starship",
        nix_option: "programs.starship.enable",
        kind: ContributorKind::Program,
        display_name: "Starship prompt",
        description: "Starship prompt daemon and config; needs Nerd Fonts with desktop.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["r9-starship"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[ConditionalSourceTree {
            tree: NERD_FONT_SOURCE_TREE,
            requires: "desktop",
        }],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["company-seed", "standalone", "join-existing"],
        unit_binaries: &["/bin/starship"],
        startup_commands: &[],
        launch_assets: &["/lib/font/ttf"],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "programs-gfx05",
        nix_option: "programs.gfx05.enable",
        kind: ContributorKind::Program,
        display_name: "GFX-05",
        description: "GFX-05 graphics program.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &["gfx05"],
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &[],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    ContributorRecord {
        id: "programs-toolchain",
        nix_option: "programs.toolchain.enable",
        kind: ContributorKind::Program,
        display_name: "Self-hosting toolchain",
        description: "Rust/Clang toolchain packages selected by backend and clang flag.",
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages: &[],
        optional_packages: &[
            "rustc",
            "rustc-llvm",
            "rust-lld",
            "r9-build",
            "clang",
            "cargo",
            "apex-sysroot",
        ],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &[],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone", "company-seed", "join-existing"],
        unit_binaries: &[],
        startup_commands: &[],
        launch_assets: &[],
        initrd_packages: &[],
    },
    auto_start_contributor("app.acme", "Acme", &["acme"], &["acme"], "Acme text editor."),
    auto_start_contributor("app.sam", "Sam", &["sam"], &["sam"], "Sam editor and samterm."),
    auto_start_contributor("app.stats", "Stats", &["stats"], &["stats"], "System statistics window."),
    auto_start_contributor("app.clock", "Clock", &["clock"], &["clock"], "Analog clock window."),
    auto_start_contributor("app.faces", "Faces", &["faces"], &["faces"], "Faces mailbox notifier."),
    auto_start_contributor("app.winwatch", "Winwatch", &["winwatch"], &["winwatch"], "Window list."),
    auto_start_contributor("app.colors", "Colors", &["colors"], &["colors"], "Color palette viewer."),
    auto_start_contributor("app.vwhois", "Whois", &["vwhois"], &["vwhois"], "Whois lookup window."),
    auto_start_contributor("app.netmgr", "Netmgr", &["netmgr"], &["netmgr"], "Network manager window."),
    auto_start_contributor("app.paint", "Paint", &["paint"], &["paint"], "Paint canvas."),
    auto_start_contributor(
        "app.meshviz",
        "Meshviz",
        &["meshviz"],
        &["meshviz"],
        "Mesh telemetry visualizer.",
    ),
];

const fn auto_start_contributor(
    id: &'static str,
    display_name: &'static str,
    startup_commands: &'static [&'static str],
    required_packages: &'static [&'static str],
    description: &'static str,
) -> ContributorRecord {
    ContributorRecord {
        id,
        nix_option: "services.desktop.startupWindows",
        kind: ContributorKind::AutoStart,
        display_name,
        description,
        arches: ALL_ARCHES,
        hardware: &[],
        required_packages,
        optional_packages: &[],
        required_source_trees: &[],
        conditional_source_trees: &[],
        conflicts: &[],
        requires: &["desktop"],
        default: DefaultBehavior::Explicit,
        selectable: true,
        topology: &["standalone"],
        unit_binaries: &[],
        startup_commands,
        launch_assets: &[],
        initrd_packages: &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoStartAppRecord {
    pub id: &'static str,
    pub display_name: &'static str,
    pub command: &'static str,
    pub package: &'static str,
    pub description: &'static str,
}

pub const AUTO_START_APPS: &[AutoStartAppRecord] = &[
    AutoStartAppRecord {
        id: "app.acme",
        display_name: "Acme",
        command: "acme",
        package: "acme",
        description: "Acme text editor.",
    },
    AutoStartAppRecord {
        id: "app.sam",
        display_name: "Sam",
        command: "sam",
        package: "sam",
        description: "Sam editor and samterm.",
    },
    AutoStartAppRecord {
        id: "app.stats",
        display_name: "Stats",
        command: "stats",
        package: "stats",
        description: "System statistics window.",
    },
    AutoStartAppRecord {
        id: "app.clock",
        display_name: "Clock",
        command: "clock",
        package: "clock",
        description: "Analog clock window.",
    },
    AutoStartAppRecord {
        id: "app.faces",
        display_name: "Faces",
        command: "faces",
        package: "faces",
        description: "Faces mailbox notifier.",
    },
    AutoStartAppRecord {
        id: "app.winwatch",
        display_name: "Winwatch",
        command: "winwatch",
        package: "winwatch",
        description: "Window list.",
    },
    AutoStartAppRecord {
        id: "app.colors",
        display_name: "Colors",
        command: "colors",
        package: "colors",
        description: "Color palette viewer.",
    },
    AutoStartAppRecord {
        id: "app.vwhois",
        display_name: "Whois",
        command: "vwhois",
        package: "vwhois",
        description: "Whois lookup window.",
    },
    AutoStartAppRecord {
        id: "app.netmgr",
        display_name: "Netmgr",
        command: "netmgr",
        package: "netmgr",
        description: "Network manager window.",
    },
    AutoStartAppRecord {
        id: "app.paint",
        display_name: "Paint",
        command: "paint",
        package: "paint",
        description: "Paint canvas.",
    },
    AutoStartAppRecord {
        id: "app.meshviz",
        display_name: "Meshviz",
        command: "meshviz",
        package: "meshviz",
        description: "Mesh telemetry visualizer.",
    },
];

pub fn lookup_contributor(id: &str) -> Option<&'static ContributorRecord> {
    if let Some(record) = CONTRIBUTORS.iter().find(|record| record.id == id) {
        return Some(record);
    }
    let option_alias = id.strip_suffix(".enable").unwrap_or(id);
    CONTRIBUTORS.iter().find(|record| {
        record.nix_option == id
            || record.nix_option.strip_suffix(".enable").unwrap_or(record.nix_option) == option_alias
    })
}

pub fn lookup_auto_start_app(id: &str) -> Option<&'static AutoStartAppRecord> {
    AUTO_START_APPS
        .iter()
        .find(|record| record.id == id || record.command == id)
}

pub fn contributors_requiring_package(package: &str) -> Vec<&'static ContributorRecord> {
    CONTRIBUTORS
        .iter()
        .filter(|record| record.required_packages.contains(&package))
        .collect()
}

pub fn contributors_requiring_source_tree(tree: &str) -> Vec<&'static ContributorRecord> {
    CONTRIBUTORS
        .iter()
        .filter(|record| {
            record.required_source_trees.contains(&tree)
                || record.conditional_source_trees.iter().any(|cond| cond.tree == tree)
        })
        .collect()
}

pub fn contributors_requiring_binary(bin: &str) -> Vec<&'static ContributorRecord> {
    CONTRIBUTORS.iter().filter(|record| record.unit_binaries.contains(&bin)).collect()
}

pub fn normalized_bin(bin: &str) -> String {
    let mut value = bin.replace("/<objtype>", "").replace("<objtype>", "");
    if !value.starts_with('/') {
        value.insert(0, '/');
    }
    value
}

pub fn package_for_bin(bin: &str) -> Option<&'static PackageRecord> {
    let wanted = normalized_bin(bin);
    CATALOG.iter().find(|record| {
        record.bins.iter().any(|candidate| normalized_bin(candidate) == wanted)
    })
}

/// Closure of packages and source trees for a set of enabled contributor IDs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContributorClosure {
    pub packages: Vec<String>,
    pub source_trees: Vec<String>,
    pub initrd_packages: Vec<String>,
    pub unit_binaries: Vec<String>,
}

pub fn contributor_closure(enabled: &[&str]) -> ContributorClosure {
    let mut packages = Vec::new();
    let mut source_trees = Vec::new();
    let mut initrd_packages = Vec::new();
    let mut unit_binaries = Vec::new();
    let enabled_lookup = |id: &str| enabled.contains(&id);
    for record in CONTRIBUTORS {
        if !enabled_lookup(record.id) {
            continue;
        }
        packages.extend(record.required_packages.iter().map(|name| (*name).to_owned()));
        source_trees.extend(record.required_source_trees.iter().map(|name| (*name).to_owned()));
        initrd_packages.extend(record.initrd_packages.iter().map(|name| (*name).to_owned()));
        unit_binaries.extend(record.unit_binaries.iter().map(|path| (*path).to_owned()));
        for cond in record.conditional_source_trees {
            if enabled_lookup(cond.requires) {
                source_trees.push(cond.tree.to_owned());
            }
        }
    }
    fn dedup_sorted(values: &mut Vec<String>) {
        values.sort();
        values.dedup();
    }
    dedup_sorted(&mut packages);
    dedup_sorted(&mut source_trees);
    dedup_sorted(&mut initrd_packages);
    dedup_sorted(&mut unit_binaries);
    ContributorClosure { packages, source_trees, initrd_packages, unit_binaries }
}

/// Configuration flags that auto-wire role daemons into
/// `environment.systemPackages`, mirrored by `role_system_packages` in
/// `nix/pkgs/r9pkgs.nix`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoleAutoWire {
    pub cpu: bool,
    pub cpu_migration: bool,
    pub gpu: bool,
    pub gpu_infer: bool,
    pub venti: bool,
    pub fossil: bool,
    pub desktop: bool,
    pub desktop_plumber: bool,
    pub desktop_export_rio: bool,
    pub roads: bool,
    pub enrollsrv: bool,
    pub crlsync: bool,
    pub webfs: bool,
    pub upas: bool,
    pub desktop_bar: bool,
    pub desktop_fbcons: bool,
    pub audio_export_sink: bool,
    pub audio_mux: bool,
    pub chat: bool,
    pub r9sl: bool,
    pub cc_agent_always: bool,
    pub auto_upgrade: bool,
    pub discover: bool,
    pub mesh_authority: bool,
    pub dmz_web: bool,
    pub dmz_enroll: bool,
    pub dmz_edge: bool,
    pub git: bool,
    pub starship: bool,
    pub gfx05: bool,
    pub user_packages: Vec<String>,
}

impl RoleAutoWire {
    pub fn enabled_contributors(&self) -> Vec<&'static str> {
        let mut ids = Vec::new();
        let mut push = |flag: bool, id: &'static str| {
            if flag {
                ids.push(id);
            }
        };
        push(self.mesh_authority, "mesh-authority");
        push(self.discover, "mesh-discover");
        push(self.venti, "venti");
        push(self.fossil, "fossil");
        push(self.cpu, "cpu");
        push(self.cpu_migration, "cpu-migration");
        push(self.gpu, "gpu");
        push(self.gpu_infer, "gpu-infer");
        push(self.desktop, "desktop");
        push(self.desktop_plumber, "desktop-plumber");
        push(self.desktop_bar, "desktop-bar");
        push(self.desktop_fbcons, "desktop-fbcons");
        push(self.desktop_export_rio, "desktop-export-rio");
        push(self.audio_mux || self.audio_export_sink, "audio");
        push(self.audio_mux, "audio-mux");
        push(self.audio_export_sink, "audio-export");
        push(self.webfs, "webfs");
        push(self.upas, "upas");
        push(self.r9sl, "r9sl");
        push(self.dmz_web, "dmz-web");
        push(self.dmz_enroll, "dmz-enroll");
        push(self.dmz_edge, "dmz-edge");
        push(self.roads, "roads");
        push(self.enrollsrv, "enrollsrv");
        push(self.crlsync, "crlsync");
        push(self.chat, "chat");
        push(self.cc_agent_always, "cc-agent-always");
        push(self.auto_upgrade, "auto-upgrade");
        push(self.git, "programs-git");
        push(self.starship, "programs-starship");
        push(self.gfx05, "programs-gfx05");
        ids
    }
}

/// Packages staged for a canonical rexec service (`services.rexec.enable`):
/// nettools provides `rx`/`rexexec`/`listen`/`listen1`, cpusrv provides the
/// canonical admission handoff, and factotum provides the protected-profile
/// service.  Selecting packages never enables the TCP 17009 listener; the
/// service stays disabled unless `services.rexec.enable` is explicitly set.
pub const REXEC_SYSTEM_PACKAGES: &[&str] = &["nettools", "cpusrv", "factotum"];

/// Mirrored by `rexec_system_packages` in `nix/pkgs/r9pkgs.nix`.
pub fn rexec_system_packages(enable: bool) -> Vec<String> {
    if !enable {
        return Vec::new();
    }
    REXEC_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()).collect()
}

pub fn role_system_packages(selection: &RoleAutoWire) -> Vec<String> {
    role_system_packages_with_rexec(selection, false)
}

/// Role auto-wiring plus the canonical rexec packages when
/// `services.rexec.enable` is true.  Kept alongside `role_system_packages` so
/// existing callers are unchanged until the service schema passes the flag.
pub fn role_system_packages_with_rexec(selection: &RoleAutoWire, rexec: bool) -> Vec<String> {
    let enabled = selection.enabled_contributors();
    let mut packages = Vec::new();
    for record in CONTRIBUTORS {
        if !enabled.contains(&record.id) {
            continue;
        }
        packages.extend(record.required_packages.iter().map(|name| (*name).to_owned()));
    }
    for name in &selection.user_packages {
        if has_package(name) {
            packages.push(name.clone());
        }
    }
    packages.extend(rexec_system_packages(rexec));
    packages
}

/// Source/asset bundles auto-wired into `environment.sourceTrees`, mirrored
/// by `role_source_trees` in `nix/pkgs/r9pkgs.nix`.
pub fn role_source_trees(desktop: bool, ttf_font: bool, starship: bool) -> Vec<String> {
    let mut enabled = Vec::new();
    if desktop {
        enabled.push("desktop");
    }
    if ttf_font {
        enabled.push("desktop-font-ttf");
    }
    if starship {
        enabled.push("programs-starship");
    }
    contributor_closure(&enabled).source_trees
}

/// Source trees required by desktop appearance/assets beyond the fixed
/// `r9-fonts` tree: `r9-wallpapers` for `/lib/wallpaper/...` backgrounds and
/// the conditional Nerd Font tree for TTF fonts or Starship on desktop.
pub fn desktop_launch_source_trees(
    desktop: bool,
    ttf_font: bool,
    starship: bool,
    background_image: Option<&str>,
) -> Vec<String> {
    let mut trees = role_source_trees(desktop, ttf_font, starship);
    if desktop
        && background_image.is_some_and(|path| path.starts_with("/lib/wallpaper/"))
        && !trees.iter().any(|tree| tree == "r9-wallpapers")
    {
        trees.push("r9-wallpapers".to_owned());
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
