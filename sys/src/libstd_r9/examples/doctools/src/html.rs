//! HTML and roff converters: `htmlfmt`, `htmlroff`, `troff2html`,
//! `html2ms`, `ms2html`, `deroff` and `proof`.

use crate::troff::MacroPackage;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Token {
    Text(String),
    Start(String),
    End(String),
}

pub fn tokenize(html: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        if start > 0 {
            tokens.push(Token::Text(decode_entities(&rest[..start])));
        }
        let Some(end) = rest[start..].find('>') else { break };
        let tag = rest[start + 1..start + end].trim();
        rest = &rest[start + end + 1..];
        if tag.starts_with('!') || tag.starts_with('?') {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            tokens.push(Token::End(name.split_whitespace().next().unwrap_or("").to_ascii_lowercase()));
        } else {
            let name = tag.split_whitespace().next().unwrap_or("").trim_end_matches('/');
            tokens.push(Token::Start(name.to_ascii_lowercase()));
        }
    }
    if !rest.is_empty() {
        tokens.push(Token::Text(decode_entities(rest)));
    }
    tokens
}

pub fn decode_entities(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        let mut entity = String::new();
        while let Some(&next) = chars.peek() {
            if next == ';' || entity.len() > 12 {
                break;
            }
            entity.push(next);
            chars.next();
        }
        if chars.peek() == Some(&';') {
            chars.next();
        }
        match entity.as_str() {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            "nbsp" => out.push(' '),
            "copy" => out.push('©'),
            "mdash" => out.push('—'),
            "ndash" => out.push('–'),
            other if other.starts_with('#') => {
                let number = if let Some(hex) = other.strip_prefix("#x").or_else(|| other.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    other[1..].parse().ok()
                };
                out.push(number.and_then(char::from_u32).unwrap_or('\u{FFFD}'));
            }
            other => {
                out.push('&');
                out.push_str(other);
                out.push(';');
            }
        }
    }
    out
}

pub fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    for token in tokenize(html) {
        if let Token::Text(text) = token {
            out.push_str(&text);
        }
    }
    out
}

pub fn htmlfmt(html: &str, width: usize) -> String {
    let width = width.max(20);
    let mut lines: Vec<String> = Vec::new();
    let mut paragraph = String::new();
    let mut heading = 0u8;
    let mut preformatted = false;
    let mut list_item = false;
    let flush = |lines: &mut Vec<String>, paragraph: &mut String, width: usize| {
        if paragraph.is_empty() {
            return;
        }
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if line.chars().count() + word.chars().count() + 1 > width && !line.is_empty() {
                lines.push(line.clone());
                line.clear();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        if !line.is_empty() {
            lines.push(line);
        }
        paragraph.clear();
    };
    for token in tokenize(html) {
        match token {
            Token::Text(text) => {
                if preformatted {
                    for line in text.lines() {
                        lines.push(line.to_string());
                    }
                } else {
                    if list_item && paragraph.is_empty() {
                        paragraph.push_str("* ");
                        list_item = false;
                    }
                    paragraph.push_str(&text);
                }
            }
            Token::Start(name) => match name.as_str() {
                "title" | "head" | "style" | "script" => {}
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    flush(&mut lines, &mut paragraph, width);
                    heading = name[1..].parse().unwrap_or(1);
                }
                "p" | "div" | "blockquote" => {
                    flush(&mut lines, &mut paragraph, width);
                }
                "br" => {
                    flush(&mut lines, &mut paragraph, width);
                }
                "li" => {
                    flush(&mut lines, &mut paragraph, width);
                    list_item = true;
                }
                "pre" => {
                    flush(&mut lines, &mut paragraph, width);
                    preformatted = true;
                }
                _ => {}
            },
            Token::End(name) => match name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    flush(&mut lines, &mut paragraph, width);
                    let text = lines.pop().unwrap_or_default();
                    let text = if heading <= 2 { text.to_uppercase() } else { text };
                    lines.push(text);
                    lines.push(String::new());
                }
                "p" | "div" | "blockquote" => {
                    flush(&mut lines, &mut paragraph, width);
                    lines.push(String::new());
                }
                "li" => {
                    flush(&mut lines, &mut paragraph, width);
                }
                "pre" => {
                    preformatted = false;
                    lines.push(String::new());
                }
                _ => {}
            },
        }
    }
    flush(&mut lines, &mut paragraph, width);
    let mut out = String::new();
    let mut previous_blank = true;
    for line in lines {
        if line.is_empty() {
            if !previous_blank {
                out.push('\n');
            }
            previous_blank = true;
        } else {
            out.push_str(&line);
            out.push('\n');
            previous_blank = false;
        }
    }
    out
}

pub fn htmlroff(html: &str, package: MacroPackage) -> String {
    let mut out = String::new();
    let mut paragraph = String::new();
    let mut in_title = false;
    let mut heading: Option<u8> = None;
    let mut pre = false;
    let flush = |out: &mut String, paragraph: &mut String, package: MacroPackage| {
        if !paragraph.trim().is_empty() {
            if package != MacroPackage::None {
                out.push_str(".PP\n");
            }
            out.push_str(paragraph.trim());
            out.push('\n');
        }
        paragraph.clear();
    };
    for token in tokenize(html) {
        match token {
            Token::Text(text) => {
                if in_title {
                    out.push_str(&format!(".TL\n{}\n", text.trim()));
                    in_title = false;
                } else if let Some(level) = heading.take() {
                    out.push_str(if level <= 2 { ".SH\n" } else { ".SS\n" });
                    out.push_str(text.trim());
                    out.push('\n');
                } else if pre {
                    out.push_str(&text);
                } else {
                    paragraph.push_str(&text);
                }
            }
            Token::Start(name) => match name.as_str() {
                "title" => in_title = true,
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    flush(&mut out, &mut paragraph, package);
                    heading = Some(name[1..].parse().unwrap_or(1));
                }
                "p" | "div" => flush(&mut out, &mut paragraph, package),
                "li" => {
                    flush(&mut out, &mut paragraph, package);
                    out.push_str(".IP \\(bu\n");
                }
                "br" => {
                    out.push_str(".br\n");
                }
                "pre" => {
                    flush(&mut out, &mut paragraph, package);
                    out.push_str(".nf\n");
                    pre = true;
                }
                _ => {}
            },
            Token::End(name) => match name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    out.push_str(".br\n");
                }
                "p" | "div" | "li" => flush(&mut out, &mut paragraph, package),
                "pre" => {
                    out.push_str(".fi\n");
                    pre = false;
                }
                _ => {}
            },
        }
    }
    flush(&mut out, &mut paragraph, package);
    out
}

pub fn html2ms(html: &str) -> String {
    htmlroff(html, MacroPackage::Ms)
}

pub fn troff2html(roff: &str) -> String {
    let mut out = String::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut in_paragraph = false;
    let mut list_open = false;
    let mut pre = false;
    let lines: Vec<&str> = roff.lines().collect();
    let mut index = 0;
    let flush = |out: &mut String, paragraph: &mut Vec<String>, in_paragraph: &mut bool| {
        if paragraph.is_empty() {
            return;
        }
        let text = escape_html(&paragraph.join(" "));
        if *in_paragraph {
            out.push_str(&format!("<p>{text}</p>\n"));
        } else {
            out.push_str(&format!("{text}<br>\n"));
        }
        paragraph.clear();
        *in_paragraph = false;
    };
    let close_list = |out: &mut String, list_open: &mut bool| {
        if *list_open {
            out.push_str("</ul>\n");
            *list_open = false;
        }
    };
    while index < lines.len() {
        let line = lines[index];
        if let Some(rest) = line.strip_prefix('.') {
            let (name, argument) = match rest.split_once(char::is_whitespace) {
                Some((name, argument)) => (name, argument.trim()),
                None => (rest, ""),
            };
            match name {
                "TL" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    let title = lines.get(index + 1).copied().unwrap_or(argument);
                    out.push_str(&format!("<h1>{}</h1>\n", escape_html(title.trim())));
                    index += 1;
                }
                "TH" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    let title = argument.split_whitespace().next().unwrap_or(argument);
                    out.push_str(&format!("<h1>{}</h1>\n", escape_html(title)));
                }
                "SH" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    close_list(&mut out, &mut list_open);
                    out.push_str(&format!("<h2>{}</h2>\n", escape_html(argument)));
                }
                "SS" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    out.push_str(&format!("<h3>{}</h3>\n", escape_html(argument)));
                }
                "PP" | "LP" | "P" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    in_paragraph = true;
                }
                "IP" | "TP" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    if !list_open {
                        out.push_str("<ul>\n");
                        list_open = true;
                    }
                    let tag = unescape_roff(argument);
                    out.push_str(&format!("<li>{}</li>\n", escape_html(&tag)));
                }
                "B" | "I" | "BR" | "IR" | "BI" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    out.push_str(&format!("<p><b>{}</b></p>\n", escape_html(argument)));
                }
                "nf" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    close_list(&mut out, &mut list_open);
                    out.push_str("<pre>\n");
                    pre = true;
                }
                "fi" => {
                    out.push_str("</pre>\n");
                    pre = false;
                }
                "AU" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    let author = lines.get(index + 1).copied().unwrap_or("");
                    out.push_str(&format!("<p><i>{}</i></p>\n", escape_html(author.trim())));
                    index += 1;
                }
                "AB" => {
                    flush(&mut out, &mut paragraph, &mut in_paragraph);
                    out.push_str("<h3>Abstract</h3>\n");
                }
                _ => {}
            }
        } else if pre {
            out.push_str(&escape_html(line));
            out.push('\n');
        } else if !line.trim().is_empty() {
            paragraph.push(unescape_roff(line));
        }
        index += 1;
    }
    flush(&mut out, &mut paragraph, &mut in_paragraph);
    close_list(&mut out, &mut list_open);
    out
}

pub fn ms2html(ms: &str) -> String {
    troff2html(ms)
}

pub fn deroff(roff: &str) -> String {
    let mut out = String::new();
    for line in roff.lines() {
        if let Some(rest) = line.strip_prefix('.') {
            let (name, argument) = match rest.split_once(char::is_whitespace) {
                Some((name, argument)) => (name, argument.trim()),
                None => (rest, ""),
            };
            match name {
                "SH" | "SS" | "TH" | "TL" | "NH" => {
                    out.push_str(&unescape_roff(argument));
                    out.push('\n');
                }
                "B" | "I" | "BR" | "IR" | "BI" => {
                    out.push_str(&unescape_roff(argument));
                    out.push('\n');
                }
                _ => {}
            }
        } else if !line.trim().is_empty() {
            out.push_str(&unescape_roff(line));
            out.push('\n');
        }
    }
    out
}

pub fn unescape_roff(line: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '\\' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        index += 1;
        let Some(&next) = chars.get(index) else { break };
        match next {
            '-' => {
                out.push('-');
                index += 1;
            }
            'e' => {
                out.push('\\');
                index += 1;
            }
            '(' => {
                let name: String = chars[index + 1..(index + 3).min(chars.len())].iter().collect();
                out.push_str(match name.as_str() {
                    "em" => "—",
                    "en" => "–",
                    "bu" => "•",
                    "co" => "©",
                    "rg" => "®",
                    "lq" => "“",
                    "rq" => "”",
                    _ => "",
                });
                index += 3;
            }
            '[' => {
                let start = index + 1;
                while index < chars.len() && chars[index] != ']' {
                    index += 1;
                }
                let name: String = chars[start..index.min(chars.len())].iter().collect();
                out.push_str(match name.as_str() {
                    "em" => "—",
                    "en" => "–",
                    "bu" => "•",
                    _ => "",
                });
                index += 1;
            }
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
            '*' => {
                index += 1;
                if chars.get(index) == Some(&'(') {
                    let name: String = chars[index + 1..(index + 3).min(chars.len())].iter().collect();
                    out.push_str(match name.as_str() {
                        "lq" => "“",
                        "rq" => "”",
                        _ => "",
                    });
                    index += 3;
                } else {
                    index += 1;
                }
            }
            '\\' => {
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

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProofIssue {
    Overlong { line: usize, length: usize },
    DoubleSpace { line: usize },
    TrailingSpace { line: usize },
    RepeatedWord { line: usize, word: String },
    Unbalanced { line: usize },
}

pub fn proof(text: &str, width: usize) -> Vec<ProofIssue> {
    let mut issues = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let length = line.chars().count();
        if length > width {
            issues.push(ProofIssue::Overlong { line: number, length });
        }
        if line.contains("  ") {
            issues.push(ProofIssue::DoubleSpace { line: number });
        }
        if line.ends_with(' ') || line.ends_with('\t') {
            issues.push(ProofIssue::TrailingSpace { line: number });
        }
        if line.matches('(').count() != line.matches(')').count()
            || line.matches('"').count() % 2 != 0
        {
            issues.push(ProofIssue::Unbalanced { line: number });
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        for pair in words.windows(2) {
            if pair[0].eq_ignore_ascii_case(pair[1]) && !pair[0].is_empty() {
                issues.push(ProofIssue::RepeatedWord { line: number, word: pair[0].to_string() });
            }
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::{
        ProofIssue, decode_entities, deroff, html2ms, htmlfmt, htmlroff, ms2html, proof,
        strip_tags, troff2html,
    };
    use crate::troff::MacroPackage;

    const HTML: &str = "<html><head><title>Test</title></head><body>\
        <h1>Heading</h1><p>First paragraph with <b>bold</b> text.</p>\
        <ul><li>one</li><li>two</li></ul><pre>pre text\n  indented</pre></body></html>";

    #[test]
    fn entities_and_tags_are_handled() {
        assert_eq!(decode_entities("a &amp; b &lt;c&gt; &#65; &nbsp;"), "a & b <c> A  ");
        assert_eq!(strip_tags("<p>Hello</p> <b>world</b>"), "Hello world");
    }

    #[test]
    fn htmlfmt_wraps_and_formats() {
        let text = htmlfmt(HTML, 40);
        assert!(text.contains("HEADING"));
        assert!(text.contains("* one"));
        assert!(text.contains("pre text"));
        assert!(text.lines().all(|line| line.chars().count() <= 40));
    }

    #[test]
    fn htmlroff_emits_ms_and_man_macros() {
        let output = htmlroff(HTML, MacroPackage::Ms);
        assert!(output.contains(".TL"));
        assert!(output.contains(".SH"));
        assert!(output.contains(".PP"));
        assert!(output.contains(".IP"));
        assert!(html2ms(HTML).contains(".PP"));
        let man = htmlroff(HTML, MacroPackage::Man);
        assert!(man.contains(".SH"));
    }

    #[test]
    fn troff_to_html_round_trips_headings_and_paragraphs() {
        let roff = ".TH TEST 1\n.SH NAME\ntest \\- a program\n.PP\nBody text.\n.IP \\-f\nA flag.\n";
        let html = troff2html(roff);
        assert!(html.contains("<h1>TEST</h1>"));
        assert!(html.contains("<h2>NAME</h2>"));
        assert!(html.contains("<p>Body text.</p>") || html.contains("Body text."));
        assert!(html.contains("<li>"));
        assert!(ms2html(".TL\nTitle\n.PP\nText").contains("<h1>Title</h1>"));
    }

    #[test]
    fn deroff_strips_requests_and_escapes() {
        let text = deroff(".TH TEST 1\n.SH NAME\ntest \\- a program\n.PP\nBody \\fBbold\\fP text.\n");
        assert!(text.contains("TEST"));
        assert!(text.contains("test - a program"));
        assert!(text.contains("Body bold text."));
        assert!(!text.contains(".PP"));
    }

    #[test]
    fn proof_finds_style_problems() {
        let issues = proof("This line is far too long for the configured width.\nDouble  space here.\nnn repeated repeated word\n(trailing \n", 20);
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::Overlong { .. })));
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::DoubleSpace { .. })));
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::RepeatedWord { .. })));
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::Unbalanced { .. })));
    }
}
