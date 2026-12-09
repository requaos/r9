//! A total, terminating evaluator for the documented Nix module subset.
//!
//! The evaluator walks `rnix` CST nodes directly.  Attribute-set leaves are
//! thunks, so a demand-driven `config` lookup forces only the requested path,
//! never unrelated siblings.  `let` and `rec` bindings are resolved in
//! dependency order, which gives forward references without a lazy-frame
//! cycle; module `config` reads flow through [`FixpointInterface`].

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use rnix::SyntaxKind;
use rnix::ast::{
    self, Attr, AttrpathValue, Entry, Expr, HasEntry, InterpolPart, LiteralKind, Param,
};
use rowan::ast::AstNode;

use crate::error::{NixCfgError, SourceSpan};
use crate::imports::resolve_import_path;
use crate::parser::{parse_nix_source, span_of_offset};
use crate::value::{
    AnnotatedValue, Combinator, NixCallable, NixValue, Priority, SharedSource, Thunk, ThunkRef,
    ThunkState,
};

pub const MAX_EVAL_DEPTH: usize = 128;
/// The normative plan's `16_384` thunk-evaluation ceiling.
pub const MAX_EVAL_STEPS: usize = 16_384;

#[derive(Clone, Debug)]
pub struct EvalBudget {
    pub steps: usize,
    pub max_depth: usize,
    pub max_steps: usize,
}

impl Default for EvalBudget {
    fn default() -> Self {
        Self { steps: 0, max_depth: MAX_EVAL_DEPTH, max_steps: MAX_EVAL_STEPS }
    }
}

impl EvalBudget {
    pub fn new(max_depth: usize, max_steps: usize) -> Self {
        Self { steps: 0, max_depth, max_steps }
    }

    pub fn tick(&mut self, depth: usize, span: &SourceSpan) -> Result<(), NixCfgError> {
        if depth > self.max_depth {
            return Err(NixCfgError::EvalLimitExceeded {
                span: span.clone(),
                limit_kind: "recursion depth limit",
            });
        }
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(NixCfgError::EvalLimitExceeded {
                span: span.clone(),
                limit_kind: "step count limit",
            });
        }
        Ok(())
    }
}

/// The demand-driven `config` interface implemented by the module merger.
/// Keeping it here lets thunk forcing and expression evaluation share one
/// budget and one cycle detector.
pub trait FixpointInterface {
    fn resolve_config_path(
        &mut self,
        path: &[String],
        caller_span: &SourceSpan,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError>;

    fn has_attr_path(&mut self, path: &[String]) -> bool;
}

/// A fixpoint with no definitions: every `config.*` read is undefined.  Used
/// by standalone expression tests and by the static `imports` scanner.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyFixpoint;

impl FixpointInterface for EmptyFixpoint {
    fn resolve_config_path(
        &mut self,
        path: &[String],
        caller_span: &SourceSpan,
        _budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        Err(NixCfgError::UndefinedVariable {
            span: caller_span.clone(),
            name: format!("config.{} (no module fixpoint)", path.join(".")),
        })
    }

    fn has_attr_path(&mut self, _path: &[String]) -> bool {
        false
    }
}

#[derive(Clone, Debug)]
pub struct Env {
    scopes: Vec<BTreeMap<String, NixValue>>,
}

impl Env {
    pub fn root_module_env(default_arch: &str) -> Self {
        let mut base = BTreeMap::new();
        base.insert("true".to_owned(), NixValue::Bool(true));
        base.insert("false".to_owned(), NixValue::Bool(false));
        base.insert("null".to_owned(), NixValue::Null);
        base.insert("arch".to_owned(), NixValue::Str(default_arch.to_owned()));
        base.insert("config".to_owned(), NixValue::ConfigView { prefix: Vec::new() });
        base.insert("lib".to_owned(), build_lib_attrset());
        base.insert("builtins".to_owned(), build_builtins_attrset());
        base.insert("nodes".to_owned(), empty_attrs("<nodes>"));
        base.insert("domProfiles".to_owned(), empty_attrs("<domProfiles>"));
        base.insert("pkgs".to_owned(), empty_attrs("<pkgs>"));
        base.insert("toString".to_owned(), callable("toString", builtin_to_string));
        Self { scopes: vec![base] }
    }

    pub fn push_scope(&mut self, bindings: BTreeMap<String, NixValue>) {
        self.scopes.push(bindings);
    }

    pub fn with_scope(&self, bindings: BTreeMap<String, NixValue>) -> Self {
        let mut next = self.clone();
        next.push_scope(bindings);
        next
    }

    pub fn lookup(&self, name: &str) -> Option<NixValue> {
        for scope in self.scopes.iter().rev() {
            if let Some(value) = scope.get(name) {
                return Some(value.clone());
            }
        }
        None
    }

    pub fn standard_args(&self, span: &SourceSpan) -> BTreeMap<String, AnnotatedValue> {
        let mut args = BTreeMap::new();
        for name in
            ["config", "lib", "builtins", "arch", "nodes", "domProfiles", "pkgs", "toString"]
        {
            if let Some(value) = self.lookup(name) {
                args.insert(name.to_owned(), AnnotatedValue { value, span: span.clone() });
            }
        }
        args
    }
}

fn empty_attrs(label: &str) -> NixValue {
    let _ = label;
    NixValue::Attrs(BTreeMap::new())
}

fn span_of_expr(file: &crate::value::ParsedFile, expr: &Expr) -> SourceSpan {
    span_of_offset(file, expr.syntax().text_range().start())
}

/// WHNF forcing: evaluates a thunk, leaving attribute sets and lists shallow.
pub fn force_value(
    value: NixValue,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    match value {
        NixValue::Thunk(thunk) => force_thunk(&thunk, fixpoint, budget, depth),
        other => Ok(other),
    }
}

/// Recursively forces a complete value tree.  Used for canonical JSON,
/// canonical emission, and stable BLAKE3 generation digests.
pub fn force_deep(
    value: NixValue,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let value = force_value(value, fixpoint, budget, depth)?;
    match value {
        NixValue::Attrs(map) => {
            let mut out = BTreeMap::new();
            for (key, annotated) in map {
                let forced = force_deep(annotated.value, fixpoint, budget, depth + 1)?;
                out.insert(key, AnnotatedValue { value: forced, span: annotated.span });
            }
            Ok(NixValue::Attrs(out))
        }
        NixValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(force_deep(item, fixpoint, budget, depth + 1)?);
            }
            Ok(NixValue::List(out))
        }
        other => Ok(other),
    }
}

fn force_thunk(
    thunk: &ThunkRef,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    {
        let state = thunk.state.borrow();
        match &*state {
            ThunkState::Done(value) => return Ok(value.clone()),
            ThunkState::Failed(err) => return Err(err.clone()),
            ThunkState::Evaluating => {
                return Err(NixCfgError::InfiniteRecursion {
                    attr_chain: vec![thunk.label.clone()],
                    span: SourceSpan::synthetic("<thunk>"),
                });
            }
            ThunkState::Pending(_) => {}
        }
    }

    let old = std::mem::replace(&mut *thunk.state.borrow_mut(), ThunkState::Evaluating);
    let ThunkState::Pending(pending) = old else {
        return Err(NixCfgError::Eval {
            span: SourceSpan::synthetic("<thunk>"),
            message: format!("thunk '{}' was forced re-entrantly", thunk.label),
        });
    };

    let span = span_of_offset(&pending.file, pending.node.text_range().start());
    if let Err(err) = budget.tick(depth + 1, &span) {
        *thunk.state.borrow_mut() = ThunkState::Failed(err.clone());
        return Err(err);
    }

    let result = match Expr::cast(pending.node.clone()) {
        Some(expr) => eval_expr(&pending.file, &expr, &pending.env, fixpoint, budget, depth + 1)
            .and_then(|value| force_value(value, fixpoint, budget, depth + 1)),
        None => Err(NixCfgError::Eval {
            span,
            message: format!("thunk '{}' does not hold an expression", thunk.label),
        }),
    };

    match &result {
        Ok(value) => *thunk.state.borrow_mut() = ThunkState::Done(value.clone()),
        Err(err) => *thunk.state.borrow_mut() = ThunkState::Failed(err.clone()),
    }
    result
}

pub fn deep_eq_forced(
    lhs: NixValue,
    rhs: NixValue,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<bool, NixCfgError> {
    let lhs = force_value(lhs, fixpoint, budget, depth)?;
    let rhs = force_value(rhs, fixpoint, budget, depth)?;
    match (lhs, rhs) {
        (NixValue::Null, NixValue::Null) => Ok(true),
        (NixValue::Bool(a), NixValue::Bool(b)) => Ok(a == b),
        (NixValue::Int(a), NixValue::Int(b)) => Ok(a == b),
        (NixValue::Str(a), NixValue::Str(b)) => Ok(a == b),
        (NixValue::Path(a), NixValue::Path(b)) => Ok(a == b),
        (NixValue::List(a), NixValue::List(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (x, y) in a.into_iter().zip(b) {
                if !deep_eq_forced(x, y, fixpoint, budget, depth + 1)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (NixValue::Attrs(a), NixValue::Attrs(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (key, av) in a {
                let Some(bv) = b.get(&key) else {
                    return Ok(false);
                };
                if !deep_eq_forced(av.value, bv.value.clone(), fixpoint, budget, depth + 1)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (NixValue::ConfigView { prefix: a }, NixValue::ConfigView { prefix: b }) => Ok(a == b),
        _ => Ok(false),
    }
}

/// Evaluates a top-level module file (either `{ config, lib, ... }: { ... }`
/// or a plain `{ ... }` expression).
pub fn evaluate_module_root(
    file: &SharedSource,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
) -> Result<(NixValue, SourceSpan), NixCfgError> {
    let root_expr = file.root.expr().ok_or_else(|| NixCfgError::Parse {
        span: SourceSpan::synthetic(&file.path),
        message: "missing root expression".to_owned(),
    })?;
    let root_span = span_of_expr(file, &root_expr);

    match root_expr {
        Expr::Lambda(lam) => {
            let mut body_env = env.clone();
            if let Some(param) = lam.param() {
                bind_module_param(file, &param, &mut body_env, fixpoint, budget)?;
            }
            let body = lam.body().ok_or_else(|| NixCfgError::Parse {
                span: root_span.clone(),
                message: "module function missing body".to_owned(),
            })?;
            let value = eval_expr(file, &body, &body_env, fixpoint, budget, 0)?;
            Ok((value, span_of_expr(file, &body)))
        }
        other => {
            let value = eval_expr(file, &other, env, fixpoint, budget, 0)?;
            Ok((value, root_span))
        }
    }
}

/// Convenience for unit tests and pure-expression callers: evaluates a
/// standalone expression with no module fixpoint and returns a deep-forced
/// value.
pub fn evaluate_standalone(source: &str, arch: &str) -> Result<NixValue, NixCfgError> {
    let file = parse_nix_source("<expr>", source)?;
    let env = Env::root_module_env(arch);
    let mut fixpoint = EmptyFixpoint;
    let mut budget = EvalBudget::default();
    let (value, _) = evaluate_module_root(&file, &env, &mut fixpoint, &mut budget)?;
    force_deep(value, &mut fixpoint, &mut budget, 0)
}

fn bind_module_param(
    file: &SharedSource,
    param: &Param,
    env: &mut Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
) -> Result<(), NixCfgError> {
    let mut frame = BTreeMap::new();
    let param_span = span_of_offset(file, param.syntax().text_range().start());
    let args = env.standard_args(&param_span);

    match param {
        Param::IdentParam(id_param) => {
            if let Some(ident) = id_param.ident() {
                frame.insert(ident.syntax().text().to_string(), NixValue::Attrs(args));
            }
        }
        Param::Pattern(pattern) => {
            if let Some(ident) = pattern.pat_bind().and_then(|bind| bind.ident()) {
                frame.insert(ident.syntax().text().to_string(), NixValue::Attrs(args.clone()));
            }
            for entry in pattern.pat_entries() {
                let Some(ident) = entry.ident() else {
                    continue;
                };
                let name = ident.syntax().text().to_string();
                let entry_span = span_of_offset(file, ident.syntax().text_range().start());
                if let Some(existing) = env.lookup(&name) {
                    frame.insert(name, existing);
                } else if let Some(default) = entry.default() {
                    let value = eval_expr(file, &default, env, fixpoint, budget, 1)?;
                    frame.insert(name, value);
                } else {
                    return Err(NixCfgError::Eval {
                        span: entry_span,
                        message: format!("module function requires argument '{name}'"),
                    });
                }
            }
        }
    }
    env.push_scope(frame);
    Ok(())
}

pub fn eval_expr(
    file: &SharedSource,
    expr: &Expr,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let span = span_of_expr(file, expr);
    budget.tick(depth, &span)?;

    match expr {
        Expr::Root(root) => match root.expr() {
            Some(inner) => eval_expr(file, &inner, env, fixpoint, budget, depth + 1),
            None => Err(NixCfgError::Parse { span, message: "missing root expression".to_owned() }),
        },
        Expr::Paren(paren) => {
            let inner = paren.expr().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "empty parenthesized expression".to_owned(),
            })?;
            eval_expr(file, &inner, env, fixpoint, budget, depth + 1)
        }
        Expr::Literal(literal) => match literal.kind() {
            LiteralKind::Integer(integer) => integer.value().map(NixValue::Int).map_err(|err| {
                NixCfgError::Parse { span, message: format!("invalid integer literal: {err}") }
            }),
            LiteralKind::Float(_) => Err(NixCfgError::Eval {
                span,
                message: "floating-point literals are unsupported; use integers or strings"
                    .to_owned(),
            }),
            LiteralKind::Uri(uri) => Ok(NixValue::Str(uri.to_string())),
        },
        Expr::Path(path) => {
            let raw = path.syntax().text().to_string();
            let raw = raw.trim();
            if raw.starts_with('<') && raw.ends_with('>') {
                return Err(NixCfgError::ImpureBuiltinUnsupported {
                    span,
                    name: format!("Nix search path {raw}"),
                });
            }
            if path.syntax().descendants().any(|node| node.kind() == SyntaxKind::NODE_INTERPOL) {
                return Err(NixCfgError::Eval {
                    span,
                    message: "interpolated Nix paths are not supported in the bounded subset"
                        .to_owned(),
                });
            }
            Ok(NixValue::Path(resolve_import_path(&file.path, raw)))
        }
        Expr::Str(string) => eval_string(file, string, env, fixpoint, budget, depth + 1),
        Expr::Ident(ident) => {
            let name = ident.syntax().text().to_string();
            env.lookup(&name).ok_or(NixCfgError::UndefinedVariable { span, name })
        }
        Expr::List(list) => {
            let mut items = Vec::new();
            for item in list.items() {
                items.push(eval_expr(file, &item, env, fixpoint, budget, depth + 1)?);
            }
            Ok(NixValue::List(items))
        }
        Expr::AttrSet(set) => eval_attrset(file, set, env, fixpoint, budget, depth + 1),
        Expr::LetIn(let_in) => eval_let(file, let_in, env, fixpoint, budget, depth + 1),
        Expr::IfElse(if_else) => {
            let condition = if_else.condition().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "if expression missing condition".to_owned(),
            })?;
            let condition = eval_expr(file, &condition, env, fixpoint, budget, depth + 1)?;
            let condition = force_value(condition, fixpoint, budget, depth + 1)?;
            let flag = match condition {
                NixValue::Bool(flag) => flag,
                other => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: "<if-condition>".to_owned(),
                        expected: "bool",
                        found: other.type_name().to_owned(),
                        span: Some(span),
                    });
                }
            };
            let branch = if flag { if_else.body() } else { if_else.else_body() };
            let branch = branch.ok_or_else(|| NixCfgError::Parse {
                span,
                message: "if expression missing branch".to_owned(),
            })?;
            eval_expr(file, &branch, env, fixpoint, budget, depth + 1)
        }
        Expr::UnaryOp(unary) => {
            let inner = unary.expr().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "unary expression missing operand".to_owned(),
            })?;
            let value = eval_expr(file, &inner, env, fixpoint, budget, depth + 1)?;
            let value = force_value(value, fixpoint, budget, depth + 1)?;
            match unary.operator() {
                Some(ast::UnaryOpKind::Invert) => match value {
                    NixValue::Bool(flag) => Ok(NixValue::Bool(!flag)),
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "<!operand>".to_owned(),
                        expected: "bool",
                        found: other.type_name().to_owned(),
                        span: Some(span),
                    }),
                },
                Some(ast::UnaryOpKind::Negate) => match value {
                    NixValue::Int(number) => {
                        number.checked_neg().map(NixValue::Int).ok_or_else(|| NixCfgError::Eval {
                            span,
                            message: "integer negation overflow".to_owned(),
                        })
                    }
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "<-operand>".to_owned(),
                        expected: "int",
                        found: other.type_name().to_owned(),
                        span: Some(span),
                    }),
                },
                None => {
                    Err(NixCfgError::Parse { span, message: "unknown unary operator".to_owned() })
                }
            }
        }
        Expr::BinOp(bin_op) => eval_binop(file, bin_op, env, fixpoint, budget, depth + 1, span),
        Expr::Select(select) => eval_select(file, select, env, fixpoint, budget, depth + 1, span),
        Expr::HasAttr(has_attr) => {
            eval_has_attr(file, has_attr, env, fixpoint, budget, depth + 1, span)
        }
        Expr::Apply(apply) => eval_apply(file, apply, env, fixpoint, budget, depth + 1, span),
        Expr::With(with) => {
            let namespace = with.namespace().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "with expression missing namespace".to_owned(),
            })?;
            let body = with.body().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "with expression missing body".to_owned(),
            })?;
            let namespace = eval_expr(file, &namespace, env, fixpoint, budget, depth + 1)?;
            let namespace = force_value(namespace, fixpoint, budget, depth + 1)?;
            let map = match namespace {
                NixValue::Attrs(map) => map,
                other => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: "<with>".to_owned(),
                        expected: "attrset",
                        found: other.type_name().to_owned(),
                        span: Some(span),
                    });
                }
            };
            let mut frame = BTreeMap::new();
            for (key, annotated) in map {
                frame.insert(key, annotated.value);
            }
            let body_env = env.with_scope(frame);
            eval_expr(file, &body, &body_env, fixpoint, budget, depth + 1)
        }
        Expr::Assert(assert) => {
            let condition = assert.condition().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "assert expression missing condition".to_owned(),
            })?;
            let body = assert.body().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "assert expression missing body".to_owned(),
            })?;
            let condition = eval_expr(file, &condition, env, fixpoint, budget, depth + 1)?;
            let condition = force_value(condition, fixpoint, budget, depth + 1)?;
            if !matches!(condition, NixValue::Bool(true)) {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_NIX_ASSERT_FAILED",
                    message: format!("{span}: Nix `assert` condition evaluated to false"),
                });
            }
            eval_expr(file, &body, env, fixpoint, budget, depth + 1)
        }
        Expr::Lambda(_) => Err(NixCfgError::Eval {
            span,
            message: "nested lambdas are not supported; only the module root may be a function"
                .to_owned(),
        }),
        Expr::LegacyLet(_) => Err(NixCfgError::Eval {
            span,
            message: "legacy `let { ... }` expressions are not supported".to_owned(),
        }),
        Expr::Error(_) => {
            Err(NixCfgError::Parse { span, message: "error node in expression".to_owned() })
        }
    }
}

fn eval_string(
    file: &SharedSource,
    string: &ast::Str,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let mut out = String::new();
    for part in string.normalized_parts() {
        match part {
            InterpolPart::Literal(literal) => out.push_str(&literal),
            InterpolPart::Interpolation(interpolation) => {
                let Some(inner) = interpolation.expr() else {
                    continue;
                };
                let inner_span = span_of_expr(file, &inner);
                let value = eval_expr(file, &inner, env, fixpoint, budget, depth + 1)?;
                let value = force_value(value, fixpoint, budget, depth + 1)?;
                match value {
                    NixValue::Str(text) | NixValue::Path(text) => out.push_str(&text),
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: "<string-interpolation>".to_owned(),
                            expected: "string or path (use toString for other values)",
                            found: other.type_name().to_owned(),
                            span: Some(inner_span),
                        });
                    }
                }
            }
        }
    }
    Ok(NixValue::Str(out))
}

fn eval_attrset(
    file: &SharedSource,
    set: &ast::AttrSet,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let set_span = span_of_offset(file, set.syntax().text_range().start());
    if set.rec_token().is_some() {
        return eval_rec_attrset(file, set, env, fixpoint, budget, depth, set_span);
    }

    let mut map = BTreeMap::new();
    for entry in set.entries() {
        match entry {
            Entry::AttrpathValue(attrpath_value) => {
                let keys = collect_attrpath_evaluated(
                    file,
                    &attrpath_value,
                    env,
                    fixpoint,
                    budget,
                    depth,
                )?;
                let value_expr = attrpath_value.value().ok_or_else(|| NixCfgError::Parse {
                    span: span_of_offset(file, attrpath_value.syntax().text_range().start()),
                    message: "attribute missing value".to_owned(),
                })?;
                let value_span = span_of_expr(file, &value_expr);
                let thunk = Thunk::new_expr(
                    file.clone(),
                    value_expr.syntax().clone(),
                    env.clone(),
                    keys.join("."),
                );
                insert_dotted_attr(
                    &mut map,
                    &keys,
                    NixValue::Thunk(thunk),
                    value_span,
                    fixpoint,
                    budget,
                    depth + 1,
                )?;
            }
            Entry::Inherit(inherit) => {
                eval_inherit(file, &inherit, env, fixpoint, budget, depth + 1, &mut map)?;
            }
        }
    }
    recognize_combinator(map, fixpoint, budget, depth + 1, set_span)
}

fn eval_rec_attrset(
    file: &SharedSource,
    set: &ast::AttrSet,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    set_span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    let plans = collect_binding_plans(file, set.entries())?;
    let candidates: BTreeSet<String> = plans.iter().map(|plan| plan.key.clone()).collect();
    let groups = group_plans(&plans);
    let resolved =
        resolve_binding_groups(file, env, fixpoint, budget, depth, &groups, &candidates, None)?;

    let mut map = BTreeMap::new();
    for (key, value) in resolved {
        let span = groups
            .get(&key)
            .and_then(|plans| plans.first())
            .map(|plan| plan.span.clone())
            .unwrap_or_else(|| set_span.clone());
        map.insert(key, AnnotatedValue { value, span });
    }
    recognize_combinator(map, fixpoint, budget, depth + 1, set_span)
}

fn eval_let(
    file: &SharedSource,
    let_in: &ast::LetIn,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let body = let_in.body().ok_or_else(|| NixCfgError::Parse {
        span: span_of_offset(file, let_in.syntax().text_range().start()),
        message: "let-in missing body".to_owned(),
    })?;
    let plans = collect_binding_plans(file, let_in.entries())?;
    let candidates: BTreeSet<String> = plans.iter().map(|plan| plan.key.clone()).collect();
    let groups = group_plans(&plans);

    let mut reachable = BTreeSet::new();
    collect_referenced(&body, &candidates, &mut BTreeSet::new(), &mut reachable);
    let mut changed = true;
    while changed {
        changed = false;
        for key in reachable.clone() {
            if let Some(plans) = groups.get(&key) {
                for plan in plans {
                    for dep in &plan.deps {
                        if reachable.insert(dep.clone()) {
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    let resolved = resolve_binding_groups(
        file,
        env,
        fixpoint,
        budget,
        depth,
        &groups,
        &candidates,
        Some(&reachable),
    )?;
    let body_env = env.with_scope(resolved);
    eval_expr(file, &body, &body_env, fixpoint, budget, depth + 1)
}

#[derive(Clone)]
enum BindingSource {
    Expr(Expr),
    InheritOuter(String),
    InheritFrom(Expr, String),
}

#[derive(Clone)]
struct BindingPlan {
    key: String,
    keys: Vec<String>,
    source: BindingSource,
    span: SourceSpan,
    deps: BTreeSet<String>,
}

fn collect_binding_plans(
    file: &SharedSource,
    entries: impl Iterator<Item = Entry>,
) -> Result<Vec<BindingPlan>, NixCfgError> {
    let mut plans = Vec::new();
    for entry in entries {
        match entry {
            Entry::AttrpathValue(attrpath_value) => {
                let keys = static_attrpath(&attrpath_value).ok_or_else(|| NixCfgError::Eval {
                    span: span_of_offset(file, attrpath_value.syntax().text_range().start()),
                    message: "dynamic let/rec binding names are not supported".to_owned(),
                })?;
                let value_expr = attrpath_value.value().ok_or_else(|| NixCfgError::Parse {
                    span: span_of_offset(file, attrpath_value.syntax().text_range().start()),
                    message: "binding missing value".to_owned(),
                })?;
                let span = span_of_expr(file, &value_expr);
                plans.push(BindingPlan {
                    key: keys[0].clone(),
                    keys,
                    source: BindingSource::Expr(value_expr),
                    span,
                    deps: BTreeSet::new(),
                });
            }
            Entry::Inherit(inherit) => {
                let from_expr = inherit.from().and_then(|from| from.expr());
                for attr in inherit.attrs() {
                    let Some(name) = static_attr_key(&attr) else {
                        return Err(NixCfgError::Eval {
                            span: span_of_offset(file, attr.syntax().text_range().start()),
                            message: "dynamic inherit names are not supported".to_owned(),
                        });
                    };
                    let span = span_of_offset(file, attr.syntax().text_range().start());
                    let source = match &from_expr {
                        Some(from) => BindingSource::InheritFrom(from.clone(), name.clone()),
                        None => BindingSource::InheritOuter(name.clone()),
                    };
                    plans.push(BindingPlan {
                        key: name.clone(),
                        keys: vec![name],
                        source,
                        span,
                        deps: BTreeSet::new(),
                    });
                }
            }
        }
    }

    let candidates: BTreeSet<String> = plans.iter().map(|plan| plan.key.clone()).collect();
    for plan in &mut plans {
        let mut bound = BTreeSet::new();
        match &plan.source {
            BindingSource::Expr(expr) | BindingSource::InheritFrom(expr, _) => {
                collect_referenced(expr, &candidates, &mut bound, &mut plan.deps);
            }
            BindingSource::InheritOuter(_) => {}
        }
    }
    Ok(plans)
}

fn group_plans(plans: &[BindingPlan]) -> BTreeMap<String, Vec<BindingPlan>> {
    let mut groups: BTreeMap<String, Vec<BindingPlan>> = BTreeMap::new();
    for plan in plans {
        groups.entry(plan.key.clone()).or_default().push(plan.clone());
    }
    groups
}

#[allow(clippy::too_many_arguments)]
fn resolve_binding_groups(
    file: &SharedSource,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    groups: &BTreeMap<String, Vec<BindingPlan>>,
    _candidates: &BTreeSet<String>,
    reachable: Option<&BTreeSet<String>>,
) -> Result<BTreeMap<String, NixValue>, NixCfgError> {
    let mut resolved: BTreeMap<String, NixValue> = BTreeMap::new();
    let mut remaining: BTreeSet<String> = groups
        .keys()
        .filter(|key| reachable.is_none_or(|set| set.contains(*key)))
        .cloned()
        .collect();

    while !remaining.is_empty() {
        let mut progressed = false;
        for key in remaining.clone() {
            let plans = &groups[&key];
            if !plans.iter().all(|plan| plan.deps.iter().all(|dep| resolved.contains_key(dep))) {
                continue;
            }
            let scope = env.with_scope(resolved.clone());
            let value = eval_binding_group(file, env, &scope, fixpoint, budget, depth, plans)?;
            resolved.insert(key.clone(), value);
            remaining.remove(&key);
            progressed = true;
        }
        if !progressed {
            let mut chain: Vec<String> = remaining.into_iter().collect();
            chain.sort();
            let span = chain
                .first()
                .and_then(|key| groups.get(key))
                .and_then(|plans| plans.first())
                .map(|plan| plan.span.clone())
                .unwrap_or_else(|| SourceSpan::synthetic("<let>"));
            return Err(NixCfgError::InfiniteRecursion { attr_chain: chain, span });
        }
    }
    Ok(resolved)
}

fn eval_binding_group(
    file: &SharedSource,
    outer_env: &Env,
    scope: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    plans: &[BindingPlan],
) -> Result<NixValue, NixCfgError> {
    let key = plans.first().map(|plan| plan.key.clone()).ok_or_else(|| NixCfgError::Eval {
        span: SourceSpan::synthetic("<let>"),
        message: "empty binding group".to_owned(),
    })?;
    let mut fragment = BTreeMap::new();
    for plan in plans {
        let (value, span) = match &plan.source {
            BindingSource::Expr(expr) => {
                (eval_expr(file, expr, scope, fixpoint, budget, depth + 1)?, plan.span.clone())
            }
            BindingSource::InheritOuter(name) => (
                outer_env.lookup(name).ok_or_else(|| NixCfgError::UndefinedVariable {
                    span: plan.span.clone(),
                    name: name.clone(),
                })?,
                plan.span.clone(),
            ),
            BindingSource::InheritFrom(from, name) => {
                let from_value = eval_expr(file, from, scope, fixpoint, budget, depth + 1)?;
                let from_value = force_value(from_value, fixpoint, budget, depth + 1)?;
                let map = match from_value {
                    NixValue::Attrs(map) => map,
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: format!("inherit ({name})"),
                            expected: "attrset",
                            found: other.type_name().to_owned(),
                            span: Some(plan.span.clone()),
                        });
                    }
                };
                let value =
                    map.get(name).map(|annotated| annotated.value.clone()).ok_or_else(|| {
                        NixCfgError::UndefinedVariable {
                            span: plan.span.clone(),
                            name: name.clone(),
                        }
                    })?;
                (value, plan.span.clone())
            }
        };
        insert_dotted_attr(&mut fragment, &plan.keys, value, span, fixpoint, budget, depth + 1)?;
    }
    fragment.remove(&key).map(|annotated| annotated.value).ok_or_else(|| NixCfgError::Eval {
        span: SourceSpan::synthetic("<let>"),
        message: format!("binding group '{key}' produced no value"),
    })
}

fn eval_inherit(
    file: &SharedSource,
    inherit: &ast::Inherit,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    target: &mut BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    let from_value = match inherit.from() {
        Some(from) => {
            let expr = from.expr().ok_or_else(|| NixCfgError::Parse {
                span: span_of_offset(file, inherit.syntax().text_range().start()),
                message: "inherit-from missing expression".to_owned(),
            })?;
            let value = eval_expr(file, &expr, env, fixpoint, budget, depth + 1)?;
            Some(force_value(value, fixpoint, budget, depth + 1)?)
        }
        None => None,
    };

    for attr in inherit.attrs() {
        let key = eval_attr_key(file, &attr, env, fixpoint, budget, depth + 1)?;
        let span = span_of_offset(file, attr.syntax().text_range().start());
        let value = match &from_value {
            Some(NixValue::Attrs(map)) => {
                map.get(&key).map(|annotated| annotated.value.clone()).ok_or_else(|| {
                    NixCfgError::UndefinedVariable { span: span.clone(), name: key.clone() }
                })?
            }
            Some(other) => {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "inherit (from)".to_owned(),
                    expected: "attrset",
                    found: other.type_name().to_owned(),
                    span: Some(span),
                });
            }
            None => env
                .lookup(&key)
                .ok_or(NixCfgError::UndefinedVariable { span: span.clone(), name: key.clone() })?,
        };
        insert_dotted_attr(
            target,
            std::slice::from_ref(&key),
            value,
            span,
            fixpoint,
            budget,
            depth + 1,
        )?;
    }
    Ok(())
}

fn insert_dotted_attr(
    map: &mut BTreeMap<String, AnnotatedValue>,
    keys: &[String],
    leaf: NixValue,
    span: SourceSpan,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<(), NixCfgError> {
    let Some((head, tail)) = keys.split_first() else {
        return Ok(());
    };

    if tail.is_empty() {
        if let Some(existing) = map.get_mut(head) {
            let existing_value = force_value(existing.value.clone(), fixpoint, budget, depth + 1)?;
            let leaf_value = force_value(leaf, fixpoint, budget, depth + 1)?;
            if let (NixValue::Attrs(existing_map), NixValue::Attrs(new_map)) =
                (&existing_value, &leaf_value)
            {
                let mut merged = existing_map.clone();
                for (key, annotated) in new_map {
                    insert_dotted_attr(
                        &mut merged,
                        std::slice::from_ref(key),
                        annotated.value.clone(),
                        annotated.span.clone(),
                        fixpoint,
                        budget,
                        depth + 1,
                    )?;
                }
                existing.value = NixValue::Attrs(merged);
                return Ok(());
            }
            return Err(NixCfgError::Eval {
                span,
                message: format!("attribute '{head}' already defined"),
            });
        }
        map.insert(head.clone(), AnnotatedValue { value: leaf, span });
        return Ok(());
    }

    let entry = map.entry(head.clone()).or_insert_with(|| AnnotatedValue {
        value: NixValue::Attrs(BTreeMap::new()),
        span: span.clone(),
    });
    let existing_value = force_value(entry.value.clone(), fixpoint, budget, depth + 1)?;
    match existing_value {
        NixValue::Attrs(mut sub_map) => {
            insert_dotted_attr(&mut sub_map, tail, leaf, span, fixpoint, budget, depth + 1)?;
            entry.value = NixValue::Attrs(sub_map);
            Ok(())
        }
        other => Err(NixCfgError::TypeMismatch {
            attr_path: head.clone(),
            expected: "attrset",
            found: other.type_name().to_owned(),
            span: Some(entry.span.clone()),
        }),
    }
}

fn recognize_combinator(
    map: BTreeMap<String, AnnotatedValue>,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    set_span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    let Some(type_annotated) = map.get("_type") else {
        return Ok(NixValue::Attrs(map));
    };
    let type_value = force_value(type_annotated.value.clone(), fixpoint, budget, depth + 1)?;
    let NixValue::Str(tag) = type_value else {
        return Ok(NixValue::Attrs(map));
    };

    match tag.as_str() {
        "if" => {
            let (Some(condition), Some(content)) = (map.get("condition"), map.get("content"))
            else {
                return Ok(NixValue::Attrs(map));
            };
            let condition = force_value(condition.value.clone(), fixpoint, budget, depth + 1)?;
            if !matches!(condition, NixValue::Bool(_)) {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "_type=if.condition".to_owned(),
                    expected: "bool",
                    found: condition.type_name().to_owned(),
                    span: Some(condition_span(&map, set_span)),
                });
            }
            Ok(NixValue::Combinator(Combinator::If {
                cond: Box::new(condition),
                body: Box::new(content.value.clone()),
                span: set_span,
            }))
        }
        "merge" => {
            let Some(contents) = map.get("contents") else {
                return Ok(NixValue::Attrs(map));
            };
            let contents = force_value(contents.value.clone(), fixpoint, budget, depth + 1)?;
            match contents {
                NixValue::List(items) => {
                    Ok(NixValue::Combinator(Combinator::Merge { items, span: set_span }))
                }
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: "_type=merge.contents".to_owned(),
                    expected: "list",
                    found: other.type_name().to_owned(),
                    span: Some(set_span),
                }),
            }
        }
        "override" => {
            let (Some(priority), Some(content)) = (map.get("priority"), map.get("content")) else {
                return Ok(NixValue::Attrs(map));
            };
            let priority = force_value(priority.value.clone(), fixpoint, budget, depth + 1)?;
            let priority = match priority {
                NixValue::Int(priority) => priority,
                other => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: "_type=override.priority".to_owned(),
                        expected: "int",
                        found: other.type_name().to_owned(),
                        span: Some(set_span),
                    });
                }
            };
            let priority = i32::try_from(priority).map_err(|_| NixCfgError::Eval {
                span: set_span.clone(),
                message: format!("priority {priority} is out of i32 range"),
            })?;
            Ok(NixValue::Combinator(Combinator::Override {
                priority: Priority::new(priority),
                body: Box::new(content.value.clone()),
                span: set_span,
            }))
        }
        _ => Ok(NixValue::Attrs(map)),
    }
}

fn condition_span(map: &BTreeMap<String, AnnotatedValue>, fallback: SourceSpan) -> SourceSpan {
    map.get("condition").map(|annotated| annotated.span.clone()).unwrap_or(fallback)
}

fn eval_binop(
    file: &SharedSource,
    bin_op: &ast::BinOp,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    use ast::BinOpKind::*;

    let lhs_expr = bin_op.lhs().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "binary expression missing left operand".to_owned(),
    })?;
    let rhs_expr = bin_op.rhs().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "binary expression missing right operand".to_owned(),
    })?;
    let operator = bin_op.operator().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "binary expression missing operator".to_owned(),
    })?;

    match operator {
        And => {
            let lhs = eval_expr(file, &lhs_expr, env, fixpoint, budget, depth + 1)?;
            let lhs = force_value(lhs, fixpoint, budget, depth + 1)?;
            let lhs = expect_bool(lhs, "<&&>", &span)?;
            if !lhs {
                return Ok(NixValue::Bool(false));
            }
            let rhs = eval_expr(file, &rhs_expr, env, fixpoint, budget, depth + 1)?;
            let rhs = force_value(rhs, fixpoint, budget, depth + 1)?;
            match rhs {
                NixValue::Bool(rhs) => Ok(NixValue::Bool(rhs)),
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: "<&&>".to_owned(),
                    expected: "bool",
                    found: other.type_name().to_owned(),
                    span: Some(span),
                }),
            }
        }
        Or => {
            let lhs = eval_expr(file, &lhs_expr, env, fixpoint, budget, depth + 1)?;
            let lhs = force_value(lhs, fixpoint, budget, depth + 1)?;
            let lhs = expect_bool(lhs, "<||>", &span)?;
            if lhs {
                return Ok(NixValue::Bool(true));
            }
            let rhs = eval_expr(file, &rhs_expr, env, fixpoint, budget, depth + 1)?;
            let rhs = force_value(rhs, fixpoint, budget, depth + 1)?;
            match rhs {
                NixValue::Bool(rhs) => Ok(NixValue::Bool(rhs)),
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: "<||>".to_owned(),
                    expected: "bool",
                    found: other.type_name().to_owned(),
                    span: Some(span),
                }),
            }
        }
        Implication => {
            let lhs = eval_expr(file, &lhs_expr, env, fixpoint, budget, depth + 1)?;
            let lhs = force_value(lhs, fixpoint, budget, depth + 1)?;
            let lhs = expect_bool(lhs, "<->>", &span)?;
            if !lhs {
                return Ok(NixValue::Bool(true));
            }
            let rhs = eval_expr(file, &rhs_expr, env, fixpoint, budget, depth + 1)?;
            let rhs = force_value(rhs, fixpoint, budget, depth + 1)?;
            match rhs {
                NixValue::Bool(rhs) => Ok(NixValue::Bool(rhs)),
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: "<->>".to_owned(),
                    expected: "bool",
                    found: other.type_name().to_owned(),
                    span: Some(span),
                }),
            }
        }
        _ => {
            let lhs = eval_expr(file, &lhs_expr, env, fixpoint, budget, depth + 1)?;
            let rhs = eval_expr(file, &rhs_expr, env, fixpoint, budget, depth + 1)?;
            let lhs = force_value(lhs, fixpoint, budget, depth + 1)?;
            let rhs = force_value(rhs, fixpoint, budget, depth + 1)?;

            match operator {
                Equal => Ok(NixValue::Bool(deep_eq_forced(lhs, rhs, fixpoint, budget, depth + 1)?)),
                NotEqual => {
                    Ok(NixValue::Bool(!deep_eq_forced(lhs, rhs, fixpoint, budget, depth + 1)?))
                }
                Concat => match (lhs, rhs) {
                    (NixValue::List(mut a), NixValue::List(b)) => {
                        a.extend(b);
                        Ok(NixValue::List(a))
                    }
                    (a, b) => Err(NixCfgError::TypeMismatch {
                        attr_path: "<++>".to_owned(),
                        expected: "list ++ list",
                        found: format!("{} ++ {}", a.type_name(), b.type_name()),
                        span: Some(span),
                    }),
                },
                Update => match (lhs, rhs) {
                    (NixValue::Attrs(mut a), NixValue::Attrs(b)) => {
                        for (key, value) in b {
                            a.insert(key, value);
                        }
                        Ok(NixValue::Attrs(a))
                    }
                    (a, b) => Err(NixCfgError::TypeMismatch {
                        attr_path: "<//>".to_owned(),
                        expected: "attrset // attrset",
                        found: format!("{} // {}", a.type_name(), b.type_name()),
                        span: Some(span),
                    }),
                },
                Add => match (lhs, rhs) {
                    (NixValue::Int(a), NixValue::Int(b)) => {
                        a.checked_add(b).map(NixValue::Int).ok_or_else(|| NixCfgError::Eval {
                            span: span.clone(),
                            message: "integer addition overflow".to_owned(),
                        })
                    }
                    (NixValue::Str(a), NixValue::Str(b)) => Ok(NixValue::Str(format!("{a}{b}"))),
                    (NixValue::Path(a), NixValue::Str(b)) => Ok(NixValue::Path(format!("{a}{b}"))),
                    (NixValue::Str(a), NixValue::Path(b)) => Ok(NixValue::Path(format!("{a}{b}"))),
                    (a, b) => Err(NixCfgError::TypeMismatch {
                        attr_path: "<+>".to_owned(),
                        expected: "int + int, string + string, or path + string",
                        found: format!("{} + {}", a.type_name(), b.type_name()),
                        span: Some(span),
                    }),
                },
                Sub | Mul | Div | Less | LessOrEq | More | MoreOrEq => match (lhs, rhs) {
                    (NixValue::Int(a), NixValue::Int(b)) => match operator {
                        Sub => {
                            a.checked_sub(b).map(NixValue::Int).ok_or_else(|| NixCfgError::Eval {
                                span: span.clone(),
                                message: "integer subtraction overflow".to_owned(),
                            })
                        }
                        Mul => {
                            a.checked_mul(b).map(NixValue::Int).ok_or_else(|| NixCfgError::Eval {
                                span: span.clone(),
                                message: "integer multiplication overflow".to_owned(),
                            })
                        }
                        Div => {
                            if b == 0 {
                                Err(NixCfgError::SchemaInvariant {
                                    code: "E_DIV_ZERO",
                                    message: format!("{span}: division by zero"),
                                })
                            } else {
                                a.checked_div(b).map(NixValue::Int).ok_or_else(|| {
                                    NixCfgError::Eval {
                                        span: span.clone(),
                                        message: "integer division overflow".to_owned(),
                                    }
                                })
                            }
                        }
                        Less => Ok(NixValue::Bool(a < b)),
                        LessOrEq => Ok(NixValue::Bool(a <= b)),
                        More => Ok(NixValue::Bool(a > b)),
                        MoreOrEq => Ok(NixValue::Bool(a >= b)),
                        _ => unreachable!(),
                    },
                    (a, b) => Err(NixCfgError::TypeMismatch {
                        attr_path: "<arithmetic>".to_owned(),
                        expected: "int",
                        found: format!("{}, {}", a.type_name(), b.type_name()),
                        span: Some(span),
                    }),
                },
                And | Or | Implication => unreachable!(),
            }
        }
    }
}

fn eval_select(
    file: &SharedSource,
    select: &ast::Select,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    let base_expr = select.expr().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "select missing base expression".to_owned(),
    })?;
    let namespace_name = match &base_expr {
        Expr::Ident(ident) => Some(ident.syntax().text().to_string()),
        _ => None,
    };
    let mut current = eval_expr(file, &base_expr, env, fixpoint, budget, depth + 1)?;
    current = force_value(current, fixpoint, budget, depth + 1)?;

    let Some(attrpath) = select.attrpath() else {
        return Ok(current);
    };
    let attrs: Vec<Attr> = attrpath.attrs().collect();
    for attr in &attrs {
        let key = eval_attr_key(file, attr, env, fixpoint, budget, depth + 1)?;
        current = match current {
            NixValue::ConfigView { prefix } => {
                let mut target = prefix;
                target.push(key.clone());
                if !fixpoint.has_attr_path(&target)
                    && let Some(default) = select.default_expr()
                {
                    return eval_expr(file, &default, env, fixpoint, budget, depth + 1);
                }
                fixpoint.resolve_config_path(&target, &span, budget)?
            }
            NixValue::Attrs(map) => {
                if let Some(annotated) = map.get(&key) {
                    annotated.value.clone()
                } else if let Some(default) = select.default_expr() {
                    return eval_expr(file, &default, env, fixpoint, budget, depth + 1);
                } else if let Some(namespace) = &namespace_name {
                    return Err(NixCfgError::Eval {
                        span,
                        message: format!("unsupported {namespace} attribute '{key}'"),
                    });
                } else {
                    return Err(NixCfgError::UndefinedVariable {
                        span,
                        name: format!("attribute '{key}'"),
                    });
                }
            }
            other => {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: key,
                    expected: "attrset",
                    found: other.type_name().to_owned(),
                    span: Some(span),
                });
            }
        };
        current = force_value(current, fixpoint, budget, depth + 1)?;
    }
    Ok(current)
}

fn eval_has_attr(
    file: &SharedSource,
    has_attr: &ast::HasAttr,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    let base_expr = has_attr.expr().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "`?` expression missing base".to_owned(),
    })?;
    let mut current = eval_expr(file, &base_expr, env, fixpoint, budget, depth + 1)?;
    current = force_value(current, fixpoint, budget, depth + 1)?;

    let Some(attrpath) = has_attr.attrpath() else {
        return Ok(NixValue::Bool(false));
    };
    for attr in attrpath.attrs() {
        let key = eval_attr_key(file, &attr, env, fixpoint, budget, depth + 1)?;
        match current {
            NixValue::Attrs(map) => {
                let Some(annotated) = map.get(&key) else {
                    return Ok(NixValue::Bool(false));
                };
                current = force_value(annotated.value.clone(), fixpoint, budget, depth + 1)?;
            }
            NixValue::ConfigView { prefix } => {
                let mut target = prefix;
                target.push(key);
                if !fixpoint.has_attr_path(&target) {
                    return Ok(NixValue::Bool(false));
                }
                current = fixpoint.resolve_config_path(&target, &span, budget)?;
            }
            _ => return Ok(NixValue::Bool(false)),
        }
    }
    Ok(NixValue::Bool(true))
}

fn eval_apply(
    file: &SharedSource,
    apply: &ast::Apply,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    let callee_expr = apply.lambda().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "function application missing callee".to_owned(),
    })?;
    let argument_expr = apply.argument().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "function application missing argument".to_owned(),
    })?;

    let callee = eval_expr(file, &callee_expr, env, fixpoint, budget, depth + 1)?;
    let callee = force_value(callee, fixpoint, budget, depth + 1)?;
    let argument = eval_expr(file, &argument_expr, env, fixpoint, budget, depth + 1)?;
    let argument = force_value(argument, fixpoint, budget, depth + 1)?;

    match callee {
        NixValue::Callable(NixCallable::Builtin { name, func }) => match func(argument, &span) {
            Err(NixCfgError::ImpureBuiltinUnsupported { span, .. }) => {
                Err(NixCfgError::ImpureBuiltinUnsupported { span, name: name.to_owned() })
            }
            other => other,
        },
        NixValue::Callable(NixCallable::CurriedBuiltin { name, first_arg, func }) => {
            let first_arg = force_value(*first_arg, fixpoint, budget, depth + 1)?;
            match func(first_arg, argument, &span) {
                Err(NixCfgError::ImpureBuiltinUnsupported { span, .. }) => {
                    Err(NixCfgError::ImpureBuiltinUnsupported { span, name: name.to_owned() })
                }
                other => other,
            }
        }
        other => Err(NixCfgError::TypeMismatch {
            attr_path: "<call>".to_owned(),
            expected: "function",
            found: other.type_name().to_owned(),
            span: Some(span),
        }),
    }
}

fn collect_attrpath_evaluated(
    file: &SharedSource,
    attrpath_value: &AttrpathValue,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<Vec<String>, NixCfgError> {
    let attrpath = attrpath_value.attrpath().ok_or_else(|| NixCfgError::Parse {
        span: span_of_offset(file, attrpath_value.syntax().text_range().start()),
        message: "attribute missing path".to_owned(),
    })?;
    let mut keys = Vec::new();
    for attr in attrpath.attrs() {
        keys.push(eval_attr_key(file, &attr, env, fixpoint, budget, depth + 1)?);
    }
    Ok(keys)
}

fn static_attrpath(attrpath_value: &AttrpathValue) -> Option<Vec<String>> {
    let attrpath = attrpath_value.attrpath()?;
    let mut keys = Vec::new();
    for attr in attrpath.attrs() {
        keys.push(static_attr_key(&attr)?);
    }
    if keys.is_empty() { None } else { Some(keys) }
}

fn static_attr_key(attr: &Attr) -> Option<String> {
    match attr {
        Attr::Ident(ident) => Some(ident.syntax().text().to_string()),
        Attr::Str(string) => {
            let parts = string.normalized_parts();
            if parts.len() == 1
                && let InterpolPart::Literal(literal) = &parts[0]
            {
                return Some(literal.clone());
            }
            None
        }
        Attr::Dynamic(_) => None,
    }
}

fn eval_attr_key(
    file: &SharedSource,
    attr: &Attr,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<String, NixCfgError> {
    match attr {
        Attr::Ident(ident) => Ok(ident.syntax().text().to_string()),
        Attr::Str(string) => match eval_string(file, string, env, fixpoint, budget, depth + 1)? {
            NixValue::Str(value) => Ok(value),
            other => Err(NixCfgError::TypeMismatch {
                attr_path: "<attribute-name>".to_owned(),
                expected: "string",
                found: other.type_name().to_owned(),
                span: Some(span_of_offset(file, attr.syntax().text_range().start())),
            }),
        },
        Attr::Dynamic(dynamic) => {
            let expr = dynamic.expr().ok_or_else(|| NixCfgError::Parse {
                span: span_of_offset(file, dynamic.syntax().text_range().start()),
                message: "empty dynamic attribute".to_owned(),
            })?;
            let value = eval_expr(file, &expr, env, fixpoint, budget, depth + 1)?;
            let value = force_value(value, fixpoint, budget, depth + 1)?;
            match value {
                NixValue::Str(value) => Ok(value),
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: "<dynamic-attribute>".to_owned(),
                    expected: "string",
                    found: other.type_name().to_owned(),
                    span: Some(span_of_expr(file, &expr)),
                }),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Scope-aware free-variable collection for dependency-ordered let/rec binding
// resolution.
// ---------------------------------------------------------------------------

fn collect_referenced(
    expr: &Expr,
    candidates: &BTreeSet<String>,
    bound: &mut BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    match expr {
        Expr::Ident(ident) => {
            let name = ident.syntax().text().to_string();
            if candidates.contains(&name) && !bound.contains(&name) {
                out.insert(name);
            }
        }
        Expr::Root(root) => {
            if let Some(inner) = root.expr() {
                collect_referenced(&inner, candidates, bound, out);
            }
        }
        Expr::Paren(paren) => {
            if let Some(inner) = paren.expr() {
                collect_referenced(&inner, candidates, bound, out);
            }
        }
        Expr::Literal(_) => {}
        Expr::Path(path) => {
            for child in path.syntax().children() {
                if let Some(inner) = ast::Interpol::cast(child).and_then(|it| it.expr()) {
                    collect_referenced(&inner, candidates, bound, out);
                }
            }
        }
        Expr::Str(string) => {
            for part in string.parts() {
                if let InterpolPart::Interpolation(interpolation) = part
                    && let Some(inner) = interpolation.expr()
                {
                    collect_referenced(&inner, candidates, bound, out);
                }
            }
        }
        Expr::List(list) => {
            for item in list.items() {
                collect_referenced(&item, candidates, bound, out);
            }
        }
        Expr::AttrSet(set) => {
            let mut inner_bound = bound.clone();
            if set.rec_token().is_some() {
                inner_bound.extend(binding_names_from_entries(set.entries()));
            }
            for entry in set.entries() {
                collect_entry_referenced(&entry, candidates, &mut inner_bound, out);
            }
        }
        Expr::LetIn(let_in) => {
            let mut inner_bound = bound.clone();
            inner_bound.extend(binding_names_from_entries(let_in.entries()));
            for entry in let_in.entries() {
                collect_entry_referenced(&entry, candidates, &mut inner_bound, out);
            }
            if let Some(body) = let_in.body() {
                collect_referenced(&body, candidates, &mut inner_bound, out);
            }
        }
        Expr::IfElse(if_else) => {
            if let Some(condition) = if_else.condition() {
                collect_referenced(&condition, candidates, bound, out);
            }
            if let Some(body) = if_else.body() {
                collect_referenced(&body, candidates, bound, out);
            }
            if let Some(else_body) = if_else.else_body() {
                collect_referenced(&else_body, candidates, bound, out);
            }
        }
        Expr::UnaryOp(unary) => {
            if let Some(inner) = unary.expr() {
                collect_referenced(&inner, candidates, bound, out);
            }
        }
        Expr::BinOp(bin_op) => {
            if let Some(lhs) = bin_op.lhs() {
                collect_referenced(&lhs, candidates, bound, out);
            }
            if let Some(rhs) = bin_op.rhs() {
                collect_referenced(&rhs, candidates, bound, out);
            }
        }
        Expr::Select(select) => {
            if let Some(base) = select.expr() {
                collect_referenced(&base, candidates, bound, out);
            }
            if let Some(default) = select.default_expr() {
                collect_referenced(&default, candidates, bound, out);
            }
            if let Some(attrpath) = select.attrpath() {
                collect_dynamic_attrs_referenced(&attrpath, candidates, bound, out);
            }
        }
        Expr::HasAttr(has_attr) => {
            if let Some(base) = has_attr.expr() {
                collect_referenced(&base, candidates, bound, out);
            }
            if let Some(attrpath) = has_attr.attrpath() {
                collect_dynamic_attrs_referenced(&attrpath, candidates, bound, out);
            }
        }
        Expr::Apply(apply) => {
            if let Some(callee) = apply.lambda() {
                collect_referenced(&callee, candidates, bound, out);
            }
            if let Some(argument) = apply.argument() {
                collect_referenced(&argument, candidates, bound, out);
            }
        }
        Expr::With(with) => {
            if let Some(namespace) = with.namespace() {
                collect_referenced(&namespace, candidates, bound, out);
            }
            if let Some(body) = with.body() {
                collect_referenced(&body, candidates, bound, out);
            }
        }
        Expr::Assert(assert) => {
            if let Some(condition) = assert.condition() {
                collect_referenced(&condition, candidates, bound, out);
            }
            if let Some(body) = assert.body() {
                collect_referenced(&body, candidates, bound, out);
            }
        }
        Expr::Lambda(lambda) => {
            let mut inner_bound = bound.clone();
            if let Some(param) = lambda.param() {
                inner_bound.extend(param_names(&param));
                collect_param_defaults_referenced(&param, candidates, &mut inner_bound, out);
            }
            if let Some(body) = lambda.body() {
                collect_referenced(&body, candidates, &mut inner_bound, out);
            }
        }
        Expr::LegacyLet(_) | Expr::Error(_) => {}
    }
}

fn collect_entry_referenced(
    entry: &Entry,
    candidates: &BTreeSet<String>,
    bound: &mut BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    match entry {
        Entry::AttrpathValue(attrpath_value) => {
            if let Some(attrpath) = attrpath_value.attrpath() {
                collect_dynamic_attrs_referenced(&attrpath, candidates, bound, out);
            }
            if let Some(value) = attrpath_value.value() {
                collect_referenced(&value, candidates, bound, out);
            }
        }
        Entry::Inherit(inherit) => {
            if let Some(from) = inherit.from() {
                if let Some(expr) = from.expr() {
                    collect_referenced(&expr, candidates, bound, out);
                }
            } else {
                for attr in inherit.attrs() {
                    if let Some(name) = static_attr_key(&attr)
                        && candidates.contains(&name)
                        && !bound.contains(&name)
                    {
                        out.insert(name);
                    }
                }
            }
        }
    }
}

fn collect_dynamic_attrs_referenced(
    attrpath: &ast::Attrpath,
    candidates: &BTreeSet<String>,
    bound: &mut BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    for attr in attrpath.attrs() {
        if let Attr::Dynamic(dynamic) = attr
            && let Some(expr) = dynamic.expr()
        {
            collect_referenced(&expr, candidates, bound, out);
        }
    }
}

fn binding_names_from_entries(entries: impl Iterator<Item = Entry>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for entry in entries {
        match entry {
            Entry::AttrpathValue(attrpath_value) => {
                if let Some(keys) = static_attrpath(&attrpath_value) {
                    names.insert(keys[0].clone());
                }
            }
            Entry::Inherit(inherit) => {
                for attr in inherit.attrs() {
                    if let Some(name) = static_attr_key(&attr) {
                        names.insert(name);
                    }
                }
            }
        }
    }
    names
}

fn param_names(param: &Param) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    match param {
        Param::IdentParam(ident_param) => {
            if let Some(ident) = ident_param.ident() {
                names.insert(ident.syntax().text().to_string());
            }
        }
        Param::Pattern(pattern) => {
            if let Some(ident) = pattern.pat_bind().and_then(|bind| bind.ident()) {
                names.insert(ident.syntax().text().to_string());
            }
            for entry in pattern.pat_entries() {
                if let Some(ident) = entry.ident() {
                    names.insert(ident.syntax().text().to_string());
                }
            }
        }
    }
    names
}

fn collect_param_defaults_referenced(
    param: &Param,
    candidates: &BTreeSet<String>,
    bound: &mut BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    if let Param::Pattern(pattern) = param {
        for entry in pattern.pat_entries() {
            if let Some(default) = entry.default() {
                collect_referenced(&default, candidates, bound, out);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Builtin and lib environment
// ---------------------------------------------------------------------------

fn lib_span() -> SourceSpan {
    SourceSpan::synthetic("<lib>")
}

fn callable(
    name: &'static str,
    func: fn(NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
) -> NixValue {
    NixValue::Callable(NixCallable::Builtin { name, func })
}

fn curried(
    name: &'static str,
    first_arg: NixValue,
    func: fn(NixValue, NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
) -> NixValue {
    NixValue::Callable(NixCallable::CurriedBuiltin { name, first_arg: Box::new(first_arg), func })
}

fn annotated_callable(
    name: &'static str,
    func: fn(NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
) -> AnnotatedValue {
    AnnotatedValue { value: callable(name, func), span: lib_span() }
}

fn typed_mismatch(
    attr_path: &str,
    expected: &'static str,
    value: &NixValue,
    span: &SourceSpan,
) -> NixCfgError {
    NixCfgError::TypeMismatch {
        attr_path: attr_path.to_owned(),
        expected,
        found: value.type_name().to_owned(),
        span: Some(span.clone()),
    }
}

fn expect_bool(value: NixValue, attr_path: &str, span: &SourceSpan) -> Result<bool, NixCfgError> {
    match value {
        NixValue::Bool(flag) => Ok(flag),
        other => Err(NixCfgError::TypeMismatch {
            attr_path: attr_path.to_owned(),
            expected: "bool",
            found: other.type_name().to_owned(),
            span: Some(span.clone()),
        }),
    }
}

fn builtin_to_string(value: NixValue, span: &SourceSpan) -> Result<NixValue, NixCfgError> {
    match value {
        NixValue::Str(text) | NixValue::Path(text) => Ok(NixValue::Str(text)),
        NixValue::Int(number) => Ok(NixValue::Str(number.to_string())),
        NixValue::Bool(flag) => Ok(NixValue::Str(if flag { "1" } else { "" }.to_owned())),
        NixValue::Null => Ok(NixValue::Str(String::new())),
        other => Err(typed_mismatch("toString", "primitive", &other, span)),
    }
}

fn build_lib_attrset() -> NixValue {
    let mut lib = BTreeMap::new();

    lib.insert(
        "mkDefault".to_owned(),
        annotated_callable("lib.mkDefault", |body, span| {
            Ok(NixValue::Combinator(Combinator::Override {
                priority: Priority::DEFAULT,
                body: Box::new(body),
                span: span.clone(),
            }))
        }),
    );

    lib.insert(
        "mkForce".to_owned(),
        annotated_callable("lib.mkForce", |body, span| {
            Ok(NixValue::Combinator(Combinator::Override {
                priority: Priority::FORCE,
                body: Box::new(body),
                span: span.clone(),
            }))
        }),
    );

    lib.insert(
        "mkOverride".to_owned(),
        AnnotatedValue {
            value: callable("lib.mkOverride", |priority, _span| {
                Ok(curried("lib.mkOverride(prio)", priority, |priority, body, span| {
                    let priority = match priority {
                        NixValue::Int(priority) => priority,
                        other => {
                            return Err(typed_mismatch(
                                "lib.mkOverride",
                                "int priority",
                                &other,
                                span,
                            ));
                        }
                    };
                    let priority = i32::try_from(priority).map_err(|_| NixCfgError::Eval {
                        span: span.clone(),
                        message: format!("priority {priority} is out of i32 range"),
                    })?;
                    Ok(NixValue::Combinator(Combinator::Override {
                        priority: Priority::new(priority),
                        body: Box::new(body),
                        span: span.clone(),
                    }))
                }))
            }),
            span: lib_span(),
        },
    );

    lib.insert(
        "mkIf".to_owned(),
        AnnotatedValue {
            value: callable("lib.mkIf", |condition, _span| {
                Ok(curried("lib.mkIf(cond)", condition, |condition, body, span| {
                    let flag = match condition {
                        NixValue::Bool(flag) => flag,
                        other => {
                            return Err(typed_mismatch("lib.mkIf", "bool condition", &other, span));
                        }
                    };
                    Ok(NixValue::Combinator(Combinator::If {
                        cond: Box::new(NixValue::Bool(flag)),
                        body: Box::new(body),
                        span: span.clone(),
                    }))
                }))
            }),
            span: lib_span(),
        },
    );

    lib.insert(
        "mkMerge".to_owned(),
        annotated_callable("lib.mkMerge", |list, span| match list {
            NixValue::List(items) => {
                Ok(NixValue::Combinator(Combinator::Merge { items, span: span.clone() }))
            }
            other => Err(typed_mismatch("lib.mkMerge", "list", &other, span)),
        }),
    );

    lib.insert(
        "optional".to_owned(),
        AnnotatedValue {
            value: callable("lib.optional", |condition, _span| {
                Ok(curried("lib.optional(cond)", condition, |condition, element, span| {
                    match condition {
                        NixValue::Bool(true) => Ok(NixValue::List(vec![element])),
                        NixValue::Bool(false) => Ok(NixValue::List(Vec::new())),
                        other => {
                            Err(typed_mismatch("lib.optional", "bool condition", &other, span))
                        }
                    }
                }))
            }),
            span: lib_span(),
        },
    );

    lib.insert(
        "optionals".to_owned(),
        AnnotatedValue {
            value: callable("lib.optionals", |condition, _span| {
                Ok(curried("lib.optionals(cond)", condition, |condition, list, span| {
                    match (condition, list) {
                        (NixValue::Bool(true), NixValue::List(items)) => Ok(NixValue::List(items)),
                        (NixValue::Bool(false), NixValue::List(_)) => {
                            Ok(NixValue::List(Vec::new()))
                        }
                        (condition, other) => Err(NixCfgError::TypeMismatch {
                            attr_path: "lib.optionals".to_owned(),
                            expected: "bool condition and list",
                            found: format!("{} and {}", condition.type_name(), other.type_name()),
                            span: Some(span.clone()),
                        }),
                    }
                }))
            }),
            span: lib_span(),
        },
    );

    lib.insert("toString".to_owned(), annotated_callable("lib.toString", builtin_to_string));

    NixValue::Attrs(lib)
}

fn builtin_elem(needle: NixValue, _span: &SourceSpan) -> Result<NixValue, NixCfgError> {
    Ok(curried("builtins.elem(x)", needle, |needle, list, span| match list {
        NixValue::List(items) => {
            let mut fixpoint = EmptyFixpoint;
            let mut budget = EvalBudget::default();
            let needle = force_deep(needle, &mut fixpoint, &mut budget, 0)?;
            for item in items {
                let item = force_deep(item, &mut fixpoint, &mut budget, 0)?;
                if needle.deep_eq(&item) {
                    return Ok(NixValue::Bool(true));
                }
            }
            Ok(NixValue::Bool(false))
        }
        other => Err(typed_mismatch("builtins.elem", "list", &other, span)),
    }))
}

fn builtin_length(value: NixValue, span: &SourceSpan) -> Result<NixValue, NixCfgError> {
    match value {
        NixValue::List(items) => Ok(NixValue::Int(items.len() as i64)),
        other => Err(typed_mismatch("builtins.length", "list", &other, span)),
    }
}

fn builtin_attr_names(value: NixValue, span: &SourceSpan) -> Result<NixValue, NixCfgError> {
    match value {
        NixValue::Attrs(map) => {
            Ok(NixValue::List(map.keys().cloned().map(NixValue::Str).collect()))
        }
        other => Err(typed_mismatch("builtins.attrNames", "attrset", &other, span)),
    }
}

fn builtin_forbidden(_value: NixValue, span: &SourceSpan) -> Result<NixValue, NixCfgError> {
    Err(NixCfgError::ImpureBuiltinUnsupported { span: span.clone(), name: String::new() })
}

fn build_builtins_attrset() -> NixValue {
    let mut builtins = BTreeMap::new();
    builtins
        .insert("toString".to_owned(), annotated_callable("builtins.toString", builtin_to_string));
    builtins.insert("elem".to_owned(), annotated_callable("builtins.elem", builtin_elem));
    builtins.insert("length".to_owned(), annotated_callable("builtins.length", builtin_length));
    builtins.insert(
        "attrNames".to_owned(),
        annotated_callable("builtins.attrNames", builtin_attr_names),
    );
    builtins.insert(
        "true".to_owned(),
        AnnotatedValue { value: NixValue::Bool(true), span: lib_span() },
    );
    builtins.insert(
        "false".to_owned(),
        AnnotatedValue { value: NixValue::Bool(false), span: lib_span() },
    );
    builtins.insert("null".to_owned(), AnnotatedValue { value: NixValue::Null, span: lib_span() });
    for (key, name) in [
        ("derivation", "builtins.derivation"),
        ("fetchurl", "builtins.fetchurl"),
        ("fetchTarball", "builtins.fetchTarball"),
        ("fetchGit", "builtins.fetchGit"),
        ("fetchTree", "builtins.fetchTree"),
        ("exec", "builtins.exec"),
        ("getEnv", "builtins.getEnv"),
        ("getFlake", "builtins.getFlake"),
    ] {
        builtins.insert(
            key.to_owned(),
            AnnotatedValue {
                value: NixValue::Callable(NixCallable::Builtin { name, func: builtin_forbidden }),
                span: lib_span(),
            },
        );
    }
    NixValue::Attrs(builtins)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(source: &str) -> NixValue {
        evaluate_standalone(source, "x86_64").expect(source)
    }

    fn eval_err(source: &str) -> NixCfgError {
        evaluate_standalone(source, "x86_64").expect_err(source)
    }

    fn as_int(value: NixValue) -> i64 {
        match value {
            NixValue::Int(number) => number,
            other => panic!("expected int, got {other:?}"),
        }
    }

    fn as_str(value: NixValue) -> String {
        match value {
            NixValue::Str(text) => text,
            other => panic!("expected string, got {other:?}"),
        }
    }

    fn as_bool(value: NixValue) -> bool {
        match value {
            NixValue::Bool(flag) => flag,
            other => panic!("expected bool, got {other:?}"),
        }
    }

    fn attr(value: &NixValue, key: &str) -> NixValue {
        match value {
            NixValue::Attrs(map) => {
                map.get(key).unwrap_or_else(|| panic!("missing attribute {key}")).value.clone()
            }
            other => panic!("expected attrset, got {other:?}"),
        }
    }

    #[test]
    fn lexical_scope_and_shadowing() {
        assert_eq!(as_int(eval("let x = 1; in let x = 2; in x")), 2);
        assert_eq!(as_int(eval("let x = 1; in x + 1")), 2);
    }

    #[test]
    fn let_forward_and_backward_references_resolve() {
        assert_eq!(as_int(eval("let a = b; b = 1; in a")), 1);
        assert_eq!(as_int(eval("let a = 1; b = a; in b")), 1);
    }

    #[test]
    fn unused_let_bindings_are_not_evaluated() {
        assert_eq!(as_int(eval("let unused = config.missing; in 1")), 1);
    }

    #[test]
    fn if_then_else_selects_only_the_taken_branch() {
        assert_eq!(as_int(eval("if true then 1 else config.missing")), 1);
        assert_eq!(as_int(eval("if false then config.missing else 2")), 2);
    }

    #[test]
    fn string_interpolation_requires_explicit_to_string() {
        assert_eq!(as_str(eval(r#"let slot = 4; in "gpu0${toString slot}""#)), "gpu04");
        let err = eval_err(r#""gpu0${4}""#);
        assert!(matches!(err, NixCfgError::TypeMismatch { .. }));
    }

    #[test]
    fn selection_defaults_and_has_attr() {
        assert_eq!(as_int(eval("{ a = 1; }.b or 42")), 42);
        assert!(as_bool(eval("{ a = { b = 1; }; } ? a.b")));
        assert!(!as_bool(eval("{ a = 1; } ? a.b")));
    }

    #[test]
    fn equality_and_boolean_operators() {
        assert!(as_bool(eval("(1 == 1) && !(2 < 1)")));
        assert!(as_bool(eval("false || true")));
        assert!(!as_bool(eval("true -> false")));
        assert!(as_bool(eval("false -> false")));
    }

    #[test]
    fn list_concatenation_and_attribute_update() {
        let list = eval("[1] ++ [2 3]");
        match list {
            NixValue::List(items) => assert_eq!(items.len(), 3),
            other => panic!("expected list, got {other:?}"),
        }
        let updated = eval("{ a = 1; } // { b = 2; }");
        assert_eq!(as_int(attr(&updated, "a")), 1);
        assert_eq!(as_int(attr(&updated, "b")), 2);
    }

    #[test]
    fn arithmetic_precedence_and_integer_operations() {
        assert_eq!(as_int(eval("1 + 2 * 3")), 7);
        assert_eq!(as_int(eval("10 - 3 - 2")), 5);
        assert_eq!(as_int(eval("7 / 2")), 3);
    }

    #[test]
    fn division_by_zero_is_a_stable_error() {
        let err = eval_err("1 / 0");
        assert!(matches!(err, NixCfgError::SchemaInvariant { code: "E_DIV_ZERO", .. }));
    }

    #[test]
    fn builtins_elem_uses_deep_equality() {
        assert!(as_bool(eval("builtins.elem 2 [1 2 3]")));
        assert!(!as_bool(eval(r#"builtins.elem "x" [ "a" "b" ]"#)));
        assert!(as_bool(eval("builtins.elem { a = 1; } [ { a = 1; } ]")));
    }

    #[test]
    fn to_string_matches_nix_scalar_coercions() {
        assert_eq!(as_str(eval("toString true")), "1");
        assert_eq!(as_str(eval("toString false")), "");
        assert_eq!(as_str(eval("toString null")), "");
        assert_eq!(as_str(eval("toString 42")), "42");
    }

    #[test]
    fn lib_optional_and_optionals() {
        let optional = eval("lib.optional true 1");
        match optional {
            NixValue::List(items) => assert_eq!(items.len(), 1),
            other => panic!("expected list, got {other:?}"),
        }
        let optionals = eval("lib.optionals false [ 1 2 ]");
        match optionals {
            NixValue::List(items) => assert!(items.is_empty()),
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn mk_if_builds_a_conditional_combinator() {
        match eval("lib.mkIf true { a = 1; }") {
            NixValue::Combinator(Combinator::If { cond, .. }) => {
                assert!(as_bool(*cond));
            }
            other => panic!("expected if combinator, got {other:?}"),
        }
    }

    #[test]
    fn mk_merge_builds_a_merge_combinator() {
        match eval("lib.mkMerge [ { a = 1; } { b = 2; } ]") {
            NixValue::Combinator(Combinator::Merge { items, .. }) => assert_eq!(items.len(), 2),
            other => panic!("expected merge combinator, got {other:?}"),
        }
    }

    #[test]
    fn priority_combinators_carry_the_documented_values() {
        match eval("lib.mkDefault 1") {
            NixValue::Combinator(Combinator::Override { priority, .. }) => {
                assert_eq!(priority, Priority::DEFAULT);
                assert_eq!(priority.0, 1000);
            }
            other => panic!("expected override, got {other:?}"),
        }
        match eval("lib.mkForce 1") {
            NixValue::Combinator(Combinator::Override { priority, .. }) => {
                assert_eq!(priority, Priority::FORCE);
                assert_eq!(priority.0, 50);
            }
            other => panic!("expected override, got {other:?}"),
        }
        match eval("lib.mkOverride 75 1") {
            NixValue::Combinator(Combinator::Override { priority, .. }) => {
                assert_eq!(priority.0, 75);
            }
            other => panic!("expected override, got {other:?}"),
        }
    }

    #[test]
    fn literal_type_sets_are_recognized_as_combinators() {
        match eval(r#"{ _type = "if"; condition = true; content = { a = 1; }; }"#) {
            NixValue::Combinator(Combinator::If { cond, .. }) => assert!(as_bool(*cond)),
            other => panic!("expected if combinator, got {other:?}"),
        }
        match eval(r#"{ _type = "merge"; contents = [ { a = 1; } ]; }"#) {
            NixValue::Combinator(Combinator::Merge { items, .. }) => assert_eq!(items.len(), 1),
            other => panic!("expected merge combinator, got {other:?}"),
        }
        match eval(r#"{ _type = "override"; priority = 50; content = 1; }"#) {
            NixValue::Combinator(Combinator::Override { priority, .. }) => {
                assert_eq!(priority, Priority::FORCE);
            }
            other => panic!("expected override combinator, got {other:?}"),
        }
    }

    #[test]
    fn unsupported_builtins_are_spanned_errors() {
        let err = eval_err("builtins.notInTheSubset");
        match err {
            NixCfgError::Eval { span, message } => {
                assert_eq!(span.file, "<expr>");
                assert!(message.contains("builtins"));
            }
            other => panic!("expected eval error, got {other:?}"),
        }
    }

    #[test]
    fn impure_builtins_are_rejected_with_the_builtin_name() {
        let err = eval_err("builtins.fetchurl \"https://example.invalid\"");
        match err {
            NixCfgError::ImpureBuiltinUnsupported { span, name } => {
                assert_eq!(span.file, "<expr>");
                assert_eq!(name, "builtins.fetchurl");
            }
            other => panic!("expected impure builtin error, got {other:?}"),
        }
    }

    #[test]
    fn recursion_depth_limit_terminates_deep_expressions() {
        let source =
            format!("{}1{}", "(".repeat(MAX_EVAL_DEPTH + 8), ")".repeat(MAX_EVAL_DEPTH + 8));
        let err = eval_err(&source);
        assert!(matches!(err, NixCfgError::EvalLimitExceeded { .. }));
    }

    #[test]
    fn evaluation_budget_step_limit_is_enforced() {
        let mut budget = EvalBudget::new(128, 2);
        let span = SourceSpan::synthetic("<test>");
        assert!(budget.tick(0, &span).is_ok());
        assert!(budget.tick(0, &span).is_ok());
        let err = budget.tick(0, &span).unwrap_err();
        assert!(matches!(err, NixCfgError::EvalLimitExceeded { .. }));
    }

    #[test]
    fn rec_attrsets_support_forward_references() {
        let value = eval("rec { a = b + 1; b = 1; }");
        assert_eq!(as_int(attr(&value, "a")), 2);
        assert_eq!(as_int(attr(&value, "b")), 1);
    }

    #[test]
    fn rec_attrsets_that_cycle_are_rejected() {
        let err = eval_err("rec { a = a + 1; }");
        assert!(matches!(err, NixCfgError::InfiniteRecursion { .. }));
    }

    #[test]
    fn inherit_and_inherit_from_work() {
        let value = eval("let x = 1; in { inherit x; }");
        assert_eq!(as_int(attr(&value, "x")), 1);
        let value = eval("let s = { a = 2; }; in { inherit (s) a; }");
        assert_eq!(as_int(attr(&value, "a")), 2);
    }

    #[test]
    fn with_pushes_a_namespace_scope() {
        assert_eq!(as_int(eval("with { a = 3; }; a + 1")), 4);
    }

    #[test]
    fn assert_failures_use_the_documented_code() {
        let err = eval_err("assert false; 1");
        assert!(matches!(err, NixCfgError::SchemaInvariant { code: "E_NIX_ASSERT_FAILED", .. }));
    }

    #[test]
    fn dynamic_attribute_names_evaluate() {
        let value = eval(r#"{ ${"a"} = 1; }"#);
        assert_eq!(as_int(attr(&value, "a")), 1);
    }

    #[test]
    fn multiline_strings_are_normalized() {
        let value = eval("''\n  hello\n  world\n''");
        assert_eq!(as_str(value), "hello\nworld\n");
    }

    #[test]
    fn paths_are_resolved_lexically_and_never_fetched() {
        match eval("./hardware.nix") {
            NixValue::Path(path) => assert_eq!(path, "hardware.nix"),
            other => panic!("expected path, got {other:?}"),
        }
        let err = eval_err("./${x}.nix");
        assert!(matches!(err, NixCfgError::Eval { .. }));
    }

    #[test]
    fn nested_lambdas_are_rejected_loudly() {
        let err = eval_err("(x: x) 1");
        assert!(matches!(err, NixCfgError::Eval { .. }));
    }

    #[test]
    fn attribute_sets_are_lazy_until_selected() {
        assert_eq!(as_int(eval("({ a = 1; b = config.missing; }).a")), 1);
    }
}
