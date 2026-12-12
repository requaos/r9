//! `doctools` — Plan 9's typesetting pipeline, character-set transcoders,
//! spelling and dictionary tools, and PostScript/printing utilities.
//!
//! One multi-call binary: as `troff`, `tcs`… (the name it is run under) it
//! is that tool; as `doctools <tool> …` it names the tool first; `-l`
//! lists the names.

#![forbid(unsafe_code)]

pub mod charset;
pub mod html;
pub mod lp;
pub mod postscript;
pub mod preproc;
pub mod spell;
pub mod tools;
pub mod troff;

pub use charset::Charset;
pub use troff::{MacroPackage, Options, Troff};

pub const TOOLS: &[&str] = &[
    "deroff", "dict", "eqn", "grap", "html2ms", "htmlfmt", "htmlroff", "lpdaemon", "lpdsend",
    "lpsend", "ms2html", "p9bitpost", "pic", "postprint", "postreverse", "proof", "spell", "tbl",
    "tcs", "text2post", "tonet", "tr2post", "troff", "troff2html",
];

#[cfg(test)]
mod tests {
    use super::TOOLS;

    #[test]
    fn every_document_tool_is_named() {
        assert_eq!(TOOLS.len(), 24);
        for tool in ["troff", "eqn", "tbl", "pic", "grap", "tcs", "spell", "dict", "text2post"] {
            assert!(TOOLS.contains(&tool), "{tool}");
        }
    }
}
