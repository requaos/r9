#![forbid(unsafe_code)]

use crate::error::ServerError;
use crate::protocol::{MacroInfo, MacroKind};
use crate::server::MacroServer;

pub const DEMO_IMPLEMENTATION: &str = "r9-procmacro-srv/demo-macro";
pub const DERIVE_NAME: &str = "DemoDebug";
pub const ATTR_NAME: &str = "demo_attr";
pub const FN_LIKE_NAME: &str = "demo_upper";

/// Reference macro set used by the demo binary and the tests.
pub struct DemoMacro;

impl MacroServer for DemoMacro {
    fn implementation(&self) -> String {
        String::from(DEMO_IMPLEMENTATION)
    }

    fn list_macros(&self) -> Vec<MacroInfo> {
        vec![
            MacroInfo { name: String::from(DERIVE_NAME), kind: MacroKind::Derive },
            MacroInfo { name: String::from(ATTR_NAME), kind: MacroKind::Attribute },
            MacroInfo { name: String::from(FN_LIKE_NAME), kind: MacroKind::FunctionLike },
        ]
    }

    fn expand_derive(&mut self, macro_name: &str, item: &str) -> Result<String, ServerError> {
        if macro_name != DERIVE_NAME {
            return Err(ServerError::unknown_macro(macro_name));
        }
        let name = struct_name(item).ok_or_else(|| {
            ServerError::invalid_input("derive DemoDebug expects a `struct <Name>` item")
        })?;
        Ok(format!(
            "{item}\nimpl DemoDebug for {name} {{ fn demo_debug(&self) -> &'static str {{ \"{name}\" }} }}\n"
        ))
    }

    fn expand_attr(
        &mut self,
        macro_name: &str,
        attribute: &str,
        item: &str,
    ) -> Result<String, ServerError> {
        if macro_name != ATTR_NAME {
            return Err(ServerError::unknown_macro(macro_name));
        }
        if item.trim().is_empty() {
            return Err(ServerError::invalid_input(
                "attribute macro demo_attr expects a non-empty item",
            ));
        }
        let args = attribute.trim();
        if args.is_empty() {
            Ok(format!("// demo_attr\n{item}\n"))
        } else {
            Ok(format!("// demo_attr({args})\n{item}\n"))
        }
    }

    fn expand_fn_like(&mut self, macro_name: &str, input: &str) -> Result<String, ServerError> {
        if macro_name != FN_LIKE_NAME {
            return Err(ServerError::unknown_macro(macro_name));
        }
        if input.is_empty() {
            return Err(ServerError::invalid_input("function-like macro demo_upper expects input"));
        }
        Ok(input.chars().map(|c| c.to_ascii_uppercase()).collect())
    }
}

fn struct_name(item: &str) -> Option<&str> {
    let mut tokens = item.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == "struct" {
            return identifier_prefix(tokens.next()?);
        }
    }
    None
}

fn identifier_prefix(text: &str) -> Option<&str> {
    let end = text
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
        .map_or(text.len(), |(index, _)| index);
    let prefix = text.get(..end)?;
    let first = prefix.chars().next()?;
    if first.is_ascii_alphabetic() || first == '_' { Some(prefix) } else { None }
}
