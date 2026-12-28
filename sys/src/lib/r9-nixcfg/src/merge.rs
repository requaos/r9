//! Static import discovery and the demand-driven module fixed point.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use rnix::ast::{Entry, Expr, HasEntry};
use rowan::ast::AstNode;

use crate::error::{NixCfgError, SourceSpan};
use crate::eval::{
    EmptyFixpoint, Env, EvalBudget, FixpointInterface, deep_eq_forced, eval_expr,
    evaluate_module_root, force_value,
};
use crate::imports::{SourceLoader, normalize_nix_path, resolve_import_path};
use crate::parser::{parse_nix_source, span_of_offset};
use crate::schema::{self, DefaultRule, LeafType};
use crate::value::{AnnotatedValue, AttrPath, Combinator, NixValue, Priority, SharedSource};

#[derive(Clone, Debug)]
struct WeightedDef {
    priority: Priority,
    value: NixValue,
    span: SourceSpan,
}

pub struct ModuleFixpoint {
    modules: Vec<SharedSource>,
    env: Env,
    default_arch: String,
    memo: BTreeMap<AttrPath, NixValue>,
    visiting: Vec<AttrPath>,
    defs_cache: BTreeMap<AttrPath, Vec<WeightedDef>>,
    root_cache: Vec<Option<(NixValue, SourceSpan)>>,
}

impl std::fmt::Debug for ModuleFixpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleFixpoint")
            .field("modules", &self.module_paths())
            .field("default_arch", &self.default_arch)
            .finish_non_exhaustive()
    }
}

impl ModuleFixpoint {
    /// Loads `entry_path` and every statically declared `imports` target in
    /// deterministic depth-first order.  Imported modules precede their
    /// importer, matching NixOS `collectModules`.
    pub fn load_closure(
        loader: &dyn SourceLoader,
        entry_path: &str,
        default_arch: &str,
    ) -> Result<Self, NixCfgError> {
        let arch =
            schema::normalize_arch(default_arch).ok_or_else(|| NixCfgError::SchemaInvariant {
                code: "E_INVALID_ARCH",
                message: format!(
                    "unsupported default arch '{default_arch}' (expected x86_64, aarch64 or riscv64)"
                ),
            })?;
        let env = Env::root_module_env(arch);
        let mut modules = Vec::new();
        let mut active_stack = Vec::new();
        let mut seen = BTreeSet::new();
        Self::collect_imports_dfs(
            loader,
            &normalize_nix_path(entry_path),
            &env,
            &mut active_stack,
            &mut seen,
            &mut modules,
        )?;
        let root_cache = vec![None; modules.len()];
        Ok(Self {
            modules,
            env,
            default_arch: arch.to_owned(),
            memo: BTreeMap::new(),
            visiting: Vec::new(),
            defs_cache: BTreeMap::new(),
            root_cache,
        })
    }

    pub fn module_paths(&self) -> Vec<&str> {
        self.modules.iter().map(|module| module.path.as_str()).collect()
    }

    pub fn default_arch(&self) -> &str {
        &self.default_arch
    }

    /// Evaluates the complete merged configuration into a concrete tree with
    /// every declared default applied.
    pub fn evaluate_all(&mut self) -> Result<NixValue, NixCfgError> {
        let mut budget = EvalBudget::default();
        self.materialize_subtree(&[], &mut budget)
    }

    fn collect_imports_dfs(
        loader: &dyn SourceLoader,
        canonical_path: &str,
        env: &Env,
        active_stack: &mut Vec<String>,
        seen: &mut BTreeSet<String>,
        out_modules: &mut Vec<SharedSource>,
    ) -> Result<(), NixCfgError> {
        if active_stack.iter().any(|path| path.as_str() == canonical_path) {
            let mut chain = active_stack.clone();
            chain.push(canonical_path.to_owned());
            return Err(NixCfgError::ImportCycle { chain });
        }

        let raw = loader.read_to_string(canonical_path)?;
        let parsed = parse_nix_source(canonical_path, raw)?;

        let dedup_key = format!("{canonical_path}:{}", parsed.blake3_hex);
        if !seen.insert(dedup_key) {
            return Ok(());
        }

        active_stack.push(canonical_path.to_owned());
        let import_targets = extract_static_imports(&parsed, env)?;
        for target in import_targets {
            Self::collect_imports_dfs(loader, &target, env, active_stack, seen, out_modules)?;
        }
        active_stack.pop();
        out_modules.push(parsed);
        Ok(())
    }

    fn module_root(
        &mut self,
        index: usize,
        budget: &mut EvalBudget,
    ) -> Result<(NixValue, SourceSpan), NixCfgError> {
        if let Some((value, span)) = &self.root_cache[index] {
            return Ok((value.clone(), span.clone()));
        }
        let module = self.modules[index].clone();
        let env = self.env.clone();
        let (value, span) = evaluate_module_root(&module, &env, self, budget)?;
        self.root_cache[index] = Some((value.clone(), span.clone()));
        Ok((value, span))
    }

    fn collect_definitions_at(
        &mut self,
        path: &[String],
        budget: &mut EvalBudget,
    ) -> Result<Vec<WeightedDef>, NixCfgError> {
        if let Some(cached) = self.defs_cache.get(path) {
            return Ok(cached.clone());
        }

        let mut collected = Vec::new();
        for index in 0..self.modules.len() {
            let (root, root_span) = self.module_root(index, budget)?;
            self.descend_and_unwrap(
                root,
                Priority::NORMAL,
                root_span,
                path,
                0,
                budget,
                &mut collected,
            )?;
        }

        if path.is_empty() {
            for definition in &mut collected {
                if let NixValue::Attrs(map) = &mut definition.value {
                    map.remove("imports");
                }
            }
        }

        self.defs_cache.insert(path.to_vec(), collected.clone());
        Ok(collected)
    }

    #[allow(clippy::too_many_arguments)]
    fn descend_and_unwrap(
        &mut self,
        value: NixValue,
        priority: Priority,
        span: SourceSpan,
        path: &[String],
        depth: usize,
        budget: &mut EvalBudget,
        out: &mut Vec<WeightedDef>,
    ) -> Result<(), NixCfgError> {
        let remaining = &path[depth..];
        let value = force_value(value, self, budget, 0)?;
        match value {
            NixValue::Combinator(Combinator::Override {
                priority: new_priority,
                body,
                span: new_span,
            }) => self.descend_and_unwrap(*body, new_priority, new_span, path, depth, budget, out),
            NixValue::Combinator(Combinator::Merge { items, .. }) => {
                for item in items {
                    self.descend_and_unwrap(
                        item,
                        priority,
                        span.clone(),
                        path,
                        depth,
                        budget,
                        out,
                    )?;
                }
                Ok(())
            }
            NixValue::Combinator(Combinator::If { cond, body, span: if_span }) => {
                let condition = force_value(*cond, self, budget, 0)?;
                match condition {
                    NixValue::Bool(true) => {
                        self.descend_and_unwrap(*body, priority, if_span, path, depth, budget, out)
                    }
                    // Nix pushes mkIf down before checking options, so a false body is still key-checked.
                    NixValue::Bool(false) => self.check_closed_keys(*body, &path[..depth], budget),
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "lib.mkIf".to_owned(),
                        expected: "bool",
                        found: other.type_name().to_owned(),
                        span: Some(if_span),
                    }),
                }
            }
            NixValue::Attrs(mut map) => {
                if remaining.is_empty() {
                    out.push(WeightedDef { priority, value: NixValue::Attrs(map), span });
                    return Ok(());
                }
                let head = &remaining[0];
                if let Some(annotated) = map.remove(head) {
                    self.descend_and_unwrap(
                        annotated.value,
                        priority,
                        annotated.span,
                        path,
                        depth + 1,
                        budget,
                        out,
                    )?;
                }
                Ok(())
            }
            NixValue::ConfigView { prefix } => {
                let mut target = prefix;
                target.extend_from_slice(remaining);
                let resolved = self.resolve_config_path(&target, &span, budget)?;
                let depth = target.len();
                self.descend_and_unwrap(resolved, priority, span, &target, depth, budget, out)
            }
            leaf => {
                if remaining.is_empty() {
                    out.push(WeightedDef { priority, value: leaf, span });
                    Ok(())
                } else {
                    Err(NixCfgError::TypeMismatch {
                        attr_path: remaining.join("."),
                        expected: "attrset",
                        found: leaf.type_name().to_owned(),
                        span: Some(span),
                    })
                }
            }
        }
    }

    fn resolve_def_value(
        &mut self,
        definition: &WeightedDef,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        self.resolve_value(definition.value.clone(), &definition.span, budget)
    }

    fn resolve_value(
        &mut self,
        value: NixValue,
        span: &SourceSpan,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        let value = force_value(value, self, budget, 0)?;
        match value {
            NixValue::ConfigView { prefix } => self.resolve_config_path(&prefix, span, budget),
            other => Ok(other),
        }
    }

    fn merge_definitions(
        &mut self,
        path: &[String],
        definitions: Vec<WeightedDef>,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        if schema::is_group(path) {
            for definition in &definitions {
                let value = self.resolve_def_value(definition, budget)?;
                if !matches!(value, NixValue::Attrs(_)) {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: path.join("."),
                        expected: "attrset",
                        found: value.type_name().to_owned(),
                        span: Some(definition.span.clone()),
                    });
                }
            }
            return Ok(NixValue::ConfigView { prefix: path.to_vec() });
        }

        let best_priority = definitions
            .iter()
            .map(|definition| definition.priority)
            .min()
            .unwrap_or(Priority::NORMAL);
        let winners: Vec<&WeightedDef> =
            definitions.iter().filter(|definition| definition.priority == best_priority).collect();

        if let Some(leaf_type) = schema::leaf_type(path) {
            if is_attrs_leaf(leaf_type) {
                let mut maps = Vec::new();
                for definition in &winners {
                    let value = self.resolve_def_value(definition, budget)?;
                    match value {
                        NixValue::Attrs(map) => maps.push((map, definition.span.clone())),
                        other => {
                            return Err(NixCfgError::TypeMismatch {
                                attr_path: path.join("."),
                                expected: "attrset",
                                found: other.type_name().to_owned(),
                                span: Some(definition.span.clone()),
                            });
                        }
                    }
                }
                let merged = self.merge_attr_maps(path, &maps, best_priority, budget)?;
                return Ok(NixValue::Attrs(merged));
            }
            if is_list_leaf(leaf_type) {
                let mut items = Vec::new();
                for definition in &winners {
                    let value = self.resolve_def_value(definition, budget)?;
                    match value {
                        NixValue::List(values) => items.extend(values),
                        other => {
                            return Err(NixCfgError::TypeMismatch {
                                attr_path: path.join("."),
                                expected: expected_for_leaf(leaf_type),
                                found: other.type_name().to_owned(),
                                span: Some(definition.span.clone()),
                            });
                        }
                    }
                }
                return Ok(NixValue::List(items));
            }
            return self.merge_scalar_winners(path, &winners, best_priority, leaf_type, budget);
        }

        let values: Vec<(NixValue, SourceSpan)> = winners
            .iter()
            .map(|definition| {
                self.resolve_def_value(definition, budget)
                    .map(|value| (value, definition.span.clone()))
            })
            .collect::<Result<_, _>>()?;

        if values.iter().all(|(value, _)| matches!(value, NixValue::Attrs(_))) {
            return Ok(NixValue::ConfigView { prefix: path.to_vec() });
        }
        if values.iter().all(|(value, _)| matches!(value, NixValue::List(_))) {
            let mut items = Vec::new();
            for (value, _) in values {
                if let NixValue::List(mut list) = value {
                    items.append(&mut list);
                }
            }
            return Ok(NixValue::List(items));
        }
        self.merge_scalars(path, values, best_priority, budget)
    }

    fn merge_scalar_winners(
        &mut self,
        path: &[String],
        winners: &[&WeightedDef],
        priority: Priority,
        leaf_type: LeafType,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        let values: Vec<(NixValue, SourceSpan)> = winners
            .iter()
            .map(|definition| {
                self.resolve_def_value(definition, budget)
                    .map(|value| (value, definition.span.clone()))
            })
            .collect::<Result<_, _>>()?;
        for (value, span) in &values {
            if !is_scalar_value(value) {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: path.join("."),
                    expected: expected_for_leaf(leaf_type),
                    found: value.type_name().to_owned(),
                    span: Some(span.clone()),
                });
            }
        }
        self.merge_scalars(path, values, priority, budget)
    }

    fn merge_scalars(
        &mut self,
        path: &[String],
        values: Vec<(NixValue, SourceSpan)>,
        priority: Priority,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        let Some((first, _)) = values.first() else {
            return Ok(NixValue::Null);
        };
        for (other, _) in values.iter().skip(1) {
            if !deep_eq_forced(first.clone(), other.clone(), self, budget, 0)? {
                return Err(NixCfgError::PriorityConflict {
                    attr_path: path.join("."),
                    priority: priority.0,
                    spans: values.iter().map(|(_, span)| span.clone()).collect(),
                });
            }
        }
        Ok(first.clone())
    }

    #[allow(clippy::too_many_arguments)]
    fn merge_attr_maps(
        &mut self,
        path: &[String],
        maps: &[(BTreeMap<String, AnnotatedValue>, SourceSpan)],
        priority: Priority,
        budget: &mut EvalBudget,
    ) -> Result<BTreeMap<String, AnnotatedValue>, NixCfgError> {
        let mut out: BTreeMap<String, AnnotatedValue> = BTreeMap::new();
        for (map, _) in maps {
            for (key, annotated) in map {
                if let Some(existing) = out.get_mut(key) {
                    let existing_value =
                        self.resolve_value(existing.value.clone(), &existing.span, budget)?;
                    let new_value =
                        self.resolve_value(annotated.value.clone(), &annotated.span, budget)?;
                    let merged = self.merge_attr_values(
                        &format!("{}.{key}", path.join(".")),
                        existing_value,
                        &existing.span,
                        new_value,
                        &annotated.span,
                        priority,
                        budget,
                    )?;
                    existing.value = merged;
                } else {
                    out.insert(key.clone(), annotated.clone());
                }
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn merge_attr_values(
        &mut self,
        attr_path: &str,
        lhs: NixValue,
        lhs_span: &SourceSpan,
        rhs: NixValue,
        rhs_span: &SourceSpan,
        priority: Priority,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        match (lhs, rhs) {
            (NixValue::Attrs(a), NixValue::Attrs(b)) => {
                let maps = vec![(a, lhs_span.clone()), (b, rhs_span.clone())];
                let merged =
                    self.merge_attr_maps(&[attr_path.to_owned()], &maps, priority, budget)?;
                Ok(NixValue::Attrs(merged))
            }
            (NixValue::List(mut a), NixValue::List(b)) => {
                a.extend(b);
                Ok(NixValue::List(a))
            }
            (a, b) if is_scalar_value(&a) && is_scalar_value(&b) => {
                if deep_eq_forced(a.clone(), b.clone(), self, budget, 0)? {
                    Ok(a)
                } else {
                    Err(NixCfgError::PriorityConflict {
                        attr_path: attr_path.to_owned(),
                        priority: priority.0,
                        spans: vec![lhs_span.clone(), rhs_span.clone()],
                    })
                }
            }
            (a, b) => Err(NixCfgError::PriorityConflict {
                attr_path: format!("{attr_path} ({} vs {})", a.type_name(), b.type_name()),
                priority: priority.0,
                spans: vec![lhs_span.clone(), rhs_span.clone()],
            }),
        }
    }

    fn check_closed_keys(
        &mut self,
        value: NixValue,
        at: &[String],
        budget: &mut EvalBudget,
    ) -> Result<(), NixCfgError> {
        if !schema::may_contain_closed_group(at) {
            return Ok(());
        }
        match force_value(value, self, budget, 0)? {
            NixValue::Combinator(Combinator::Override { body, .. })
            | NixValue::Combinator(Combinator::If { body, .. }) => {
                self.check_closed_keys(*body, at, budget)
            }
            NixValue::Combinator(Combinator::Merge { items, .. }) => {
                for item in items {
                    self.check_closed_keys(item, at, budget)?;
                }
                Ok(())
            }
            NixValue::Attrs(map) => {
                reject_unknown_closed_key(at, &map)?;
                for (key, annotated) in map {
                    let mut child = at.to_vec();
                    child.push(key);
                    self.check_closed_keys(annotated.value, &child, budget)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn discover_child_keys(
        &mut self,
        prefix: &[String],
        budget: &mut EvalBudget,
    ) -> Result<BTreeSet<String>, NixCfgError> {
        let definitions = self.collect_definitions_at(prefix, budget)?;
        let mut keys = BTreeSet::new();
        for definition in &definitions {
            let value = self.resolve_def_value(definition, budget)?;
            match value {
                NixValue::Attrs(map) => {
                    reject_unknown_closed_key(prefix, &map)?;
                    for key in map.keys() {
                        if !(prefix.is_empty() && key == "imports") {
                            keys.insert(key.clone());
                        }
                    }
                }
                NixValue::ConfigView { prefix: nested } => {
                    keys.extend(self.discover_child_keys(&nested, budget)?);
                }
                other => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: prefix.join("."),
                        expected: "attrset",
                        found: other.type_name().to_owned(),
                        span: Some(definition.span.clone()),
                    });
                }
            }
        }
        for name in schema::defaulted_child_names(prefix) {
            keys.insert(name.to_owned());
        }
        Ok(keys)
    }

    fn materialize_subtree(
        &mut self,
        path: &[String],
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        let span = SourceSpan::synthetic("<fixpoint>");
        let value = self.resolve_config_path(path, &span, budget)?;
        match value {
            NixValue::ConfigView { prefix } => {
                let keys = self.discover_child_keys(&prefix, budget)?;
                let mut map = BTreeMap::new();
                for key in keys {
                    let mut child_path = prefix.clone();
                    child_path.push(key.clone());
                    let child = self.materialize_subtree(&child_path, budget)?;
                    map.insert(
                        key,
                        AnnotatedValue { value: child, span: SourceSpan::synthetic("<fixpoint>") },
                    );
                }
                Ok(NixValue::Attrs(map))
            }
            other => self.materialize_value(other, budget),
        }
    }

    fn materialize_value(
        &mut self,
        value: NixValue,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        let value = force_value(value, self, budget, 0)?;
        match value {
            NixValue::ConfigView { prefix } => self.materialize_subtree(&prefix, budget),
            NixValue::Attrs(map) => {
                let mut out = BTreeMap::new();
                for (key, annotated) in map {
                    let child = self.materialize_value(annotated.value, budget)?;
                    out.insert(key, AnnotatedValue { value: child, span: annotated.span });
                }
                Ok(NixValue::Attrs(out))
            }
            NixValue::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.materialize_value(item, budget)?);
                }
                Ok(NixValue::List(out))
            }
            other => Ok(other),
        }
    }
}

impl FixpointInterface for ModuleFixpoint {
    fn resolve_config_path(
        &mut self,
        path: &[String],
        caller_span: &SourceSpan,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        if let Some(cached) = self.memo.get(path) {
            return Ok(cached.clone());
        }

        if self.visiting.iter().any(|candidate| candidate.as_slice() == path) {
            let mut chain: Vec<String> =
                self.visiting.iter().map(|candidate| candidate.join(".")).collect();
            chain.push(path.join("."));
            return Err(NixCfgError::InfiniteRecursion {
                attr_chain: chain,
                span: caller_span.clone(),
            });
        }

        self.visiting.push(path.to_vec());
        let definitions_result = self.collect_definitions_at(path, budget);
        self.visiting.pop();
        let definitions = definitions_result?;

        let value = if definitions.is_empty() {
            if schema::is_group(path) {
                NixValue::ConfigView { prefix: path.to_vec() }
            } else if let Some(rule) = schema::default_rule(path) {
                if rule == DefaultRule::None {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: path.join("."),
                        expected: "non-null value (required option)",
                        found: "unset".to_owned(),
                        span: None,
                    });
                }
                let arch = self.default_arch.clone();
                schema::default_value(path, rule, &arch, self, budget)?
            } else {
                return Err(NixCfgError::UndefinedVariable {
                    span: caller_span.clone(),
                    name: format!("config.{}", path.join(".")),
                });
            }
        } else {
            self.merge_definitions(path, definitions, budget)?
        };

        self.memo.insert(path.to_vec(), value.clone());
        Ok(value)
    }

    fn has_attr_path(&mut self, path: &[String]) -> bool {
        let mut budget = EvalBudget::default();
        match self.collect_definitions_at(path, &mut budget) {
            Ok(definitions) if !definitions.is_empty() => true,
            _ => {
                if schema::is_group(path) {
                    true
                } else {
                    schema::default_rule(path).is_some_and(|rule| rule != DefaultRule::None)
                }
            }
        }
    }
}

fn reject_unknown_closed_key(
    prefix: &[String],
    map: &BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    if !schema::is_closed_group(prefix) {
        return Ok(());
    }
    let declared = schema::child_names(prefix);
    match map.iter().find(|(key, _)| !declared.contains(&key.as_str())) {
        Some((key, annotated)) => {
            let mut path = prefix.to_vec();
            path.push(key.clone());
            Err(NixCfgError::UnknownOption {
                attr_path: path.join("."),
                span: Some(annotated.span.clone()),
            })
        }
        None => Ok(()),
    }
}

fn is_attrs_leaf(leaf_type: LeafType) -> bool {
    matches!(
        leaf_type,
        LeafType::Attrs | LeafType::AttrsOfStr | LeafType::AttrsOfInt | LeafType::AttrsOfAttrs
    )
}

fn is_list_leaf(leaf_type: LeafType) -> bool {
    matches!(leaf_type, LeafType::ListOfStr | LeafType::ListOfInt | LeafType::ListOfAttrs)
}

fn is_scalar_value(value: &NixValue) -> bool {
    matches!(
        value,
        NixValue::Null
            | NixValue::Bool(_)
            | NixValue::Int(_)
            | NixValue::Str(_)
            | NixValue::Path(_)
    )
}

fn expected_for_leaf(leaf_type: LeafType) -> &'static str {
    match leaf_type {
        LeafType::Bool => "bool",
        LeafType::Int => "int",
        LeafType::Str => "string",
        LeafType::NullOrStr => "null or string",
        LeafType::Enum(_) => "enum string",
        LeafType::ListOfStr => "list of strings",
        LeafType::ListOfInt => "list of integers",
        LeafType::ListOfAttrs => "list of attrsets",
        LeafType::IntOrStr => "int or string",
        LeafType::Attrs | LeafType::AttrsOfStr | LeafType::AttrsOfInt | LeafType::AttrsOfAttrs => {
            "attrset"
        }
    }
}

fn extract_static_imports(file: &SharedSource, env: &Env) -> Result<Vec<String>, NixCfgError> {
    let Some(root_expr) = file.root.expr() else {
        return Ok(Vec::new());
    };
    let body = unwrap_module_body(root_expr);
    let Expr::AttrSet(set) = body else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    let mut budget = EvalBudget::default();
    let mut fixpoint = EmptyFixpoint;

    for entry in set.entries() {
        let Entry::AttrpathValue(attrpath_value) = entry else {
            continue;
        };
        let Some(attrpath) = attrpath_value.attrpath() else {
            continue;
        };
        let attrs: Vec<_> = attrpath.attrs().collect();
        if attrs.len() != 1 || static_attr_key(&attrs[0]).as_deref() != Some("imports") {
            continue;
        }
        let Some(value_expr) = attrpath_value.value() else {
            continue;
        };
        let span = span_of_offset(file, value_expr.syntax().text_range().start());
        let value = eval_expr(file, &value_expr, env, &mut fixpoint, &mut budget, 0)?;
        let value = force_value(value, &mut fixpoint, &mut budget, 0)?;
        let NixValue::List(items) = value else {
            return Err(NixCfgError::TypeMismatch {
                attr_path: "imports".to_owned(),
                expected: "list of paths",
                found: value.type_name().to_owned(),
                span: Some(span),
            });
        };
        for item in items {
            let item = force_value(item, &mut fixpoint, &mut budget, 0)?;
            match item {
                NixValue::Path(path) => out.push(normalize_nix_path(&path)),
                NixValue::Str(path) => out.push(resolve_import_path(&file.path, &path)),
                other => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: "imports[*]".to_owned(),
                        expected: "path or string",
                        found: other.type_name().to_owned(),
                        span: Some(span),
                    });
                }
            }
        }
    }
    Ok(out)
}

fn unwrap_module_body(mut expr: Expr) -> Expr {
    loop {
        match expr {
            Expr::Lambda(lambda) => match lambda.body() {
                Some(body) => expr = body,
                None => return Expr::Lambda(lambda),
            },
            Expr::Paren(paren) => match paren.expr() {
                Some(body) => expr = body,
                None => return Expr::Paren(paren),
            },
            Expr::LetIn(let_in) => match let_in.body() {
                Some(body) => expr = body,
                None => return Expr::LetIn(let_in),
            },
            other => return other,
        }
    }
}

fn static_attr_key(attr: &rnix::ast::Attr) -> Option<String> {
    match attr {
        rnix::ast::Attr::Ident(ident) => Some(ident.syntax().text().to_string()),
        rnix::ast::Attr::Str(string) => {
            let parts = string.normalized_parts();
            if parts.len() == 1
                && let rnix::ast::InterpolPart::Literal(literal) = &parts[0]
            {
                return Some(literal.clone());
            }
            None
        }
        rnix::ast::Attr::Dynamic(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loader(files: &[(&str, &str)]) -> crate::imports::MemoryLoader {
        let mut loader = crate::imports::MemoryLoader::new();
        for (path, contents) in files {
            loader.insert(*path, *contents);
        }
        loader
    }

    fn evaluate(files: &[(&str, &str)]) -> NixValue {
        let loader = loader(files);
        let mut fixpoint =
            ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64")
                .expect("load closure");
        fixpoint.evaluate_all().expect("evaluate")
    }

    fn evaluate_err(files: &[(&str, &str)]) -> NixCfgError {
        let loader = loader(files);
        let mut fixpoint =
            ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64")
                .expect("load closure");
        fixpoint.evaluate_all().expect_err("must fail")
    }

    fn attr(value: &NixValue, path: &[&str]) -> NixValue {
        let mut current = value.clone();
        for segment in path {
            current = match current {
                NixValue::Attrs(map) => {
                    map.get(*segment).unwrap_or_else(|| panic!("missing {segment}")).value.clone()
                }
                other => panic!("expected attrset at {segment}, got {other:?}"),
            };
        }
        current
    }

    fn int(value: NixValue) -> i64 {
        match value {
            NixValue::Int(number) => number,
            other => panic!("expected int, got {other:?}"),
        }
    }

    fn string(value: NixValue) -> String {
        match value {
            NixValue::Str(text) => text,
            other => panic!("expected string, got {other:?}"),
        }
    }

    fn boolean(value: NixValue) -> bool {
        match value {
            NixValue::Bool(flag) => flag,
            other => panic!("expected bool, got {other:?}"),
        }
    }

    #[test]
    fn imports_are_loaded_in_depth_first_imports_first_order() {
        let files = [
            (
                "/cfg/r9/configuration.nix",
                r#"{ ... }: { imports = [ ./hardware.nix ]; system.stateVersion = "v"; }"#,
            ),
            ("/cfg/r9/hardware.nix", r#"{ ... }: { imports = [ ./base.nix ]; }"#),
            ("/cfg/r9/base.nix", r#"{ ... }: { }"#),
        ];
        let loader = loader(&files);
        let fixpoint =
            ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64").unwrap();
        assert_eq!(
            fixpoint.module_paths(),
            vec!["/cfg/r9/base.nix", "/cfg/r9/hardware.nix", "/cfg/r9/configuration.nix"]
        );
    }

    #[test]
    fn diamond_imports_are_deduplicated() {
        let files = [
            ("/cfg/r9/configuration.nix", r#"{ ... }: { imports = [ ./a.nix ./b.nix ]; }"#),
            ("/cfg/r9/a.nix", r#"{ ... }: { imports = [ ./d.nix ]; }"#),
            ("/cfg/r9/b.nix", r#"{ ... }: { imports = [ ./d.nix ]; }"#),
            ("/cfg/r9/d.nix", r#"{ ... }: { }"#),
        ];
        let loader = loader(&files);
        let fixpoint =
            ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64").unwrap();
        assert_eq!(fixpoint.module_paths().len(), 4);
    }

    #[test]
    fn import_cycles_report_the_full_chain() {
        let files = [
            ("/cfg/r9/configuration.nix", r#"{ ... }: { imports = [ ./a.nix ]; }"#),
            ("/cfg/r9/a.nix", r#"{ ... }: { imports = [ ./b.nix ]; }"#),
            ("/cfg/r9/b.nix", r#"{ ... }: { imports = [ ./a.nix ]; }"#),
        ];
        let loader = loader(&files);
        let err = ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64")
            .expect_err("cycle");
        match err {
            NixCfgError::ImportCycle { chain } => {
                assert!(chain.len() >= 3);
                assert_eq!(chain.last().unwrap(), "/cfg/r9/a.nix");
            }
            other => panic!("expected import cycle, got {other:?}"),
        }
    }

    #[test]
    fn cross_option_defaults_see_other_defaults() {
        let root = evaluate(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { ... }:
                {
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                  services.desktop.enable = false;
                }
                "#,
        )]);
        assert!(boolean(attr(&root, &["services", "gpu", "headless"])));
        assert!(!boolean(attr(&root, &["services", "audio", "enable"])));
        assert_eq!(string(attr(&root, &["services", "audio", "instance"])), "node");
        assert_eq!(string(attr(&root, &["boot", "nvram", "unlockPolicy"])), "passphrase");
        assert_eq!(int(attr(&root, &["mesh", "authority", "activeSigningKid"])), 1);
    }

    #[test]
    fn forward_and_backward_config_references_resolve_lazily() {
        let root = evaluate(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { config, ... }:
                {
                  networking.sysname = config.networking.domain;
                  networking.domain = "acme.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                }
                "#,
        )]);
        assert_eq!(string(attr(&root, &["networking", "sysname"])), "acme.r9");
    }

    #[test]
    fn mk_if_activates_a_gpu_module_from_cpu_state() {
        let root = evaluate(&[
            (
                "/cfg/r9/profile.nix",
                r#"
                { config, lib, ... }:
                {
                  networking.domain = lib.mkDefault "acme.r9";
                  boot.kernelParams = [ "console=0" ];
                  services.gpu = lib.mkIf config.services.cpu.enable {
                    enable = lib.mkDefault true;
                    requiredGroups = [ "gpu" ];
                  };
                  system.stateVersion = "2026.12";
                }
                "#,
            ),
            (
                "/cfg/r9/configuration.nix",
                r#"
                { ... }:
                {
                  imports = [ ./profile.nix ];
                  networking.sysname = "gpu04";
                  services.cpu.enable = true;
                }
                "#,
            ),
        ]);
        assert!(boolean(attr(&root, &["services", "gpu", "enable"])));
        assert_eq!(string(attr(&root, &["networking", "domain"])), "acme.r9");
    }

    #[test]
    fn mk_merge_combines_definitions() {
        let root = evaluate(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { lib, ... }:
                {
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                  boot.kernelParams = lib.mkMerge [
                    [ "console=0" ]
                    [ "baud=115200" ]
                  ];
                }
                "#,
        )]);
        match attr(&root, &["boot", "kernelParams"]) {
            NixValue::List(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(string(items[0].clone()), "console=0");
                assert_eq!(string(items[1].clone()), "baud=115200");
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn mk_force_overrides_normal_and_normal_overrides_mk_default() {
        let root = evaluate(&[
            (
                "/cfg/r9/defaults.nix",
                r#"
                { lib, ... }:
                {
                  boot.kernelParams = lib.mkDefault [ "default" ];
                  services.cpu.requiredGroups = lib.mkDefault [ "compute" ];
                }
                "#,
            ),
            (
                "/cfg/r9/configuration.nix",
                r#"
                { lib, ... }:
                {
                  imports = [ ./defaults.nix ];
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                  services.cpu.requiredGroups = [ "wheel" ];
                  boot.kernelParams = lib.mkForce [ "forced" ];
                }
                "#,
            ),
        ]);
        match attr(&root, &["boot", "kernelParams"]) {
            NixValue::List(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(string(items[0].clone()), "forced");
            }
            other => panic!("expected list, got {other:?}"),
        }
        match attr(&root, &["services", "cpu", "requiredGroups"]) {
            NixValue::List(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(string(items[0].clone()), "wheel");
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn equal_priority_conflicts_are_reported_with_spans() {
        let err = evaluate_err(&[
            ("/cfg/r9/a.nix", r#"{ ... }: { boot.loader.maxGenerations = 10; }"#),
            ("/cfg/r9/b.nix", r#"{ ... }: { boot.loader.maxGenerations = 11; }"#),
            (
                "/cfg/r9/configuration.nix",
                r#"
                { ... }:
                {
                  imports = [ ./a.nix ./b.nix ];
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                }
                "#,
            ),
        ]);
        match err {
            NixCfgError::PriorityConflict { attr_path, priority, spans } => {
                assert_eq!(attr_path, "boot.loader.maxGenerations");
                assert_eq!(priority, 100);
                assert_eq!(spans.len(), 2);
            }
            other => panic!("expected priority conflict, got {other:?}"),
        }
    }

    #[test]
    fn equal_priority_identical_values_are_deduplicated() {
        let root = evaluate(&[
            ("/cfg/r9/a.nix", r#"{ ... }: { boot.loader.maxGenerations = 12; }"#),
            ("/cfg/r9/b.nix", r#"{ ... }: { boot.loader.maxGenerations = 12; }"#),
            (
                "/cfg/r9/configuration.nix",
                r#"
                { ... }:
                {
                  imports = [ ./a.nix ./b.nix ];
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                }
                "#,
            ),
        ]);
        assert_eq!(int(attr(&root, &["boot", "loader", "maxGenerations"])), 12);
    }

    #[test]
    fn infinite_config_recursion_is_an_error() {
        let err = evaluate_err(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { config, ... }:
                {
                  networking.sysname = config.networking.domain;
                  networking.domain = config.networking.sysname;
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                }
                "#,
        )]);
        assert!(matches!(err, NixCfgError::InfiniteRecursion { .. }));
    }

    #[test]
    fn list_definitions_concatenate_in_imports_first_order() {
        let root = evaluate(&[
            ("/cfg/r9/profile.nix", r#"{ ... }: { boot.kernelParams = [ "console=0" ]; }"#),
            (
                "/cfg/r9/configuration.nix",
                r#"
                { ... }:
                {
                  imports = [ ./profile.nix ];
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                  boot.kernelParams = [ "baud=115200" ];
                }
                "#,
            ),
        ]);
        match attr(&root, &["boot", "kernelParams"]) {
            NixValue::List(items) => {
                assert_eq!(string(items[0].clone()), "console=0");
                assert_eq!(string(items[1].clone()), "baud=115200");
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn attrset_option_definitions_replace_defaults_instead_of_merging() {
        let root = evaluate(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { ... }:
                {
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  environment.variables = { PATH = "/bin"; };
                  system.stateVersion = "2026.12";
                }
                "#,
        )]);
        match attr(&root, &["environment", "variables"]) {
            NixValue::Attrs(map) => {
                assert_eq!(map.len(), 1);
                assert_eq!(string(map.get("PATH").unwrap().value.clone()), "/bin");
            }
            other => panic!("expected attrset, got {other:?}"),
        }
    }

    #[test]
    fn dynamic_unlock_policy_tracks_topology() {
        let root = evaluate(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { ... }:
                {
                  networking.sysname = "da01";
                  networking.domain = "acme.r9";
                  mesh.authority.enable = true;
                  mesh.authority.mode = "company-seed";
                  system.stateVersion = "2026.12";
                }
                "#,
        )]);
        assert_eq!(string(attr(&root, &["boot", "nvram", "unlockPolicy"])), "dual-operator");
        assert_eq!(int(attr(&root, &["mesh", "authority", "activeSigningKid"])), 2);
    }

    #[test]
    fn venti_target_default_tracks_venti_enable() {
        let root = evaluate(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { ... }:
                {
                  networking.sysname = "node";
                  networking.domain = "test.r9";
                  mesh.authority.enable = true;
                  system.stateVersion = "2026.12";
                  services.venti.enable = true;
                  services.fossil.enable = true;
                  services.fossil.partition = "/dev/sdC0/fossil";
                }
                "#,
        )]);
        assert_eq!(string(attr(&root, &["services", "fossil", "ventiTarget"])), "local");
    }

    #[test]
    fn required_options_are_absent_until_a_module_sets_them() {
        let loader = loader(&[(
            "/cfg/r9/configuration.nix",
            r#"{ ... }: { networking.sysname = "node"; mesh.authority.enable = true; system.stateVersion = "2026.12"; }"#,
        )]);
        let mut fixpoint =
            ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64").unwrap();
        assert!(fixpoint.has_attr_path(&["system".to_owned(), "arch".to_owned()]));
        assert!(fixpoint.has_attr_path(&["networking".to_owned(), "sysname".to_owned()]));
        assert!(!fixpoint.has_attr_path(&["networking".to_owned(), "domain".to_owned()]));
        assert!(fixpoint.has_attr_path(&["services".to_owned()]));
        let root = fixpoint.evaluate_all().unwrap();
        match attr(&root, &["networking"]) {
            NixValue::Attrs(map) => {
                assert!(map.contains_key("sysname"));
                assert!(!map.contains_key("domain"));
            }
            other => panic!("expected attrset, got {other:?}"),
        }
    }

    #[test]
    fn load_closure_rejects_unknown_default_arch() {
        let loader =
            loader(&[("/cfg/r9/configuration.nix", r#"{ ... }: { system.stateVersion = "v"; }"#)]);
        let err = ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "mips64")
            .expect_err("bad arch");
        assert!(matches!(err, NixCfgError::SchemaInvariant { code: "E_INVALID_ARCH", .. }));
    }

    #[test]
    fn rexec_options_merge_and_materialize_defaults() {
        let root = evaluate(&[(
            "/cfg/r9/configuration.nix",
            r#"
                { lib, ... }:
                {
                  networking.sysname = "rexec01";
                  networking.domain = "acme.r9";
                  mesh.authority.enable = true;
                  services.rexec = {
                    enable = true;
                    dom = "acme.r9";
                    user = lib.mkDefault "rexecsvc";
                    uid = "18446744073709551615";
                    profile = "rexec";
                    rpc = "/mnt/factotum/rpc";
                    publication = "/n/dom/acme.r9/publication";
                    receipt = "/n/dom/acme.r9/publication/current.ack";
                    witness = "1111111111111111111111111111111111111111111111111111111111111111";
                    nodeDigest = "2222222222222222222222222222222222222222222222222222222222222222";
                  };
                  system.stateVersion = "2026.12";
                }
                "#,
        )]);
        assert!(boolean(attr(&root, &["services", "rexec", "enable"])));
        assert_eq!(string(attr(&root, &["services", "rexec", "listenAddr"])), "tcp!*!17009");
        assert_eq!(string(attr(&root, &["services", "rexec", "service"])), "rexec");
        assert_eq!(string(attr(&root, &["services", "rexec", "user"])), "rexecsvc");
        assert_eq!(string(attr(&root, &["services", "rexec", "uid"])), "18446744073709551615");
        assert_eq!(int(attr(&root, &["services", "rexec", "epochFloor"])), 1);
    }
}
