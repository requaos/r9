//! Values, priorities, combinators, and parsed-source handles.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::error::{NixCfgError, SourceSpan};

/// A dotted attribute path such as `["services", "venti", "enable"]`.
pub type AttrPath = Vec<String>;

/// Standard NixOS `lib.modules` priority levels (lower integer = higher
/// precedence).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Priority(pub i32);

impl Priority {
    /// `lib.mkForce`
    pub const FORCE: Self = Self(50);
    /// A normal assignment `foo = bar;`
    pub const NORMAL: Self = Self(100);
    /// `lib.mkDefault`
    pub const DEFAULT: Self = Self(1000);

    pub const fn new(value: i32) -> Self {
        Self(value)
    }
}

impl std::fmt::Display for Priority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// First-class module combinators produced by `lib.mkIf`, `lib.mkMerge`,
/// `lib.mkOverride`, `lib.mkDefault`, and `lib.mkForce`.
#[derive(Clone, Debug)]
pub enum Combinator {
    If { cond: Box<NixValue>, body: Box<NixValue>, span: SourceSpan },
    Merge { items: Vec<NixValue>, span: SourceSpan },
    Override { priority: Priority, body: Box<NixValue>, span: SourceSpan },
}

/// A callable builtin or lib function.  The bounded subset has no
/// user-defined lambdas as values; module functions are handled at the root.
#[derive(Clone)]
pub enum NixCallable {
    Builtin {
        name: &'static str,
        func: fn(NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
    },
    /// Partial application for two-argument builtins (`lib.mkIf cond`,
    /// `lib.mkOverride prio`, `builtins.elem x`).
    CurriedBuiltin {
        name: &'static str,
        first_arg: Box<NixValue>,
        func: fn(NixValue, NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
    },
}

/// A deferred attribute value.  Module bodies are built as trees of thunks so
/// that collecting `config.services.gpu.enable` never forces an unrelated
/// sibling such as `services.venti.arenas` (and never turns a legitimate
/// lazy cross-reference into a false cycle).
pub struct Thunk {
    pub label: String,
    pub state: RefCell<ThunkState>,
}

pub enum ThunkState {
    Pending(ThunkExpr),
    Evaluating,
    Done(NixValue),
    Failed(NixCfgError),
}

/// The immutable expression context a pending thunk needs in order to be
/// forced.  It is deliberately acyclic: plain attribute sets capture their
/// outer environment, and `let`/`rec` bindings are resolved in dependency
/// order before the body's thunks are built.
pub struct ThunkExpr {
    pub file: SharedSource,
    pub node: rnix::SyntaxNode,
    pub env: crate::eval::Env,
}

pub type ThunkRef = Rc<Thunk>;

impl Thunk {
    pub fn new_expr(
        file: SharedSource,
        node: rnix::SyntaxNode,
        env: crate::eval::Env,
        label: impl Into<String>,
    ) -> ThunkRef {
        Rc::new(Self {
            label: label.into(),
            state: RefCell::new(ThunkState::Pending(ThunkExpr { file, node, env })),
        })
    }

    pub fn new_value(value: NixValue, label: impl Into<String>) -> ThunkRef {
        Rc::new(Self { label: label.into(), state: RefCell::new(ThunkState::Done(value)) })
    }
}

impl std::fmt::Debug for Thunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<thunk {}>", self.label)
    }
}

#[derive(Clone)]
pub enum NixValue {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Path(String),
    List(Vec<NixValue>),
    Attrs(BTreeMap<String, AnnotatedValue>),
    Combinator(Combinator),
    Callable(NixCallable),
    /// A lazy handle into the module system's merged `config` fixpoint at
    /// `prefix`.
    ConfigView {
        prefix: AttrPath,
    },
    /// A deferred expression value (see [`Thunk`]).
    Thunk(ThunkRef),
}

#[derive(Clone, Debug)]
pub struct AnnotatedValue {
    pub value: NixValue,
    pub span: SourceSpan,
}

impl std::fmt::Debug for NixValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Null => write!(f, "null"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Int(i) => write!(f, "{i}"),
            Self::Str(s) => write!(f, "{s:?}"),
            Self::Path(p) => write!(f, "path({p})"),
            Self::List(xs) => f.debug_list().entries(xs).finish(),
            Self::Attrs(m) => f.debug_map().entries(m.iter().map(|(k, v)| (k, &v.value))).finish(),
            Self::Combinator(c) => write!(f, "combinator({c:?})"),
            Self::Callable(_) => write!(f, "<function>"),
            Self::ConfigView { prefix } => write!(f, "<config.{}>", prefix.join(".")),
            Self::Thunk(t) => write!(f, "<thunk {}>", t.label),
        }
    }
}

impl NixValue {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Str(_) => "string",
            Self::Path(_) => "path",
            Self::List(_) => "list",
            Self::Attrs(_) => "attrset",
            Self::Combinator(_) => "module-combinator",
            Self::Callable(_) => "function",
            Self::ConfigView { .. } => "config-attrset",
            Self::Thunk(_) => "thunk",
        }
    }

    pub fn is_scalar(&self) -> bool {
        matches!(self, Self::Null | Self::Bool(_) | Self::Int(_) | Self::Str(_) | Self::Path(_))
    }

    pub fn deep_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Path(a), Self::Path(b)) => a == b,
            (Self::List(a), Self::List(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.deep_eq(y))
            }
            (Self::Attrs(a), Self::Attrs(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, va)| b.get(k).is_some_and(|vb| va.value.deep_eq(&vb.value)))
            }
            (Self::Thunk(a), Self::Thunk(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

pub type SharedSource = Rc<ParsedFile>;

/// A source file plus its line index and content digest.  The `rnix` CST is
/// retained for the lossless patcher and for diagnostics.
pub struct ParsedFile {
    pub path: String,
    pub text: String,
    pub line_starts: Vec<usize>,
    pub root: rnix::Root,
    pub blake3_hex: String,
}

impl std::fmt::Debug for ParsedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedFile")
            .field("path", &self.path)
            .field("blake3_hex", &self.blake3_hex)
            .finish_non_exhaustive()
    }
}

impl ParsedFile {
    pub fn text_range_start(&self, node: &rnix::SyntaxNode) -> usize {
        usize::from(node.text_range().start()).min(self.text.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> SourceSpan {
        SourceSpan::synthetic("<test>")
    }

    fn attrs(pairs: &[(&str, NixValue)]) -> NixValue {
        let mut map = BTreeMap::new();
        for (k, v) in pairs {
            map.insert((*k).to_owned(), AnnotatedValue { value: v.clone(), span: span() });
        }
        NixValue::Attrs(map)
    }

    #[test]
    fn primitive_type_names_are_stable() {
        assert_eq!(NixValue::Null.type_name(), "null");
        assert_eq!(NixValue::Bool(true).type_name(), "bool");
        assert_eq!(NixValue::Int(1).type_name(), "int");
        assert_eq!(NixValue::Str("x".into()).type_name(), "string");
        assert_eq!(NixValue::Path("/x".into()).type_name(), "path");
        assert_eq!(NixValue::List(vec![]).type_name(), "list");
        assert_eq!(attrs(&[]).type_name(), "attrset");
    }

    #[test]
    fn deep_equality_reaches_nested_collections() {
        let a = attrs(&[
            ("list", NixValue::List(vec![NixValue::Int(1), NixValue::Str("two".into())])),
            ("nested", attrs(&[("flag", NixValue::Bool(false))])),
        ]);
        let b = attrs(&[
            ("nested", attrs(&[("flag", NixValue::Bool(false))])),
            ("list", NixValue::List(vec![NixValue::Int(1), NixValue::Str("two".into())])),
        ]);
        assert!(a.deep_eq(&b));

        let c = attrs(&[("list", NixValue::List(vec![NixValue::Int(1)]))]);
        assert!(!a.deep_eq(&c));
    }

    #[test]
    fn deep_equality_rejects_cross_type_equality() {
        assert!(!NixValue::Int(1).deep_eq(&NixValue::Str("1".into())));
        assert!(!NixValue::Null.deep_eq(&NixValue::Bool(false)));
        assert!(!NixValue::List(vec![]).deep_eq(&attrs(&[])));
    }

    #[test]
    fn priority_constants_order_force_before_normal_before_default() {
        assert!(Priority::FORCE < Priority::NORMAL);
        assert!(Priority::NORMAL < Priority::DEFAULT);
        assert_eq!(Priority::FORCE.0, 50);
        assert_eq!(Priority::NORMAL.0, 100);
        assert_eq!(Priority::DEFAULT.0, 1000);
    }

    #[test]
    fn scalar_predicate_does_not_include_collections() {
        assert!(NixValue::Null.is_scalar());
        assert!(NixValue::Path("/x".into()).is_scalar());
        assert!(!NixValue::List(vec![]).is_scalar());
        assert!(!attrs(&[]).is_scalar());
    }
}
