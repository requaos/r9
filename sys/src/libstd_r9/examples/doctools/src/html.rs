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
    for token in html5gum_tokens(html) {
        match token {
            html5gum::Token::StartTag(tag) => tokens.push(Token::Start(
                String::from_utf8_lossy(tag.name.as_ref()).to_ascii_lowercase(),
            )),
            html5gum::Token::EndTag(tag) => tokens
                .push(Token::End(String::from_utf8_lossy(tag.name.as_ref()).to_ascii_lowercase())),
            html5gum::Token::String(text) => {
                tokens.push(Token::Text(String::from_utf8_lossy(text.value.as_ref()).into_owned()))
            }
            html5gum::Token::Comment(_)
            | html5gum::Token::Doctype(_)
            | html5gum::Token::ProcessingInstruction(_)
            | html5gum::Token::Error(_) => {}
        }
    }
    tokens
}

fn html5gum_tokens(html: &str) -> Vec<html5gum::Token<()>> {
    let mut emitter = html5gum::DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    html5gum::Tokenizer::new_with_emitter(html, emitter).flatten().collect()
}

pub fn decode_entities(text: &str) -> String {
    let escaped = text.replace('<', "&lt;");
    let mut out = String::new();
    for token in html5gum_tokens(&escaped) {
        if let html5gum::Token::String(text) = token {
            out.push_str(&String::from_utf8_lossy(text.value.as_ref()));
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
    let mut skipped = 0usize;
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
                if skipped > 0 {
                    continue;
                }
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
                "title" | "head" | "style" | "script" => skipped += 1,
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
                "title" | "head" | "style" | "script" => {
                    skipped = skipped.saturating_sub(1);
                }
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
    let mut skipped = 0usize;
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
                } else if skipped > 0 {
                    continue;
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
                "head" | "style" | "script" => skipped += 1,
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
                "head" | "style" | "script" => skipped = skipped.saturating_sub(1),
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
                    while index < chars.len()
                        && (chars[index].is_ascii_digit() || "+-".contains(chars[index]))
                    {
                        index += 1;
                    }
                }
            }
            '*' => {
                index += 1;
                if chars.get(index) == Some(&'(') {
                    let name: String =
                        chars[index + 1..(index + 3).min(chars.len())].iter().collect();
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
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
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
        ProofIssue, Token, decode_entities, deroff, html2ms, htmlfmt, htmlroff, ms2html, proof,
        strip_tags, tokenize, troff2html,
    };
    use crate::troff::MacroPackage;

    const HTML: &str = "<html><head><title>Test</title></head><body>\
        <h1>Heading</h1><p>First paragraph with <b>bold</b> text.</p>\
        <ul><li>one</li><li>two</li></ul><pre>pre text\n  indented</pre></body></html>";

    #[test]
    fn entities_and_tags_are_handled() {
        assert_eq!(decode_entities("a &amp; b &lt;c&gt; &#65; &nbsp;"), "a & b <c> A \u{a0}");
        assert_eq!(strip_tags("<p>Hello</p> <b>world</b>"), "Hello world");
        assert_eq!(decode_entities("&mdash; &copy; &#x2603; &#65; &euro;"), "— © ☃ A €");
    }

    #[test]
    fn html5_tokens_handle_quoted_gt_comments_and_rawtext() {
        let tokens =
            tokenize("<a title=\"a > b\">x</a><!--hidden--><script>if (a < b) {}</script>");
        assert!(matches!(&tokens[0], Token::Start(name) if name == "a"));
        assert!(tokens.iter().any(|token| matches!(token, Token::Text(text) if text == "x")));
        assert!(
            !tokens
                .iter()
                .any(|token| matches!(token, Token::Text(text) if text.contains("hidden")))
        );
        assert!(
            tokens.iter().any(|token| matches!(token, Token::Text(text) if text.contains("a < b")))
        );
        let formatted =
            htmlfmt("<script>document.write('<p>no</p>')</script><style>p{}</style><p>yes</p>", 40);
        assert!(formatted.contains("yes"));
        assert!(!formatted.contains("document.write") && !formatted.contains("p{}"));
    }

    #[test]
    fn html5_entities_reach_htmlfmt_and_html2ms() {
        let formatted = htmlfmt("<p>&mdash; &copy; &#x2603;</p>", 40);
        assert!(formatted.contains("— © ☃"), "{formatted:?}");
        assert!(html2ms("<p>&mdash; &copy; &#x2603;</p>").contains("— © ☃"));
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
        let text =
            deroff(".TH TEST 1\n.SH NAME\ntest \\- a program\n.PP\nBody \\fBbold\\fP text.\n");
        assert!(text.contains("TEST"));
        assert!(text.contains("test - a program"));
        assert!(text.contains("Body bold text."));
        assert!(!text.contains(".PP"));
    }

    #[test]
    fn proof_finds_style_problems() {
        let issues = proof(
            "This line is far too long for the configured width.\nDouble  space here.\nnn repeated repeated word\n(trailing \n",
            20,
        );
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::Overlong { .. })));
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::DoubleSpace { .. })));
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::RepeatedWord { .. })));
        assert!(issues.iter().any(|issue| matches!(issue, ProofIssue::Unbalanced { .. })));
    }
}
