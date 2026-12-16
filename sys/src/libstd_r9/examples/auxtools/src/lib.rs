//! Plan 9 auth, aux and USB system helpers in safe Rust: the cron
//! scheduler, namespace files, the encrypted secret store, SNTP time
//! calibration, 9P tools and the USB protocol cores.

#![forbid(unsafe_code)]

pub mod antiword;
pub mod cli;
pub mod clog;
pub mod consolefs;
pub mod cron;
pub mod disksim;
pub mod flashfs;
pub mod getflags;
pub mod gpsfs;
pub mod misc;
pub mod mklatinkbd;
pub mod msexceltables;
pub mod mswordstrings;
pub mod newns;
pub mod ninep;
pub mod olefs;
pub mod plumber;
pub mod portmap;
pub mod searchfs;
pub mod secstore;
pub mod stub;
pub mod timesync;
pub mod usb;
pub mod util;

/// Every name the multi-call binary answers to.
pub const TOOLS: &[&str] = &[
    "9pcon",
    "antiword",
    "audio",
    "clog",
    "consolefs",
    "cron",
    "data2s",
    "depend",
    "disk",
    "disksim",
    "ether",
    "flashfs",
    "getflags",
    "gpsfs",
    "htmlsanitize",
    "kb",
    "lines",
    "mklatinkbd",
    "mkflashfs",
    "mouse",
    "msexceltables",
    "mswordstrings",
    "newns",
    "olefs",
    "plumber",
    "portmap",
    "print",
    "rdwr",
    "reboot",
    "searchfs",
    "secstore",
    "secstored",
    "serial",
    "statusbar",
    "stub",
    "timesync",
    "usbd",
    "usb/audio",
    "usb/disk",
    "usb/ether",
    "usb/kb",
    "usb/print",
    "usb/serial",
    "usb/usbd",
    "zero",
];

/// The tool `name` runs: itself when it is one, or any `h<tool>` the
/// images stage (`hcron`, `hsecstore`, `hnewns`, …).
pub fn canonical(name: &str) -> Option<&str> {
    if TOOLS.contains(&name) {
        return Some(name);
    }
    name.strip_prefix('h').filter(|tool| TOOLS.contains(tool))
}

/// Run one tool with its operands; the answer is the exit status.
pub fn run(tool: &str, args: &[String]) -> i32 {
    if let Some(short) = tool.strip_prefix("usb/") {
        return cli::dispatch(short, args);
    }
    cli::dispatch(tool, args)
}

#[cfg(test)]
mod tests {
    use super::{TOOLS, canonical};

    #[test]
    fn the_images_h_prefixed_names_are_aliases() {
        assert_eq!(canonical("secstore"), Some("secstore"));
        assert_eq!(canonical("hsecstore"), Some("secstore"));
        assert_eq!(canonical("hsecstored"), Some("secstored"));
        assert_eq!(canonical("hcron"), Some("cron"));
        assert_eq!(canonical("hnewns"), Some("newns"));
        assert_eq!(canonical("hnotatool"), None);
        // No ticket server is ported, so tcp9902 and hauthsrv run nothing.
        assert_eq!(canonical("tcp9902"), None);
        assert_eq!(canonical("hauthsrv"), None);
        assert!(TOOLS.contains(&"secstore"));
        assert_eq!(canonical("plumber"), Some("plumber"));
    }
}
