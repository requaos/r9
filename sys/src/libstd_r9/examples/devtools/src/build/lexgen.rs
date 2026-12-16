//! `lex` — reads a classic `.l` specification, expands its definitions,
//! compiles each pattern to an NFA, determinizes the union to a DFA over
//! byte classes, and emits a table-driven scanner in C (and, with -R, Rust).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

use super::regex::{Node, parse};

/// One rule, as parsed from the specification.
#[derive(Clone, Debug)]
pub struct LexRule {
    pub pattern: String,
    pub expanded: String,
    pub action: String,
    pub anchored: bool,
    pub trailer: bool,
    pub inherit: bool,
    pub line: usize,
}

/// A parsed `.l` file.
#[derive(Clone, Debug)]
pub struct LexSpec {
    pub prologue: String,
    pub definitions: BTreeMap<String, String>,
    pub rules: Vec<LexRule>,
    pub epilogue: String,
    pub warnings: Vec<String>,
}

/// A deterministic scanner.
#[derive(Clone, Debug)]
pub struct ScannerTables {
    pub class: [u8; 256],
    pub trans: Vec<Vec<i32>>,
    pub accept: Vec<Vec<usize>>,
    pub rules: Vec<LexRule>,
    pub classes: usize,
    pub states: usize,
}

/// One token the DFA recognized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub rule: usize,
    pub text: String,
    pub offset: usize,
    pub line: usize,
}

impl LexSpec {
    pub fn parse(text: &str) -> Result<LexSpec, String> {
        let mut lines = text.lines().peekable();
        let mut prologue = String::new();
        let mut definitions = BTreeMap::new();
        let mut rules = Vec::new();
        let mut warnings = Vec::new();
        loop {
            let Some(line) = lines.next() else {
                return Err("missing %%".to_string());
            };
            if line.trim() == "%%" {
                break;
            }
            if line.trim_start().starts_with("%{") {
                let mut body = String::new();
                let rest = line.trim_start().trim_start_matches("%{");
                if rest.contains("%}") {
                    body.push_str(rest.split("%}").next().unwrap_or(""));
                } else {
                    body.push_str(rest);
                    body.push('\n');
                    for line in lines.by_ref() {
                        if line.contains("%}") {
                            body.push_str(line.split("%}").next().unwrap_or(""));
                            break;
                        }
                        body.push_str(line);
                        body.push('\n');
                    }
                }
                prologue.push_str(&body);
                continue;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('%') || trimmed.starts_with("//") {
                continue;
            }
            let mut parts = trimmed.splitn(2, |c: char| c.is_whitespace());
            let name = parts.next().unwrap_or_default();
            let pattern = parts.next().unwrap_or_default().trim();
            if !name.is_empty()
                && !pattern.is_empty()
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                definitions.insert(name.to_string(), pattern.to_string());
            }
        }
        let mut line_no = 0;
        while let Some(line) = lines.next() {
            line_no += 1;
            if line.trim() == "%%" {
                break;
            }
            if line.trim().is_empty() || line.trim_start().starts_with("//") {
                continue;
            }
            let (pattern, rest) = split_pattern(line)?;
            if pattern.is_empty() {
                continue;
            }
            let mut action = rest.trim().to_string();
            let mut inherit = false;
            if action == ";" {
                action.clear();
            } else if action.starts_with('{') {
                let mut depth = 0i32;
                let mut body = String::new();
                let mut current = action.clone();
                loop {
                    let mut closed = false;
                    for c in current.chars() {
                        if c == '{' {
                            depth += 1;
                            if depth > 1 {
                                body.push(c);
                            }
                        } else if c == '}' {
                            depth -= 1;
                            if depth == 0 {
                                closed = true;
                                break;
                            }
                            body.push(c);
                        } else {
                            body.push(c);
                        }
                    }
                    if closed || depth == 0 {
                        break;
                    }
                    body.push('\n');
                    let Some(next) = lines.next() else {
                        return Err("unterminated action".to_string());
                    };
                    current = next.to_string();
                }
                action = body;
            } else if action == "|" {
                action.clear();
                inherit = true;
            }
            let mut pattern = pattern;
            let mut anchored = false;
            if let Some(rest) = pattern.strip_prefix('^') {
                anchored = true;
                pattern = rest.to_string();
            }
            let mut trailer = false;
            if pattern.ends_with('$') && !pattern.ends_with("\\$") {
                trailer = true;
                pattern.pop();
            }
            if pattern.starts_with('<')
                && let Some(end) = pattern.find('>')
            {
                pattern = pattern[end + 1..].to_string();
            }
            let raw = expand_definitions(&pattern, &definitions, &mut warnings)?;
            let expanded = translate_pattern(&raw, &mut warnings);
            rules.push(LexRule {
                pattern,
                expanded,
                action,
                anchored,
                trailer,
                inherit,
                line: line_no,
            });
        }
        let epilogue: String = lines.collect::<Vec<_>>().join("\n");
        let mut carry: Option<String> = None;
        for rule in rules.iter_mut().rev() {
            if rule.inherit {
                rule.action = carry.clone().unwrap_or_default();
            } else if !rule.action.trim().is_empty() {
                carry = Some(rule.action.clone());
            }
        }
        Ok(LexSpec { prologue, definitions, rules, epilogue, warnings })
    }

    pub fn tables(&self) -> Result<ScannerTables, String> {
        if self.rules.is_empty() {
            return Err("no rules".to_string());
        }
        let mut builder = Nfa::new();
        let combined = builder.state();
        for (index, rule) in self.rules.iter().enumerate() {
            let node = parse(&rule.expanded)
                .map_err(|e| format!("rule {} ({}): {e}", rule.line, rule.pattern))?;
            let (start, end) = builder.build(&node)?;
            builder.eps(combined, start);
            builder.accept(end, index);
        }
        builder.start = combined;
        builder.determinize(&self.rules)
    }
}

fn split_pattern(line: &str) -> Result<(String, String), String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut in_class = false;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' && i + 1 < chars.len() {
                out.push(c);
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            out.push(c);
            i += 1;
            continue;
        }
        match c {
            '"' => {
                quote = Some(c);
                out.push(c);
            }
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            '\\' => {
                out.push(c);
                if i + 1 < chars.len() {
                    out.push(chars[i + 1]);
                    i += 1;
                }
            }
            c if c.is_whitespace() && !in_class => break,
            _ => out.push(c),
        }
        i += 1;
    }
    let rest: String = chars[i..].iter().collect();
    Ok((out, rest))
}

fn expand_definitions(
    pattern: &str,
    definitions: &BTreeMap<String, String>,
    warnings: &mut Vec<String>,
) -> Result<String, String> {
    let mut out = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    let mut in_class = false;
    let mut quote = false;
    let mut depth = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            quote = !quote;
            out.push(c);
            i += 1;
            continue;
        }
        if quote {
            out.push(c);
            i += 1;
            continue;
        }
        if c == '\\' {
            out.push(c);
            if i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if c == '[' {
            in_class = true;
        } else if c == ']' {
            in_class = false;
        }
        if c == '{' && !in_class {
            let mut end = i + 1;
            while end < chars.len() && chars[end] != '}' {
                end += 1;
            }
            let name: String = chars[i + 1..end].iter().collect();
            if let Some(definition) = definitions.get(&name) {
                if depth > 8 {
                    return Err(format!("definition {name} recurses too deeply"));
                }
                depth += 1;
                out.push_str(&expand_definitions(definition, definitions, warnings)?);
                depth -= 1;
                i = end + 1;
                continue;
            } else if !name.is_empty() && !name.chars().all(|c| c.is_ascii_digit() || c == ',') {
                warnings.push(format!("unknown definition {{{name}}}"));
            }
        }
        out.push(c);
        i += 1;
    }
    Ok(out)
}

/// Turn lex's `"literal"` into regex-escaped characters.
fn translate_pattern(pattern: &str, _warnings: &mut Vec<String>) -> String {
    let mut out = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    let mut in_class = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '[' {
            in_class = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ']' {
            in_class = false;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '\\' {
            if i + 1 < chars.len() {
                let escaped = chars[i + 1];
                match escaped {
                    '(' => out.push_str("[(]"),
                    ')' => out.push_str("[)]"),
                    '|' => out.push_str("[|]"),
                    _ => {
                        out.push('\\');
                        out.push(escaped);
                    }
                }
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if c == '"' && !in_class {
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                let literal = chars[i];
                if literal == '\\' && i + 1 < chars.len() {
                    i += 1;
                    push_literal(&mut out, chars[i]);
                } else {
                    push_literal(&mut out, literal);
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn push_literal(out: &mut String, c: char) {
    match c {
        '(' => out.push_str("[(]"),
        ')' => out.push_str("[)]"),
        '|' => out.push_str("[|]"),
        c if ".^$*+?{}[]()|\\".contains(c) => {
            out.push('\\');
            out.push(c);
        }
        c => out.push(c),
    }
}

#[derive(Clone, Debug)]
enum Edge {
    Eps(usize),
    Pred(Pred, usize),
}

#[derive(Clone, Debug)]
struct Pred {
    ranges: Vec<(u8, u8)>,
    negated: bool,
}

impl Pred {
    fn matches(&self, byte: u8) -> bool {
        let inside = self.ranges.iter().any(|&(a, b)| byte >= a && byte <= b);
        inside != self.negated
    }
}

struct Nfa {
    edges: Vec<Vec<Edge>>,
    start: usize,
    accepts: Vec<(usize, usize)>,
}

impl Nfa {
    fn new() -> Nfa {
        Nfa { edges: Vec::new(), start: 0, accepts: Vec::new() }
    }

    fn state(&mut self) -> usize {
        self.edges.push(Vec::new());
        self.edges.len() - 1
    }

    fn eps(&mut self, from: usize, to: usize) {
        self.edges[from].push(Edge::Eps(to));
    }

    fn pred(&mut self, from: usize, pred: Pred, to: usize) {
        self.edges[from].push(Edge::Pred(pred, to));
    }

    fn accept(&mut self, state: usize, rule: usize) {
        self.accepts.push((state, rule));
    }

    fn build(&mut self, node: &Node) -> Result<(usize, usize), String> {
        Ok(match node {
            Node::Empty => {
                let a = self.state();
                let b = self.state();
                self.eps(a, b);
                (a, b)
            }
            Node::Char(c) => {
                let a = self.state();
                let b = self.state();
                let byte = *c as u32;
                if byte > 0xff {
                    return Err(format!("character {c:?} is beyond the byte alphabet"));
                }
                self.pred(a, Pred { ranges: vec![(byte as u8, byte as u8)], negated: false }, b);
                (a, b)
            }
            Node::Any => {
                let a = self.state();
                let b = self.state();
                self.pred(a, Pred { ranges: vec![(b'\n', b'\n')], negated: true }, b);
                (a, b)
            }
            Node::Class { ranges, negated } => {
                let a = self.state();
                let b = self.state();
                let ranges = ranges
                    .iter()
                    .filter(|&&(lo, hi)| (lo as u32) <= 0xff && (hi as u32) <= 0xff)
                    .map(|&(lo, hi)| (lo as u8, hi as u8))
                    .collect();
                self.pred(a, Pred { ranges, negated: *negated }, b);
                (a, b)
            }
            Node::Start | Node::End => {
                let a = self.state();
                let b = self.state();
                self.eps(a, b);
                (a, b)
            }
            Node::Group(_, inner) => self.build(inner)?,
            Node::Concat(parts) => {
                let a = self.state();
                let mut current = a;
                for part in parts {
                    let (start, end) = self.build(part)?;
                    self.eps(current, start);
                    current = end;
                }
                (a, current)
            }
            Node::Alt(arms) => {
                let a = self.state();
                let b = self.state();
                for arm in arms {
                    let (start, end) = self.build(arm)?;
                    self.eps(a, start);
                    self.eps(end, b);
                }
                (a, b)
            }
            Node::Repeat { node, min, max } => {
                let a = self.state();
                let mut current = a;
                for _ in 0..*min {
                    let (start, end) = self.build(node)?;
                    self.eps(current, start);
                    current = end;
                }
                match max {
                    Some(max) => {
                        for _ in *min..*max {
                            let (start, end) = self.build(node)?;
                            self.eps(current, start);
                            let out = self.state();
                            self.eps(current, out);
                            self.eps(end, out);
                            current = out;
                        }
                        (a, current)
                    }
                    None => {
                        let loop_start = self.state();
                        let out = self.state();
                        self.eps(current, out);
                        self.eps(current, loop_start);
                        let (start, end) = self.build(node)?;
                        self.eps(loop_start, start);
                        self.eps(end, loop_start);
                        self.eps(end, out);
                        (a, out)
                    }
                }
            }
        })
    }

    fn determinize(&self, rules: &[LexRule]) -> Result<ScannerTables, String> {
        let mut predicates: Vec<Pred> = Vec::new();
        for edges in &self.edges {
            for edge in edges {
                if let Edge::Pred(pred, _) = edge
                    && !predicates
                        .iter()
                        .any(|p| p.ranges == pred.ranges && p.negated == pred.negated)
                {
                    predicates.push(pred.clone());
                }
            }
        }
        let signatures: Vec<Vec<bool>> =
            predicates.iter().map(|p| (0..=255u16).map(|b| p.matches(b as u8)).collect()).collect();
        let mut class = [0u8; 256];
        let mut representatives: BTreeMap<Vec<bool>, u8> = BTreeMap::new();
        let mut representative_bytes: Vec<u8> = Vec::new();
        for byte in 0..=255u16 {
            let signature: Vec<bool> = signatures.iter().map(|s| s[byte as usize]).collect();
            let next = representatives.len() as u8;
            let id = *representatives.entry(signature).or_insert(next);
            class[byte as usize] = id;
            if representative_bytes.len() <= id as usize {
                representative_bytes.push(byte as u8);
            }
        }
        let nclasses = representatives.len().max(1);

        let closure = |set: &BTreeSet<usize>| -> BTreeSet<usize> {
            let mut out = set.clone();
            let mut work: Vec<usize> = set.iter().copied().collect();
            while let Some(state) = work.pop() {
                for edge in &self.edges[state] {
                    if let Edge::Eps(to) = edge
                        && out.insert(*to)
                    {
                        work.push(*to);
                    }
                }
            }
            out
        };
        let start = closure(&BTreeSet::from([self.start]));
        let mut states = vec![start.clone()];
        let mut ids: BTreeMap<Vec<usize>, usize> =
            BTreeMap::from([(start.iter().copied().collect(), 0)]);
        let mut trans: Vec<Vec<i32>> = Vec::new();
        let mut accepts: Vec<Vec<usize>> = Vec::new();
        let mut at = 0;
        while at < states.len() {
            let set = states[at].clone();
            let mut row = vec![-1i32; nclasses];
            for class_id in 0..nclasses {
                let byte = representative_bytes[class_id];
                let mut moved = BTreeSet::new();
                for &state in &set {
                    for edge in &self.edges[state] {
                        if let Edge::Pred(pred, to) = edge
                            && pred.matches(byte)
                        {
                            moved.insert(*to);
                        }
                    }
                }
                if moved.is_empty() {
                    continue;
                }
                let next = closure(&moved);
                let key: Vec<usize> = next.iter().copied().collect();
                let id = if let Some(&id) = ids.get(&key) {
                    id
                } else {
                    let id = states.len();
                    states.push(next);
                    ids.insert(key, id);
                    id
                };
                row[class_id] = id as i32;
            }
            let mut accepted: Vec<usize> = self
                .accepts
                .iter()
                .filter(|(state, _)| set.contains(state))
                .map(|(_, rule)| *rule)
                .collect();
            accepted.sort_unstable();
            accepted.dedup();
            trans.push(row);
            accepts.push(accepted);
            at += 1;
        }
        Ok(ScannerTables {
            class,
            trans,
            accept: accepts,
            rules: rules.to_vec(),
            classes: nclasses,
            states: states.len(),
        })
    }
}

impl ScannerTables {
    /// The longest match at `at`, honouring lex's first-rule-wins tie.
    pub fn longest(&self, text: &[u8], at: usize) -> Option<(usize, usize)> {
        let mut_state = 0usize;
        let mut state = mut_state;
        let line_start = at == 0 || text.get(at.wrapping_sub(1)) == Some(&b'\n');
        let mut best: Option<(usize, usize)> = None;
        if let Some(rule) = self.accept.first().and_then(|rules| rules.first()).copied()
            && (!self.rules[rule].anchored || line_start)
        {
            best = Some((0, rule));
        }
        let mut pos = at;
        while pos < text.len() {
            let byte = text[pos];
            let class = self.class[byte as usize] as usize;
            let next = self.trans[state][class];
            if next < 0 {
                break;
            }
            state = next as usize;
            pos += 1;
            if let Some(accepted) = self.accept.get(state) {
                for &rule in accepted {
                    if self.rules[rule].anchored && !line_start {
                        continue;
                    }
                    if self.rules[rule].trailer && pos < text.len() && text[pos] != b'\n' {
                        continue;
                    }
                    best = Some((pos - at, rule));
                    break;
                }
            }
        }
        best
    }

    /// Scan a whole input, returning each action-bearing token.
    pub fn scan(&self, text: &str) -> Vec<Token> {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut at = 0;
        let mut line = 1;
        while at < bytes.len() {
            match self.longest(bytes, at) {
                Some((len, rule)) if len > 0 => {
                    let piece = String::from_utf8_lossy(&bytes[at..at + len]).into_owned();
                    for c in piece.chars() {
                        if c == '\n' {
                            line += 1;
                        }
                    }
                    if !self.rules[rule].action.trim().is_empty() {
                        out.push(Token { rule, text: piece, offset: at, line });
                    }
                    at += len;
                }
                _ => {
                    if bytes[at] == b'\n' {
                        line += 1;
                    }
                    at += 1;
                }
            }
        }
        out
    }

    pub fn rule_name(&self, rule: usize) -> &str {
        self.rules.get(rule).map(|r| r.pattern.as_str()).unwrap_or("")
    }
}

impl LexSpec {
    pub fn source(&self, tables: &ScannerTables) -> String {
        self.source_with(tables, false)
    }

    /// `lex.yy.c`; `nine` is Harvey's `-9`: `<u.h>`/`<libc.h>` ahead of
    /// Plan 9 `<stdio.h>`, and input read from `infd` with read(2).
    pub fn source_with(&self, tables: &ScannerTables, nine: bool) -> String {
        let mut out = String::new();
        out.push_str("/* generated by devtools lex */\n");
        if nine {
            out.push_str("#include <u.h>\n#include <libc.h>\n");
        }
        out.push_str("#include <stdio.h>\n\n");
        if !self.prologue.trim().is_empty() {
            out.push_str(&self.prologue);
            out.push('\n');
        }
        out.push_str("FILE *yyin, *yyout;\nchar yytext[4096];\nint yyleng;\nstatic unsigned char yypush[65536];\nstatic int yypushn;\n");
        out.push_str("#define ECHO fwrite(yytext, 1, yyleng, yyout)\n");
        if nine {
            out.push_str("int infd, outfd;\n");
            out.push_str("void output(char c){ int rv; if((rv = write(outfd, &c, 1)) < 0) sysfatal(\"output: %r\"); if(rv == 0) sysfatal(\"output: EOF?\"); }\n");
            out.push_str("static int yyget(void){ unsigned char c; int rv; if(yypushn) return yypush[--yypushn]; if((rv = read(infd, &c, 1)) < 0) sysfatal(\"input: %r\"); return rv == 0 ? EOF : c; }\n");
        } else {
            out.push_str("#define output(c) putc(c, yyout)\n");
            out.push_str("static int yyget(void){ int c; if(yypushn) return yypush[--yypushn]; c = fgetc(yyin); return c; }\n");
        }
        out.push_str(
            "static void yyunget(int c){ if(c != EOF) yypush[yypushn++] = (unsigned char)c; }\n\n",
        );
        out.push_str("static const unsigned char yyclass[256] = {");
        for (i, class) in tables.class.iter().enumerate() {
            if i % 16 == 0 {
                out.push_str("\n  ");
            }
            out.push_str(&format!("{class},"));
        }
        out.push_str("\n};\n\n");
        out.push_str(&format!(
            "static const int yytrans[{}][{}] = {{\n",
            tables.trans.len(),
            tables.classes
        ));
        for row in &tables.trans {
            out.push_str("  {");
            for value in row {
                out.push_str(&format!("{value},"));
            }
            out.push_str("},\n");
        }
        out.push_str("};\n\n");
        out.push_str("static const int yyaccept[] = {");
        for accepted in &tables.accept {
            out.push_str(&format!("{},", accepted.first().map(|r| *r as i32).unwrap_or(-1)));
        }
        out.push_str("};\n");
        out.push_str("static const unsigned char yyanchored[] = {");
        for rule in &tables.rules {
            out.push_str(&format!("{},", rule.anchored as u8));
        }
        out.push_str("};\n\n");
        out.push_str("int yylex(void)\n{\n  int c, i, state = 0, last = -1, lastlen = 0, len = 0;\n  int atline = 1;\n  yyin = yyin ? yyin : stdin; yyout = yyout ? yyout : stdout;\n  for(;;){\n    state = 0; last = (yyaccept[0] >= 0 && (!yyanchored[yyaccept[0]] || atline)) ? yyaccept[0] : -1; lastlen = 0; len = 0;\n    while((c = yyget()) != EOF){\n      int next;\n      if(len >= (int)sizeof yytext - 1) break;\n      next = yytrans[state][yyclass[c & 255]];\n      if(next < 0){ yyunget(c); break; }\n      state = next;\n      yytext[len++] = (char)c;\n      if(yyaccept[state] >= 0 && (!yyanchored[yyaccept[state]] || atline)){\n        last = yyaccept[state]; lastlen = len;\n      }\n    }\n    if(len == 0 && c == EOF) return 0;\n    if(last < 0){ yytext[len] = 0; yyleng = len; ECHO; for(i=0;i<len;i++) if(yytext[i]=='\\n') atline = 1; if(len && yytext[len-1] != '\\n') atline = 0; continue; }\n    while(len > lastlen){ yyunget((unsigned char)yytext[--len]); }\n    yytext[len] = 0; yyleng = len;\n    switch(last){\n");
        for (index, rule) in tables.rules.iter().enumerate() {
            // A `;` rule is a null action: the text is discarded, not echoed.
            if rule.action.trim().is_empty() {
                out.push_str(&format!("    case {index}: break;\n"));
                continue;
            }
            out.push_str(&format!("    case {index}: {{ {} }}\n      break;\n", rule.action));
        }
        out.push_str("    default: ECHO; break;\n    }\n    for(i=0;i<len;i++) if(yytext[i]=='\\n') atline = 1; if(len && yytext[len-1] != '\\n') atline = 0;\n  }\n}\n");
        if !self.epilogue.trim().is_empty() {
            out.push_str(&self.epilogue);
            out.push('\n');
        }
        out
    }

    pub fn rust(&self, tables: &ScannerTables) -> String {
        let mut out = String::new();
        out.push_str("// generated by devtools lex; do not edit.\n");
        out.push_str("pub const YYCLASS: [u8; 256] = [");
        for (i, class) in tables.class.iter().enumerate() {
            if i % 16 == 0 {
                out.push_str("\n    ");
            }
            out.push_str(&format!("{class},"));
        }
        out.push_str("\n];\n");
        out.push_str(&format!(
            "pub const YYTRANS: [[i32; {}]; {}] = [\n",
            tables.classes,
            tables.trans.len()
        ));
        for row in &tables.trans {
            out.push_str("    [");
            for value in row {
                out.push_str(&format!("{value},"));
            }
            out.push_str("],\n");
        }
        out.push_str("];\n");
        out.push_str(&format!("pub const YYACCEPT: [i32; {}] = [", tables.accept.len()));
        for accepted in &tables.accept {
            out.push_str(&format!("{},", accepted.first().map(|r| *r as i32).unwrap_or(-1)));
        }
        out.push_str("];\n");
        out.push_str("pub const YYRULE_PATTERNS: &[&str] = &[");
        for rule in &tables.rules {
            out.push_str(&format!("{:?},", rule.pattern));
        }
        out.push_str("];\n");
        out.push_str("pub const YYRULE_ACTIVE: &[bool] = &[");
        for rule in &tables.rules {
            out.push_str(&format!("{},", !rule.action.trim().is_empty()));
        }
        out.push_str("];\n");
        out.push_str("pub const YYRULE_ANCHORED: &[bool] = &[");
        for rule in &tables.rules {
            out.push_str(&format!("{},", rule.anchored));
        }
        out.push_str("];\n");
        out.push_str("pub const YYRULE_TRAILER: &[bool] = &[");
        for rule in &tables.rules {
            out.push_str(&format!("{},", rule.trailer));
        }
        out.push_str("];\n\n");
        out.push_str(
            r#"/// The class of one input byte.
pub fn yyclass(byte: u8) -> u8 { YYCLASS[byte as usize] }

/// The longest match at `at`, honouring lex's first-rule-wins tie.
pub fn longest(text: &[u8], at: usize) -> Option<(usize, usize)> {
    let line_start = at == 0 || text.get(at.wrapping_sub(1)) == Some(&b'\n');
    let mut best = None;
    if let Some(rule) = YYACCEPT.first().copied().filter(|rule| *rule >= 0) {
        let rule = rule as usize;
        if !YYRULE_ANCHORED[rule] || line_start {
            best = Some((0usize, rule));
        }
    }
    let mut state = 0usize;
    let mut pos = at;
    while pos < text.len() {
        let next = YYTRANS[state][yyclass(text[pos]) as usize];
        if next < 0 { break; }
        state = next as usize;
        pos += 1;
        let accepted = YYACCEPT[state];
        if accepted >= 0 {
            let rule = accepted as usize;
            if YYRULE_ANCHORED[rule] && !line_start { continue; }
            if YYRULE_TRAILER[rule] && pos < text.len() && text[pos] != b'\n' { continue; }
            best = Some((pos - at, rule));
        }
    }
    best
}

/// Scan a whole input into (rule index, lexeme) pairs.
pub fn scan(text: &str) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match longest(bytes, at) {
            Some((len, rule)) if len > 0 => {
                if YYRULE_ACTIVE[rule] {
                    out.push((rule, String::from_utf8_lossy(&bytes[at..at + len]).into_owned()));
                }
                at += len;
            }
            _ => at += 1,
        }
    }
    out
}
"#,
        );
        out
    }
}

/// `lex`'s command line: Harvey's `-t` (to stdout), `-9` (Plan 9 C),
/// `-v`/`-n`; plus `-o file` and `-R` (also write `lex.yy.rs`).
pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut output: Option<String> = None;
    let mut to_stdout = false;
    let mut nine = false;
    let mut report = false;
    let mut rust = false;
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--rust" {
            rust = true;
        } else if arg == "-" || !arg.starts_with('-') {
            file = Some(arg.to_string());
        } else {
            for c in arg[1..].chars() {
                match c {
                    't' | 'T' => to_stdout = true,
                    '9' => nine = true,
                    'v' | 'V' => report = true,
                    'n' | 'N' => report = false,
                    'R' => rust = true,
                    'o' => {
                        i += 1;
                        let Some(path) = args.get(i) else {
                            let _ = writeln!(err, "lex: -o needs a file");
                            return 2;
                        };
                        output = Some(path.clone());
                    }
                    // `warning("Unknown option %c")`: noted, then ignored.
                    _ => {
                        let _ = writeln!(err, "lex: Unknown option {c}");
                    }
                }
            }
        }
        i += 1;
    }
    let text = match file {
        Some(file) if file != "-" => match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) => {
                let _ = writeln!(err, "lex: {file}: {e}");
                return 1;
            }
        },
        _ => {
            let mut text = String::new();
            use std::io::Read;
            if std::io::stdin().read_to_string(&mut text).is_err() {
                let _ = writeln!(err, "lex: cannot read stdin");
                return 1;
            }
            text
        }
    };
    let spec = match LexSpec::parse(&text) {
        Ok(spec) => spec,
        Err(e) => {
            let _ = writeln!(err, "lex: {e}");
            return 1;
        }
    };
    let tables = match spec.tables() {
        Ok(tables) => tables,
        Err(e) => {
            let _ = writeln!(err, "lex: {e}");
            return 1;
        }
    };
    for warning in &spec.warnings {
        let _ = writeln!(err, "lex: warning: {warning}");
    }
    if report {
        let _ = writeln!(
            err,
            "{} states, {} character classes, {} rules",
            tables.trans.len(),
            tables.classes,
            tables.rules.len()
        );
    }
    let source = spec.source_with(&tables, nine);
    if to_stdout {
        if let Err(e) = out.write_all(source.as_bytes()) {
            let _ = writeln!(err, "lex: stdout: {e}");
            return 1;
        }
    } else {
        let output = output.as_deref().unwrap_or("lex.yy.c");
        if let Err(e) = std::fs::write(output, &source) {
            let _ = writeln!(err, "lex: {output}: {e}");
            return 1;
        }
    }
    if rust {
        let base = output.as_deref().unwrap_or("lex.yy.c");
        let path = base
            .strip_suffix(".c")
            .map(|s| format!("{s}.rs"))
            .unwrap_or_else(|| format!("{base}.rs"));
        if let Err(e) = std::fs::write(&path, spec.rust(&tables)) {
            let _ = writeln!(err, "lex: {path}: {e}");
            return 1;
        }
    }
    0
}
