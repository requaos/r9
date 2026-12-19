//! Starship format-string parser and expander.
//!
//! Supports `$module` variables, `[text](style)` spans, `(conditional
//! $var)` groups (nestable), escaped `\$`/`\[`/`\(` (and `\)`/`\]`/`\\`),
//! `$line_break`, and `$fill` (kept as [`FILL_MARKER`] until the renderer
//! resolves it against a terminal width).

use std::collections::BTreeMap;

use crate::style::{Palette, Style, strip_ansi, visible_width, visible_width_last_line};

/// The placeholder emitted for `$fill`; replaced by spaces when the prompt is
/// rendered with a terminal width.
pub const FILL_MARKER: char = '\u{1f}';

const MAX_DEPTH: usize = 16;

/// A variable resolution result.  `Literal` is inserted verbatim, while
/// `Template` is parsed and expanded recursively (module output injection).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Literal(String),
    Template(String),
}

/// The variable and style-variable seam used by the expander.
pub trait FormatContext {
    fn resolve(&mut self, name: &str) -> Segment;

    fn style_var(&mut self, _name: &str) -> Option<String> {
        None
    }
}

/// A simple map-backed format context, used by module renderers and tests.
#[derive(Clone, Debug, Default)]
pub struct MapContext {
    values: BTreeMap<String, Segment>,
    styles: BTreeMap<String, String>,
}

impl MapContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_literal(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.values.insert(name.into(), Segment::Literal(value.into()));
    }

    pub fn set_template(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.values.insert(name.into(), Segment::Template(value.into()));
    }

    pub fn set_style(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.styles.insert(name.into(), value.into());
    }
}

impl FormatContext for MapContext {
    fn resolve(&mut self, name: &str) -> Segment {
        self.values.get(name).cloned().unwrap_or_else(|| Segment::Literal(String::new()))
    }

    fn style_var(&mut self, name: &str) -> Option<String> {
        self.styles.get(name).cloned()
    }
}

/// The rendered prompt: ANSI bytes plus a plain-text view and width helpers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderedPrompt {
    pub ansi: String,
    pub plain: String,
}

impl RenderedPrompt {
    pub fn from_ansi(ansi: impl Into<String>) -> Self {
        let ansi = ansi.into();
        let plain = strip_ansi(&ansi);
        Self { ansi, plain }
    }

    pub fn width(&self) -> usize {
        visible_width_last_line(&self.ansi)
    }

    pub fn total_width(&self) -> usize {
        visible_width(&self.ansi)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Literal(String),
    Variable(String),
    Styled { inner: Vec<Node>, style: String },
    Group(Vec<Node>),
    LineBreak,
    Fill,
}

/// Expands a format string, recursively expanding any template segments
/// returned by `resolve`.
pub fn expand_format(
    format: &str,
    palette: &Palette,
    resolve: &mut impl FnMut(&str) -> String,
) -> String {
    let mut context = FnContext { resolve };
    expand_with(format, palette, &mut context)
}

/// Expands a format string against an explicit [`FormatContext`].
pub fn expand_with(format: &str, palette: &Palette, context: &mut dyn FormatContext) -> String {
    let nodes = parse_format(format);
    let mut renderer = Renderer {
        palette,
        context,
        cache: BTreeMap::new(),
        depth: 0,
    };
    renderer.render_nodes(&nodes)
}

/// Expands a format string and resolves `$fill` for `terminal_width`.
pub fn render_format(
    format: &str,
    palette: &Palette,
    context: &mut dyn FormatContext,
    terminal_width: Option<usize>,
) -> RenderedPrompt {
    let raw = expand_with(format, palette, context);
    RenderedPrompt::from_ansi(resolve_fill(&raw, terminal_width))
}

/// Replaces every `$fill` marker with spaces for the available width.
pub fn resolve_fill(text: &str, terminal_width: Option<usize>) -> String {
    if !text.contains(FILL_MARKER) {
        return text.to_owned();
    }
    let without_markers: String = text.chars().filter(|ch| *ch != FILL_MARKER).collect();
    let last_line = without_markers.rsplit('\n').next().unwrap_or("");
    let used = visible_width(last_line);
    let spaces = match terminal_width {
        Some(width) => width.saturating_sub(used),
        None => 1,
    };
    text.replace(FILL_MARKER, &" ".repeat(spaces))
}

struct FnContext<F> {
    resolve: F,
}

impl<F: FnMut(&str) -> String> FormatContext for FnContext<F> {
    fn resolve(&mut self, name: &str) -> Segment {
        Segment::Template((self.resolve)(name))
    }
}

struct Renderer<'a> {
    palette: &'a Palette,
    context: &'a mut dyn FormatContext,
    cache: BTreeMap<String, String>,
    depth: usize,
}

impl Renderer<'_> {
    fn variable(&mut self, name: &str) -> String {
        if let Some(cached) = self.cache.get(name) {
            return cached.clone();
        }
        if self.depth >= MAX_DEPTH {
            return String::new();
        }
        let segment = self.context.resolve(name);
        let rendered = match segment {
            Segment::Literal(text) => text,
            Segment::Template(template) => {
                let nodes = parse_format(&template);
                self.depth += 1;
                let out = self.render_nodes(&nodes);
                self.depth -= 1;
                out
            }
        };
        self.cache.insert(name.to_owned(), rendered.clone());
        rendered
    }

    fn render_nodes(&mut self, nodes: &[Node]) -> String {
        let mut out = String::new();
        for node in nodes {
            match node {
                Node::Literal(text) => out.push_str(text),
                Node::Variable(name) => out.push_str(&self.variable(name)),
                Node::LineBreak => out.push('\n'),
                Node::Fill => out.push(FILL_MARKER),
                Node::Group(inner) => {
                    if self.group_active(inner) {
                        out.push_str(&self.render_nodes(inner));
                    }
                }
                Node::Styled { inner, style } => {
                    let inner_text = self.render_nodes(inner);
                    if inner_text.is_empty() {
                        continue;
                    }
                    let style_text = resolve_style_expr(style, self.context);
                    let compiled = Style::parse(&style_text, self.palette);
                    out.push_str(&compiled.apply(&inner_text));
                }
            }
        }
        out
    }

    fn group_active(&mut self, nodes: &[Node]) -> bool {
        let mut names = Vec::new();
        collect_vars(nodes, &mut names);
        for name in names {
            if self.variable(&name).is_empty() {
                return false;
            }
        }
        true
    }
}

fn collect_vars(nodes: &[Node], names: &mut Vec<String>) {
    for node in nodes {
        match node {
            Node::Variable(name) => {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
            Node::Styled { inner, .. } | Node::Group(inner) => collect_vars(inner, names),
            Node::Literal(_) | Node::LineBreak | Node::Fill => {}
        }
    }
}

fn resolve_style_expr(expr: &str, context: &mut dyn FormatContext) -> String {
    let chars: Vec<char> = expr.chars().collect();
    let mut out = String::with_capacity(expr.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '$'
            && let Some((name, next)) = parse_variable(&chars, index)
        {
            if let Some(value) = context.style_var(&name) {
                out.push_str(&value);
            }
            index = next;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn parse_format(format: &str) -> Vec<Node> {
    let chars: Vec<char> = format.chars().collect();
    parse_nodes(&chars, 0, None).0
}

fn parse_nodes(chars: &[char], start: usize, stop: Option<char>) -> (Vec<Node>, usize) {
    let mut nodes = Vec::new();
    let mut literal = String::new();
    let mut index = start;
    while index < chars.len() {
        let ch = chars[index];
        if Some(ch) == stop {
            break;
        }
        match ch {
            '\\' => {
                if index + 1 < chars.len() {
                    let next = chars[index + 1];
                    if matches!(next, '\\' | '$' | '[' | ']' | '(' | ')') {
                        literal.push(next);
                    } else {
                        literal.push('\\');
                        literal.push(next);
                    }
                    index += 2;
                } else {
                    literal.push('\\');
                    index += 1;
                }
            }
            '$' => {
                if starts_with_chars(chars, index, "line_break") {
                    flush_literal(&mut nodes, &mut literal);
                    nodes.push(Node::LineBreak);
                    index += "$line_break".len();
                } else if starts_with_chars(chars, index, "fill") {
                    flush_literal(&mut nodes, &mut literal);
                    nodes.push(Node::Fill);
                    index += "$fill".len();
                } else if let Some((name, next)) = parse_variable(chars, index) {
                    flush_literal(&mut nodes, &mut literal);
                    nodes.push(Node::Variable(name));
                    index = next;
                } else {
                    literal.push('$');
                    index += 1;
                }
            }
            '[' => {
                if let Some((inner_start, inner_end, style, after)) = parse_styled(chars, index) {
                    flush_literal(&mut nodes, &mut literal);
                    let inner = parse_nodes(&chars[inner_start..inner_end], 0, None).0;
                    nodes.push(Node::Styled { inner, style });
                    index = after;
                } else {
                    literal.push('[');
                    index += 1;
                }
            }
            '(' => {
                if let Some(close) = matching_paren(chars, index) {
                    flush_literal(&mut nodes, &mut literal);
                    let inner = parse_nodes(&chars[index + 1..close], 0, None).0;
                    nodes.push(Node::Group(inner));
                    index = close + 1;
                } else {
                    literal.push('(');
                    index += 1;
                }
            }
            _ => {
                literal.push(ch);
                index += 1;
            }
        }
    }
    flush_literal(&mut nodes, &mut literal);
    (nodes, index)
}

fn flush_literal(nodes: &mut Vec<Node>, literal: &mut String) {
    if !literal.is_empty() {
        nodes.push(Node::Literal(std::mem::take(literal)));
    }
}

fn parse_variable(chars: &[char], start: usize) -> Option<(String, usize)> {
    if chars.get(start) != Some(&'$') {
        return None;
    }
    let next = chars.get(start + 1).copied()?;
    if next == '{' {
        let mut end = start + 2;
        while end < chars.len() && chars[end] != '}' {
            if !is_var_char(chars[end]) {
                return None;
            }
            end += 1;
        }
        if end >= chars.len() || end == start + 2 {
            return None;
        }
        let name: String = chars[start + 2..end].iter().collect();
        return Some((name, end + 1));
    }
    if !is_var_char(next) {
        return None;
    }
    let mut end = start + 1;
    while end < chars.len() && is_var_char(chars[end]) {
        end += 1;
    }
    let name: String = chars[start + 1..end].iter().collect();
    Some((name, end))
}

fn is_var_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn starts_with_chars(chars: &[char], start: usize, text: &str) -> bool {
    if chars.get(start) != Some(&'$') {
        return false;
    }
    let mut index = start + 1;
    for ch in text.chars() {
        if chars.get(index).copied() != Some(ch) {
            return false;
        }
        index += 1;
    }
    true
}

fn parse_styled(chars: &[char], start: usize) -> Option<(usize, usize, String, usize)> {
    let mut depth = 1usize;
    let mut index = start + 1;
    let mut close = None;
    while index < chars.len() {
        match chars[index] {
            '\\' => index += 2,
            '[' => {
                depth += 1;
                index += 1;
            }
            ']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(index);
                    break;
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    let close = close?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let style_start = close + 2;
    let mut index = style_start;
    let mut style_end = None;
    while index < chars.len() {
        match chars[index] {
            '\\' => index += 2,
            ')' => {
                style_end = Some(index);
                break;
            }
            _ => index += 1,
        }
    }
    let style_end = style_end?;
    let style: String = chars[style_start..style_end].iter().collect();
    Some((start + 1, close, style, style_end + 1))
}

fn matching_paren(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut index = start + 1;
    while index < chars.len() {
        match chars[index] {
            '\\' => index += 2,
            '(' => {
                depth += 1;
                index += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette() -> Palette {
        let config = crate::toml_config::StarshipConfig::from_toml(
            "palette = \"night\"\n[palettes.night]\nblue = \"#7aa2f7\"\n",
        )
        .unwrap();
        Palette::from_config(&config)
    }

    fn expand_with_map(format: &str, map: &mut MapContext) -> String {
        expand_with(format, &palette(), map)
    }

    #[test]
    fn expands_module_variables_and_literal_text() {
        let mut map = MapContext::new();
        map.set_literal("directory", "r9");
        map.set_literal("git_branch", "main");
        assert_eq!(expand_with_map("in $directory on $git_branch", &mut map), "in r9 on main");
        assert_eq!(expand_with_map("$missing|x", &mut map), "|x");
        assert_eq!(expand_with_map("literal $$ text", &mut map), "literal $$ text");
    }

    #[test]
    fn expands_inline_styled_text_with_hex_and_palette() {
        let palette = palette();
        let mut map = MapContext::new();
        assert_eq!(
            expand_with_map("[x](bold fg:#ff0000)", &mut map),
            "\x1b[1;38;2;255;0;0mx\x1b[0m"
        );
        assert_eq!(
            expand_with("[dir](bold fg:blue)", &palette, &mut map),
            "\x1b[1;38;2;122;162;247mdir\x1b[0m"
        );
        assert_eq!(expand_with("[plain](none)", &palette, &mut map), "plain");
    }

    #[test]
    fn module_output_injection_expands_recursively() {
        let palette = palette();
        let mut map = MapContext::new();
        map.set_template("directory", "[r9](bold fg:#ff0000)");
        map.set_template("nested", "$directory!");
        assert_eq!(
            expand_with("$nested", &palette, &mut map),
            "\x1b[1;38;2;255;0;0mr9\x1b[0m!"
        );
        // Closure API uses template segments as well.
        let mut resolver = |name: &str| match name {
            "x" => "[x](fg:#00ff00)".to_owned(),
            _ => String::new(),
        };
        assert_eq!(
            expand_format("$x", &palette, &mut resolver),
            "\x1b[38;2;0;255;0mx\x1b[0m"
        );
    }

    #[test]
    fn conditional_groups_follow_non_empty_variables() {
        let mut map = MapContext::new();
        map.set_literal("on", "yes");
        map.set_literal("off", "");
        map.set_template("styled", "[ok](bold)");
        assert_eq!(expand_with_map("(A$on)(B$off)", &mut map), "Ayes");
        assert_eq!(expand_with_map("$on( B$off)", &mut map), "yes");
        assert_eq!(
            expand_with_map("($styled$on)![$styled]($style)", &mut map),
            "\x1b[1mok\x1b[0myes!\x1b[1mok\x1b[0m"
        );
        // A group whose only variable is injected empty via a template vanishes.
        map.set_template("empty_template", "$off");
        assert_eq!(expand_with_map("(gone$empty_template)", &mut map), "");
        // Nested groups: the inner empty variable omits the inner group, which
        // makes the outer group empty too.
        assert_eq!(expand_with_map("X((a$off))Y", &mut map), "XY");
        assert_eq!(expand_with_map("X((a$on))Y", &mut map), "XayesY");
    }

    #[test]
    fn style_variables_are_resolved_in_style_expressions() {
        let palette = palette();
        let mut map = MapContext::new();
        map.set_literal("branch", "main");
        map.set_style("style", "bold fg:blue");
        assert_eq!(
            expand_with("[$branch]($style) ", &palette, &mut map),
            "\x1b[1;38;2;122;162;247mmain\x1b[0m "
        );
        // A group wrapping a styled variable is still conditional on the var.
        assert_eq!(
            expand_with("([$branch]($style) )", &palette, &mut map),
            "\x1b[1;38;2;122;162;247mmain\x1b[0m "
        );
    }

    #[test]
    fn escaped_metacharacters_are_literal() {
        let mut map = MapContext::new();
        map.set_literal("foo", "X");
        assert_eq!(
            expand_with_map(r"\$foo \[bar\] \(baz\) \\", &mut map),
            "$foo [bar] (baz) \\"
        );
        assert_eq!(expand_with_map("[a\\]b](bold)", &mut map), "\x1b[1ma]b\x1b[0m");
    }

    #[test]
    fn line_break_and_fill_rendering() {
        let palette = palette();
        let mut map = MapContext::new();
        assert_eq!(expand_with("a$line_breakb", &palette, &mut map), "a\nb");
        assert_eq!(expand_with("a$fillb", &palette, &mut map), "a\u{1f}b");
        assert_eq!(resolve_fill("a\u{1f}b", None), "a b");
        assert_eq!(resolve_fill("a\u{1f}b", Some(10)), "a        b");
        let rendered = render_format("$x$fill!", &palette, &mut map, Some(6));
        assert_eq!(rendered.ansi, "     !");
        assert_eq!(rendered.width(), 6);
    }

    #[test]
    fn rendered_prompt_tracks_plain_text_and_width() {
        let prompt = RenderedPrompt::from_ansi("\x1b[31mab\x1b[0m\n\x1b[1mcd\x1b[0m");
        assert_eq!(prompt.plain, "ab\ncd");
        assert_eq!(prompt.width(), 2);
        assert_eq!(prompt.total_width(), 4);
    }

    #[test]
    fn unmatched_delimiters_degrade_to_literals() {
        let palette = palette();
        let mut map = MapContext::new();
        assert_eq!(expand_with("[unterminated", &palette, &mut map), "[unterminated");
        assert_eq!(expand_with("(unterminated $x", &palette, &mut map), "(unterminated ");
        assert_eq!(expand_with("trailing $", &palette, &mut map), "trailing $");
    }
}
