//! Build-unit graph and deterministic topological ordering with cycle reports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::features::ResolvedFeatures;
use crate::manifest::{BuildTarget, PackageId, TargetKind, WorkspaceLoad};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnitId {
    pub package: PackageId,
    pub kind: TargetKind,
    pub name: String,
}

impl fmt::Display for UnitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{}:{}]", self.package.short(), self.kind.label(), self.name)
    }
}

#[derive(Debug, Clone)]
pub struct BuildUnit {
    pub id: UnitId,
    pub package_id: PackageId,
    pub target: BuildTarget,
    pub features: BTreeSet<String>,
    pub dependencies: Vec<UnitId>,
    pub is_root: bool,
}

#[derive(Debug, Clone)]
pub struct UnitGraph {
    pub units: BTreeMap<UnitId, BuildUnit>,
    pub order: Vec<UnitId>,
}

#[derive(Debug, Clone)]
pub struct GraphError(pub String);

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GraphError {}

pub struct Selection<'a> {
    pub packages: &'a [PackageId],
    pub bin_filter: Option<&'a BTreeSet<String>>,
    pub lib_only: bool,
}

pub fn build_unit_graph(
    ws: &WorkspaceLoad,
    features: &ResolvedFeatures,
    selection: &Selection<'_>,
) -> Result<UnitGraph, GraphError> {
    let mut reachable: BTreeSet<PackageId> = BTreeSet::new();
    let mut stack: Vec<PackageId> = selection.packages.to_vec();
    while let Some(id) = stack.pop() {
        if !reachable.insert(id.clone()) {
            continue;
        }
        let pkg =
            ws.packages.get(&id).ok_or_else(|| GraphError(format!("unknown package {id}")))?;
        for (key, dep) in &pkg.dependencies {
            if !features.dependency_active(&id, key, dep.optional) {
                continue;
            }
            if !ws.packages.contains_key(&dep.package_id) {
                return Err(GraphError(format!(
                    "package {} depends on unloaded package {}",
                    id.short(),
                    dep.package_id
                )));
            }
            stack.push(dep.package_id.clone());
        }
    }

    let selected: BTreeSet<PackageId> = selection.packages.iter().cloned().collect();
    let mut units: BTreeMap<UnitId, BuildUnit> = BTreeMap::new();

    for pkg_id in &reachable {
        let pkg = &ws.packages[pkg_id];
        let lib = pkg.lib_target();
        if lib.is_none() && !selected.contains(pkg_id) {
            return Err(GraphError(format!(
                "dependency package {} has no library target",
                pkg_id.short()
            )));
        }
        if let Some(lib) = lib {
            let id = UnitId { package: pkg_id.clone(), kind: lib.kind, name: lib.name.clone() };
            units.insert(
                id.clone(),
                BuildUnit {
                    id,
                    package_id: pkg_id.clone(),
                    target: lib,
                    features: features.features_of(pkg_id),
                    dependencies: Vec::new(),
                    is_root: selected.contains(pkg_id),
                },
            );
        }
        if selected.contains(pkg_id) && !selection.lib_only {
            for target in pkg.targets() {
                if target.kind != TargetKind::Bin {
                    continue;
                }
                if let Some(filter) = selection.bin_filter {
                    if !filter.contains(&target.name) {
                        continue;
                    }
                }
                let id = UnitId {
                    package: pkg_id.clone(),
                    kind: TargetKind::Bin,
                    name: target.name.clone(),
                };
                units.insert(
                    id.clone(),
                    BuildUnit {
                        id,
                        package_id: pkg_id.clone(),
                        target,
                        features: features.features_of(pkg_id),
                        dependencies: Vec::new(),
                        is_root: true,
                    },
                );
            }
        }
    }

    if units.is_empty() {
        return Err(GraphError(
            "no buildable targets selected (no library/binary targets matched)".to_string(),
        ));
    }

    // Validate --bin filters matched something.
    if let Some(filter) = selection.bin_filter {
        for bin in filter {
            let found = units.values().any(|u| {
                u.id.kind == TargetKind::Bin
                    && u.id.name == *bin
                    && selected.contains(&u.package_id)
            });
            if !found {
                return Err(GraphError(format!(
                    "binary target `{bin}` was not found in the selected package(s)"
                )));
            }
        }
    }

    // Wire dependency edges now that every unit exists.
    let unit_ids: Vec<UnitId> = units.keys().cloned().collect();
    for unit_id in &unit_ids {
        let pkg_id = units[unit_id].package_id.clone();
        let pkg = &ws.packages[&pkg_id];
        let mut deps = Vec::new();
        for (key, dep) in &pkg.dependencies {
            if !features.dependency_active(&pkg_id, key, dep.optional) {
                continue;
            }
            let dep_pkg = &ws.packages[&dep.package_id];
            let dep_lib = dep_pkg.lib_target().ok_or_else(|| {
                GraphError(format!(
                    "dependency package {} (required by {}) has no library target",
                    dep.package_id.short(),
                    pkg_id.short()
                ))
            })?;
            let dep_unit = UnitId {
                package: dep.package_id.clone(),
                kind: dep_lib.kind,
                name: dep_lib.name.clone(),
            };
            if !units.contains_key(&dep_unit) {
                return Err(GraphError(format!(
                    "internal error: missing dependency unit {dep_unit}"
                )));
            }
            if !deps.contains(&dep_unit) {
                deps.push(dep_unit);
            }
            let _ = key;
        }
        if unit_id.kind == TargetKind::Bin {
            if let Some(lib) = pkg.lib_target() {
                if lib.kind == TargetKind::Lib {
                    let own_lib =
                        UnitId { package: pkg_id.clone(), kind: TargetKind::Lib, name: lib.name };
                    if units.contains_key(&own_lib) && !deps.contains(&own_lib) {
                        deps.push(own_lib);
                    }
                }
            }
        }
        deps.sort();
        units.get_mut(unit_id).unwrap().dependencies = deps;
    }

    let order = topo_sort(&units)?;
    Ok(UnitGraph { units, order })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Color {
    White,
    Gray,
    Black,
}

fn topo_sort(units: &BTreeMap<UnitId, BuildUnit>) -> Result<Vec<UnitId>, GraphError> {
    // First detect cycles with an explicit stack so the error names the path.
    let mut color: BTreeMap<UnitId, Color> =
        units.keys().map(|id| (id.clone(), Color::White)).collect();
    let mut stack: Vec<UnitId> = Vec::new();
    for start in units.keys() {
        if color[start] == Color::White {
            visit(start, units, &mut color, &mut stack)?;
        }
    }

    // Kahn's algorithm with a sorted ready set for deterministic order.
    let mut remaining_deps: BTreeMap<UnitId, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
    for (id, unit) in units {
        remaining_deps.insert(id.clone(), unit.dependencies.len());
        for dep in &unit.dependencies {
            dependents.entry(dep.clone()).or_default().push(id.clone());
        }
    }
    let mut ready: BTreeSet<UnitId> =
        remaining_deps.iter().filter(|(_, count)| **count == 0).map(|(id, _)| id.clone()).collect();
    let mut order = Vec::with_capacity(units.len());
    while let Some(id) = ready.pop_first() {
        order.push(id.clone());
        if let Some(deps) = dependents.get(&id) {
            for dependent in deps {
                let count = remaining_deps.get_mut(dependent).unwrap();
                *count -= 1;
                if *count == 0 {
                    ready.insert(dependent.clone());
                }
            }
        }
    }
    if order.len() != units.len() {
        return Err(GraphError("dependency cycle detected".to_string()));
    }
    Ok(order)
}

fn visit(
    node: &UnitId,
    units: &BTreeMap<UnitId, BuildUnit>,
    color: &mut BTreeMap<UnitId, Color>,
    stack: &mut Vec<UnitId>,
) -> Result<(), GraphError> {
    color.insert(node.clone(), Color::Gray);
    stack.push(node.clone());
    if let Some(unit) = units.get(node) {
        for dep in &unit.dependencies {
            match color.get(dep).copied().unwrap_or(Color::White) {
                Color::Gray => {
                    let start = stack.iter().position(|u| u == dep).unwrap_or(0);
                    let mut cycle: Vec<String> =
                        stack[start..].iter().map(|u| u.to_string()).collect();
                    cycle.push(dep.to_string());
                    return Err(GraphError(format!(
                        "dependency cycle detected: {}",
                        cycle.join(" -> ")
                    )));
                }
                Color::White => visit(dep, units, color, stack)?,
                Color::Black => {}
            }
        }
    }
    stack.pop();
    color.insert(node.clone(), Color::Black);
    Ok(())
}
