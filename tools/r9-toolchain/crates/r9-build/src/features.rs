//! Cargo feature resolution (simple, documented global unification per package).
//!
//! Features are unified across all enabled dependents of a package: if any
//! dependency edge enables a feature of a package, that feature is enabled
//! for every compilation of that package in this build.  Optional dependency
//! activation (`dep:name`, implicit optional dependency features and
//! `dep/feature` / `dep?/feature`) is handled to a fixed point.

use std::collections::{BTreeMap, BTreeSet};

use crate::manifest::{PackageId, WorkspaceLoad};

#[derive(Debug, Clone, Default)]
pub struct ResolvedFeatures {
    /// Active feature names per package (also the `cfg(feature = ...)` set).
    pub features: BTreeMap<PackageId, BTreeSet<String>>,
    /// Active dependency keys per package (including non-optional ones after
    /// dependency propagation; optional ones only if activated).
    pub active_dependencies: BTreeMap<PackageId, BTreeSet<String>>,
}

impl ResolvedFeatures {
    pub fn features_of(&self, id: &PackageId) -> BTreeSet<String> {
        self.features.get(id).cloned().unwrap_or_default()
    }

    pub fn dependency_active(&self, id: &PackageId, key: &str, optional: bool) -> bool {
        !optional || self.active_dependencies.get(id).is_some_and(|set| set.contains(key))
    }
}

pub fn resolve_features(
    ws: &WorkspaceLoad,
    roots: &[PackageId],
    cli_features: &[String],
    no_default_features: bool,
) -> Result<ResolvedFeatures, String> {
    let mut features: BTreeMap<PackageId, BTreeSet<String>> = BTreeMap::new();
    let mut active_deps: BTreeMap<PackageId, BTreeSet<String>> = BTreeMap::new();

    for root in roots {
        if !ws.packages.contains_key(root) {
            return Err(format!("unknown package {root}"));
        }
        features.entry(root.clone()).or_default();
    }

    if !no_default_features {
        for root in roots {
            let pkg = &ws.packages[root];
            if pkg.manifest.features.contains_key("default") {
                features.entry(root.clone()).or_default().insert("default".to_string());
            }
        }
    }

    for feature in cli_features {
        if feature.is_empty() {
            continue;
        }
        let mut accepted = false;
        for root in roots {
            let pkg = &ws.packages[root];
            let known = pkg.manifest.features.contains_key(feature)
                || pkg.dependencies.get(feature).is_some_and(|d| d.optional)
                    && !implicit_feature_suppressed(pkg, feature);
            if known {
                features.entry(root.clone()).or_default().insert(feature.clone());
                accepted = true;
            }
        }
        if !accepted {
            let names: Vec<String> = roots.iter().map(|id| id.short()).collect();
            return Err(format!(
                "feature `{feature}` is not defined for selected package(s) [{}]",
                names.join(", ")
            ));
        }
    }

    loop {
        let mut changed = false;
        let pkg_ids: Vec<PackageId> = features.keys().cloned().collect();
        for pkg_id in pkg_ids {
            let pkg = &ws.packages[&pkg_id];
            let active: Vec<String> = features[&pkg_id].iter().cloned().collect();
            for feature in active {
                if let Some(items) = pkg.manifest.features.get(&feature) {
                    for item in items {
                        changed |=
                            apply_feature_item(ws, &pkg_id, item, &mut features, &mut active_deps)?;
                    }
                } else if let Some(dep) = pkg.dependencies.get(&feature) {
                    if dep.optional && !implicit_feature_suppressed(pkg, &feature) {
                        changed |=
                            active_deps.entry(pkg_id.clone()).or_default().insert(feature.clone());
                    } else {
                        return Err(format!(
                            "package {} has no feature `{feature}`",
                            pkg_id.short()
                        ));
                    }
                } else {
                    return Err(format!("package {} has no feature `{feature}`", pkg_id.short()));
                }
            }
            // Non-optional dependencies are always active; optional ones only
            // once activated.
            for (key, dep) in &pkg.dependencies {
                let enabled =
                    !dep.optional || active_deps.get(&pkg_id).is_some_and(|set| set.contains(key));
                if !enabled {
                    continue;
                }
                active_deps.entry(pkg_id.clone()).or_default().insert(key.clone());
                let dep_is_new = !features.contains_key(&dep.package_id);
                let dep_features = features.entry(dep.package_id.clone()).or_default();
                changed |= dep_is_new;
                if dep.default_features {
                    let dep_pkg = &ws.packages[&dep.package_id];
                    if dep_pkg.manifest.features.contains_key("default") {
                        changed |= dep_features.insert("default".to_string());
                    }
                }
                for requested in &dep.features {
                    changed |= dep_features.insert(requested.clone());
                }
            }
        }
        if !changed {
            break;
        }
    }

    Ok(ResolvedFeatures { features, active_dependencies: active_deps })
}

fn apply_feature_item(
    ws: &WorkspaceLoad,
    pkg_id: &PackageId,
    item: &str,
    features: &mut BTreeMap<PackageId, BTreeSet<String>>,
    active_deps: &mut BTreeMap<PackageId, BTreeSet<String>>,
) -> Result<bool, String> {
    let pkg = &ws.packages[pkg_id];
    if let Some(dep_name) = item.strip_prefix("dep:") {
        if !pkg.dependencies.contains_key(dep_name) {
            return Err(format!(
                "package {} feature references unknown dependency `{dep_name}`",
                pkg_id.short()
            ));
        }
        return Ok(active_deps.entry(pkg_id.clone()).or_default().insert(dep_name.to_string()));
    }
    if let Some((dep_part, dep_feature)) = item.split_once('/') {
        let (dep_name, conditional) = match dep_part.strip_suffix('?') {
            Some(name) => (name, true),
            None => (dep_part, false),
        };
        let dep = pkg.dependencies.get(dep_name).ok_or_else(|| {
            format!(
                "package {} feature `{item}` references unknown dependency `{dep_name}`",
                pkg_id.short()
            )
        })?;
        if conditional {
            let enabled =
                !dep.optional || active_deps.get(pkg_id).is_some_and(|set| set.contains(dep_name));
            if !enabled {
                return Ok(false);
            }
        } else {
            active_deps.entry(pkg_id.clone()).or_default().insert(dep_name.to_string());
        }
        let changed =
            features.entry(dep.package_id.clone()).or_default().insert(dep_feature.to_string());
        return Ok(changed);
    }
    if pkg.manifest.features.contains_key(item) {
        return Ok(features.entry(pkg_id.clone()).or_default().insert(item.to_string()));
    }
    if let Some(dep) = pkg.dependencies.get(item) {
        if dep.optional && !implicit_feature_suppressed(pkg, item) {
            let mut changed =
                active_deps.entry(pkg_id.clone()).or_default().insert(item.to_string());
            changed |= features.entry(pkg_id.clone()).or_default().insert(item.to_string());
            return Ok(changed);
        }
    }
    Err(format!(
        "package {} feature `{item}` is not defined and is not an optional dependency",
        pkg_id.short()
    ))
}

fn implicit_feature_suppressed(pkg: &crate::manifest::Package, dep: &str) -> bool {
    pkg.manifest
        .features
        .values()
        .any(|items| items.iter().any(|item| item.strip_prefix("dep:") == Some(dep)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Workspace;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir()
            .join(format!("r9-build-features-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn optional_dependency_and_feature_propagation() {
        let root = temp_dir("prop");
        for (name, toml) in [
            (
                "app",
                r#"
[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
liba = { path = "../liba", optional = true }
libb = { path = "../libb" }

[features]
default = []
extras = ["liba", "liba/boost", "libb/extra"]
"#,
            ),
            (
                "liba",
                r#"
[package]
name = "liba"
version = "0.1.0"
edition = "2021"

[features]
boost = []
"#,
            ),
            (
                "libb",
                r#"
[package]
name = "libb"
version = "0.1.0"
edition = "2021"

[features]
default = ["base"]
base = []
extra = []
"#,
            ),
        ] {
            let dir = root.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(dir.join("src/lib.rs"), "").unwrap();
            fs::write(dir.join("Cargo.toml"), toml.trim_start()).unwrap();
        }
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\", \"liba\", \"libb\"]\n",
        )
        .unwrap();
        let ws = Workspace::load(&root.join("Cargo.toml"), &[]).unwrap();
        let app = ws.members["app"].clone();
        let liba = ws.members["liba"].clone();
        let libb = ws.members["libb"].clone();

        let plain = resolve_features(&ws, &[app.clone()], &[], false).unwrap();
        assert!(!plain.dependency_active(&app, "liba", true));
        assert!(plain.dependency_active(&app, "libb", false));
        assert!(plain.features_of(&libb).contains("base"));

        let with_extras =
            resolve_features(&ws, &[app.clone()], &["extras".to_string()], true).unwrap();
        assert!(with_extras.active_dependencies[&app].contains("liba"));
        assert!(with_extras.features_of(&app).contains("extras"));
        assert!(with_extras.features_of(&liba).contains("boost"));
        assert!(with_extras.features_of(&libb).contains("extra"));

        let err = resolve_features(&ws, &[app.clone()], &["nope".to_string()], false).unwrap_err();
        assert!(err.contains("not defined"));
        let _ = (liba, libb);
        fs::remove_dir_all(&root).unwrap();
    }
}
