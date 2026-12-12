//! PostScript generation and page handling: `text2post`, `tr2post`,
//! `p9bitpost`, `postprint` and `postreverse`.

#[derive(Copy, Clone, Debug)]
pub struct PageOptions {
    pub width: f64,
    pub height: f64,
    pub font_size: f64,
    pub lines_per_page: usize,
}

impl Default for PageOptions {
    fn default() -> Self {
        Self { width: 612.0, height: 792.0, font_size: 10.0, lines_per_page: 60 }
    }
}

pub fn escape_ps(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

pub fn text2post(text: &str, title: &str) -> String {
    text2post_options(text, title, PageOptions::default())
}

pub fn text2post_options(text: &str, title: &str, options: PageOptions) -> String {
    let pages: Vec<&str> = text.split('\u{c}').collect();
    let mut out = String::new();
    out.push_str("%!PS-Adobe-3.0\n");
    out.push_str("%%Creator: r9 text2post\n");
    out.push_str(&format!("%%Title: {}\n", title.replace('\n', " ")));
    out.push_str(&format!("%%Pages: {}\n", pages.len()));
    out.push_str(&format!(
        "%%BoundingBox: 0 0 {} {}\n",
        options.width as i32, options.height as i32
    ));
    out.push_str("%%EndComments\n");
    out.push_str("/F { /Courier findfont exch scalefont setfont } bind def\n");
    out.push_str("/L { moveto show } bind def\n");
    for (page_number, page) in pages.iter().enumerate() {
        out.push_str(&format!("%%Page: {} {}\n", page_number + 1, page_number + 1));
        out.push_str(&format!("F {}\n", options.font_size));
        let mut y = options.height - 72.0;
        for (line_number, line) in page.lines().enumerate() {
            if line_number >= options.lines_per_page {
                break;
            }
            out.push_str(&format!("72 {y:.1} ({}) L\n", escape_ps(line)));
            y -= options.font_size * 1.2;
        }
        out.push_str("showpage\n");
    }
    out.push_str("%%Trailer\n%%EOF\n");
    out
}

struct TextOp {
    x: f64,
    y: f64,
    font: u8,
    size: f64,
    text: String,
}

/// Convert the device-independent intermediate from `troff` to PostScript.
pub fn tr2post(intermediate: &str) -> String {
    let mut pages: Vec<Vec<TextOp>> = Vec::new();
    let mut current: Vec<TextOp> = Vec::new();
    let mut x = 72.0;
    let mut y = 720.0;
    let mut font = 1u8;
    let mut size = 10.0f64;
    let mut page_seen = false;
    for line in intermediate.lines() {
        if let Some(rest) = line.strip_prefix("p ") {
            if page_seen {
                pages.push(std::mem::take(&mut current));
            }
            page_seen = true;
            let _ = rest;
            x = 72.0;
            y = 720.0;
        } else if let Some(rest) = line.strip_prefix("s ") {
            size = rest.trim().parse().unwrap_or(10.0);
        } else if let Some(rest) = line.strip_prefix("f ") {
            font = rest.trim().parse().unwrap_or(1);
        } else if let Some(rest) = line.strip_prefix("H ") {
            x = rest.trim().parse::<f64>().unwrap_or(720.0) / 10.0;
        } else if let Some(rest) = line.strip_prefix("V ") {
            y = 792.0 - rest.trim().parse::<f64>().unwrap_or(720.0) / 10.0;
        } else if let Some(rest) = line.strip_prefix('t') {
            current.push(TextOp { x, y, font, size, text: rest.to_string() });
        }
    }
    if page_seen || !current.is_empty() {
        pages.push(current);
    }
    if pages.is_empty() {
        pages.push(Vec::new());
    }
    let mut out = String::from("%!PS-Adobe-3.0\n%%Creator: r9 tr2post\n");
    out.push_str(&format!("%%Pages: {}\n", pages.len()));
    out.push_str("%%BoundingBox: 0 0 612 792\n%%EndComments\n");
    out.push_str("/F1 { /Times-Roman findfont exch scalefont setfont } bind def\n");
    out.push_str("/F2 { /Times-Bold findfont exch scalefont setfont } bind def\n");
    out.push_str("/F3 { /Times-Italic findfont exch scalefont setfont } bind def\n");
    out.push_str("/F4 { /Helvetica findfont exch scalefont setfont } bind def\n");
    out.push_str("/F5 { /Courier findfont exch scalefont setfont } bind def\n");
    for (index, page) in pages.iter().enumerate() {
        out.push_str(&format!("%%Page: {} {}\n", index + 1, index + 1));
        for op in page {
            out.push_str(&format!("F{} {:.1}\n", op.font, op.size));
            out.push_str(&format!(
                "{:.1} {:.1} moveto ({}) show\n",
                op.x,
                op.y,
                escape_ps(&op.text)
            ));
        }
        out.push_str("showpage\n");
    }
    out.push_str("%%Trailer\n%%EOF\n");
    out
}

/// Convert a simple bitmap-font dump to a PostScript glyph page.
pub fn p9bitpost(source: &str) -> String {
    let mut lines = source.lines();
    let header = lines.next().unwrap_or("bitmap 8 8 6");
    let fields: Vec<&str> = header.split_whitespace().collect();
    let height: i32 = fields.get(1).and_then(|value| value.parse().ok()).unwrap_or(8);
    let width: i32 = fields.get(2).and_then(|value| value.parse().ok()).unwrap_or(8);
    let mut out = String::from("%!PS-Adobe-3.0\n%%Creator: r9 p9bitpost\n%%Pages: 1\n");
    out.push_str("%%BoundingBox: 0 0 612 792\n%%EndComments\n%%Page: 1 1\n");
    let mut index = 0;
    for line in lines {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }
        let rune = fields[0];
        let rows = &fields[1..];
        let origin_x = 36 + (index % 16) * (width + 8);
        let origin_y = 700 - (index / 16) * (height + 24);
        out.push_str(&format!("% rune {rune}\n"));
        for (row, bits) in rows.iter().enumerate().take(height as usize) {
            let value = u32::from_str_radix(bits.trim_start_matches("0x"), 16).unwrap_or(0);
            for column in 0..width {
                if value & (1 << (width - 1 - column)) != 0 {
                    out.push_str(&format!(
                        "{} {} {} {} rectfill\n",
                        origin_x + column,
                        origin_y - row as i32,
                        1,
                        1
                    ));
                }
            }
        }
        index += 1;
    }
    out.push_str("showpage\n%%Trailer\n%%EOF\n");
    out
}

/// Add a page-size feature and job header to a PostScript document.
pub fn postprint(input: &str) -> String {
    let body = input.strip_prefix("%!PS-Adobe-3.0\n").unwrap_or(input);
    let mut out = String::from("%!PS-Adobe-3.0\n");
    out.push_str("%%Creator: r9 postprint\n");
    out.push_str("%%BeginFeature: *PageSize Letter\n");
    out.push_str("%%EndFeature\n");
    out.push_str(body);
    out
}

/// Reverse the `%%Page:` sections of a document.
pub fn postreverse(input: &str) -> String {
    let mut preamble = String::new();
    let mut pages: Vec<String> = Vec::new();
    let mut trailer = String::new();
    let mut current: Option<String> = None;
    let mut in_trailer = false;
    for line in input.lines() {
        if line.starts_with("%%Page: ") {
            if let Some(page) = current.take() {
                pages.push(page);
            }
            current = Some(format!("{line}\n"));
            in_trailer = false;
        } else if line.starts_with("%%Trailer") {
            if let Some(page) = current.take() {
                pages.push(page);
            }
            trailer.push_str(line);
            trailer.push('\n');
            in_trailer = true;
        } else if line.starts_with("%%EOF") {
            continue;
        } else if in_trailer {
            trailer.push_str(line);
            trailer.push('\n');
        } else if let Some(page) = &mut current {
            page.push_str(line);
            page.push('\n');
        } else {
            preamble.push_str(line);
            preamble.push('\n');
        }
    }
    if let Some(page) = current {
        pages.push(page);
    }
    pages.reverse();
    let mut out = preamble;
    for (index, page) in pages.into_iter().enumerate() {
        let mut lines = page.lines();
        let _ = lines.next();
        out.push_str(&format!("%%Page: {} {}\n", index + 1, index + 1));
        for line in lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&trailer);
    out.push_str("%%EOF\n");
    out
}

#[cfg(test)]
mod tests {
    use super::{escape_ps, p9bitpost, postprint, postreverse, text2post, tr2post};
    use crate::troff::{MacroPackage, Options, Troff};

    #[test]
    fn text2post_is_valid_postscript() {
        let output = text2post("Hello (world)\nSecond line", "test");
        assert!(output.starts_with("%!PS-Adobe-3.0"));
        assert!(output.contains("%%Pages: 1"));
        assert!(output.contains("(Hello \\(world\\)) L"));
        assert_eq!(output.matches("showpage").count(), 1);
        assert!(output.ends_with("%%EOF\n"));
        assert_eq!(escape_ps("a(b)c\\"), "a\\(b\\)c\\\\");
    }

    #[test]
    fn text2post_paginates_on_form_feed() {
        let output = text2post("one\u{c}two\u{c}three", "pages");
        assert_eq!(output.matches("showpage").count(), 3);
        assert!(output.contains("%%Page: 2 2"));
    }

    #[test]
    fn troff_intermediate_converts_to_postscript() {
        let intermediate = Troff::new(Options { package: MacroPackage::Man, ..Options::default() })
            .run(".TH TEST 1\n.SH NAME\ntest \\- a program\n");
        let output = tr2post(&intermediate);
        assert!(output.starts_with("%!PS-Adobe-3.0"));
        assert!(output.contains("showpage"));
        assert!(output.contains("TEST\\(1\\)"));
        assert!(output.contains("a program"));
        assert!(output.ends_with("%%EOF\n"));
    }

    #[test]
    fn postprint_and_reverse_keep_document_structure() {
        let print = postprint("%!PS-Adobe-3.0\n%%Page: 1 1\nshowpage\n%%Trailer\n%%EOF\n");
        assert!(print.contains("%%BeginFeature"));
        assert_eq!(print.matches("%!PS").count(), 1);
        let two = "%!PS-Adobe-3.0\n%%Pages: 2\n%%Page: 1 1\none\nshowpage\n%%Page: 2 2\ntwo\nshowpage\n%%Trailer\n%%EOF\n";
        let reversed = postreverse(two);
        let first = reversed.find("two").unwrap();
        let second = reversed.find("one").unwrap();
        assert!(first < second);
        assert_eq!(reversed.matches("%%Page: ").count(), 2);
    }

    #[test]
    fn bitmap_fonts_emit_rectfill_glyphs() {
        let output = p9bitpost("bitmap 8 8 6\n0x41 0x18 0x24 0x42 0x7e 0x42 0x42 0x00\n");
        assert!(output.starts_with("%!PS-Adobe-3.0"));
        assert!(output.contains("rectfill"));
        assert!(output.contains("% rune 0x41"));
    }
}
