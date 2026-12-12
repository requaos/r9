//! Small read-only text helpers: literal-aware masking, line numbers and
//! octal modes.  Deliberately no parser crate.

use std::path::Path;

/// Replace comments and string/char literal bodies with spaces while
/// preserving byte offsets and newlines.  The result is safe to scan for
/// keywords and braces without matching prose.
pub fn mask_comments_and_literals(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        // Line comment.
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
            continue;
        }
        // Block comment, nested as Rust allows.
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            out[i] = b' ';
            out[i + 1] = b' ';
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    i += 2;
                } else {
                    if bytes[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
            continue;
        }
        // Raw string, including br"..." and r#"..."#.
        if bytes[i] == b'r' || bytes[i] == b'b' || bytes[i] == b'c' {
            let mut probe = i;
            if bytes[probe] == b'b' || bytes[probe] == b'c' {
                probe += 1;
            }
            if probe < bytes.len() && bytes[probe] == b'r' {
                let mut hashes = 0usize;
                probe += 1;
                while probe < bytes.len() && bytes[probe] == b'#' {
                    hashes += 1;
                    probe += 1;
                }
                if probe < bytes.len() && bytes[probe] == b'"' {
                    let start = i;
                    probe += 1;
                    loop {
                        if probe >= bytes.len() {
                            break;
                        }
                        if bytes[probe] == b'"' {
                            let mut close = 0usize;
                            while close < hashes
                                && probe + 1 + close < bytes.len()
                                && bytes[probe + 1 + close] == b'#'
                            {
                                close += 1;
                            }
                            if close == hashes {
                                probe += 1 + hashes;
                                break;
                            }
                        }
                        probe += 1;
                    }
                    for index in start..probe.min(bytes.len()) {
                        if bytes[index] != b'\n' {
                            out[index] = b' ';
                        }
                    }
                    i = probe;
                    continue;
                }
            }
        }
        // Normal string.
        if bytes[i] == b'"' {
            out[i] = b' ';
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    out[i] = b' ';
                    if i + 1 < bytes.len() {
                        if bytes[i + 1] != b'\n' {
                            out[i + 1] = b' ';
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                let done = bytes[i] == b'"';
                if bytes[i] != b'\n' {
                    out[i] = b' ';
                }
                i += 1;
                if done {
                    break;
                }
            }
            continue;
        }
        // Char literal.  A lifetime ('a) has no closing quote and is left
        // alone; a literal's body is masked.
        if bytes[i] == b'\'' {
            let mut probe = i + 1;
            let mut escaped = false;
            let mut closed = None;
            while probe < bytes.len() && probe <= i + 10 {
                if escaped {
                    escaped = false;
                } else if bytes[probe] == b'\\' {
                    escaped = true;
                } else if bytes[probe] == b'\'' {
                    closed = Some(probe);
                    break;
                } else if bytes[probe] == b'\n' {
                    break;
                }
                probe += 1;
            }
            if let Some(close) = closed {
                for index in i..=close {
                    if bytes[index] != b'\n' {
                        out[index] = b' ';
                    }
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_string())
}

/// 1-based line number of a byte offset.
pub fn line_of(source: &str, offset: usize) -> usize {
    source[..offset.min(source.len())].bytes().filter(|byte| *byte == b'\n').count() + 1
}

/// Find a byte range delimited by the first `{` after `needle` and its
/// matching `}`.  `masked` must be the output of
/// [`mask_comments_and_literals`].
pub fn braced_body(masked: &str, needle: &str) -> Option<(usize, usize)> {
    let start = masked.find(needle)?;
    let open = start + masked[start..].find('{')?;
    let mut depth = 0usize;
    for (offset, ch) in masked[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open + 1, open + offset));
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse mode strings such as "0755" and "755".
pub fn octal_mode(mode: &str) -> Option<u32> {
    let trimmed = mode.trim();
    let digits =
        trimmed.strip_prefix("0o").or_else(|| trimmed.strip_prefix("0O")).unwrap_or(trimmed);
    u32::from_str_radix(digits, 8).ok()
}

pub fn is_executable_mode(mode: &str) -> bool {
    octal_mode(mode).is_some_and(|bits| bits & 0o111 != 0)
}

/// Path of `path` relative to `root`, with forward slashes for stable output.
pub fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}
