//! Plan r9 native bonus modules: `r9_mesh` and `r9_generation`.

use crate::format::{MapContext, expand_with};
use crate::modules::{ModuleTable, PromptContext, PromptEnv};
use crate::style::Palette;
use crate::toml_config::StarshipConfig;

pub fn render_mesh(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["r9_mesh", "r9Mesh"]);
    if table.disabled() {
        return String::new();
    }
    let Some(info) = env.mesh_info() else { return String::new() };
    if info.domain.is_none() && info.node.is_none() {
        return String::new();
    }
    let symbol = table.get_str(&["symbol"], "mesh:");
    let style = table.get_str(&["style"], "bold cyan");
    let format = table.get_str(&["format"], "[$symbol$domain]($style) ");
    let health = if info.healthy { "up" } else { "down" };
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("domain", info.domain.unwrap_or_default());
    vars.set_literal("node", info.node.unwrap_or_default());
    vars.set_literal("health", health);
    vars.set_literal("status", health);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn render_generation(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["r9_generation", "r9Generation"]);
    if table.disabled() {
        return String::new();
    }
    let Some(generation) = env.generation_link().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
    else {
        return String::new();
    };
    let symbol = table.get_str(&["symbol"], "gen:");
    let style = table.get_str(&["style"], "bold magenta");
    let format = table.get_str(&["format"], "[$symbol$generation]($style) ");
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("generation", generation.clone());
    vars.set_literal("label", generation);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::test_support::MockEnv;
    use crate::modules::MeshInfo;

    #[test]
    fn mesh_renders_domain_node_and_health() {
        let mut env = MockEnv::new("/");
        env.mesh = Some(MeshInfo {
            domain: Some("lab.r9".into()),
            node: Some("cpu1".into()),
            healthy: true,
        });
        let config = StarshipConfig::from_toml(
            "[r9_mesh]\nsymbol = \"@\"\nformat = \"[$symbol$domain:$node]($style) [$health]\"\nstyle = \"bold fg:#00ff00\"\n",
        )
        .unwrap();
        let out = render_mesh(&config, &env, &PromptContext::default(), &Palette::default());
        assert_eq!(out, "\x1b[1;38;2;0;255;0m@lab.r9:cpu1\x1b[0m [up]");
        let disabled = StarshipConfig::from_toml("[r9_mesh]\ndisabled = true\n").unwrap();
        assert!(render_mesh(&disabled, &env, &PromptContext::default(), &Palette::default()).is_empty());
    }

    #[test]
    fn mesh_without_info_is_empty() {
        let env = MockEnv::new("/");
        let config = StarshipConfig::from_toml("[r9_mesh]\n").unwrap();
        assert!(render_mesh(&config, &env, &PromptContext::default(), &Palette::default()).is_empty());
    }

    #[test]
    fn generation_renders_label_and_disabled_is_empty() {
        let mut env = MockEnv::new("/");
        env.generation = Some("gen-0004".into());
        let palette = Palette::default();
        let config = StarshipConfig::from_toml(
            "[r9_generation]\nsymbol = \"gen \"\nformat = \"[$symbol$generation]($style) \"\nstyle = \"bold fg:#ff00ff\"\n",
        )
        .unwrap();
        let out = render_generation(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(out, "\x1b[1;38;2;255;0;255mgen gen-0004\x1b[0m ");
        let disabled = StarshipConfig::from_toml("[r9_generation]\ndisabled = true\n").unwrap();
        assert!(render_generation(&disabled, &env, &PromptContext::default(), &palette).is_empty());
        env.generation = None;
        assert!(render_generation(&config, &env, &PromptContext::default(), &palette).is_empty());
    }
}
