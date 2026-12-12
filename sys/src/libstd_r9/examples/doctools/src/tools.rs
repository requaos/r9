//! Command-line front ends for the typesetting, character-set,
//! spelling and printing tools.

use std::io::{Read, Write};
use std::path::PathBuf;

use crate::charset::{Charset, decode, encode};
use crate::html::{
    deroff, html2ms, htmlfmt, htmlroff, ms2html, proof, troff2html,
};
use crate::lp;
use crate::postscript::{p9bitpost, postprint, postreverse, text2post, tr2post};
use crate::preproc::{eqn_filter, grap_filter, pic_filter, pipeline, tbl_filter};
use crate::spell::{Dict, Spell};
use crate::troff::{MacroPackage, Options, Troff};

pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    match dispatch(tool, args, stdin, stdout, stderr) {
        Ok(()) => 0,
        Err(err) => {
            let _ = writeln!(stderr, "{tool}: {err}");
            1
        }
    }
}

fn dispatch(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    _stderr: &mut dyn Write,
) -> Result<(), String> {
    match tool {
        "troff" => troff_tool(args, stdin, stdout),
        "eqn" => filter_tool(args, stdin, stdout, eqn_filter),
        "tbl" => filter_tool(args, stdin, stdout, tbl_filter),
        "pic" => filter_tool(args, stdin, stdout, pic_filter),
        "grap" => filter_tool(args, stdin, stdout, grap_filter),
        "proof" => proof_tool(args, stdin, stdout),
        "htmlfmt" => htmlfmt_tool(args, stdin, stdout),
        "htmlroff" => htmlroff_tool(args, stdin, stdout),
        "troff2html" => convert_tool(args, stdin, stdout, troff2html),
        "html2ms" => convert_tool(args, stdin, stdout, html2ms),
        "ms2html" => convert_tool(args, stdin, stdout, ms2html),
        "deroff" => convert_tool(args, stdin, stdout, deroff),
        "tcs" => tcs_tool(args, stdin, stdout),
        "spell" => spell_tool(args, stdin, stdout),
        "dict" => dict_tool(args, stdin, stdout),
        "tr2post" => convert_tool(args, stdin, stdout, tr2post),
        "text2post" => text2post_tool(args, stdin, stdout),
        "p9bitpost" => convert_tool(args, stdin, stdout, p9bitpost),
        "postprint" => convert_tool(args, stdin, stdout, postprint),
        "postreverse" => convert_tool(args, stdin, stdout, postreverse),
        "lpsend" => spool_tool(args, stdin, stdout, false),
        "lpdsend" => spool_tool(args, stdin, stdout, true),
        "lpdaemon" => lpdaemon_tool(args, stdout),
        "tonet" => tonet_tool(args, stdin, stdout),
        other => Err(format!("unknown tool {other}")),
    }
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|arg| arg == flag).and_then(|index| args.get(index + 1)).map(String::as_str)
}

const VALUE_FLAGS: &[&str] = &["-d", "-q", "-o", "-t", "-f", "-w", "-s"];

fn operand(args: &[String]) -> Option<&str> {
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
            continue;
        }
        if arg.starts_with('-') {
            skip = VALUE_FLAGS.contains(&arg.as_str());
            continue;
        }
        return Some(arg.as_str());
    }
    None
}

fn read_bytes(args: &[String], stdin: &mut dyn Read) -> Result<Vec<u8>, String> {
    if let Some(path) = operand(args) {
        std::fs::read(path).map_err(|err| err.to_string())
    } else {
        let mut data = Vec::new();
        stdin.read_to_end(&mut data).map_err(|err| err.to_string())?;
        Ok(data)
    }
}

fn read_text(args: &[String], stdin: &mut dyn Read) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&read_bytes(args, stdin)?).to_string())
}

fn write_output(args: &[String], stdout: &mut dyn Write, data: &[u8]) -> Result<(), String> {
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, data).map_err(|err| err.to_string())
    } else {
        stdout.write_all(data).map_err(|err| err.to_string())
    }
}

fn troff_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let package = if args.iter().any(|arg| arg == "-man") {
        MacroPackage::Man
    } else if args.iter().any(|arg| arg == "-ms") {
        MacroPackage::Ms
    } else {
        MacroPackage::None
    };
    let filtered = pipeline(
        &text,
        args.iter().any(|arg| arg == "-e" || arg == "-eqn"),
        args.iter().any(|arg| arg == "-t" || arg == "-tbl"),
        args.iter().any(|arg| arg == "-p" || arg == "-pic"),
        args.iter().any(|arg| arg == "-g" || arg == "-grap"),
    );
    let mut troff = Troff::new(Options { package, ..Options::default() });
    let output = troff.run(&filtered);
    write_output(args, stdout, output.as_bytes())
}

fn filter_tool(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    filter: fn(&str) -> String,
) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    write_output(args, stdout, filter(&text).as_bytes())
}

fn convert_tool(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    convert: fn(&str) -> String,
) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    write_output(args, stdout, convert(&text).as_bytes())
}

fn proof_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let width = flag_value(args, "-w").and_then(|value| value.parse().ok()).unwrap_or(79);
    for issue in proof(&text, width) {
        let _ = writeln!(stdout, "{issue:?}");
    }
    Ok(())
}

fn htmlfmt_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let width = flag_value(args, "-w").and_then(|value| value.parse().ok()).unwrap_or(72);
    write_output(args, stdout, htmlfmt(&text, width).as_bytes())
}

fn htmlroff_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let package = if args.iter().any(|arg| arg == "-man") {
        MacroPackage::Man
    } else {
        MacroPackage::Ms
    };
    write_output(args, stdout, htmlroff(&text, package).as_bytes())
}

fn tcs_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let from = match flag_value(args, "-f") {
        Some(name) => Charset::parse(name)
            .ok_or_else(|| format!("unknown character set {name}"))?,
        None => Charset::Utf8,
    };
    let to = match flag_value(args, "-t") {
        Some(name) => Charset::parse(name)
            .ok_or_else(|| format!("unknown character set {name}"))?,
        None => Charset::Utf8,
    };
    let data = read_bytes(args, stdin)?;
    let text = decode(&data, from);
    write_output(args, stdout, &encode(&text, to))
}

const DEFAULT_DICT: &str = "a an the and or but is are was were be been being\n\
to of in on at by for with from as that this these those it its\n\
file files directory directories program programs system systems\n\
run runs running make makes made write writes wrote read reads\n\
text line lines word words page pages document documents\n\
quick quickly slow slowly happy happiness care careful use useful\n\
print prints printed postscript troff table equation picture graph\n";

fn spell_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let dictionary = if let Some(path) = flag_value(args, "-d") {
        std::fs::read_to_string(path).map_err(|err| err.to_string())?
    } else {
        DEFAULT_DICT.to_string()
    };
    let spell = Spell::new(&dictionary);
    if let Some(word) = operand(args).filter(|word| !word.ends_with(".txt")) {
        if spell.check(word) {
            let _ = writeln!(stdout, "ok");
        } else {
            let suggestions = spell.suggestions(word);
            let _ = writeln!(stdout, "misspelling: {word}");
            if !suggestions.is_empty() {
                let _ = writeln!(stdout, "suggestions: {}", suggestions.join(" "));
            }
        }
        return Ok(());
    }
    let text = read_text(args, stdin)?;
    for word in spell.misspellings(&text) {
        let _ = writeln!(stdout, "{word}");
    }
    Ok(())
}

fn dict_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let dictionary = if let Some(path) = flag_value(args, "-d") {
        std::fs::read_to_string(path).map_err(|err| err.to_string())?
    } else {
        "troff\nA typesetting program.\n\npostscript\nA page description language.\n\nspell\nA spelling checker.\n".to_string()
    };
    let dict = Dict::parse(&dictionary);
    if let Some(prefix) = flag_value(args, "-p") {
        for entry in dict.prefix(prefix) {
            let _ = writeln!(stdout, "{}\t{}", entry.word, entry.definition);
        }
        return Ok(());
    }
    if let Some(needle) = flag_value(args, "-s") {
        for entry in dict.search(needle) {
            let _ = writeln!(stdout, "{}\t{}", entry.word, entry.definition);
        }
        return Ok(());
    }
    let word = operand(args).map(str::to_string).unwrap_or_else(|| {
        let mut word = String::new();
        let _ = stdin.read_to_string(&mut word);
        word.trim().to_string()
    });
    match dict.lookup(&word) {
        Some(entry) => {
            let _ = writeln!(stdout, "{}\n{}", entry.word, entry.definition);
        }
        None => {
            let _ = writeln!(stdout, "no entry for {word}");
        }
    }
    Ok(())
}

fn text2post_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let title = flag_value(args, "-t").unwrap_or("text");
    write_output(args, stdout, text2post(&text, title).as_bytes())
}

fn spool_tool(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    lpd: bool,
) -> Result<(), String> {
    let spool = PathBuf::from(flag_value(args, "-d").unwrap_or("r9-lp"));
    let destination = flag_value(args, "-q").unwrap_or("lp");
    let name = operand(args)
        .map(|path| path.rsplit('/').next().unwrap_or(path))
        .unwrap_or("stdin");
    let data = read_bytes(args, stdin)?;
    let job = if lpd {
        lp::lpdsend(&spool, destination, name, &data).map_err(|err| err.to_string())?
    } else {
        lp::lpsend(&spool, destination, name, &data).map_err(|err| err.to_string())?
    };
    let _ = writeln!(stdout, "{}", job.id);
    Ok(())
}

fn lpdaemon_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let spool = PathBuf::from(flag_value(args, "-d").unwrap_or("r9-lp"));
    let output = PathBuf::from(flag_value(args, "-o").unwrap_or("r9-lp-printed"));
    for job in lp::lpdaemon(&spool, &output).map_err(|err| err.to_string())? {
        let _ = writeln!(stdout, "{}\t{}\t{}", job.id, job.destination, job.name);
    }
    Ok(())
}

fn tonet_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let title = flag_value(args, "-t").unwrap_or("text");
    let queue = flag_value(args, "-q").unwrap_or("lp");
    write_output(args, stdout, lp::tonet(&text, title, queue).as_bytes())
}
