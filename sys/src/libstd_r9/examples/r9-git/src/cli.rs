//! Command-line dispatch for `r9-git` (also usable as `git`).

#![forbid(unsafe_code)]

use std::process::ExitCode;

use crate::commands;
use crate::paged_pack::DEFAULT_CACHE_MIB;
use crate::repo::Repository;

pub fn run(raw_args: Vec<String>) -> Result<(), String> {
    let mut args = raw_args;
    let mut cache_mib = DEFAULT_CACHE_MIB;
    let i = 0usize;
    // Parse global options that may appear before the subcommand.
    while i < args.len() {
        let a = args[i].clone();
        if a == "-C" {
            if i + 1 >= args.len() {
                return Err("option -C requires a path".to_string());
            }
            std::env::set_current_dir(&args[i + 1])
                .map_err(|e| format!("cannot change directory to {}: {e}", args[i + 1]))?;
            args.drain(i..=i + 1);
            continue;
        }
        if a == "--pack-cache-mib" {
            if i + 1 >= args.len() {
                return Err("option --pack-cache-mib requires a value".to_string());
            }
            cache_mib = args[i + 1]
                .parse()
                .map_err(|_| format!("invalid --pack-cache-mib value {:?}", args[i + 1]))?;
            args.drain(i..=i + 1);
            continue;
        }
        if let Some(v) = a.strip_prefix("--pack-cache-mib=") {
            cache_mib = v
                .parse()
                .map_err(|_| format!("invalid --pack-cache-mib value {v:?}"))?;
            args.remove(i);
            continue;
        }
        if a == "-c" && i + 1 < args.len() && i == 0 {
            args.drain(i..=i + 1);
            continue;
        }
        break;
    }
    // Also allow --pack-cache-mib after the subcommand.
    let mut cleaned = Vec::with_capacity(args.len());
    let mut j = 0usize;
    while j < args.len() {
        if args[j] == "--pack-cache-mib" {
            let v = args
                .get(j + 1)
                .ok_or_else(|| "option --pack-cache-mib requires a value".to_string())?;
            cache_mib = v
                .parse()
                .map_err(|_| format!("invalid --pack-cache-mib value {v:?}"))?;
            j += 2;
            continue;
        }
        if let Some(v) = args[j].strip_prefix("--pack-cache-mib=") {
            cache_mib = v
                .parse()
                .map_err(|_| format!("invalid --pack-cache-mib value {v:?}"))?;
            j += 1;
            continue;
        }
        cleaned.push(args[j].clone());
        j += 1;
    }
    let args = cleaned;
    let Some(cmd) = args.first() else {
        return Err("usage: r9-git <command> [<args>]".to_string());
    };
    let rest = &args[1..];
    match cmd.as_str() {
        "--version" | "-v" | "version" => {
            commands::print_version();
            Ok(())
        }
        "--help" | "-h" | "help" => {
            print_help();
            Ok(())
        }
        "init" => commands::cmd_init(cache_mib, rest),
        "clone" => commands::cmd_clone(cache_mib, rest),
        _ => {
            let repo = Repository::open_with_cache_mib(".", cache_mib)?;
            match cmd.as_str() {
                "status" => commands::cmd_status(&repo, rest),
                "add" => commands::cmd_add(&repo, rest),
                "commit" => commands::cmd_commit(&repo, rest),
                "log" => commands::cmd_log(&repo, rest),
                "diff" => commands::cmd_diff(&repo, rest),
                "show" => commands::cmd_show(&repo, rest),
                "rev-parse" => commands::cmd_rev_parse(&repo, rest),
                "branch" => commands::cmd_branch(&repo, rest),
                "checkout" => commands::cmd_checkout(&repo, rest),
                "switch" => commands::cmd_switch(&repo, rest),
                "merge" => commands::cmd_merge(&repo, rest),
                "worktree" => commands::cmd_worktree(&repo, rest),
                "repack" => commands::cmd_gc(&repo, rest, true),
                "gc" => commands::cmd_gc(&repo, rest, false),
                "fetch" => commands::cmd_fetch(&repo, rest),
                "pull" => commands::cmd_pull(&repo, rest),
                "push" => commands::cmd_push(&repo, rest),
                "config" => commands::cmd_config(&repo, rest),
                other => Err(format!("unknown command {other:?}")),
            }
        }
    }
}

fn print_help() {
    println!(
        "usage: r9-git [global-options] <command> [<args>]\n\n\
         Global options:\n\
         \x20 -C <path>                run as if started in <path>\n\
         \x20 --pack-cache-mib <N>     bounded 64 KiB paged LRU cache (default 16 MiB)\n\n\
         Commands:\n\
         \x20 init, status, add, commit, log, diff, show, rev-parse, branch,\n\
         \x20 checkout, switch, merge, worktree, clone, fetch, pull, push,\n\
         \x20 repack [--geometric[=N]], gc [--stats] [--force-full-repack], config"
    );
}

pub fn main_exit() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = std::panic::catch_unwind(|| run(args));
    match result {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(e)) => {
            eprintln!("fatal: {e}");
            ExitCode::from(1)
        }
        Err(_) => ExitCode::from(1),
    }
}
