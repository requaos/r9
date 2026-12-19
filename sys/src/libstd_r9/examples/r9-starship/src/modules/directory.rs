//! `directory` — current path with home substitution, truncation,
//! repo-root shortening, substitutions, and a read-only badge.

use std::collections::BTreeMap;

use crate::format::{MapContext, expand_with};
use crate::modules::git::find_repo;
use crate::modules::{ModuleTable, PromptContext, PromptEnv};
use crate::style::Palette;
use crate::toml_config::{StarshipConfig, Value};

pub fn render(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["directory"]);
    if table.disabled() {
        return String::new();
    }
    let cwd = context.cwd.clone().unwrap_or_else(|| env.cwd());
    let home = env.home();
    let truncation_length = table.get_i64(&["truncation_length", "truncationLength"], 3);
    let truncation_symbol = table.get_str(&["truncation_symbol", "truncationSymbol"], "…/");
    let truncate_to_repo = table.get_bool(&["truncate_to_repo", "truncateToRepo"], true);
    let home_symbol = table.get_str(&["home_symbol", "homeSymbol"], "~");
    let style = table.get_str(&["style"], "bold cyan");
    let read_only_style = table.get_str(&["read_only_style", "readOnlyStyle"], "red");
    let read_only_symbol = match table.get(&["read_only", "readOnly"]) {
        Some(Value::String(symbol)) => symbol.clone(),
        Some(Value::Bool(false)) => String::new(),
        _ => "🔒".to_owned(),
    };
    let substitutions = collect_substitutions(table.get_table(&["substitutions"]));
    let format = table.get_str(
        &["format"],
        "[$path]($style)[$read_only]($read_only_style) ",
    );

    let repo_root = if truncate_to_repo {
        find_repo(env, &cwd).and_then(|repo| repo.worktree)
    } else {
        None
    };

    let path = display_path(
        &cwd,
        home.as_deref(),
        &home_symbol,
        &substitutions,
        truncation_length,
        &truncation_symbol,
        repo_root.as_deref(),
    );
    let read_only = if env.is_writable(&cwd) { String::new() } else { read_only_symbol };

    let mut vars = MapContext::new();
    vars.set_literal("path", path);
    vars.set_literal("cwd", cwd);
    vars.set_literal("read_only", read_only);
    vars.set_style("style", style);
    vars.set_style("read_only_style", read_only_style);
    expand_with(&format, palette, &mut vars)
}

fn collect_substitutions(table: Option<&BTreeMap<String, Value>>) -> Vec<(String, String)> {
    let Some(table) = table else { return Vec::new() };
    let mut substitutions: Vec<(String, String)> = table
        .iter()
        .filter_map(|(from, to)| to.as_str().map(|to| (from.clone(), to.to_owned())))
        .collect();
    substitutions.sort_by(|left, right| {
        right.0.len().cmp(&left.0.len()).then_with(|| left.0.cmp(&right.0))
    });
    substitutions
}

fn display_path(
    cwd: &str,
    home: Option<&str>,
    home_symbol: &str,
    substitutions: &[(String, String)],
    truncation_length: i64,
    truncation_symbol: &str,
    repo_root: Option<&str>,
) -> String {
    let cwd = if cwd.is_empty() { "/" } else { cwd };
    let trimmed = if cwd.len() > 1 { cwd.trim_end_matches('/') } else { cwd };
    if trimmed == "/" && repo_root.is_none() {
        return "/".to_owned();
    }

    let repo_path = repo_root.and_then(|root| {
        let root = root.trim_end_matches('/');
        if root.is_empty() {
            return None;
        }
        if trimmed == root {
            return Some(basename(root).to_owned());
        }
        let relative = trimmed.strip_prefix(root)?.strip_prefix('/')?;
        if relative.is_empty() {
            return Some(basename(root).to_owned());
        }
        let mut parts = vec![basename(root).to_owned()];
        parts.extend(relative.split('/').filter(|part| !part.is_empty()).map(str::to_owned));
        Some(parts.join("/"))
    });

    let mut display = if let Some(repo_path) = repo_path {
        apply_substitutions(&repo_path, substitutions)
    } else {
        let with_home = replace_home(trimmed, home, home_symbol);
        apply_substitutions(&with_home, substitutions)
    };

    if truncation_length > 0 {
        display = truncate(&display, truncation_length as usize, truncation_symbol);
    }
    display
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

fn replace_home(path: &str, home: Option<&str>, home_symbol: &str) -> String {
    let Some(home) = home else { return path.to_owned() };
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return path.to_owned();
    }
    if path == home {
        return home_symbol.to_owned();
    }
    if let Some(rest) = path.strip_prefix(home).and_then(|rest| rest.strip_prefix('/')) {
        if rest.is_empty() {
            return home_symbol.to_owned();
        }
        return format!("{home_symbol}/{rest}");
    }
    path.to_owned()
}

fn apply_substitutions(path: &str, substitutions: &[(String, String)]) -> String {
    let mut display = path.to_owned();
    for (from, to) in substitutions {
        if from.is_empty() {
            continue;
        }
        if display == *from {
            display = to.clone();
            break;
        }
        if let Some(rest) = display.strip_prefix(from).and_then(|rest| rest.strip_prefix('/')) {
            display = format!("{to}/{rest}");
            break;
        }
    }
    if substitutions.is_empty() {
        return display;
    }
    let parts: Vec<String> = display
        .split('/')
        .map(|part| {
            substitutions
                .iter()
                .find(|(from, _)| from == part)
                .map(|(_, to)| to.clone())
                .unwrap_or_else(|| part.to_owned())
        })
        .collect();
    parts.join("/")
}

fn truncate(display: &str, max_components: usize, symbol: &str) -> String {
    let components: Vec<&str> = display.split('/').filter(|part| !part.is_empty()).collect();
    if components.len() <= max_components || max_components == 0 {
        return display.to_owned();
    }
    let keep = &components[components.len() - max_components..];
    format!("{symbol}{}", keep.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::test_support::MockEnv;

    fn parse_config(source: &str) -> StarshipConfig {
        StarshipConfig::from_toml(source).unwrap()
    }

    #[test]
    fn displays_home_substitutions_and_read_only_badge() {
        let mut env = MockEnv::new("/home/glenda/Projects/plan9/a/b");
        env.set_env("home", "/home/glenda");
        env.read_only = true;
        let palette = Palette::default();
        let config = parse_config(
            "[directory]\nformat = \"$path$read_only\"\nstyle = \"bold cyan\"\nread_only_style = \"red\"\nread_only = \"[RO]\"\ntruncation_length = 0\nsubstitutions = { \"Projects\" = \"proj\" }\n",
        );
        let out = render(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(out, "~/proj/plan9/a/b[RO]");
    }

    #[test]
    fn truncates_from_the_left_with_symbol() {
        let mut env = MockEnv::new("/usr/glenda/src/r9/plan9");
        env.set_env("home", "/usr/glenda");
        let palette = Palette::default();
        let config = parse_config(
            "[directory]\nformat = \"$path\"\ntruncation_length = 2\ntruncation_symbol = \"…/\"\nstyle = \"none\"\n",
        );
        let out = render(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(out, "…/r9/plan9");
        let context = PromptContext { cwd: Some("/tmp".into()), ..PromptContext::default() };
        let out = render(&config, &env, &context, &palette);
        assert_eq!(out, "/tmp");
    }

    #[test]
    fn repository_root_replaces_leading_parents() {
        let mut env = MockEnv::new("/home/glenda/projects/r9/sys/src");
        env.set_env("home", "/home/glenda");
        env.set_file("/home/glenda/projects/r9/.git/HEAD", "ref: refs/heads/main\n");
        let palette = Palette::default();
        let config = parse_config(
            "[directory]\nformat = \"$path\"\nstyle = \"none\"\ntruncate_to_repo = true\ntruncation_length = 0\n",
        );
        let out = render(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(out, "r9/sys/src");
        let config = parse_config(
            "[directory]\nformat = \"$path\"\nstyle = \"none\"\ntruncate_to_repo = true\ntruncation_length = 2\n",
        );
        let out = render(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(out, "…/sys/src");
    }

    #[test]
    fn disabled_directory_is_empty() {
        let env = MockEnv::new("/tmp");
        let config = parse_config("[directory]\ndisabled = true\n");
        assert!(render(&config, &env, &PromptContext::default(), &Palette::default()).is_empty());
    }
}
