#![forbid(unsafe_code)]

//! Plan r9's pure-Rust `sam`: a gap-buffer text editor, a linear-time
//! structural regular-expression engine, and the `sam` command language.
//!
//! The library is frontend-free; `main.rs` provides the `-d` pipe mode, and a
//! future `r9-draw` frontend drives the same [`cmd::SamState`].

pub mod buf;
pub mod cmd;
pub mod regex;

pub use buf::{Buffer, BufferError, Span};
pub use cmd::{CmdError, Command, SamState, parse_script};
pub use regex::{Match, Regex, RegexError};

/// Runs a script against `files` (path, contents) and returns the command
/// output.  Used by the pipe frontend and by end-to-end tests.
pub fn run_script(files: &[(String, String)], script: &str) -> Result<(String, SamState), CmdError> {
    let mut state = SamState::new();
    if files.is_empty() {
        state.open(None, "");
    } else {
        for (name, text) in files {
            state.open(Some(name.clone()), text);
        }
    }
    state.run(script)?;
    Ok((state.take_output(), state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_prints_and_edits() {
        let (output, state) =
            run_script(&[("f".to_owned(), "one\ntwo\n".to_owned())], "2p\n1cONE\\n").unwrap();
        assert_eq!(output, "two\n");
        assert_eq!(state.text(), "ONE\ntwo\n");
    }
}
