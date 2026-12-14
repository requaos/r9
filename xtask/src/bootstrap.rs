//! The carried Plan 9 bootstrap supply (RETIRE-04, Phase 16).
//!
//! `sys/bootstrap/` is a self-contained mirror of the tree layout the
//! image engine and the ureg drift gate read: the six carried compilers,
//! their arch headers, `libc.a`, the pinned Plan 9 `sys/include`, and the
//! tier-1/netaddr fixtures. No environment variable names it, and no
//! external checkout is consulted.

use std::path::{Path, PathBuf};

use crate::{Arch, Result};

/// The supply root for `arch`. The layout mirrors the retired Harvey tree
/// (`<root>/<arch>/include/ureg.h`, `<root>/build/aarch64/netaddr.rc`), so
/// the consumers keep their tree-relative paths.
pub fn dir(_arch: Arch) -> Result<PathBuf> {
    Ok(workspace_root().join("sys/bootstrap"))
}

/// The workspace root (`xtask/`'s parent).
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(1)
        .expect("xtask/ always has a parent workspace root")
        .to_path_buf()
}
