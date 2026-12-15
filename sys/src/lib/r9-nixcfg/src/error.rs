//! Span-annotated diagnostics for the bounded `r9-nixcfg` evaluator.

#![forbid(unsafe_code)]

use std::fmt;

/// A 1-based source location.  `col` counts Unicode scalar values, matching
/// the way a terminal editor displays the source.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceSpan {
    pub file: String,
    pub line: usize,
    pub col: usize,
}

impl SourceSpan {
    pub fn new(file: impl Into<String>, line: usize, col: usize) -> Self {
        Self { file: file.into(), line, col }
    }

    pub fn synthetic(file: impl Into<String>) -> Self {
        Self { file: file.into(), line: 1, col: 1 }
    }
}

impl fmt::Display for SourceSpan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.col)
    }
}

/// Every failure the bounded evaluator, validator, or CST patcher can report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NixCfgError {
    Io {
        path: String,
        reason: String,
    },
    Parse {
        span: SourceSpan,
        message: String,
    },
    ImportCycle {
        chain: Vec<String>,
    },
    InfiniteRecursion {
        attr_chain: Vec<String>,
        span: SourceSpan,
    },
    EvalLimitExceeded {
        span: SourceSpan,
        limit_kind: &'static str,
    },
    ImpureBuiltinUnsupported {
        span: SourceSpan,
        name: String,
    },
    TypeMismatch {
        attr_path: String,
        expected: &'static str,
        found: String,
        span: Option<SourceSpan>,
    },
    PriorityConflict {
        attr_path: String,
        priority: i32,
        spans: Vec<SourceSpan>,
    },
    UndefinedVariable {
        span: SourceSpan,
        name: String,
    },
    SchemaInvariant {
        code: &'static str,
        message: String,
    },
    /// A definition for an undeclared option (structural, never coded).
    UnknownOption {
        attr_path: String,
        span: Option<SourceSpan>,
    },
    /// A bounded-subset evaluation failure that is not one of the more
    /// specific variants (unsupported syntax, arithmetic overflow, a failed
    /// `assert`, an unsupported lib function, ...).
    Eval {
        span: SourceSpan,
        message: String,
    },
    /// The lossless CST patcher could not find an unambiguous structural
    /// target, or the requested edit would leave invalid Nix behind.
    Patch {
        message: String,
        span: Option<SourceSpan>,
    },
}

impl NixCfgError {
    /// The stable `E_*` code for schema-invariant failures, if any.  The
    /// differential parity runner uses this to compare Rust and Nix
    /// rejection codes.
    pub fn schema_code(&self) -> Option<&'static str> {
        match self {
            Self::SchemaInvariant { code, .. } => Some(code),
            _ => None,
        }
    }
}

impl fmt::Display for NixCfgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, reason } => write!(f, "io error reading '{path}': {reason}"),
            Self::Parse { span, message } => write!(f, "{span}: syntax error: {message}"),
            Self::ImportCycle { chain } => {
                write!(f, "cyclic module import detected: {}", chain.join(" -> "))
            }
            Self::InfiniteRecursion { attr_chain, span } => write!(
                f,
                "{span}: infinite module recursion evaluating config.{}",
                attr_chain.join(".")
            ),
            Self::EvalLimitExceeded { span, limit_kind } => {
                write!(f, "{span}: evaluation budget exceeded ({limit_kind})")
            }
            Self::ImpureBuiltinUnsupported { span, name } => {
                write!(f, "{span}: impure builtin '{name}' is forbidden in r9 node configs")
            }
            Self::TypeMismatch { attr_path, expected, found, span } => match span {
                Some(s) => {
                    write!(f, "{s}: option '{attr_path}' expected {expected}, found {found}")
                }
                None => write!(f, "option '{attr_path}' expected {expected}, found {found}"),
            },
            Self::PriorityConflict { attr_path, priority, spans } => {
                let locs: Vec<String> = spans.iter().map(ToString::to_string).collect();
                write!(
                    f,
                    "conflicting definitions for '{attr_path}' at equal priority {priority} ({})",
                    locs.join(" vs ")
                )
            }
            Self::UndefinedVariable { span, name } => {
                write!(f, "{span}: undefined identifier '{name}'")
            }
            Self::SchemaInvariant { code, message } => {
                write!(f, "[{code}] schema validation failed: {message}")
            }
            Self::UnknownOption { attr_path, span } => match span {
                Some(s) => write!(f, "{s}: the option '{attr_path}' does not exist"),
                None => write!(f, "the option '{attr_path}' does not exist"),
            },
            Self::Eval { span, message } => write!(f, "{span}: evaluation error: {message}"),
            Self::Patch { message, span } => match span {
                Some(s) => write!(f, "{s}: patch error: {message}"),
                None => write!(f, "patch error: {message}"),
            },
        }
    }
}

impl std::error::Error for NixCfgError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_display_is_file_line_column() {
        let span = SourceSpan::new("/cfg/r9/configuration.nix", 7, 12);
        assert_eq!(span.to_string(), "/cfg/r9/configuration.nix:7:12");
    }

    #[test]
    fn schema_code_exposes_only_invariant_codes() {
        let err = NixCfgError::SchemaInvariant {
            code: "E_DMZ_PRIVILEGE_LEAK",
            message: "leak".to_owned(),
        };
        assert_eq!(err.schema_code(), Some("E_DMZ_PRIVILEGE_LEAK"));
        assert!(err.to_string().contains("[E_DMZ_PRIVILEGE_LEAK]"));
        assert_eq!(NixCfgError::ImportCycle { chain: vec![] }.schema_code(), None);
    }
}
