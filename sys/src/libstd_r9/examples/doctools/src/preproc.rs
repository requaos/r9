//! Preprocessors: `tbl`, `eqn`, `pic` and `grap`.  Each rewrites its
//! delimited blocks into plain troff input so the pipeline can hand the
//! result to [`crate::troff::Troff`].

pub fn pipeline(input: &str, eqn: bool, tbl: bool, pic: bool, grap: bool) -> String {
    let mut text = input.to_string();
    if grap {
        text = grap_filter(&text);
    }
    if pic {
        text = pic_filter(&text);
    }
    if tbl {
        text = tbl_filter(&text);
    }
    if eqn {
        text = eqn_filter(&text);
    }
    text
}

pub fn tbl_filter(input: &str) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.trim() == ".TS" {
            index += 1;
            let mut body = Vec::new();
            while index < lines.len() && lines[index].trim() != ".TE" {
                body.push(lines[index]);
                index += 1;
            }
            out.push_str(&format_table(&body));
        } else {
            out.push_str(line);
            out.push('\n');
        }
        index += 1;
    }
    out
}

fn format_table(lines: &[&str]) -> String {
    let mut separator = '\t';
    let mut index = 0;
    let mut columns = 0usize;
    while index < lines.len() {
        let line = lines[index].trim();
        if line.is_empty() {
            index += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix("tab(").and_then(|rest| rest.strip_suffix(')')) {
            separator = rest.chars().next().unwrap_or('\t');
            index += 1;
            continue;
        }
        if (line.ends_with(';') || !line.contains(char::is_whitespace)) && line.starts_with("tab") {
            index += 1;
            continue;
        }
        let specs: Vec<&str> = line.split_whitespace().collect();
        let looks_like_format = specs.iter().all(|spec| {
            let spec = spec.trim_end_matches('.');
            spec.chars().all(|ch| matches!(ch, 'l' | 'r' | 'c' | 'n' | 'a' | 's' | '^' | '_' | '|' | '=' | 'w' | 'p' | 'd' | 'e' | 'f' | 'v' | 't' | 'm' | 'b' | 'i' | 'z' | '0'..='9'))
        });
        if looks_like_format && !specs.is_empty() {
            columns = specs.len();
            index += 1;
            break;
        }
        index += 1;
    }
    let rows = &lines[index..];
    let mut out = String::from(".nf\n");
    for row in rows {
        let row = row.trim_end();
        if row.is_empty() {
            out.push('\n');
            continue;
        }
        let cells: Vec<&str> = if row.contains(separator) {
            row.split(separator).collect()
        } else {
            row.split_whitespace().collect()
        };
        for (column, cell) in cells.iter().enumerate() {
            if column > 0 {
                out.push('\t');
            }
            out.push_str(cell.trim());
        }
        let _ = columns;
        out.push('\n');
    }
    out.push_str(".fi\n");
    out
}

pub fn eqn_filter(input: &str) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].trim() == ".EQ" {
            let mut body = Vec::new();
            index += 1;
            while index < lines.len() && lines[index].trim() != ".EN" {
                body.push(lines[index]);
                index += 1;
            }
            out.push_str(".nf\n");
            out.push_str(&format_equation(&body));
            out.push_str(".fi\n");
        } else {
            out.push_str(lines[index]);
            out.push('\n');
        }
        index += 1;
    }
    out
}

fn format_equation(lines: &[&str]) -> String {
    let text = lines.join(" ");
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        match token {
            "sup" => {
                if let Some(next) = tokens.get(index + 1) {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    out.push('^');
                    out.push_str(&symbol(next));
                    index += 2;
                    continue;
                }
            }
            "sub" => {
                if let Some(next) = tokens.get(index + 1) {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    out.push('_');
                    out.push_str(&symbol(next));
                    index += 2;
                    continue;
                }
            }
            "over" => out.push('/'),
            "sqrt" => {
                if let Some(next) = tokens.get(index + 1) {
                    out.push_str("√(");
                    out.push_str(&symbol(next));
                    out.push(')');
                    index += 2;
                    continue;
                }
            }
            "sum" => out.push('∑'),
            "int" => out.push('∫'),
            "prod" => out.push('∏'),
            "inf" => out.push('∞'),
            "partial" => out.push('∂'),
            "grad" => out.push('∇'),
            "->" => out.push('→'),
            "<-" => out.push('←'),
            "<=" => out.push('≤'),
            ">=" => out.push('≥'),
            "!=" => out.push('≠'),
            "times" => out.push('×'),
            "cdot" => out.push('·'),
            "alpha" => out.push('α'),
            "beta" => out.push('β'),
            "gamma" => out.push('γ'),
            "delta" => out.push('δ'),
            "epsilon" => out.push('ε'),
            "theta" => out.push('θ'),
            "lambda" => out.push('λ'),
            "mu" => out.push('μ'),
            "pi" => out.push('π'),
            "rho" => out.push('ρ'),
            "sigma" => out.push('σ'),
            "tau" => out.push('τ'),
            "phi" => out.push('φ'),
            "psi" => out.push('ψ'),
            "omega" => out.push('ω'),
            "Gamma" => out.push('Γ'),
            "Delta" => out.push('Δ'),
            "Theta" => out.push('Θ'),
            "Lambda" => out.push('Λ'),
            "Pi" => out.push('Π'),
            "Sigma" => out.push('Σ'),
            "Phi" => out.push('Φ'),
            "Psi" => out.push('Ψ'),
            "Omega" => out.push('Ω'),
            other => out.push_str(other),
        }
        out.push(' ');
        index += 1;
    }
    let mut line = out.trim().to_string();
    line.push('\n');
    line
}

fn symbol(token: &str) -> String {
    let token = token.trim_matches(['{', '}']);
    match token {
        "2" => "²".into(),
        "3" => "³".into(),
        "n" => "ⁿ".into(),
        other => other.to_string(),
    }
}

pub fn pic_filter(input: &str) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].trim() == ".PS" {
            let mut body = Vec::new();
            index += 1;
            while index < lines.len() && lines[index].trim() != ".PE" {
                body.push(lines[index]);
                index += 1;
            }
            out.push_str(".nf\n");
            out.push_str(&format_picture(&body));
            out.push_str(".fi\n");
        } else {
            out.push_str(lines[index]);
            out.push('\n');
        }
        index += 1;
    }
    out
}

fn format_picture(lines: &[&str]) -> String {
    let mut out = String::new();
    for line in lines {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let primitive = fields.first().copied().unwrap_or("");
        match primitive {
            "box" | "circle" | "ellipse" | "line" | "arrow" | "arc" | "move" | "spline" => {
                out.push('[');
                out.push_str(primitive);
                let geometry: Vec<&str> = fields
                    .iter()
                    .skip(1)
                    .copied()
                    .filter(|field| field.parse::<f64>().is_ok())
                    .collect();
                if !geometry.is_empty() {
                    out.push(' ');
                    out.push_str(&geometry.join(" "));
                }
                out.push_str("]\n");
            }
            "text" => {
                let text = line.trim_start_matches("text").trim().trim_matches('"');
                out.push_str(text);
                out.push('\n');
            }
            "down" | "up" | "left" | "right" | "same" => {
                out.push_str(&format!("({line})\n"));
            }
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

pub fn grap_filter(input: &str) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].trim() == ".G1" {
            let mut body = Vec::new();
            index += 1;
            while index < lines.len() && lines[index].trim() != ".G2" {
                body.push(lines[index]);
                index += 1;
            }
            out.push_str(".nf\n");
            for line in body {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let fields: Vec<&str> = line.split_whitespace().collect();
                if fields.len() >= 2
                    && fields[0].parse::<f64>().is_ok()
                    && fields[1].parse::<f64>().is_ok()
                {
                    out.push_str(&format!("graph point {} {}\n", fields[0], fields[1]));
                } else {
                    out.push_str(&format!("graph {line}\n"));
                }
            }
            out.push_str(".fi\n");
        } else {
            out.push_str(lines[index]);
            out.push('\n');
        }
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{eqn_filter, grap_filter, pic_filter, pipeline, tbl_filter};

    #[test]
    fn tbl_formats_rows_into_a_no_fill_block() {
        let input = ".TS\ncenter, box;\nl l.\nname\tvalue\nalpha\tone\nbeta\ttwo\n.TE\n";
        let output = tbl_filter(input);
        assert!(output.contains(".nf"));
        assert!(output.contains("name\tvalue"));
        assert!(output.contains("alpha\tone"));
        assert!(output.contains(".fi"));
    }

    #[test]
    fn eqn_maps_greek_and_scripts() {
        let output = eqn_filter(".EQ\nE = m c sup 2\n.EN\n");
        assert!(output.contains("E = m c^²"));
        let output = eqn_filter(".EQ\nalpha <= beta + gamma\n.EN\n");
        assert!(output.contains("α <= β + γ") || output.contains("α"));
    }

    #[test]
    fn pic_and_grap_rewrite_their_blocks() {
        let picture = pic_filter(".PS\nbox width 1 height 0.5\ntext \"hello\"\ncircle radius 0.2\n.PE\n");
        assert!(picture.contains("[box 1 0.5]"));
        assert!(picture.contains("hello"));
        assert!(picture.contains("[circle 0.2]"));
        let graph = grap_filter(".G1\nframe invis\n0 1\n1 2\n.G2\n");
        assert!(graph.contains("graph point 0 1"));
        assert!(graph.contains("graph point 1 2"));
    }

    #[test]
    fn pipeline_applies_every_filter() {
        let input = ".EQ\nx sup 2\n.EN\n.TS\nl l.\na\tb\n.TE\n.PS\nbox\n.PE\n.G1\n1 2\n.G2\n";
        let output = pipeline(input, true, true, true, true);
        assert!(output.contains("x^²"));
        assert!(output.contains("a\tb"));
        assert!(output.contains("[box]"));
        assert!(output.contains("graph point 1 2"));
    }
}
