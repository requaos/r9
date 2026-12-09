//! Pluggable source loading and deterministic Nix path normalization.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;

use crate::error::NixCfgError;

/// Retrieves a module's source by logical path.  Implementations must not
/// perform network access; `/n/dom/...` and `/n/venti/...` are ordinary
/// already-mounted filesystem paths on r9.
pub trait SourceLoader {
    fn read_to_string(&self, canonical_path: &str) -> Result<String, NixCfgError>;
}

/// Host/r9 filesystem loader.  `venti://<score>` shorthand is translated to
/// Plan 9's mounted `/n/venti/<score>` path; the evaluator never fetches.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdFsLoader;

impl SourceLoader for StdFsLoader {
    fn read_to_string(&self, canonical_path: &str) -> Result<String, NixCfgError> {
        let resolved = if let Some(rest) = canonical_path.strip_prefix("venti://") {
            let score = rest.split('@').next().unwrap_or(rest);
            format!("/n/venti/{score}")
        } else {
            canonical_path.to_owned()
        };
        fs::read_to_string(&resolved)
            .map_err(|e| NixCfgError::Io { path: resolved, reason: e.to_string() })
    }
}

/// Deterministic in-memory filesystem for host unit tests, `xtask` parity
/// checks, and `cmd/inst` drafts.
#[derive(Clone, Debug, Default)]
pub struct MemoryLoader {
    files: BTreeMap<String, String>,
}

impl MemoryLoader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, path: impl Into<String>, contents: impl Into<String>) {
        let path = normalize_nix_path(&path.into());
        self.files.insert(path, contents.into());
    }

    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(&normalize_nix_path(path))
    }

    pub fn files(&self) -> &BTreeMap<String, String> {
        &self.files
    }
}

impl SourceLoader for MemoryLoader {
    fn read_to_string(&self, canonical_path: &str) -> Result<String, NixCfgError> {
        let key = normalize_nix_path(canonical_path);
        self.files.get(&key).cloned().ok_or_else(|| NixCfgError::Io {
            path: key,
            reason: "file not found in MemoryLoader".to_owned(),
        })
    }
}

/// Resolves `./hardware.nix` or `../profiles/common.nix` relative to
/// `base_file` without calling `realpath` or any other syscall.
pub fn resolve_import_path(base_file: &str, raw_target: &str) -> String {
    if raw_target.starts_with("venti://") || raw_target.starts_with('/') {
        return normalize_nix_path(raw_target);
    }
    let parent = match base_file.rfind('/') {
        Some(0) => "/",
        Some(idx) => &base_file[..idx],
        None => "",
    };
    if parent.is_empty() {
        normalize_nix_path(raw_target)
    } else {
        normalize_nix_path(&format!("{parent}/{raw_target}"))
    }
}

/// Normalizes a Nix path lexically: collapses `.` and duplicate slashes,
/// resolves `..` without escaping an absolute root, and leaves `venti://`
/// URIs untouched.
pub fn normalize_nix_path(p: &str) -> String {
    if p.starts_with("venti://") {
        return p.to_owned();
    }
    if p.is_empty() {
        return String::new();
    }
    let absolute = p.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for segment in p.split('/') {
        match segment {
            "" | "." => {}
            ".." => match stack.last() {
                Some(last) if *last != ".." => {
                    stack.pop();
                }
                _ if !absolute => stack.push(".."),
                _ => {}
            },
            other => stack.push(other),
        }
    }
    let joined = stack.join("/");
    if absolute { format!("/{joined}") } else { joined }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_relative_dot_segments() {
        assert_eq!(normalize_nix_path("./profiles/../common.nix"), "common.nix");
        assert_eq!(normalize_nix_path("a/./b//c"), "a/b/c");
        assert_eq!(normalize_nix_path("./hardware.nix"), "hardware.nix");
    }

    #[test]
    fn normalizes_parent_segments_without_escaping_absolute_root() {
        assert_eq!(
            normalize_nix_path("/cfg/r9/../r9/configuration.nix"),
            "/cfg/r9/configuration.nix"
        );
        assert_eq!(normalize_nix_path("/../../etc/passwd"), "/etc/passwd");
        assert_eq!(normalize_nix_path("../../x"), "../../x");
        assert_eq!(normalize_nix_path("a/../../b"), "../b");
    }

    #[test]
    fn normalizes_n_dom_and_venti_paths() {
        assert_eq!(
            normalize_nix_path("/n/dom/acme.r9/profiles/./datacenter-common.nix"),
            "/n/dom/acme.r9/profiles/datacenter-common.nix"
        );
        assert_eq!(
            normalize_nix_path("venti://abc123@10.0.0.1:17034"),
            "venti://abc123@10.0.0.1:17034"
        );
    }

    #[test]
    fn resolves_relative_imports_against_the_importing_file() {
        assert_eq!(
            resolve_import_path("/cfg/r9/configuration.nix", "./hardware.nix"),
            "/cfg/r9/hardware.nix"
        );
        assert_eq!(
            resolve_import_path("/n/dom/acme.r9/nodes/gpu04.nix", "../profiles/common.nix"),
            "/n/dom/acme.r9/profiles/common.nix"
        );
        assert_eq!(resolve_import_path("configuration.nix", "./hardware.nix"), "hardware.nix");
    }

    #[test]
    fn absolute_and_venti_imports_ignore_the_base_file() {
        assert_eq!(
            resolve_import_path("/cfg/r9/configuration.nix", "/n/dom/acme.r9/profiles/common.nix"),
            "/n/dom/acme.r9/profiles/common.nix"
        );
        assert_eq!(
            resolve_import_path("/cfg/r9/configuration.nix", "venti://deadbeef"),
            "venti://deadbeef"
        );
    }

    #[test]
    fn memory_loader_round_trips_and_normalizes_keys() {
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/./hardware.nix", "{ ... }: { }");
        assert!(loader.contains("/cfg/r9/hardware.nix"));
        assert_eq!(loader.read_to_string("/cfg/r9/hardware.nix").unwrap(), "{ ... }: { }");
    }

    #[test]
    fn memory_loader_reports_missing_files_with_the_normalized_path() {
        let loader = MemoryLoader::new();
        let err = loader.read_to_string("/cfg/r9/./missing.nix").unwrap_err();
        match err {
            NixCfgError::Io { path, .. } => assert_eq!(path, "/cfg/r9/missing.nix"),
            other => panic!("expected io error, got {other:?}"),
        }
    }

    #[test]
    fn std_fs_loader_reads_a_real_file() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "r9-nixcfg-loader-{}-{}.nix",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::write(&path, "{ x = 1; }").unwrap();
        let loaded = StdFsLoader.read_to_string(path.to_str().unwrap()).unwrap();
        assert_eq!(loaded, "{ x = 1; }");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn std_fs_loader_never_fetches_venti_scores() {
        let err = StdFsLoader
            .read_to_string(
                "venti://0000000000000000000000000000000000000000000000000000000000000000",
            )
            .unwrap_err();
        match err {
            NixCfgError::Io { path, .. } => assert!(path.starts_with("/n/venti/")),
            other => panic!("expected io error, got {other:?}"),
        }
    }
}
