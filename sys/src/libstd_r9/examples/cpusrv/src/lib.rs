//! `cpusrv` and `cpu`: r9's mesh cpu service and its client, with Harvey
//! cpu's session semantics (`/mnt/term`, `rc -lc cmd`, notes) inside the
//! sealed channel.  The handshake is [`meshsession`]'s.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

/// The canonical verified client identity and bootstrap types.
pub mod bootstrap_srv {
    pub use meshsession::ninep::AuthenticatedClientIdentity;
}
pub mod admission;
pub mod client;
pub mod cpu_handler;
pub mod cpu_vfs;
pub mod gen1_bridge;
pub mod import;
pub mod namespace_spawn;
pub mod notefs;
pub mod pump;
pub mod sealed_session;
pub mod session;
pub mod session_spec;

#[cfg(test)]
mod e2e;

/// What this binary runs as: the client under `cpu`/`hcpu`, the daemon
/// under `cpusrv`, the mesh import under `import`/`himport`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Program {
    Client,
    Server,
    Import,
}

/// The names this binary answers to.
pub const TOOLS: &[&str] = &["cpusrv", "cpu", "import"];

/// The tool `name` runs: itself, or the images' `h<tool>`.
pub fn canonical(name: &str) -> Option<&'static str> {
    let find = |n: &str| TOOLS.iter().copied().find(|t| *t == n);
    find(name).or_else(|| name.strip_prefix('h').and_then(find))
}

/// The program `name` (argv[0]'s last element) runs.
pub fn program(name: &str) -> Option<Program> {
    match canonical(name)? {
        "cpu" => Some(Program::Client),
        "cpusrv" => Some(Program::Server),
        "import" => Some(Program::Import),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_images_cpu_names_are_the_client() {
        assert_eq!(program("cpusrv"), Some(Program::Server));
        assert_eq!(program("cpu"), Some(Program::Client));
        assert_eq!(program("hcpu"), Some(Program::Client));
        assert_eq!(canonical("hcpu"), Some("cpu"));
        assert_eq!(program("himport"), Some(Program::Import));
        assert_eq!(program("hnotatool"), None);
    }
}
