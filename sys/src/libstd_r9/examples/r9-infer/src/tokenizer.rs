//! The byte-level BPE tokenizer the GGUF metadata declares.
//!
//! A vocabulary may carry GPT-2-style merge ranks (`tokenizer.ggml.merges`),
//! in which case [`Tokenizer::encode`] merges the byte alphabet's symbols
//! by lowest rank, or only scores, in which case it falls back to
//! longest-match over the vocabulary's byte strings.  Control tokens —
//! BOS and EOS among them — are dropped on decode.

use std::collections::BTreeMap;
use std::fmt;

use crate::gguf::{GgufError, GgufFile, MetaValue};

/// What a token is, as `tokenizer.ggml.token_type` declares it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// An ordinary token.
    Normal,
    /// The unknown token.
    Unknown,
    /// A control token, never rendered.
    Control,
    /// A user-defined token.
    UserDefined,
    /// An unused slot.
    Unused,
    /// One raw byte.
    Byte,
}

impl TokenKind {
    /// The kind a tag names; unknown tags are ordinary tokens.
    pub const fn from_id(id: i32) -> TokenKind {
        match id {
            2 => TokenKind::Unknown,
            3 => TokenKind::Control,
            4 => TokenKind::UserDefined,
            5 => TokenKind::Unused,
            6 => TokenKind::Byte,
            _ => TokenKind::Normal,
        }
    }
}

/// Every refusal the tokenizer reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenError {
    /// The GGUF reader refused the file.
    Gguf(GgufError),
    /// A metadata key the tokenizer needs is absent or the wrong type.
    Missing(&'static str),
    /// A merge record is not the `"a b"` pair the format writes.
    BadMerge,
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenError::Gguf(error) => write!(f, "tokenizer: {error}"),
            TokenError::Missing(key) => write!(f, "tokenizer: missing or malformed {key}"),
            TokenError::BadMerge => f.write_str("tokenizer: malformed merge record"),
        }
    }
}

impl std::error::Error for TokenError {}

impl From<GgufError> for TokenError {
    fn from(error: GgufError) -> TokenError {
        TokenError::Gguf(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    ByteBpe,
    LongestMatch,
}

/// A byte-level BPE tokenizer populated from GGUF metadata.
pub struct Tokenizer {
    tokens: Vec<String>,
    kinds: Vec<TokenKind>,
    scores: Vec<f32>,
    token_ids: BTreeMap<String, u32>,
    byte_chars: [char; 256],
    byte_to_id: [Option<u32>; 256],
    byte_ranks: BTreeMap<String, u32>,
    word_tokens: BTreeMap<Vec<u8>, u32>,
    max_word_bytes: usize,
    mode: Mode,
    bos: Option<u32>,
    eos: Option<u32>,
    unk: Option<u32>,
}

impl Tokenizer {
    /// Build the tokenizer a GGUF file declares.
    pub fn from_gguf(file: &GgufFile) -> Result<Tokenizer, TokenError> {
        let tokens = file
            .get("tokenizer.ggml.tokens")
            .and_then(MetaValue::as_array)
            .and_then(|array| array.as_strings())
            .ok_or(TokenError::Missing("tokenizer.ggml.tokens"))?
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if tokens.is_empty() {
            return Err(TokenError::Missing("tokenizer.ggml.tokens"));
        }
        let kinds = match file.get("tokenizer.ggml.token_type").and_then(MetaValue::as_array) {
            Some(array) => {
                let ids =
                    array.as_i32s().ok_or(TokenError::Missing("tokenizer.ggml.token_type"))?;
                let mut kinds = Vec::with_capacity(tokens.len());
                for index in 0..tokens.len() {
                    kinds.push(TokenKind::from_id(ids.get(index).copied().unwrap_or(1)));
                }
                kinds
            }
            None => vec![TokenKind::Normal; tokens.len()],
        };
        let scores = file
            .get("tokenizer.ggml.scores")
            .and_then(MetaValue::as_array)
            .and_then(|array| array.as_f32s())
            .unwrap_or_default();
        let merges = file
            .get("tokenizer.ggml.merges")
            .and_then(MetaValue::as_array)
            .and_then(|array| array.as_strings())
            .unwrap_or_default();

        let byte_chars = byte_alphabet();
        let mut char_to_byte = BTreeMap::new();
        for (byte, character) in byte_chars.iter().enumerate() {
            char_to_byte.insert(*character, byte as u8);
        }

        let mut token_ids = BTreeMap::new();
        let mut byte_to_id = [None; 256];
        let mut word_tokens = BTreeMap::new();
        let mut max_word_bytes = 0usize;
        for (index, token) in tokens.iter().enumerate() {
            let id =
                u32::try_from(index).map_err(|_| TokenError::Missing("vocabulary is too large"))?;
            token_ids.entry(token.clone()).or_insert(id);
            if let Some(byte) = single_byte_token(token, &char_to_byte) {
                byte_to_id[usize::from(byte)].get_or_insert(id);
            }
            let word = word_bytes(token);
            if !word.is_empty() {
                max_word_bytes = max_word_bytes.max(word.len());
                word_tokens.entry(word).or_insert(id);
            }
        }

        let mut byte_ranks = BTreeMap::new();
        for (rank, merge) in merges.iter().enumerate() {
            let (left, right) = merge.split_once(' ').ok_or(TokenError::BadMerge)?;
            let rank = u32::try_from(rank).map_err(|_| TokenError::BadMerge)?;
            byte_ranks.entry(format!("{left}\u{0}{right}")).or_insert(rank);
        }

        let mode = if byte_ranks.is_empty() { Mode::LongestMatch } else { Mode::ByteBpe };
        let bos = metadata_id(file, "tokenizer.ggml.bos_token_id");
        let eos = metadata_id(file, "tokenizer.ggml.eos_token_id");
        let unk = metadata_id(file, "tokenizer.ggml.unknown_token_id");
        Ok(Tokenizer {
            tokens,
            kinds,
            scores,
            token_ids,
            byte_chars,
            byte_to_id,
            byte_ranks,
            word_tokens,
            max_word_bytes,
            mode,
            bos,
            eos,
            unk,
        })
    }

    /// A byte-level vocabulary for the synthetic demo model: every byte is
    /// one token, and no merges are declared.
    pub fn byte_level_demo() -> Tokenizer {
        let byte_chars = byte_alphabet();
        let tokens: Vec<String> = byte_chars.iter().map(char::to_string).collect();
        let mut token_ids = BTreeMap::new();
        let mut byte_to_id = [None; 256];
        for (byte, character) in byte_chars.iter().enumerate() {
            let text = character.to_string();
            token_ids.insert(text, byte as u32);
            byte_to_id[byte] = Some(byte as u32);
        }
        let mut word_tokens = BTreeMap::new();
        for (byte, character) in byte_chars.iter().enumerate() {
            let mut utf8 = [0u8; 4];
            word_tokens
                .entry(character.encode_utf8(&mut utf8).as_bytes().to_vec())
                .or_insert(byte as u32);
        }
        Tokenizer {
            kinds: vec![TokenKind::Normal; tokens.len()],
            scores: vec![0.0; tokens.len()],
            tokens,
            token_ids,
            byte_chars,
            byte_to_id,
            byte_ranks: BTreeMap::new(),
            word_tokens,
            max_word_bytes: 4,
            mode: Mode::LongestMatch,
            bos: None,
            eos: None,
            unk: None,
        }
    }

    /// The vocabulary size.
    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    /// Whether the vocabulary is empty.
    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// A token's text.
    pub fn token(&self, id: u32) -> Option<&str> {
        self.tokens.get(id as usize).map(String::as_str)
    }

    /// A token's declared kind.
    pub fn kind(&self, id: u32) -> TokenKind {
        self.kinds.get(id as usize).copied().unwrap_or(TokenKind::Normal)
    }

    /// A token's declared score, or zero.
    pub fn score(&self, id: u32) -> f32 {
        self.scores.get(id as usize).copied().unwrap_or(0.0)
    }

    /// The beginning-of-sequence token.
    pub fn bos(&self) -> Option<u32> {
        self.bos
    }

    /// The end-of-sequence token.
    pub fn eos(&self) -> Option<u32> {
        self.eos
    }

    /// The unknown token.
    pub fn unknown(&self) -> Option<u32> {
        self.unk
    }

    /// Encode UTF-8 text, optionally after BOS.
    pub fn encode(&self, text: &str, add_bos: bool) -> Vec<u32> {
        let mut ids = Vec::new();
        if add_bos && let Some(bos) = self.bos {
            ids.push(bos);
        }
        match self.mode {
            Mode::ByteBpe => self.encode_merges(text.as_bytes(), &mut ids),
            Mode::LongestMatch => self.encode_longest(text.as_bytes(), &mut ids),
        }
        ids
    }

    fn id_of_symbol(&self, symbol: &str) -> u32 {
        self.token_ids.get(symbol).copied().or(self.unk).unwrap_or(0)
    }

    fn encode_merges(&self, bytes: &[u8], ids: &mut Vec<u32>) {
        let mut symbols: Vec<String> =
            bytes.iter().map(|byte| self.byte_chars[usize::from(*byte)].to_string()).collect();
        while symbols.len() > 1 {
            let mut best: Option<(u32, usize)> = None;
            for index in 0..symbols.len() - 1 {
                let key = format!("{}\u{0}{}", symbols[index], symbols[index + 1]);
                if let Some(rank) = self.byte_ranks.get(&key).copied()
                    && best.is_none_or(|(best_rank, _)| rank < best_rank)
                {
                    best = Some((rank, index));
                }
            }
            let Some((_, index)) = best else { break };
            let merged = format!("{}{}", symbols[index], symbols[index + 1]);
            symbols.splice(index..=index + 1, [merged]);
        }
        for symbol in &symbols {
            ids.push(self.id_of_symbol(symbol));
        }
    }

    fn encode_longest(&self, bytes: &[u8], ids: &mut Vec<u32>) {
        let mut at = 0usize;
        while at < bytes.len() {
            let mut taken = None;
            let limit = self.max_word_bytes.min(bytes.len() - at);
            for len in (1..=limit).rev() {
                if let Some(id) = self.word_tokens.get(&bytes[at..at + len]).copied() {
                    taken = Some((len, id));
                    break;
                }
            }
            if let Some((len, id)) = taken {
                ids.push(id);
                at += len;
            } else {
                ids.push(self.byte_to_id[usize::from(bytes[at])].or(self.unk).unwrap_or(0));
                at += 1;
            }
        }
    }

    /// Decode token ids to bytes, dropping control tokens.
    pub fn decode_bytes(&self, ids: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        for &id in ids {
            if Some(id) == self.bos || Some(id) == self.eos {
                continue;
            }
            let kind = self.kind(id);
            if matches!(kind, TokenKind::Control | TokenKind::Unused) {
                continue;
            }
            let Some(token) = self.tokens.get(id as usize) else { continue };
            if let Some(byte) = byte_token_value(token) {
                out.push(byte);
                continue;
            }
            match self.mode {
                Mode::ByteBpe => {
                    for character in token.chars() {
                        if let Some(byte) = self.byte_chars.iter().position(|c| *c == character) {
                            out.push(byte as u8);
                        } else {
                            let mut utf8 = [0u8; 4];
                            out.extend_from_slice(character.encode_utf8(&mut utf8).as_bytes());
                        }
                    }
                }
                Mode::LongestMatch => {
                    for character in token.chars() {
                        if let Some(byte) = self.byte_chars.iter().position(|c| *c == character) {
                            out.push(byte as u8);
                        } else if character == '\u{2581}' {
                            out.push(b' ');
                        } else {
                            let mut utf8 = [0u8; 4];
                            out.extend_from_slice(character.encode_utf8(&mut utf8).as_bytes());
                        }
                    }
                }
            }
        }
        out
    }

    /// Decode token ids to text, replacing malformed UTF-8.
    pub fn decode(&self, ids: &[u32]) -> String {
        String::from_utf8_lossy(&self.decode_bytes(ids)).into_owned()
    }
}

fn metadata_id(file: &GgufFile, key: &str) -> Option<u32> {
    file.get_u64(key).and_then(|value| u32::try_from(value).ok())
}

fn single_byte_token(token: &str, char_to_byte: &BTreeMap<char, u8>) -> Option<u8> {
    if let Some(byte) = byte_token_value(token) {
        return Some(byte);
    }
    let mut chars = token.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    char_to_byte.get(&first).copied()
}

fn byte_token_value(token: &str) -> Option<u8> {
    let inner = token.strip_prefix("<0x")?.strip_suffix('>')?;
    if inner.len() != 2 {
        return None;
    }
    u8::from_str_radix(inner, 16).ok()
}

fn word_bytes(token: &str) -> Vec<u8> {
    if let Some(byte) = byte_token_value(token) {
        return vec![byte];
    }
    let mut out = Vec::with_capacity(token.len());
    for character in token.chars() {
        if character == '\u{2581}' {
            out.push(b' ');
        } else {
            let mut utf8 = [0u8; 4];
            out.extend_from_slice(character.encode_utf8(&mut utf8).as_bytes());
        }
    }
    out
}

/// The GPT-2 byte-to-character alphabet: every byte is one printable
/// character, so BPE over text is BPE over bytes.
fn byte_alphabet() -> [char; 256] {
    let mut bytes: Vec<u32> = Vec::with_capacity(256);
    bytes.extend((b'!'..=b'~').map(u32::from));
    bytes.extend(0xa1u32..=0xacu32);
    bytes.extend(0xaeu32..=0xffu32);
    let mut chars = bytes.clone();
    let mut next = 0u32;
    for byte in 0u32..256 {
        if !bytes.contains(&byte) {
            bytes.push(byte);
            chars.push(256 + next);
            next += 1;
        }
    }
    let mut table = ['\u{0}'; 256];
    for (byte, character) in bytes.iter().zip(chars.iter()) {
        let index = *byte as usize;
        table[index] = char::from_u32(*character).unwrap_or('\u{fffd}');
    }
    table
}
