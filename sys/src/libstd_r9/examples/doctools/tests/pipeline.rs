//! The full typesetting pipeline and the character-set, spelling and
//! PostScript tools.

use doctools::charset::{Charset, decode, encode};
use doctools::html::{htmlfmt, proof, troff2html};
use doctools::postscript::{text2post, tr2post};
use doctools::preproc::pipeline;
use doctools::spell::Spell;
use doctools::troff::{MacroPackage, Options, Troff};

#[test]
fn man_pipeline_runs_tbl_eqn_and_pic() {
    let source = ".TH PIPELINE 1\n\
        .SH NAME\n\
        pipeline \\- integration test\n\
        .SH TABLE\n\
        .TS\n\
        center, box;\n\
        l l.\n\
        name\tvalue\n\
        alpha\tone\n\
        .TE\n\
        .SH EQUATION\n\
        .EQ\n\
        E = m c sup 2\n\
        .EN\n\
        .SH PICTURE\n\
        .PS\n\
        box width 1 height 0.5\n\
        circle radius 0.2\n\
        .PE\n";
    let filtered = pipeline(source, true, true, true, false);
    let intermediate =
        Troff::new(Options { package: MacroPackage::Man, ..Options::default() }).run(&filtered);
    assert!(intermediate.starts_with("x T r9"));
    assert!(intermediate.contains("PIPELINE(1)"));
    assert!(intermediate.contains("alpha\tone"));
    assert!(intermediate.contains("E = m c^²"));
    assert!(intermediate.contains("[box 1 0.5]"));
    let postscript = tr2post(&intermediate);
    assert!(postscript.starts_with("%!PS-Adobe-3.0"));
    assert!(postscript.contains("PIPELINE\\(1\\)"));
    assert!(postscript.contains("showpage"));
    assert!(postscript.ends_with("%%EOF\n"));
}

#[test]
fn ms_pipeline_produces_a_title_and_body() {
    let source = ".TL\nIntegration\n.AU\nA. Writer\n.AB\nAn abstract.\n.AE\n.NH\nIntroduction\n.PP\nBody text with enough words to fill a line.\n";
    let intermediate =
        Troff::new(Options { package: MacroPackage::Ms, ..Options::default() }).run(source);
    assert!(intermediate.contains("tIntegration"));
    assert!(intermediate.contains("tA. Writer"));
    assert!(intermediate.contains("tABSTRACT"));
    assert!(intermediate.contains("t1  Introduction"));
    let html = troff2html(".TL\nIntegration\n.PP\nBody text.");
    assert!(html.contains("<h1>Integration</h1>"));
    assert!(html.contains("<p>Body text.</p>"));
}

#[test]
fn charset_round_trips_utf8_utf16_and_latin1() {
    let text = "Résumé — naïve";
    let utf8 = encode(text, Charset::Utf8);
    assert_eq!(decode(&utf8, Charset::Utf8), text);
    let utf16 = encode(text, Charset::Utf16Le);
    assert_eq!(decode(&utf16, Charset::Utf16Le), text);
    let latin = "Resume naive";
    assert_eq!(decode(&encode(latin, Charset::Latin1), Charset::Latin1), latin);
    let japanese = "あいう";
    let sjis = encode(japanese, Charset::ShiftJis);
    assert_eq!(decode(&sjis, Charset::ShiftJis), japanese);
    let euc = encode(japanese, Charset::EucJp);
    assert_eq!(decode(&euc, Charset::EucJp), japanese);
}

#[test]
fn tcs_cli_transcodes_and_rejects_unknown_charsets() {
    let mut stdin = std::io::Cursor::new("日本語".as_bytes().to_vec());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let args = ["-f", "utf8", "-t", "shiftjis"].map(String::from);
    let code = doctools::tools::run("tcs", &args, &mut stdin, &mut stdout, &mut stderr);
    assert_eq!(code, 0);
    assert_eq!(stdout, vec![0x93, 0xFA, 0x96, 0x7B, 0x8C, 0xEA]);

    let mut stdin = std::io::Cursor::new(stdout);
    let mut decoded = Vec::new();
    let args = ["-f", "shift_jis", "-t", "utf8"].map(String::from);
    let code = doctools::tools::run("tcs", &args, &mut stdin, &mut decoded, &mut stderr);
    assert_eq!(code, 0);
    assert_eq!(decoded, "日本語".as_bytes());

    let mut stdin = std::io::Cursor::new(Vec::new());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let args = ["-f", "no-such-charset"].map(String::from);
    let code = doctools::tools::run("tcs", &args, &mut stdin, &mut stdout, &mut stderr);
    assert_eq!(code, 1);
    assert!(String::from_utf8_lossy(&stderr).contains("unknown character set"));
}

#[test]
fn htmlfmt_and_spell_check_their_input() {
    let html = "<html><body><h1>Title</h1><p>The quick brown fox jumps over the lazy dog.</p><ul><li>one</li></ul></body></html>";
    let formatted = htmlfmt(html, 32);
    assert!(formatted.contains("TITLE"));
    assert!(formatted.contains("* one"));
    assert!(formatted.lines().all(|line| line.chars().count() <= 32));
    let spell = Spell::new("the quick brown fox jumps over lazy dog run\n");
    assert!(spell.misspellings("the quick zzqx jumps").contains(&"zzqx".to_string()));
    assert!(spell.check("running"));
    let issues = proof("A  doubled space and a line that is considerably longer than twenty columns\n", 20);
    assert!(!issues.is_empty());
}

#[test]
fn text2post_emits_balanced_postscript_pages() {
    let output = text2post("first page\nsecond line\u{c}second page", "integration");
    assert!(output.starts_with("%!PS-Adobe-3.0\n"));
    assert!(output.contains("%%Pages: 2"));
    assert_eq!(output.matches("%%Page: ").count(), 2);
    assert_eq!(output.matches("showpage").count(), 2);
    assert!(output.ends_with("%%EOF\n"));
    assert!(!output.contains("(unbalanced"));
}
