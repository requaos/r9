//! Lossless `rnix`/`rowan` CST surgery for `/cfg/r9/rbac.nix`.
//!
//! Every mutation locates an exact `TextRange` and splices bytes: comments,
//! blank lines, indentation and unrelated bindings are untouched.  The
//! result is re-parsed before it is returned, so a malformed splice can
//! never reach disk.

#![forbid(unsafe_code)]

use std::fmt;

use rnix::ast::{self, HasEntry};
use rnix::{Root, SyntaxKind, SyntaxNode};
use rowan::TextSize;
use rowan::ast::AstNode;

/// A CST edit refusal.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CstEditError {
    ParseError(String),
    RootAttrsetNotFound,
    UnexpectedExprKind { path: String, found: String },
    PostSpliceValidationFailed(String),
}

impl fmt::Display for CstEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ParseError(e) => write!(f, "rbac.nix syntax error: {e}"),
            Self::RootAttrsetNotFound => {
                write!(f, "rbac.nix root must be an attrset or lambda returning an attrset")
            }
            Self::UnexpectedExprKind { path, found } => {
                write!(f, "expected list or attrset at `{path}`, found `{found}`")
            }
            Self::PostSpliceValidationFailed(e) => {
                write!(f, "internal CST splice validation failed (aborted write): {e}")
            }
        }
    }
}

impl std::error::Error for CstEditError {}

/// Whether a list edit adds unique members or removes members.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ListEdit {
    AddUnique,
    Remove,
}

/// Every high-level administrative mutation (`member-add`, `role-grant`,
/// `user-deny`, `provider-disable`, ...).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RbacMutation {
    RoleMembership {
        role: String,
        principal: String,
        op: ListEdit,
    },
    RoleAclPerms {
        role: String,
        scope: String,
        field: RoleAclField,
        perms: Vec<String>,
        op: ListEdit,
    },
    RoleParentInclude {
        role: String,
        parent_role: String,
        op: ListEdit,
    },
    UserDirectAcl {
        principal: String,
        scope: String,
        is_deny: bool,
        perms: Vec<String>,
        op: ListEdit,
    },
    UserRoleOverride {
        principal: String,
        role: String,
        is_drop_list: bool,
        op: ListEdit,
    },
    RoadsProviderToggle {
        roads_domain: String,
        enabled: bool,
    },
    QuotaProfileSet {
        name: String,
        sustained_bps: String,
        burst_bytes: String,
        max_iops: u32,
        max_fids: u16,
        qos_class: String,
        elastic: bool,
        hard_reject: bool,
        deny_bulk_on_congestion: bool,
    },
    ScopeQuota {
        scope: String,
        role: Option<String>,
        quota: String,
    },
    ProviderCeilingQuota {
        provider: String,
        quota: String,
    },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RoleAclField {
    Grant,
    Narrow,
    GuardrailDeny,
}

impl RoleAclField {
    pub const fn attr_name(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Narrow => "narrow",
            Self::GuardrailDeny => "guardrailDeny",
        }
    }
}

/// Applies a batch of mutations sequentially, preserving comments and
/// formatting and validating after each splice.
pub fn apply_mutations_lossless(
    nix_src: &str,
    mutations: &[RbacMutation],
) -> Result<String, CstEditError> {
    let _ = parse_checked(nix_src)?;
    let mut current = nix_src.to_owned();
    for mutation in mutations {
        current = apply_single_mutation(&current, mutation)?;
        let _ = parse_checked(&current)
            .map_err(|e| CstEditError::PostSpliceValidationFailed(e.to_string()))?;
    }
    Ok(current)
}

fn apply_single_mutation(src: &str, mutation: &RbacMutation) -> Result<String, CstEditError> {
    match mutation {
        RbacMutation::RoleMembership { role, principal, op } => mutate_string_list_at_path(
            src,
            &["mesh", "rbac", "memberships", role.as_str()],
            std::slice::from_ref(principal),
            *op,
        ),
        RbacMutation::RoleAclPerms { role, scope, field, perms, op } => mutate_string_list_at_path(
            src,
            &["mesh", "rbac", "roles", role.as_str(), "acls", scope.as_str(), field.attr_name()],
            perms,
            *op,
        ),
        RbacMutation::RoleParentInclude { role, parent_role, op } => mutate_string_list_at_path(
            src,
            &["mesh", "rbac", "roles", role.as_str(), "includes"],
            std::slice::from_ref(parent_role),
            *op,
        ),
        RbacMutation::UserDirectAcl { principal, scope, is_deny, perms, op } => {
            let leaf = if *is_deny { "deny" } else { "allow" };
            mutate_string_list_at_path(
                src,
                &[
                    "mesh",
                    "rbac",
                    "principalOverrides",
                    principal.as_str(),
                    "acls",
                    scope.as_str(),
                    leaf,
                ],
                perms,
                *op,
            )
        }
        RbacMutation::UserRoleOverride { principal, role, is_drop_list, op } => {
            let leaf = if *is_drop_list { "dropRoles" } else { "addRoles" };
            mutate_string_list_at_path(
                src,
                &["mesh", "rbac", "principalOverrides", principal.as_str(), leaf],
                std::slice::from_ref(role),
                *op,
            )
        }
        RbacMutation::RoadsProviderToggle { roads_domain, enabled } => mutate_bool_at_path(
            src,
            &["mesh", "rbac", "roadsProviders", roads_domain.as_str(), "enabled"],
            *enabled,
        ),
        RbacMutation::QuotaProfileSet {
            name,
            sustained_bps,
            burst_bytes,
            max_iops,
            max_fids,
            qos_class,
            elastic,
            hard_reject,
            deny_bulk_on_congestion,
        } => {
            let mut fields = format!(
                "sustainedBps = \"{}\"; burstBytes = \"{}\"; maxIops = {}; maxFids = {}; qosClass = \"{}\";",
                escape_nix_str(sustained_bps),
                escape_nix_str(burst_bytes),
                max_iops,
                max_fids,
                escape_nix_str(qos_class),
            );
            if *elastic {
                fields.push_str(" elastic = true;");
            }
            if *hard_reject {
                fields.push_str(" hardReject = true;");
            }
            if *deny_bulk_on_congestion {
                fields.push_str(" denyBulkOnCongestion = true;");
            }
            mutate_expr_at_path(
                src,
                &["mesh", "rbac", "quotaProfiles", name.as_str()],
                &format!("{{ {fields} }}"),
            )
        }
        RbacMutation::ScopeQuota { scope, role, quota } => match role {
            Some(role) => mutate_string_at_path(
                src,
                &["mesh", "rbac", "scopes", scope.as_str(), "roleQuotas", role.as_str()],
                quota,
            ),
            None => mutate_string_at_path(
                src,
                &["mesh", "rbac", "scopes", scope.as_str(), "guardrailQuota"],
                quota,
            ),
        },
        RbacMutation::ProviderCeilingQuota { provider, quota } => mutate_string_at_path(
            src,
            &["mesh", "rbac", "federation", "providers", provider.as_str(), "ceilingQuota"],
            quota,
        ),
    }
}

pub(crate) fn parse_checked(src: &str) -> Result<Root, CstEditError> {
    let parse = Root::parse(src);
    if !parse.errors().is_empty() {
        let joined = parse.errors().iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
        return Err(CstEditError::ParseError(joined));
    }
    Ok(parse.tree())
}

/// Extracts the top-level attrset from `{ ... }` or `{ config, lib, ... }: { ... }`.
pub(crate) fn root_attrset(root: &Root) -> Result<ast::AttrSet, CstEditError> {
    let mut expr = root.expr().ok_or(CstEditError::RootAttrsetNotFound)?;
    while let ast::Expr::Lambda(lambda) = expr {
        expr = lambda.body().ok_or(CstEditError::RootAttrsetNotFound)?;
    }
    match expr {
        ast::Expr::AttrSet(set) => Ok(set),
        _ => Err(CstEditError::RootAttrsetNotFound),
    }
}

/// Decodes one attribute segment (`ident` or `"quoted.string"`).
pub(crate) fn attr_segment_text(attr: &ast::Attr) -> Option<String> {
    match attr {
        ast::Attr::Ident(ident) => ident.ident_token().map(|t| t.text().to_owned()),
        ast::Attr::Str(string) => decode_simple_nix_str(string),
        ast::Attr::Dynamic(_) => None,
    }
}

pub(crate) fn decode_simple_nix_str(string: &ast::Str) -> Option<String> {
    let mut out = String::new();
    for part in string.normalized_parts() {
        match part {
            ast::InterpolPart::Literal(literal) => out.push_str(&literal),
            ast::InterpolPart::Interpolation(_) => return None,
        }
    }
    Some(out)
}

fn format_nix_attr_key(segment: &str) -> String {
    let is_bare = !segment.is_empty()
        && segment.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_alphabetic()
                || b == b'_'
                || (i > 0 && (b.is_ascii_digit() || b == b'-' || b == b'\''))
        })
        && !matches!(
            segment,
            "if" | "then" | "else" | "let" | "in" | "rec" | "inherit" | "or" | "with" | "assert"
        );
    if is_bare { segment.to_owned() } else { format!("\"{}\"", escape_nix_str(segment)) }
}

fn escape_nix_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

enum LookupOutcome {
    Found(ast::Expr),
    PartialAttrSet { set: ast::AttrSet, matched_depth: usize },
}

/// Walks `path` through nested attrsets and dotted attrpaths.
fn locate_path(set: ast::AttrSet, path: &[&str]) -> Result<LookupOutcome, CstEditError> {
    let mut current_set = set;
    let mut index = 0usize;

    'outer: while index < path.len() {
        for entry in current_set.attrpath_values() {
            let Some(attrpath) = entry.attrpath() else {
                continue;
            };
            let segments: Option<Vec<String>> =
                attrpath.attrs().map(|attr| attr_segment_text(&attr)).collect();
            let Some(segments) = segments else {
                continue;
            };
            if segments.is_empty() || segments.len() > path.len() - index {
                continue;
            }
            if segments.iter().zip(&path[index..]).all(|(a, b)| a == b) {
                let Some(value) = entry.value() else {
                    break;
                };
                index += segments.len();
                if index == path.len() {
                    return Ok(LookupOutcome::Found(value));
                }
                match value {
                    ast::Expr::AttrSet(next_set) => {
                        current_set = next_set;
                        continue 'outer;
                    }
                    other => {
                        return Err(CstEditError::UnexpectedExprKind {
                            path: path[..index].join("."),
                            found: format!("{:?}", other.syntax().kind()),
                        });
                    }
                }
            }
        }
        return Ok(LookupOutcome::PartialAttrSet { set: current_set, matched_depth: index });
    }

    Ok(LookupOutcome::Found(ast::Expr::AttrSet(current_set)))
}

fn line_indent_at(src: &str, offset: usize) -> String {
    let prefix = &src[..offset.min(src.len())];
    let line_start = prefix.rfind('\n').map(|p| p + 1).unwrap_or(0);
    src[line_start..offset.min(src.len())].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

fn mutate_string_list_at_path(
    src: &str,
    path: &[&str],
    items: &[String],
    op: ListEdit,
) -> Result<String, CstEditError> {
    let root = parse_checked(src)?;
    let top = root_attrset(&root)?;

    match locate_path(top, path)? {
        LookupOutcome::Found(ast::Expr::List(list_node)) => {
            splice_existing_list(src, &list_node, items, op)
        }
        LookupOutcome::Found(other) => Err(CstEditError::UnexpectedExprKind {
            path: path.join("."),
            found: format!("{:?}", other.syntax().kind()),
        }),
        LookupOutcome::PartialAttrSet { set, matched_depth } => {
            if op == ListEdit::Remove || items.is_empty() {
                return Ok(src.to_owned());
            }
            let mut dedup = Vec::new();
            for item in items {
                if !dedup.contains(item) {
                    dedup.push(item.clone());
                }
            }
            let formatted_items = dedup
                .iter()
                .map(|s| format!("\"{}\"", escape_nix_str(s)))
                .collect::<Vec<_>>()
                .join(" ");
            let list_literal = format!("[ {formatted_items} ]");
            insert_binding_into_attrset(src, &set, &path[matched_depth..], &list_literal)
        }
    }
}

fn mutate_string_at_path(
    src: &str,
    path: &[&str],
    value: &str,
) -> Result<String, CstEditError> {
    let literal = format!("\"{}\"", escape_nix_str(value));
    mutate_expr_at_path(src, path, &literal)
}

fn mutate_expr_at_path(
    src: &str,
    path: &[&str],
    literal: &str,
) -> Result<String, CstEditError> {
    let root = parse_checked(src)?;
    let top = root_attrset(&root)?;
    match locate_path(top, path)? {
        LookupOutcome::Found(expr) => {
            let range = expr.syntax().text_range();
            let start: usize = range.start().into();
            let end: usize = range.end().into();
            let mut out = String::with_capacity(src.len() + literal.len());
            out.push_str(&src[..start]);
            out.push_str(literal);
            out.push_str(&src[end..]);
            Ok(out)
        }
        LookupOutcome::PartialAttrSet { set, matched_depth } => {
            insert_binding_into_attrset(src, &set, &path[matched_depth..], literal)
        }
    }
}

fn mutate_bool_at_path(src: &str, path: &[&str], value: bool) -> Result<String, CstEditError> {
    let root = parse_checked(src)?;
    let top = root_attrset(&root)?;
    let literal = if value { "true" } else { "false" };

    match locate_path(top, path)? {
        LookupOutcome::Found(expr) => {
            let range = expr.syntax().text_range();
            let start: usize = range.start().into();
            let end: usize = range.end().into();
            let mut out = String::with_capacity(src.len() + 8);
            out.push_str(&src[..start]);
            out.push_str(literal);
            out.push_str(&src[end..]);
            Ok(out)
        }
        LookupOutcome::PartialAttrSet { set, matched_depth } => {
            insert_binding_into_attrset(src, &set, &path[matched_depth..], literal)
        }
    }
}

fn insert_binding_into_attrset(
    src: &str,
    set: &ast::AttrSet,
    remaining_path: &[&str],
    rhs_expr: &str,
) -> Result<String, CstEditError> {
    let rbrace_offset: usize = find_closing_token_offset(set.syntax(), SyntaxKind::TOKEN_R_BRACE)
        .unwrap_or_else(|| set.syntax().text_range().end())
        .into();

    let set_indent = line_indent_at(src, set.syntax().text_range().start().into());
    let inner_indent = format!("{set_indent}  ");
    let rendered = render_nested_attr_chain(&inner_indent, remaining_path, rhs_expr);

    let needs_leading_newline = !src[..rbrace_offset].ends_with('\n');
    let mut splice = String::new();
    if needs_leading_newline {
        splice.push('\n');
    }
    splice.push_str(&rendered);
    splice.push('\n');
    splice.push_str(&set_indent);

    let trim_start = src[..rbrace_offset]
        .rfind(|c: char| c != ' ' && c != '\t')
        .map(|i| i + src[i..].chars().next().map_or(0, char::len_utf8))
        .unwrap_or(0);

    let mut out = String::with_capacity(src.len() + splice.len());
    out.push_str(&src[..trim_start]);
    out.push_str(&splice);
    out.push_str(&src[rbrace_offset..]);
    Ok(out)
}

fn render_nested_attr_chain(indent: &str, path: &[&str], rhs_expr: &str) -> String {
    assert!(!path.is_empty());
    if path.len() == 1 {
        return format!("{indent}{} = {rhs_expr};", format_nix_attr_key(path[0]));
    }
    let head = format_nix_attr_key(path[0]);
    let child_indent = format!("{indent}  ");
    let inner = render_nested_attr_chain(&child_indent, &path[1..], rhs_expr);
    format!("{indent}{head} = {{\n{inner}\n{indent}}};")
}

fn splice_existing_list(
    src: &str,
    list: &ast::List,
    targets: &[String],
    op: ListEdit,
) -> Result<String, CstEditError> {
    let mut existing: Vec<(String, usize, usize)> = Vec::new();
    for element in list.items() {
        if let ast::Expr::Str(string) = &element
            && let Some(value) = decode_simple_nix_str(string)
        {
            let range = element.syntax().text_range();
            existing.push((value, range.start().into(), range.end().into()));
        }
    }

    match op {
        ListEdit::AddUnique => {
            let mut to_append = Vec::new();
            for target in targets {
                if !existing.iter().any(|(value, _, _)| value == target)
                    && !to_append.contains(target)
                {
                    to_append.push(target.clone());
                }
            }
            if to_append.is_empty() {
                return Ok(src.to_owned());
            }

            let rbracket: usize =
                find_closing_token_offset(list.syntax(), SyntaxKind::TOKEN_R_BRACK)
                    .unwrap_or_else(|| list.syntax().text_range().end())
                    .into();

            let is_multiline =
                src[list.syntax().text_range().start().into()..rbracket].contains('\n');
            let formatted =
                to_append.iter().map(|s| format!("\"{}\"", escape_nix_str(s))).collect::<Vec<_>>();

            let mut out = String::with_capacity(src.len() + 64);
            if is_multiline {
                let list_indent = line_indent_at(src, list.syntax().text_range().start().into());
                let element_indent = format!("{list_indent}  ");
                let trim_before = src[..rbracket]
                    .rfind(|c: char| c != ' ' && c != '\t')
                    .map(|i| i + src[i..].chars().next().map_or(0, char::len_utf8))
                    .unwrap_or(0);
                out.push_str(&src[..trim_before]);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                for item in &formatted {
                    out.push_str(&element_indent);
                    out.push_str(item);
                    out.push('\n');
                }
                out.push_str(&list_indent);
                out.push_str(&src[rbracket..]);
            } else {
                let prev_char = src[..rbracket].chars().next_back().unwrap_or('[');
                out.push_str(&src[..rbracket]);
                if prev_char != ' ' {
                    out.push(' ');
                }
                out.push_str(&formatted.join(" "));
                if !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push_str(&src[rbracket..]);
            }
            Ok(out)
        }
        ListEdit::Remove => {
            let mut spans_to_cut: Vec<(usize, usize)> = existing
                .into_iter()
                .filter(|(value, _, _)| targets.iter().any(|target| target == value))
                .map(|(_, start, end)| {
                    let mut end = end;
                    while end < src.len() && matches!(src.as_bytes()[end], b' ' | b'\t') {
                        end += 1;
                    }
                    let line_start = src[..start].rfind('\n').map(|p| p + 1).unwrap_or(0);
                    let only_ws_before =
                        src[line_start..start].bytes().all(|b| b == b' ' || b == b'\t');
                    if only_ws_before && end < src.len() && src.as_bytes()[end] == b'\n' {
                        (line_start, end + 1)
                    } else {
                        (start, end)
                    }
                })
                .collect();

            if spans_to_cut.is_empty() {
                return Ok(src.to_owned());
            }
            spans_to_cut.sort_by_key(|span| std::cmp::Reverse(span.0));

            let mut out = src.to_owned();
            for (start, end) in spans_to_cut {
                out.replace_range(start..end, "");
            }
            Ok(out)
        }
    }
}

fn find_closing_token_offset(node: &SyntaxNode, kind: SyntaxKind) -> Option<TextSize> {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| token.kind() == kind)
        .last()
        .map(|token| token.text_range().start())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"# header comment
{ config, lib, ... }:
{
  mesh.rbac = {
    # members comment
    memberships = {
      silicon_eng = [
        "local:1001" # larry
      ];
    };
  };
}
"#;

    #[test]
    fn add_and_remove_preserve_comments_and_layout() {
        let added = apply_mutations_lossless(
            SRC,
            &[RbacMutation::RoleMembership {
                role: "silicon_eng".into(),
                principal: "local:1002".into(),
                op: ListEdit::AddUnique,
            }],
        )
        .unwrap();
        assert!(added.contains("# header comment"));
        assert!(added.contains("# larry"));
        assert!(added.contains("\"local:1002\""));
        assert!(added.contains("# members comment"));

        let removed = apply_mutations_lossless(
            &added,
            &[RbacMutation::RoleMembership {
                role: "silicon_eng".into(),
                principal: "local:1001".into(),
                op: ListEdit::Remove,
            }],
        )
        .unwrap();
        assert!(!removed.contains("\"local:1001\""));
        assert!(removed.contains("\"local:1002\""));
        assert!(removed.contains("# header comment"));
    }

    #[test]
    fn creates_missing_nested_bindings() {
        let out = apply_mutations_lossless(
            SRC,
            &[RbacMutation::UserDirectAcl {
                principal: "local:1002".into(),
                scope: "/n/fossil/public".into(),
                is_deny: true,
                perms: vec!["exec".into(), "stream".into()],
                op: ListEdit::AddUnique,
            }],
        )
        .unwrap();
        assert!(out.contains("principalOverrides"));
        assert!(out.contains("\"/n/fossil/public\""));
        assert!(out.contains("deny = [ \"exec\" \"stream\" ];"));
        assert!(out.contains("# header comment"));
    }

    #[test]
    fn invalid_syntax_is_refused_before_and_after() {
        assert!(matches!(
            apply_mutations_lossless("{ mesh = ; }", &[]),
            Err(CstEditError::ParseError(_))
        ));
    }
}
