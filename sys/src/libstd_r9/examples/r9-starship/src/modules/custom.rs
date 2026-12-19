//! User-defined modules: `env_var.*` and timeout-bounded `custom.*`.

use crate::format::{MapContext, expand_with};
use crate::modules::{ModuleTable, PromptContext, PromptEnv};
use crate::style::Palette;
use crate::toml_config::StarshipConfig;

pub fn render_env_var(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let Some(tables) = config.table("env_var") else { return String::new() };
    let mut out = String::new();
    for (name, value) in tables {
        let Some(table) = value.as_table() else { continue };
        let module = ModuleTable::from_table(name, table);
        if module.disabled() {
            continue;
        }
        let variable = module.get_str(&["variable"], name);
        let value = env
            .env(&variable)
            .or_else(|| module.get_opt_str(&["default"]));
        let Some(value) = value else { continue };
        if value.is_empty() {
            continue;
        }
        let symbol = module.get_str(&["symbol"], "");
        let style = module.get_str(&["style"], "dimmed");
        let format = module.get_str(&["format"], "[$symbol$value]($style) ");
        let mut vars = MapContext::new();
        vars.set_template("symbol", symbol);
        vars.set_literal("value", value.clone());
        vars.set_literal("env_value", value);
        vars.set_literal("name", variable);
        vars.set_style("style", style);
        out.push_str(&expand_with(&format, palette, &mut vars));
    }
    out
}

pub fn render_custom(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let Some(tables) = config.table("custom") else { return String::new() };
    let timeout = config.command_timeout();
    let mut out = String::new();
    for (name, value) in tables {
        let Some(table) = value.as_table() else { continue };
        let module = ModuleTable::from_table(name, table);
        if module.disabled() {
            continue;
        }
        let Some(command) = module.get_opt_str(&["command"]).filter(|command| !command.trim().is_empty())
        else {
            continue;
        };
        if let Some(when) = module.get_opt_str(&["when"]).filter(|when| !when.trim().is_empty()) {
            let condition = env.run_shell(&when, timeout);
            if condition.timed_out || !condition.success {
                continue;
            }
        }
        let outcome = env.run_shell(&command, timeout);
        if outcome.timed_out || !outcome.success {
            continue;
        }
        let output = outcome.stdout.trim().to_owned();
        let symbol = module.get_str(&["symbol"], "");
        let style = module.get_str(&["style"], "bold green");
        let format = module.get_str(&["format"], "[$symbol($output)]($style) ");
        let mut vars = MapContext::new();
        vars.set_template("symbol", symbol);
        vars.set_literal("output", output);
        vars.set_literal("name", name.to_owned());
        vars.set_style("style", style);
        out.push_str(&expand_with(&format, palette, &mut vars));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::{CommandOutcome, test_support::MockEnv};

    #[test]
    fn env_var_renders_set_values_defaults_and_skips_missing() {
        let palette = Palette::default();
        let mut env = MockEnv::new("/");
        env.set_env("R9_TEST", "hello");
        let config = StarshipConfig::from_toml(
            "[env_var.R9_TEST]\nvariable = \"R9_TEST\"\nsymbol = \"!\"\nstyle = \"bold fg:#00ff00\"\nformat = \"$symbol$value\"\n",
        )
        .unwrap();
        let out = render_env_var(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(out, "!hello");
        let with_default = StarshipConfig::from_toml("[env_var.D]\ndefault = \"fallback\"\nformat = \"$value\"\n").unwrap();
        assert_eq!(render_env_var(&with_default, &env, &PromptContext::default(), &palette), "fallback");
        let only_missing = StarshipConfig::from_toml("[env_var.M]\nformat = \"$value\"\n").unwrap();
        assert!(render_env_var(&only_missing, &env, &PromptContext::default(), &palette).is_empty());
        let disabled = StarshipConfig::from_toml("[env_var.R9_TEST]\ndisabled = true\n").unwrap();
        assert!(render_env_var(&disabled, &env, &PromptContext::default(), &palette).is_empty());
    }

    #[test]
    fn custom_renders_command_output_and_respects_failure_and_timeout() {
        let palette = Palette::default();
        let env = MockEnv::new("/");
        env.push_shell(CommandOutcome::ok("main\n"));
        let config = StarshipConfig::from_toml(
            "command_timeout = 250\n[custom.branch]\ncommand = \"git rev-parse\"\nsymbol = \"git \"\nformat = \"$symbol$output\"\n",
        )
        .unwrap();
        assert_eq!(render_custom(&config, &env, &PromptContext::default(), &palette), "git main");
        assert_eq!(*env.shell_timeouts.borrow(), vec![250]);

        // Failure renders nothing.
        env.push_shell(CommandOutcome::failed(Some(1), "boom"));
        assert!(render_custom(&config, &env, &PromptContext::default(), &palette).is_empty());

        // Timeout renders nothing (never hangs).
        env.push_shell(CommandOutcome::timed_out());
        assert!(render_custom(&config, &env, &PromptContext::default(), &palette).is_empty());
    }

    #[test]
    fn custom_when_gate_and_disabled() {
        let palette = Palette::default();
        let env = MockEnv::new("/");
        let config = StarshipConfig::from_toml(
            "[custom.gated]\ncommand = \"echo yes\"\nwhen = \"test -f marker\"\nsymbol = \"G\"\nformat = \"$symbol$output\"\n",
        )
        .unwrap();
        env.push_shell(CommandOutcome::failed(Some(1), ""));
        assert!(render_custom(&config, &env, &PromptContext::default(), &palette).is_empty());
        assert_eq!(env.shell_timeouts.borrow().len(), 1, "command is not run when `when` fails");

        env.push_shell(CommandOutcome::ok(""));
        env.push_shell(CommandOutcome::ok("yes"));
        assert_eq!(render_custom(&config, &env, &PromptContext::default(), &palette), "Gyes");

        let disabled = StarshipConfig::from_toml("[custom.gated]\ndisabled = true\ncommand = \"echo no\"\n").unwrap();
        assert!(render_custom(&disabled, &env, &PromptContext::default(), &palette).is_empty());
    }
}
