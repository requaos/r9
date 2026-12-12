//! `calls` — a static C call graph: definitions, the calls made in each
//! body, and the external names left unresolved.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

const KEYWORDS: &[&str] = &[
    "if", "for", "while", "switch", "return", "sizeof", "do", "else", "case", "goto", "break",
    "continue", "default", "typeof", "defined", "struct", "union", "enum", "typedef", "static",
    "extern", "const", "volatile", "unsigned", "signed", "long", "short", "char", "int", "void",
    "float", "double", "register", "auto", "inline", "restrict",
];

/// A parsed source unit's call graph.
#[derive(Clone, Debug, Default)]
pub struct CallGraph {
    pub defined: BTreeSet<String>,
    pub calls: BTreeMap<String, BTreeSet<String>>,
}

impl CallGraph {
    pub fn add_source(&mut self, source: &str) {
        let tokens = tokenize(source);
        let mut i = 0;
        let mut brace_depth = 0i32;
        let mut current: Option<String> = None;
        let mut pending_call: Option<String> = None;
        while i < tokens.len() {
            match tokens[i].as_str() {
                "{" => {
                    brace_depth += 1;
                    i += 1;
                }
                "}" => {
                    brace_depth -= 1;
                    if brace_depth <= 0 {
                        current = None;
                    }
                    i += 1;
                }
                token if is_identifier(token) => {
                    let name = token.to_string();
                    let is_call = tokens.get(i + 1).map(String::as_str) == Some("(");
                    if is_call && !KEYWORDS.contains(&name.as_str()) {
                        // `type name(` at top level is a definition; inside
                        // a body it is a call.
                        if brace_depth == 0 {
                            if let Some(open) = matching_paren(&tokens, i + 1)
                                && tokens.get(open + 1).map(String::as_str) == Some("{")
                            {
                                self.defined.insert(name.clone());
                                self.calls.entry(name.clone()).or_default();
                                current = Some(name.clone());
                                pending_call = None;
                                i = open + 1;
                                continue;
                            }
                        } else if let Some(caller) = &current {
                            self.calls.entry(caller.clone()).or_default().insert(name.clone());
                            pending_call = Some(name);
                        }
                    }
                    let _ = &pending_call;
                    i += 1;
                }
                _ => i += 1,
            }
        }
    }

    /// The callers of `name`.
    pub fn callers(&self, name: &str) -> Vec<String> {
        self.calls
            .iter()
            .filter(|(_, callees)| callees.contains(name))
            .map(|(caller, _)| caller.clone())
            .collect()
    }

    pub fn externals(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for callees in self.calls.values() {
            for callee in callees {
                if !self.defined.contains(callee) {
                    out.insert(callee.clone());
                }
            }
        }
        out
    }
}

fn is_identifier(token: &str) -> bool {
    let mut chars = token.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn matching_paren(tokens: &[String], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, token) in tokens.iter().enumerate().skip(open) {
        match token.as_str() {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn tokenize(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        if c == '"' || c == '\'' {
            let quote = c;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push("0".to_string());
            continue;
        }
        if c == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
            continue;
        }
        tokens.push(c.to_string());
        i += 1;
    }
    tokens
}

pub fn render(graph: &CallGraph, all: bool) -> String {
    let mut out = String::new();
    let roots: Vec<&String> = if all {
        graph.defined.iter().collect()
    } else {
        let mut roots: Vec<&String> =
            graph.defined.iter().filter(|name| graph.callers(name).is_empty()).collect();
        if roots.is_empty() {
            roots = graph.defined.iter().collect();
        }
        roots
    };
    for root in roots {
        render_tree(graph, root, 0, &mut out, &mut BTreeSet::new());
    }
    if all {
        for defined in &graph.defined {
            if !out.contains(&format!("{defined}\n")) {
                render_tree(graph, defined, 0, &mut out, &mut BTreeSet::new());
            }
        }
    }
    out
}

fn render_tree(
    graph: &CallGraph,
    name: &str,
    depth: usize,
    out: &mut String,
    seen: &mut BTreeSet<String>,
) {
    out.push_str(&"    ".repeat(depth));
    out.push_str(name);
    if seen.contains(name) {
        out.push_str(" [recursive]");
        out.push('\n');
        return;
    }
    if !graph.defined.contains(name) {
        out.push_str(" [external]");
    }
    out.push('\n');
    seen.insert(name.to_string());
    if let Some(callees) = graph.calls.get(name) {
        for callee in callees {
            if graph.defined.contains(callee) {
                render_tree(graph, callee, depth + 1, out, seen);
            } else {
                out.push_str(&"    ".repeat(depth + 1));
                out.push_str(callee);
                out.push_str(" [external]\n");
            }
        }
    }
    seen.remove(name);
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut all = false;
    let mut files = Vec::new();
    for arg in args {
        if arg == "-a" {
            all = true;
        } else if arg.starts_with('-') && arg.len() > 1 {
            let _ = writeln!(err, "usage: calls [-a] [file ...]");
            return 2;
        } else {
            files.push(arg.clone());
        }
    }
    let mut graph = CallGraph::default();
    if files.is_empty() {
        let mut text = String::new();
        use std::io::Read;
        if std::io::stdin().read_to_string(&mut text).is_err() {
            let _ = writeln!(err, "calls: cannot read stdin");
            return 1;
        }
        graph.add_source(&text);
    } else {
        for file in &files {
            match std::fs::read_to_string(file) {
                Ok(text) => graph.add_source(&text),
                Err(e) => {
                    let _ = writeln!(err, "calls: {file}: {e}");
                    return 1;
                }
            }
        }
    }
    let _ = write!(out, "{}", render(&graph, all));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_definitions_and_calls() {
        let mut graph = CallGraph::default();
        graph.add_source("int leaf(void){return 1;}\nint root(void){return leaf();}\n");
        assert!(graph.defined.contains("leaf"));
        assert!(graph.calls["root"].contains("leaf"));
        assert!(!graph.externals().contains("leaf"));
    }
}
