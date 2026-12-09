//! `rnix` parsing and byte-offset to line/column mapping.

#![forbid(unsafe_code)]

use std::rc::Rc;

use rnix::SyntaxKind;

use crate::error::{NixCfgError, SourceSpan};
use crate::value::{ParsedFile, SharedSource};

/// Parses a `.nix` source buffer and rejects every `rnix` parse error.
pub fn parse_nix_source(
    logical_path: &str,
    text: impl Into<String>,
) -> Result<SharedSource, NixCfgError> {
    let text = text.into();
    let line_starts = compute_line_starts(&text);
    let parse = rnix::Root::parse(&text);
    let errors = parse.errors();

    if let Some(first_err) = errors.first() {
        let span = first_error_span(logical_path, &text, &line_starts, &parse);
        return Err(NixCfgError::Parse { span, message: first_err.to_string() });
    }

    let root = parse.tree();
    if root.expr().is_none() {
        return Err(NixCfgError::Parse {
            span: SourceSpan::synthetic(logical_path),
            message: "empty Nix document".to_owned(),
        });
    }

    let digest = blake3::hash(text.as_bytes()).to_hex().to_string();
    Ok(Rc::new(ParsedFile {
        path: logical_path.to_owned(),
        text,
        line_starts,
        root,
        blake3_hex: digest,
    }))
}

/// Maps a byte offset in `file` to a 1-based line and Unicode-scalar column.
pub fn span_of_offset(file: &ParsedFile, offset: rnix::TextSize) -> SourceSpan {
    let byte_idx = usize::from(offset).min(file.text.len());
    let line_idx = match file.line_starts.binary_search(&byte_idx) {
        Ok(exact) => exact,
        Err(insert_at) => insert_at.saturating_sub(1),
    };
    let line_start = file.line_starts[line_idx];
    let col = file.text[line_start..byte_idx].chars().count() + 1;
    SourceSpan { file: file.path.clone(), line: line_idx + 1, col }
}

/// Maps a byte offset in a free-standing source string (used before a
/// `ParsedFile` exists, e.g. in the patcher).
pub fn span_of_offset_in_text(
    logical_path: &str,
    text: &str,
    line_starts: &[usize],
    byte_idx: usize,
) -> SourceSpan {
    let byte_idx = byte_idx.min(text.len());
    let line_idx = match line_starts.binary_search(&byte_idx) {
        Ok(exact) => exact,
        Err(insert_at) => insert_at.saturating_sub(1),
    };
    let line_start = line_starts[line_idx];
    let col = text[line_start..byte_idx].chars().count() + 1;
    SourceSpan { file: logical_path.to_owned(), line: line_idx + 1, col }
}

pub fn compute_line_starts(s: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, b) in s.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

fn first_error_span(
    logical_path: &str,
    text: &str,
    line_starts: &[usize],
    parse: &rnix::Parse<rnix::Root>,
) -> SourceSpan {
    use rnix::NodeOrToken;
    for element in parse.syntax().descendants_with_tokens() {
        let offset = match element {
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::NODE_ERROR => {
                usize::from(node.text_range().start())
            }
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::TOKEN_ERROR => {
                usize::from(token.text_range().start())
            }
            _ => continue,
        };
        return span_of_offset_in_text(logical_path, text, line_starts, offset);
    }
    SourceSpan::synthetic(logical_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_source_parses_and_keeps_cst() {
        let file = parse_nix_source("/cfg/r9/configuration.nix", "{ a = 1; }\n").unwrap();
        assert_eq!(file.path, "/cfg/r9/configuration.nix");
        assert!(file.root.expr().is_some());
        assert_eq!(file.blake3_hex.len(), 64);
    }

    #[test]
    fn invalid_source_is_rejected_at_the_error_node() {
        let err = parse_nix_source("/cfg/bad.nix", "{\n  a = ;\n}\n").unwrap_err();
        match err {
            NixCfgError::Parse { span, .. } => {
                assert_eq!(span.file, "/cfg/bad.nix");
                assert_eq!(span.line, 2);
                assert_eq!(span.col, 7);
            }
            other => panic!("expected parse error, got {other:?}"),
        }
    }

    #[test]
    fn multiline_spans_count_lines_and_unicode_columns() {
        let text = "let\n  a = \"é\";\n  b = 2;\nin b\n";
        let file = parse_nix_source("/cfg/unicode.nix", text).unwrap();
        let start = text.rfind(';').unwrap() + 1;
        let span = span_of_offset(&file, rnix::TextSize::try_from(start).unwrap());
        assert_eq!(span.line, 3);
        assert_eq!(span.col, 9);
    }

    #[test]
    fn offset_mapping_at_end_of_file_is_safe() {
        let text = "{\n  a = 1;\n}\n";
        let file = parse_nix_source("/cfg/eof.nix", text).unwrap();
        let span = span_of_offset(&file, rnix::TextSize::of(text));
        assert_eq!(span.line, 4);
        assert_eq!(span.col, 1);
    }

    #[test]
    fn empty_document_is_a_parse_error() {
        let err = parse_nix_source("/cfg/empty.nix", "   \n# only a comment\n").unwrap_err();
        assert!(matches!(err, NixCfgError::Parse { span: SourceSpan { line: 1, col: 1, .. }, .. }));
    }

    #[test]
    fn content_digest_is_stable_across_parses() {
        let a = parse_nix_source("/a.nix", "{ x = 1; }").unwrap();
        let b = parse_nix_source("/b.nix", "{ x = 1; }").unwrap();
        assert_eq!(a.blake3_hex, b.blake3_hex);
        let c = parse_nix_source("/c.nix", "{ x = 2; }").unwrap();
        assert_ne!(a.blake3_hex, c.blake3_hex);
    }

    #[test]
    fn first_line_error_has_column_after_prefix() {
        let err = parse_nix_source("/cfg/one.nix", "{ = 1; }").unwrap_err();
        match err {
            NixCfgError::Parse { span, .. } => {
                assert_eq!(span.line, 1);
                assert!(span.col >= 2);
            }
            other => panic!("expected parse error, got {other:?}"),
        }
    }
}
