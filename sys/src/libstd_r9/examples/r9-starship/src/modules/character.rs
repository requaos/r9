//! `character` — the shell prompt glyph, chosen by the last exit status.

use crate::format::{MapContext, expand_with};
use crate::modules::{ModuleTable, PromptContext, PromptEnv};
use crate::style::Palette;
use crate::toml_config::StarshipConfig;

pub fn render(
    config: &StarshipConfig,
    _env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["character"]);
    if table.disabled() {
        return String::new();
    }
    let success = table.get_str(&["success_symbol", "successSymbol"], "[>](bold green) ");
    let error = table.get_str(&["error_symbol", "errorSymbol"], "[>](bold red) ");
    let symbol = if context.status == 0 { success } else { error };
    let format = table.get_str(&["format"], "$symbol");
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("status", context.status.to_string());
    expand_with(&format, palette, &mut vars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::test_support::MockEnv;

    #[test]
    fn renders_success_and_error_symbols() {
        let env = MockEnv::new("/");
        let palette = Palette::default();
        let config = StarshipConfig::from_toml(
            "[character]\nsuccess_symbol = \"[>](bold fg:#00ff00) \"\nerror_symbol = \"[x](bold fg:#ff0000) \"\n",
        )
        .unwrap();
        let ok = render(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(ok, "\x1b[1;38;2;0;255;0m>\x1b[0m ");
        let context = PromptContext { status: 1, ..PromptContext::default() };
        let err = render(&config, &env, &context, &palette);
        assert_eq!(err, "\x1b[1;38;2;255;0;0mx\x1b[0m ");
    }

    #[test]
    fn disabled_character_is_empty() {
        let env = MockEnv::new("/");
        let config = StarshipConfig::from_toml("[character]\ndisabled = true\n").unwrap();
        assert!(render(&config, &env, &PromptContext::default(), &Palette::default()).is_empty());
    }
}
