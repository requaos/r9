//! The Plan 9 `troff` core: requests, string and number registers, user
//! macros, fill/no-fill, and the `-ms` and `-man` macro packages.  Output
//! is the device-independent intermediate that `tr2post` consumes.

use std::collections::BTreeMap;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MacroPackage {
    None,
    Ms,
    Man,
}

#[derive(Copy, Clone, Debug)]
pub struct Options {
    pub package: MacroPackage,
    pub line_length: usize,
    pub page_length: usize,
    pub indent: usize,
    pub point_size: i32,
}

impl Default for Options {
    fn default() -> Self {
        Self { package: MacroPackage::None, line_length: 65, page_length: 66, indent: 0, point_size: 10 }
    }
}

pub struct Troff {
    pub options: Options,
    pub strings: BTreeMap<String, String>,
    pub registers: BTreeMap<String, i32>,
    pub macros: BTreeMap<String, Vec<String>>,
    pub pages: Vec<String>,
    page: String,
    page_number: u32,
    vertical: i32,
    indent: usize,
    line_length: usize,
    fill: bool,
    point_size: i32,
    pending_paragraph: bool,
    pending_title: bool,
    pending_heading: Option<(u8, bool)>,
    pending_author: bool,
    in_abstract: bool,
    abstract_lines: Vec<String>,
    last_condition: bool,
    depth: usize,
}

const PAGE_MARGIN_TOP: i32 = 720;
const PAGE_MARGIN_LEFT: i32 = 720;

impl Troff {
    pub fn new(options: Options) -> Self {
        let mut troff = Self {
            options,
            strings: BTreeMap::new(),
            registers: BTreeMap::new(),
            macros: BTreeMap::new(),
            pages: Vec::new(),
            page: String::new(),
            page_number: 1,
            vertical: 0,
            indent: options.indent,
            line_length: options.line_length,
            fill: true,
            point_size: options.point_size,
            pending_paragraph: false,
            pending_title: false,
            pending_heading: None,
            pending_author: false,
            in_abstract: false,
            abstract_lines: Vec::new(),
            last_condition: false,
            depth: 0,
        };
        troff.strings.insert("R".into(), "®".into());
        troff.strings.insert("Tm".into(), "™".into());
        troff.strings.insert("lq".into(), "“".into());
        troff.strings.insert("rq".into(), "”".into());
        troff.strings.insert("em".into(), "—".into());
        troff.strings.insert("en".into(), "–".into());
        troff.strings.insert("bu".into(), "•".into());
        troff.registers.insert(".l".into(), options.line_length as i32);
        troff.registers.insert(".i".into(), options.indent as i32);
        troff.registers.insert(".p".into(), options.page_length as i32);
        troff
    }

    pub fn run(&mut self, input: &str) -> String {
        let lines: Vec<String> = input.lines().map(str::to_string).collect();
        self.process_lines(&lines);
        self.finish();
        let mut out = String::from("x T r9\nx res 720 1 1\nx init\n");
        for (index, page) in self.pages.iter().enumerate() {
            out.push_str(&format!("p {}\n", index + 1));
            out.push_str(page);
        }
        out
    }

    fn process_lines(&mut self, lines: &[String]) {
        let mut index = 0;
        while index < lines.len() {
            let line = &lines[index];
            if let Some(definition) = line.strip_prefix(".de ") {
                let name = definition.split_whitespace().next().unwrap_or("").to_string();
                let mut body = Vec::new();
                index += 1;
                while index < lines.len() && !lines[index].starts_with("..") {
                    body.push(lines[index].clone());
                    index += 1;
                }
                self.macros.insert(name, body);
                index += 1;
                continue;
            }
            self.process_line(line);
            index += 1;
        }
    }

    fn process_line(&mut self, raw: &str) {
        if self.depth > 32 {
            return;
        }
        if let Some(rest) = raw.strip_prefix('.') {
            self.request(rest);
        } else if let Some(rest) = raw.strip_prefix('\'') {
            self.request(rest);
        } else {
            self.text_line(raw);
        }
    }

    fn text_line(&mut self, raw: &str) {
        if self.pending_title {
            self.pending_title = false;
            let title = self.expand(raw);
            self.emit_line(&title, 2, 1);
            self.blank(2);
            return;
        }
        if self.pending_author {
            self.pending_author = false;
            let author = self.expand(raw);
            self.emit_line(&author, 1, 1);
            self.blank(1);
            return;
        }
        if let Some((level, numbered)) = self.pending_heading.take() {
            let text = self.expand(raw);
            let label = if numbered { format!("{}  {text}", self.next_heading()) } else { text };
            let _ = level;
            self.emit_line(&label, 2, 1);
            self.blank(1);
            return;
        }
        if self.in_abstract {
            self.abstract_lines.push(self.expand(raw));
            return;
        }
        let text = self.expand(raw);
        if text.is_empty() {
            self.blank(1);
            return;
        }
        if self.fill {
            self.fill_text(&text);
        } else {
            self.emit_line(&text, 1, 1);
        }
    }

    fn next_heading(&mut self) -> i32 {
        let counter = self.registers.entry("nh".into()).or_insert(0);
        *counter += 1;
        *counter
    }

    fn request(&mut self, raw: &str) {
        let raw = raw.trim();
        if raw.is_empty() {
            return;
        }
        let (name, rest) = match raw.split_once(char::is_whitespace) {
            Some((name, rest)) => (name, rest.trim()),
            None => (raw, ""),
        };
        if let Some(body) = self.macros.get(name).cloned() {
            let args: Vec<&str> = rest.split_whitespace().collect();
            let expanded: Vec<String> = body
                .iter()
                .map(|line| {
                    let mut line = line.clone();
                    for (index, arg) in args.iter().enumerate() {
                        line = line.replace(&format!("\\${}", index + 1), arg);
                    }
                    line
                })
                .collect();
            self.depth += 1;
            self.process_lines(&expanded);
            self.depth -= 1;
            return;
        }
        match name {
            "de" => {}
            "ds" => {
                let (key, value) = split_arg(rest);
                self.strings.insert(key.to_string(), self.expand(value));
            }
            "as" => {
                let (key, value) = split_arg(rest);
                let expanded = self.expand(value);
                self.strings.entry(key.to_string()).or_default().push_str(&expanded);
            }
            "rm" => {
                for key in rest.split_whitespace() {
                    self.strings.remove(key);
                    self.macros.remove(key);
                }
            }
            "nr" => {
                let mut fields = rest.split_whitespace();
                let key = fields.next().unwrap_or("");
                let value = fields.next().unwrap_or("0");
                let parsed = self.number(value);
                let entry = self.registers.entry(key.to_string()).or_insert(0);
                if let Some(increment) = value.strip_prefix('+') {
                    *entry += increment.parse::<i32>().unwrap_or(0);
                } else if value.starts_with('-') && value.len() > 1 {
                    *entry += value.parse::<i32>().unwrap_or(0);
                } else {
                    *entry = parsed;
                }
            }
            "if" => {
                let (condition, rest) = Self::split_condition(rest);
                let truth = self.condition(condition);
                self.last_condition = truth;
                if truth {
                    self.process_line(rest);
                }
            }
            "ie" => {
                let (condition, rest) = Self::split_condition(rest);
                let truth = self.condition(condition);
                self.last_condition = truth;
                if truth {
                    self.process_line(rest);
                }
            }
            "el" => {
                if !self.last_condition {
                    self.process_line(rest);
                }
            }
            "bp" => self.page_break(),
            "sp" => {
                let count = self.number(rest).max(0);
                self.blank(count as usize);
            }
            "br" => {}
            "fi" => self.fill = true,
            "nf" => self.fill = false,
            "in" => {
                self.indent = self.number(rest).max(0) as usize;
                self.registers.insert(".i".into(), self.indent as i32);
            }
            "ll" => {
                self.line_length = self.number(rest).max(1) as usize;
                self.registers.insert(".l".into(), self.line_length as i32);
            }
            "po" | "pl" | "vs" | "ls" | "ad" | "na" | "hy" | "nh" | "ce" | "ti" => {}
            "ps" => {
                let size = self.number(rest);
                if size > 0 {
                    self.point_size = size;
                }
            }
            "ft" => {}
            "tl" => {
                let title = self.title_line(rest);
                self.emit_line(&title, 1, 1);
            }
            "TH" => {
                let fields: Vec<&str> = rest.split_whitespace().collect();
                let title = fields.first().copied().unwrap_or("").to_uppercase();
                let section = fields.get(1).copied().unwrap_or("");
                let header = if section.is_empty() { title } else { format!("{title}({section})") };
                self.emit_line(&format!("r9 manual — {header}"), 2, 1);
                self.blank(1);
            }
            "SH" => {
                self.flush_paragraph();
                let text = self.expand(rest);
                self.emit_line(&text, 2, 1);
                self.blank(1);
            }
            "SS" => {
                self.flush_paragraph();
                let text = self.expand(rest);
                self.emit_line(&format!("  {text}"), 1, 1);
                self.blank(1);
            }
            "TP" => {
                self.flush_paragraph();
                self.indent += 5;
            }
            "IP" => {
                self.flush_paragraph();
                let tag = self.expand(rest);
                if !tag.is_empty() {
                    self.emit_line(&format!("  {tag}"), 1, 1);
                }
                self.indent += 5;
            }
            "RS" => self.indent += 5,
            "RE" => self.indent = self.indent.saturating_sub(5),
            "PP" | "LP" | "P" => {
                self.flush_paragraph();
                self.blank(1);
                self.indent = self.options.indent;
            }
            "brk" => self.flush_paragraph(),
            "B" | "BR" | "BI" | "I" | "IR" | "IB" => {
                self.flush_paragraph();
                let text = self.expand(rest);
                self.emit_line(&text, if name.starts_with('B') { 2 } else { 3 }, 1);
            }
            "TL" => {
                self.flush_paragraph();
                self.pending_title = true;
            }
            "AU" => {
                self.pending_author = true;
            }
            "AI" => {
                self.flush_paragraph();
            }
            "AB" => {
                self.flush_paragraph();
                self.in_abstract = true;
                self.abstract_lines.clear();
                self.emit_line("ABSTRACT", 2, 1);
            }
            "AE" => {
                self.in_abstract = false;
                let lines = std::mem::take(&mut self.abstract_lines);
                self.indent += 4;
                for line in lines {
                    self.fill_text(&line);
                }
                self.flush_paragraph();
                self.indent = self.indent.saturating_sub(4);
                self.blank(1);
            }
            "NH" => {
                self.flush_paragraph();
                self.pending_heading = Some((1, true));
            }
            "QS" => {
                self.flush_paragraph();
                self.indent += 5;
            }
            "QE" => {
                self.flush_paragraph();
                self.indent = self.indent.saturating_sub(5);
                self.blank(1);
            }
            "so" => {}
            "cc" | "c2" | "tr" | "char" | "fchar" | "vchar" | "hcode" => {}
            _ => {}
        }
    }

    fn title_line(&mut self, raw: &str) -> String {
        let delimiter = raw.chars().next().unwrap_or('\'');
        let body = raw.trim_start_matches(delimiter).trim_end_matches(delimiter);
        let fields: Vec<&str> = body.split(delimiter).collect();
        match fields.as_slice() {
            [left, center, right] => format!("{left}\t{center}\t{right}"),
            [center] => center.to_string(),
            _ => body.to_string(),
        }
    }

    fn split_condition(raw: &str) -> (&str, &str) {
        let raw = raw.trim_start();
        let (condition, rest) = match raw.split_once(char::is_whitespace) {
            Some((condition, rest)) => (condition, rest.trim_start()),
            None => (raw, ""),
        };
        (condition, rest)
    }

    fn condition(&self, condition: &str) -> bool {
        let (negated, condition) = match condition.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, condition),
        };
        let value = match condition {
            "n" => true,
            "t" => false,
            "o" => true,
            "e" => false,
            other => self.number(other) > 0,
        };
        value != negated
    }

    fn number(&self, raw: &str) -> i32 {
        let raw = raw.trim();
        if raw.is_empty() {
            return 0;
        }
        let raw = raw.trim_start_matches('\\');
        if let Some(rest) = raw.strip_prefix('n') {
            let key = rest.trim_start_matches(['(', '[']).trim_end_matches([')', ']']);
            return *self.registers.get(key).unwrap_or(&0);
        }
        raw.parse().unwrap_or(0)
    }

    fn expand(&self, raw: &str) -> String {
        let mut out = String::new();
        let chars: Vec<char> = raw.chars().collect();
        let mut index = 0;
        while index < chars.len() {
            let ch = chars[index];
            if ch != '\\' {
                out.push(ch);
                index += 1;
                continue;
            }
            index += 1;
            let Some(&next) = chars.get(index) else { break };
            match next {
                'f' => {
                    index += 1;
                    if chars.get(index) == Some(&'(') {
                        index += 3;
                    } else if chars.get(index) == Some(&'[') {
                        while index < chars.len() && chars[index] != ']' {
                            index += 1;
                        }
                        index += 1;
                    } else {
                        index += 1;
                    }
                }
                's' => {
                    index += 1;
                    if chars.get(index) == Some(&'(') {
                        index += 3;
                    } else if chars.get(index) == Some(&'[') {
                        while index < chars.len() && chars[index] != ']' {
                            index += 1;
                        }
                        index += 1;
                    } else {
                        while index < chars.len() && (chars[index].is_ascii_digit() || "+-".contains(chars[index])) {
                            index += 1;
                        }
                    }
                }
                'n' => {
                    index += 1;
                    let key = if chars.get(index) == Some(&'(') {
                        let key: String = chars[index + 1..(index + 3).min(chars.len())].iter().collect();
                        index += 3;
                        key
                    } else if chars.get(index) == Some(&'[') {
                        let start = index + 1;
                        while index < chars.len() && chars[index] != ']' {
                            index += 1;
                        }
                        let key: String = chars[start..index].iter().collect();
                        index += 1;
                        key
                    } else {
                        let key = chars.get(index).copied().unwrap_or(' ').to_string();
                        index += 1;
                        key
                    };
                    out.push_str(&self.registers.get(&key).copied().unwrap_or(0).to_string());
                }
                '*' => {
                    index += 1;
                    let key = if chars.get(index) == Some(&'(') {
                        let key: String = chars[index + 1..(index + 3).min(chars.len())].iter().collect();
                        index += 3;
                        key
                    } else if chars.get(index) == Some(&'[') {
                        let start = index + 1;
                        while index < chars.len() && chars[index] != ']' {
                            index += 1;
                        }
                        let key: String = chars[start..index].iter().collect();
                        index += 1;
                        key
                    } else {
                        let key = chars.get(index).copied().unwrap_or(' ').to_string();
                        index += 1;
                        key
                    };
                    out.push_str(self.strings.get(&key).map(String::as_str).unwrap_or(""));
                }
                '(' => {
                    let name: String = chars[index + 1..(index + 3).min(chars.len())].iter().collect();
                    index += 3;
                    out.push_str(match name.as_str() {
                        "em" => "—",
                        "en" => "–",
                        "bu" => "•",
                        "co" => "©",
                        "rg" => "®",
                        "tm" => "™",
                        "lq" => "“",
                        "rq" => "”",
                        "aq" => "'",
                        "dq" => "\"",
                        "mi" => "−",
                        "pl" => "+",
                        "eq" => "=",
                        "**" => "*",
                        _ => "",
                    });
                }
                '[' => {
                    let start = index + 1;
                    while index < chars.len() && chars[index] != ']' {
                        index += 1;
                    }
                    let name: String = chars[start..index].iter().collect();
                    index += 1;
                    out.push_str(match name.as_str() {
                        "em" => "—",
                        "en" => "–",
                        "bu" => "•",
                        _ => "",
                    });
                }
                '\\' => {
                    out.push('\\');
                    index += 1;
                }
                ' ' => {
                    out.push(' ');
                    index += 1;
                }
                '&' => index += 1,
                '-' => {
                    out.push('-');
                    index += 1;
                }
                'e' => {
                    out.push('\\');
                    index += 1;
                }
                _ => {
                    out.push(next);
                    index += 1;
                }
            }
        }
        out
    }

    fn fill_text(&mut self, text: &str) {
        for line in text.split('\n') {
            let words: Vec<&str> = line.split_whitespace().collect();
            let mut current = String::new();
            for word in words {
                if current.is_empty() {
                    current.push_str(word);
                } else if current.chars().count() + 1 + word.chars().count() > self.line_length {
                    self.emit_line(&current, 1, 1);
                    current.clear();
                    current.push_str(word);
                } else {
                    current.push(' ');
                    current.push_str(word);
                }
            }
            if !current.is_empty() {
                self.emit_line(&current, 1, 1);
            }
        }
    }

    fn flush_paragraph(&mut self) {
        if self.pending_paragraph {
            self.pending_paragraph = false;
            self.blank(1);
        }
    }

    fn emit_line(&mut self, text: &str, font: u8, indent: usize) {
        let indent = if indent == 0 { self.indent } else { self.indent + (indent - 1) * 4 };
        let horizontal = PAGE_MARGIN_LEFT + indent as i32 * self.char_width();
        if self.vertical == 0 {
            self.vertical = PAGE_MARGIN_TOP;
        }
        self.page.push_str(&format!("s {}\n", self.point_size));
        self.page.push_str(&format!("f {font}\n"));
        self.page.push_str(&format!("H {horizontal}\n"));
        self.page.push_str(&format!("V {}\n", self.vertical));
        self.page.push_str(&format!("t{text}\n"));
        self.page.push_str("n\n");
        self.vertical += self.line_height();
    }

    fn char_width(&self) -> i32 {
        (self.point_size * 6).max(1)
    }

    fn line_height(&self) -> i32 {
        (self.point_size * 12).max(1)
    }

    fn blank(&mut self, lines: usize) {
        self.vertical += self.line_height() * lines as i32;
    }

    fn page_break(&mut self) {
        self.finish_page();
        self.page_number += 1;
    }

    fn finish_page(&mut self) {
        if !self.page.is_empty() {
            self.pages.push(std::mem::take(&mut self.page));
        }
        self.vertical = 0;
    }

    fn finish(&mut self) {
        if !self.page.is_empty() {
            self.finish_page();
        }
        if self.pages.is_empty() {
            self.pages.push(String::new());
        }
    }

    pub fn intermediate_pages(&self) -> &[String] {
        &self.pages
    }
}

fn split_arg(raw: &str) -> (&str, &str) {
    match raw.split_once(char::is_whitespace) {
        Some((key, value)) => (key, value.trim()),
        None => (raw, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::{MacroPackage, Options, Troff};

    fn run(package: MacroPackage, text: &str) -> String {
        Troff::new(Options { package, ..Options::default() }).run(text)
    }

    #[test]
    fn plain_text_fills_and_emits_dpost_intermediate() {
        let output = run(MacroPackage::None, "one two three\nfour five");
        assert!(output.starts_with("x T r9\n"));
        assert!(output.contains("p 1\n"));
        assert!(output.contains("tone two three"));
        assert!(output.contains("tfour five"));
    }

    #[test]
    fn no_fill_keeps_lines_and_wrapping_respects_ll() {
        let output = run(MacroPackage::None, ".nf\nfirst line\nsecond line\n.fi\n.ll 12\none two three four five six");
        assert!(output.contains("tfirst line"));
        assert!(output.contains("tsecond line"));
        let lines: Vec<&str> = output.lines().filter(|line| line.starts_with('t')).collect();
        assert!(lines.len() >= 3);
        for line in lines {
            assert!(line.len() <= 15, "{line}");
        }
    }

    #[test]
    fn strings_numbers_macros_and_conditions_work() {
        let text = ".ds who World\n.nr count 2\n.de greet\nHello \\*[who] \\$1\n..\n.greet there\n.nr count +3\nCount is \\n[count].\n.if n Visible\n.if t Hidden\n";
        let output = run(MacroPackage::None, text);
        assert!(output.contains("tHello World there"));
        assert!(output.contains("Count is 5."));
        assert!(output.contains("tVisible"));
        assert!(!output.contains("Hidden"));
    }

    #[test]
    fn man_macros_produce_headings_and_paragraphs() {
        let text = ".TH FOO 1\n.SH NAME\nfoo \\- a test\n.SH DESCRIPTION\n.PP\nThe description with a long sentence that should fill.\n.TP\n-fl\nA flag.\n";
        let output = run(MacroPackage::Man, text);
        assert!(output.contains("r9 manual — FOO(1)"));
        assert!(output.contains("tNAME"));
        assert!(output.contains("tfoo - a test"));
        assert!(output.contains("tDESCRIPTION"));
        assert!(output.contains("t-fl"));
    }

    #[test]
    fn ms_macros_emit_title_author_and_abstract() {
        let text = ".TL\nThe Title\n.AU\nA. Author\n.AB\nAbstract text.\n.AE\n.NH\nIntroduction\n.PP\nBody text.\n";
        let output = run(MacroPackage::Ms, text);
        assert!(output.contains("tThe Title"));
        assert!(output.contains("tA. Author"));
        assert!(output.contains("tABSTRACT"));
        assert!(output.contains("tAbstract text."));
        assert!(output.contains("t1  Introduction"));
        assert!(output.contains("tBody text."));
    }

    #[test]
    fn title_line_and_page_break() {
        let output = run(MacroPackage::Ms, ".tl 'left'center'right'\n.bp\nSecond page");
        assert!(output.contains("tleft\tcenter\tright"));
        assert!(output.contains("p 2\n"));
    }
}
