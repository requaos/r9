//! `cpusrv`'s pure core: `/mnt/cpu` clone state (Phase 1 is meshsession's),
//! generation-1 cutover, and the isolated child script.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

/// The `9P2000.aead` bootstrap, which lives in [`meshsession::ninep`].
pub mod bootstrap_srv {
    pub use meshsession::ninep::*;
}
pub mod cpu_handler;
pub mod cpu_vfs;
pub mod gen1_bridge;
pub mod namespace_spawn;
pub mod sealed_session;

/// The image's names for the daemon: `/amd64/bin/cpu` and its `hcpu`
/// helper are the CPU service's entry points.
pub fn canonical(name: &str) -> Option<&'static str> {
    match name {
        "cpusrv" | "cpu" | "hcpu" => Some("cpusrv"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::canonical;

    #[test]
    fn the_images_cpu_names_are_aliases() {
        assert_eq!(canonical("cpusrv"), Some("cpusrv"));
        assert_eq!(canonical("cpu"), Some("cpusrv"));
        assert_eq!(canonical("hcpu"), Some("cpusrv"));
        assert_eq!(canonical("hnotatool"), None);
    }
}
