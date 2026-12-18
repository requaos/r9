//! Daily-driver CLI commands wired over the pure-Rust repository core.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::git::{
    Commit, IndexEntry, Oid, ObjectKind, file_mode, file_stat, hash_object,
};
use crate::repo::{GcOptions, Repository, now_seconds};

pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn abs_root(repo: &Repository) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if repo.root.is_absolute() {
        normalize_path(&repo.root)
    } else {
        normalize_path(&cwd.join(&repo.root))
    }
}

fn path_relative_to_repo(repo: &Repository, arg: &str) -> Result<String, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("current_dir: {e}"))?;
    let root = abs_root(repo);
    let abs = normalize_path(&cwd.join(arg));
    let rel = abs
        .strip_prefix(&root)
        .map_err(|_| format!("pathspec {arg:?} is outside repository"))?;
    let mut parts = Vec::new();
    for c in rel.components() {
        if let Component::Normal(s) = c {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    let joined = parts.join("/");
    if joined.is_empty() {
        Ok(".".to_string())
    } else {
        Ok(joined)
    }
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let root_norm = normalize_path(root);
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return Ok(()),
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name == ".git" {
            continue;
        }
        if p.is_dir() {
            walk_files(root, &p, out)?;
        } else if p.is_file() {
            let rel = normalize_path(&p)
                .strip_prefix(&root_norm)
                .map_err(|_| "walk path outside repo".to_string())?
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            if !rel.is_empty() {
                out.push(rel);
            }
        }
    }
    Ok(())
}

fn worktree_files(repo: &Repository) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let root = abs_root(repo);
    walk_files(&root, &root, &mut out)?;
    out.sort();
    out.dedup();
    Ok(out)
}

fn index_map(repo: &Repository) -> Result<BTreeMap<String, IndexEntry>, String> {
    let mut map = BTreeMap::new();
    for e in repo.read_index()? {
        map.insert(e.path.clone(), e);
    }
    Ok(map)
}

fn signature(repo: &Repository, role: &str) -> String {
    let name_env = format!("GIT_{role}_NAME");
    let email_env = format!("GIT_{role}_EMAIL");
    let name = std::env::var(&name_env)
        .ok()
        .or_else(|| repo.config_value("user", "name"))
        .unwrap_or_else(|| "r9".to_string());
    let email = std::env::var(&email_env)
        .ok()
        .or_else(|| repo.config_value("user", "email"))
        .unwrap_or_else(|| "r9@localhost".to_string());
    format!("{name} <{email}> {} +0000", now_seconds())
}

fn write_worktree_entry(repo: &Repository, path: &str) -> Result<IndexEntry, String> {
    let full = repo.root.join(path);
    let meta = fs::metadata(&full).map_err(|e| format!("stat {path}: {e}"))?;
    let data = fs::read(&full).map_err(|e| format!("read {path}: {e}"))?;
    let oid = repo.write_object(ObjectKind::Blob, &data)?;
    let mode = file_mode(&meta);
    let stat = file_stat(&full).unwrap_or_default();
    Ok(IndexEntry::new(
        path.to_string(),
        oid,
        mode,
        data.len() as u32,
        stat,
    ))
}

// ---------- status ----------

pub fn cmd_status(repo: &Repository, args: &[String]) -> Result<(), String> {
    let short = args.iter().any(|a| a == "--short" || a == "-s");
    let head = repo.head_files()?;
    let idx = index_map(repo)?;

    let mut staged_add = Vec::new();
    let mut staged_mod = Vec::new();
    let mut staged_del = Vec::new();
    let mut paths: BTreeSet<String> = head.keys().cloned().collect();
    paths.extend(idx.keys().cloned());
    for path in paths {
        match (head.get(&path), idx.get(&path)) {
            (None, Some(_)) => staged_add.push(path),
            (Some(_), None) => staged_del.push(path),
            (Some((hm, ho)), Some(e)) => {
                if *hm != e.mode || *ho != e.oid {
                    staged_mod.push(path);
                }
            }
            (None, None) => {}
        }
    }

    let mut wt_mod = Vec::new();
    let mut wt_del = Vec::new();
    for (path, e) in &idx {
        let full = repo.root.join(path);
        if !full.is_file() {
            wt_del.push(path.clone());
            continue;
        }
        let data = fs::read(&full).map_err(|err| format!("read {path}: {err}"))?;
        let oid = hash_object(ObjectKind::Blob, &data);
        if oid != e.oid {
            wt_mod.push(path.clone());
        }
    }
    let tracked: BTreeSet<String> = idx.keys().cloned().collect();
    let mut untracked = Vec::new();
    for p in worktree_files(repo)? {
        if !tracked.contains(&p) {
            untracked.push(p);
        }
    }

    if short {
        for p in &staged_add {
            println!("A  {p}");
        }
        for p in &staged_mod {
            println!("M  {p}");
        }
        for p in &staged_del {
            println!("D  {p}");
        }
        for p in &wt_mod {
            println!(" M {p}");
        }
        for p in &wt_del {
            println!(" D {p}");
        }
        for p in &untracked {
            println!("?? {p}");
        }
        return Ok(());
    }

    let branch = repo.current_branch();
    match branch {
        Some(b) => println!("On branch {b}"),
        None => println!("HEAD detached"),
    }
    if staged_add.is_empty() && staged_mod.is_empty() && staged_del.is_empty() {
        println!("No changes to be committed");
    } else {
        println!("Changes to be committed:");
        for p in &staged_add {
            println!("  new file:   {p}");
        }
        for p in &staged_mod {
            println!("  modified:   {p}");
        }
        for p in &staged_del {
            println!("  deleted:    {p}");
        }
    }
    if wt_mod.is_empty() && wt_del.is_empty() {
        println!("Changes not staged for commit: none");
    } else {
        println!("Changes not staged for commit:");
        for p in &wt_mod {
            println!("  modified:   {p}");
        }
        for p in &wt_del {
            println!("  deleted:    {p}");
        }
    }
    if !untracked.is_empty() {
        println!("Untracked files:");
        for p in &untracked {
            println!("  {p}");
        }
    }
    if staged_add.is_empty()
        && staged_mod.is_empty()
        && staged_del.is_empty()
        && wt_mod.is_empty()
        && wt_del.is_empty()
        && untracked.is_empty()
    {
        println!("nothing to commit, working tree clean");
    }
    Ok(())
}

// ---------- add ----------

pub fn cmd_add(repo: &Repository, args: &[String]) -> Result<(), String> {
    let all = args
        .iter()
        .any(|a| a == "-A" || a == "--all" || a == ".");
    let specs: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .cloned()
        .collect();
    if specs.is_empty() {
        return Err("usage: r9-git add <path>...".to_string());
    }
    let mut map = index_map(repo)?;
    let mut handled_all = false;
    for spec in &specs {
        let rel = path_relative_to_repo(repo, spec)?;
        if rel == "." {
            handled_all = true;
            continue;
        }
        let full = abs_root(repo).join(&rel);
        if full.is_dir() {
            let mut files = Vec::new();
            walk_files(&abs_root(repo), &full, &mut files)?;
            for f in files {
                let entry = write_worktree_entry(repo, &f)?;
                map.insert(f, entry);
            }
        } else if full.is_file() {
            let entry = write_worktree_entry(repo, &rel)?;
            map.insert(rel, entry);
        } else if map.contains_key(&rel) {
            map.remove(&rel);
        } else {
            return Err(format!("pathspec {spec:?} did not match any files"));
        }
    }
    if all || handled_all {
        let files = worktree_files(repo)?;
        for f in &files {
            let entry = write_worktree_entry(repo, f)?;
            map.insert(f.clone(), entry);
        }
        let existing: BTreeSet<String> = map.keys().cloned().collect();
        for f in &existing {
            if !repo.root.join(f).is_file() {
                map.remove(f);
            }
        }
    }
    let entries: Vec<IndexEntry> = map.into_values().collect();
    repo.write_index(&entries)?;
    Ok(())
}

// ---------- commit ----------

pub fn cmd_commit(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut message: Option<String> = None;
    let mut stage_all = false;
    let mut allow_empty = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-m" || a == "--message" {
            i += 1;
            let msg = args.get(i).ok_or_else(|| "option -m requires a message".to_string())?;
            message = Some(msg.clone());
        } else if let Some(rest) = a.strip_prefix("--message=") {
            message = Some(rest.to_string());
        } else if a == "-a" || a == "--all" {
            stage_all = true;
        } else if a == "--allow-empty" {
            allow_empty = true;
        }
        i += 1;
    }
    let mut idx = index_map(repo)?;
    if stage_all {
        for (path, e) in idx.iter_mut() {
            let full = repo.root.join(&*path);
            if full.is_file() {
                let data = fs::read(&full).map_err(|err| format!("read {path}: {err}"))?;
                let oid = repo.write_object(ObjectKind::Blob, &data)?;
                let meta = fs::metadata(&full).map_err(|err| format!("stat {path}: {err}"))?;
                let mode = file_mode(&meta);
                let stat = file_stat(&full).unwrap_or_default();
                *e = IndexEntry::new(path.clone(), oid, mode, data.len() as u32, stat);
            }
        }
        let missing: Vec<String> = idx
            .keys()
            .filter(|p| !repo.root.join(p).is_file())
            .cloned()
            .collect();
        for p in missing {
            idx.remove(&p);
        }
        repo.write_index(&idx.values().cloned().collect::<Vec<_>>())?;
    }
    let entries: Vec<IndexEntry> = idx.into_values().collect();
    let tree = repo.tree_from_index(&entries)?;
    let parent = repo.head_oid()?;
    if !allow_empty {
        if let Some(p) = parent {
            let pc = repo.read_commit(p)?;
            if pc.tree == tree {
                return Err("nothing to commit, working tree clean".to_string());
            }
        }
    }
    let msg = message.ok_or_else(|| "commit message required (-m <msg>)".to_string())?;
    let mut mut_msg = msg.clone();
    if !mut_msg.ends_with('\n') {
        mut_msg.push('\n');
    }
    let commit = Commit {
        tree,
        parents: parent.into_iter().collect(),
        author: signature(repo, "AUTHOR"),
        committer: signature(repo, "COMMITTER"),
        message: mut_msg,
    };
    let oid = repo.write_object(ObjectKind::Commit, &commit.encode())?;
    let branch = repo.current_branch();
    if let Some(b) = &branch {
        repo.update_ref(b, oid)?;
    } else {
        repo.set_head_detached(oid)?;
    }
    let suffix = if parent.is_none() { " (root-commit)" } else { "" };
    println!(
        "[{}{} {}] {}",
        branch.unwrap_or_else(|| "HEAD".to_string()),
        suffix,
        oid.short_hex(7),
        commit.subject()
    );
    Ok(())
}

// ---------- log / show ----------

fn commit_timestamp(commit: &Commit) -> u64 {
    let parts: Vec<&str> = commit.committer.split_whitespace().collect();
    if parts.len() >= 2 {
        parts[parts.len() - 2].parse().unwrap_or(0)
    } else {
        0
    }
}

fn reachable_commits(repo: &Repository, starts: &[Oid]) -> Result<Vec<(Oid, Commit)>, String> {
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<Oid> = starts.iter().copied().collect();
    let mut out: Vec<(usize, Oid, Commit)> = Vec::new();
    let mut seq = 0usize;
    while let Some(oid) = queue.pop_front() {
        if !seen.insert(oid) {
            continue;
        }
        if let Ok(commit) = repo.read_commit(oid) {
            for p in &commit.parents {
                queue.push_back(*p);
            }
            out.push((seq, oid, commit));
            seq += 1;
        }
    }
    out.sort_by(|a, b| {
        commit_timestamp(&b.2)
            .cmp(&commit_timestamp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    Ok(out.into_iter().map(|(_, oid, commit)| (oid, commit)).collect())
}

pub fn cmd_log(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut oneline = false;
    let mut all = false;
    let mut limit: Option<usize> = None;
    let mut rev: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--oneline" {
            oneline = true;
        } else if a == "--all" {
            all = true;
        } else if a == "-n" || a == "--max-count" {
            i += 1;
            if let Some(v) = args.get(i) {
                limit = v.parse().ok();
            }
        } else if let Some(rest) = a.strip_prefix("-n") {
            limit = rest.parse().ok();
        } else if let Some(rest) = a.strip_prefix('-') {
            if rest.chars().all(|c| c.is_ascii_digit()) {
                limit = rest.parse().ok();
            }
        } else {
            rev = Some(a.clone());
        }
        i += 1;
    }
    let mut starts = Vec::new();
    if all {
        for b in repo.list_branches()? {
            if let Some(oid) = repo.resolve_ref(&b)? {
                starts.push(oid);
            }
        }
        if let Some(oid) = repo.head_oid()? {
            starts.push(oid);
        }
    } else if let Some(r) = rev {
        starts.push(repo.resolve_rev(&r)?);
    } else if let Some(oid) = repo.head_oid()? {
        starts.push(oid);
    } else {
        return Err("your current branch does not have any commits yet".to_string());
    }
    let commits = reachable_commits(repo, &starts)?;
    for (idx, (oid, commit)) in commits.iter().enumerate() {
        if let Some(n) = limit {
            if idx >= n {
                break;
            }
        }
        if oneline {
            println!("{} {}", oid.short_hex(7), commit.subject());
        } else {
            println!("commit {}", oid.to_hex());
            println!("Author: {}", commit.author);
            println!("Date:   {}", commit.committer);
            println!();
            for line in commit.message.trim_end_matches('\n').lines() {
                println!("    {line}");
            }
            println!();
        }
    }
    Ok(())
}

pub fn cmd_show(repo: &Repository, args: &[String]) -> Result<(), String> {
    let rev = args.iter().find(|a| !a.starts_with('-')).map(String::as_str).unwrap_or("HEAD");
    let oid = repo.resolve_rev(rev)?;
    let commit = repo.read_commit(oid)?;
    println!("commit {}", oid.to_hex());
    println!("Author: {}", commit.author);
    println!("Date:   {}", commit.committer);
    println!();
    for line in commit.message.trim_end_matches('\n').lines() {
        println!("    {line}");
    }
    println!();
    let old = match commit.parents.first() {
        Some(p) => repo.commit_files(*p)?,
        None => BTreeMap::new(),
    };
    let new = repo.flatten_tree(commit.tree)?;
    print_diff_maps(repo, &old, &new)?;
    Ok(())
}

// ---------- diff ----------

fn split_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split_inclusive('\n').map(|s| s.to_string()).collect()
}

#[derive(Clone, Debug)]
enum DiffOp {
    Equal(String),
    Delete(String),
    Insert(String),
}

fn line_diff(old: &[String], new: &[String]) -> Vec<DiffOp> {
    let n = old.len();
    let m = new.len();
    if n * m > 4_000_000 {
        let mut ops = Vec::new();
        for l in old {
            ops.push(DiffOp::Delete(l.clone()));
        }
        for l in new {
            ops.push(DiffOp::Insert(l.clone()));
        }
        return ops;
    }
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if old[i] == new[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if old[i] == new[j] {
            ops.push(DiffOp::Equal(old[i].clone()));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(DiffOp::Delete(old[i].clone()));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(new[j].clone()));
            j += 1;
        }
    }
    while i < n {
        ops.push(DiffOp::Delete(old[i].clone()));
        i += 1;
    }
    while j < m {
        ops.push(DiffOp::Insert(new[j].clone()));
        j += 1;
    }
    ops
}

fn unified_diff(old_text: &str, new_text: &str) -> String {
    let old = split_lines(old_text);
    let new = split_lines(new_text);
    let ops = line_diff(&old, &new);
    let mut out = String::new();
    // Determine changed op indices and group with 3 context lines.
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, DiffOp::Equal(_)))
        .map(|(i, _)| i)
        .collect();
    if changed.is_empty() {
        return out;
    }
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for &c in &changed {
        let start = c.saturating_sub(3);
        let end = (c + 4).min(ops.len());
        if let Some(last) = groups.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        groups.push((start, end));
    }
    let mut old_pos = 0usize;
    let mut new_pos = 0usize;
    let mut op_start_positions: Vec<(usize, usize)> = Vec::with_capacity(ops.len());
    for op in &ops {
        op_start_positions.push((old_pos, new_pos));
        match op {
            DiffOp::Equal(_) => {
                old_pos += 1;
                new_pos += 1;
            }
            DiffOp::Delete(_) => old_pos += 1,
            DiffOp::Insert(_) => new_pos += 1,
        }
    }
    for (start, end) in groups {
        let (os, ns) = op_start_positions[start];
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for op in &ops[start..end] {
            match op {
                DiffOp::Equal(_) => {
                    old_count += 1;
                    new_count += 1;
                }
                DiffOp::Delete(_) => old_count += 1,
                DiffOp::Insert(_) => new_count += 1,
            }
        }
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            if old_count == 0 { os } else { os + 1 },
            old_count,
            if new_count == 0 { ns } else { ns + 1 },
            new_count
        ));
        let mut group_str = String::new();
        for op in &ops[start..end] {
            match op {
                DiffOp::Equal(l) => group_str.push_str(&format!(" {l}")),
                DiffOp::Delete(l) => group_str.push_str(&format!("-{l}")),
                DiffOp::Insert(l) => group_str.push_str(&format!("+{l}")),
            }
            if !group_str.ends_with('\n') {
                group_str.push('\n');
            }
        }
        out.push_str(&group_str);
    }
    out
}

fn print_diff_maps(
    repo: &Repository,
    old: &BTreeMap<String, (u32, Oid)>,
    new: &BTreeMap<String, (u32, Oid)>,
) -> Result<(), String> {
    let mut paths: BTreeSet<String> = old.keys().cloned().collect();
    paths.extend(new.keys().cloned());
    for path in paths {
        let o = old.get(&path);
        let n = new.get(&path);
        if o == n {
            continue;
        }
        let old_text = match o {
            Some((_, oid)) => {
                let (kind, data) = repo.read_object(*oid)?;
                if kind != ObjectKind::Blob {
                    continue;
                }
                Some(String::from_utf8_lossy(&data).into_owned())
            }
            None => None,
        };
        let new_text = match n {
            Some((_, oid)) => {
                let (kind, data) = repo.read_object(*oid)?;
                if kind != ObjectKind::Blob {
                    continue;
                }
                Some(String::from_utf8_lossy(&data).into_owned())
            }
            None => None,
        };
        let mut out = String::new();
        out.push_str(&format!("diff --git a/{path} b/{path}\n"));
        match (o, n) {
            (None, Some((mode, _))) => {
                out.push_str(&format!("new file mode {:o}\n", mode));
                out.push_str("--- /dev/null\n");
                out.push_str(&format!("+++ b/{path}\n"));
            }
            (Some((mode, _)), None) => {
                out.push_str(&format!("deleted file mode {:o}\n", mode));
                out.push_str(&format!("--- a/{path}\n"));
                out.push_str("+++ /dev/null\n");
            }
            (Some(_), Some(_)) => {
                out.push_str(&format!("--- a/{path}\n"));
                out.push_str(&format!("+++ b/{path}\n"));
            }
            (None, None) => {}
        }
        let old_s = old_text.unwrap_or_default();
        let new_s = new_text.unwrap_or_default();
        out.push_str(&unified_diff(&old_s, &new_s));
        print!("{out}");
    }
    Ok(())
}

fn working_tree_tracked_map(repo: &Repository) -> Result<BTreeMap<String, (u32, Oid)>, String> {
    let idx = repo.read_index()?;
    let mut out = BTreeMap::new();
    for e in idx {
        let full = repo.root.join(&e.path);
        if !full.is_file() {
            continue;
        }
        let data = fs::read(&full).map_err(|err| format!("read {}: {err}", e.path))?;
        let oid = repo.write_object(ObjectKind::Blob, &data)?;
        let meta = fs::metadata(&full).map_err(|err| format!("stat {}: {err}", e.path))?;
        out.insert(e.path.clone(), (file_mode(&meta), oid));
    }
    Ok(out)
}

pub fn cmd_diff(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut cached = false;
    let mut revs = Vec::new();
    for a in args {
        if a == "--cached" || a == "--staged" {
            cached = true;
        } else if !a.starts_with('-') {
            revs.push(a.clone());
        }
    }
    let (old, new) = if cached {
        let old = match repo.head_oid()? {
            Some(oid) => repo.commit_files(oid)?,
            None => BTreeMap::new(),
        };
        let mut new = BTreeMap::new();
        for e in repo.read_index()? {
            new.insert(e.path, (e.mode, e.oid));
        }
        (old, new)
    } else if revs.len() >= 2 {
        let a = repo.resolve_rev(&revs[0])?;
        let b = repo.resolve_rev(&revs[1])?;
        (repo.commit_files(a)?, repo.commit_files(b)?)
    } else if revs.len() == 1 {
        let a = repo.resolve_rev(&revs[0])?;
        (repo.commit_files(a)?, working_tree_tracked_map(repo)?)
    } else {
        let mut old = BTreeMap::new();
        for e in repo.read_index()? {
            old.insert(e.path, (e.mode, e.oid));
        }
        (old, working_tree_tracked_map(repo)?)
    };
    print_diff_maps(repo, &old, &new)
}

// ---------- rev-parse ----------

pub fn cmd_rev_parse(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut abbrev_ref = false;
    let mut short = false;
    let mut revs = Vec::new();
    for a in args {
        if a == "--abbrev-ref" {
            abbrev_ref = true;
        } else if a == "--short" {
            short = true;
        } else if a == "--verify" || a == "--quiet" {
            // accepted
        } else if !a.starts_with('-') {
            revs.push(a.clone());
        }
    }
    if abbrev_ref {
        println!("{}", repo.current_branch().unwrap_or_else(|| "HEAD".to_string()));
        return Ok(());
    }
    if revs.is_empty() {
        revs.push("HEAD".to_string());
    }
    for r in revs {
        let oid = repo.resolve_rev(&r)?;
        if short {
            println!("{}", oid.short_hex(7));
        } else {
            println!("{}", oid.to_hex());
        }
    }
    Ok(())
}

// ---------- branch / checkout / switch ----------

pub fn cmd_branch(repo: &Repository, args: &[String]) -> Result<(), String> {
    let current = repo.current_branch();
    let mut delete = false;
    let mut force = false;
    let mut show_current = false;
    let mut names = Vec::new();
    for a in args {
        match a.as_str() {
            "-d" | "--delete" => delete = true,
            "-D" => {
                delete = true;
                force = true;
            }
            "-f" | "--force" => force = true,
            "--show-current" => show_current = true,
            "--list" | "-a" | "--all" | "-v" | "--verbose" => {}
            s if s.starts_with('-') => {}
            _ => names.push(a.clone()),
        }
    }
    if show_current {
        if let Some(b) = current {
            println!("{b}");
        }
        return Ok(());
    }
    if names.is_empty() {
        for b in repo.list_branches()? {
            let mark = if Some(&b) == current.as_ref() { "*" } else { " " };
            println!("{mark} {b}");
        }
        return Ok(());
    }
    let name = &names[0];
    if delete {
        if current.as_deref() == Some(name.as_str()) {
            return Err(format!("cannot delete branch '{name}' checked out at HEAD"));
        }
        let oid = repo.resolve_ref(name)?;
        if oid.is_none() && !force {
            return Err(format!("branch '{name}' not found"));
        }
        let short = oid.map(|o| o.short_hex(7)).unwrap_or_else(|| "0000000".to_string());
        repo.delete_ref(name)?;
        println!("Deleted branch {name} (was {short})");
        return Ok(());
    }
    let existing = repo.resolve_ref(name)?;
    if existing.is_some() && !force {
        return Err(format!("a branch named '{name}' already exists"));
    }
    let start = names.get(1).map(String::as_str).unwrap_or("HEAD");
    let oid = repo.resolve_rev(start)?;
    repo.update_ref(name, oid)?;
    println!("Created branch '{name}' at {}", oid.short_hex(7));
    Ok(())
}

fn checkout_commit_tree(repo: &Repository, oid: Oid) -> Result<(), String> {
    let commit = repo.read_commit(oid)?;
    let target = repo.flatten_tree(commit.tree)?;
    let prev = repo.read_index()?;
    repo.checkout_files(&target, &prev)?;
    Ok(())
}

pub fn cmd_checkout(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut create: Option<(String, bool)> = None;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-b" || a == "-c" {
            i += 1;
            let n = args.get(i).ok_or_else(|| format!("option {a} requires a branch name"))?;
            create = Some((n.clone(), false));
        } else if a == "-B" || a == "-C" {
            i += 1;
            let n = args.get(i).ok_or_else(|| format!("option {a} requires a branch name"))?;
            create = Some((n.clone(), true));
        } else if a == "--" {
            // path restore: ignore unsupported beyond checkout from index.
            i += 1;
            while i < args.len() {
                positional.push(args[i].clone());
                i += 1;
            }
            break;
        } else if !a.starts_with('-') {
            positional.push(a.clone());
        }
        i += 1;
    }
    if let Some((new_branch, force)) = create {
        let start = positional.first().map(String::as_str).unwrap_or("HEAD");
        let oid = repo.resolve_rev(start)?;
        if repo.resolve_ref(&new_branch)?.is_some() && !force {
            return Err(format!("a branch named '{new_branch}' already exists"));
        }
        repo.update_ref(&new_branch, oid)?;
        repo.set_head_symbolic(&new_branch)?;
        checkout_commit_tree(repo, oid)?;
        println!("Switched to a new branch '{new_branch}'");
        return Ok(());
    }
    let target = positional
        .first()
        .ok_or_else(|| "usage: r9-git checkout <branch|commit>".to_string())?;
    if repo.list_branches()?.iter().any(|b| b == target) {
        let oid = repo.resolve_ref(target)?.ok_or_else(|| format!("unknown branch {target}"))?;
        repo.set_head_symbolic(target)?;
        checkout_commit_tree(repo, oid)?;
        println!("Switched to branch '{target}'");
        return Ok(());
    }
    let oid = repo.resolve_rev(target)?;
    repo.set_head_detached(oid)?;
    checkout_commit_tree(repo, oid)?;
    println!("HEAD is now at {}", oid.short_hex(7));
    Ok(())
}

pub fn cmd_switch(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut create: Option<(String, bool)> = None;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-c" || a == "-b" {
            i += 1;
            let n = args.get(i).ok_or_else(|| format!("option {a} requires a branch name"))?;
            create = Some((n.clone(), false));
        } else if a == "-C" || a == "-B" {
            i += 1;
            let n = args.get(i).ok_or_else(|| format!("option {a} requires a branch name"))?;
            create = Some((n.clone(), true));
        } else if !a.starts_with('-') {
            positional.push(a.clone());
        }
        i += 1;
    }
    if let Some((new_branch, force)) = create {
        let start = positional.first().map(String::as_str).unwrap_or("HEAD");
        let oid = repo.resolve_rev(start)?;
        if repo.resolve_ref(&new_branch)?.is_some() && !force {
            return Err(format!("a branch named '{new_branch}' already exists"));
        }
        repo.update_ref(&new_branch, oid)?;
        repo.set_head_symbolic(&new_branch)?;
        checkout_commit_tree(repo, oid)?;
        println!("Switched to a new branch '{new_branch}'");
        return Ok(());
    }
    let target = positional
        .first()
        .ok_or_else(|| "usage: r9-git switch <branch>".to_string())?;
    if !repo.list_branches()?.iter().any(|b| b == target) {
        return Err(format!("invalid reference: {target}"));
    }
    let oid = repo.resolve_ref(target)?.ok_or_else(|| format!("unknown branch {target}"))?;
    repo.set_head_symbolic(target)?;
    checkout_commit_tree(repo, oid)?;
    println!("Switched to branch '{target}'");
    Ok(())
}

// ---------- merge ----------

fn is_ancestor(repo: &Repository, ancestor: Oid, descendant: Oid) -> Result<bool, String> {
    if ancestor == descendant {
        return Ok(true);
    }
    let mut seen = BTreeSet::new();
    let mut stack = vec![descendant];
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        if oid == ancestor {
            return Ok(true);
        }
        if let Ok(c) = repo.read_commit(oid) {
            for p in c.parents {
                stack.push(p);
            }
        }
    }
    Ok(false)
}

fn merge_base(repo: &Repository, a: Oid, b: Oid) -> Result<Option<Oid>, String> {
    let mut ancestors = BTreeSet::new();
    let mut stack = vec![a];
    while let Some(oid) = stack.pop() {
        if !ancestors.insert(oid) {
            continue;
        }
        if let Ok(c) = repo.read_commit(oid) {
            for p in c.parents {
                stack.push(p);
            }
        }
    }
    let mut queue = VecDeque::new();
    let mut seen = BTreeSet::new();
    queue.push_back(b);
    while let Some(oid) = queue.pop_front() {
        if !seen.insert(oid) {
            continue;
        }
        if ancestors.contains(&oid) {
            return Ok(Some(oid));
        }
        if let Ok(c) = repo.read_commit(oid) {
            for p in c.parents {
                queue.push_back(p);
            }
        }
    }
    Ok(None)
}

#[derive(Clone, Debug)]
struct ChangeHunk {
    base_start: usize,
    base_len: usize,
    replacement: Vec<String>,
}

fn diff_hunks(base: &[String], side: &[String]) -> Vec<ChangeHunk> {
    let ops = line_diff(base, side);
    let mut hunks = Vec::new();
    let mut base_pos = 0usize;
    let mut cur: Option<ChangeHunk> = None;
    for op in ops {
        match op {
            DiffOp::Equal(_) => {
                if let Some(h) = cur.take() {
                    hunks.push(h);
                }
                base_pos += 1;
            }
            DiffOp::Delete(_) => {
                let h = cur.get_or_insert(ChangeHunk {
                    base_start: base_pos,
                    base_len: 0,
                    replacement: Vec::new(),
                });
                h.base_len += 1;
                base_pos += 1;
            }
            DiffOp::Insert(l) => {
                let h = cur.get_or_insert(ChangeHunk {
                    base_start: base_pos,
                    base_len: 0,
                    replacement: Vec::new(),
                });
                h.replacement.push(l);
            }
        }
    }
    if let Some(h) = cur.take() {
        hunks.push(h);
    }
    hunks
}

fn merge_text(base: &str, ours: &str, theirs: &str) -> Result<String, String> {
    let b = split_lines(base);
    let o = split_lines(ours);
    let t = split_lines(theirs);
    let ho = diff_hunks(&b, &o);
    let ht = diff_hunks(&b, &t);
    // Reject overlapping hunks (simple, deterministic).
    for a in &ho {
        for c in &ht {
            let a_end = a.base_start + a.base_len;
            let c_end = c.base_start + c.base_len;
            let overlap = if a.base_len == 0 || c.base_len == 0 {
                a.base_start >= c.base_start && a.base_start <= c_end
                    || c.base_start >= a.base_start && c.base_start <= a_end
            } else {
                a.base_start < c_end && c.base_start < a_end
            };
            if overlap {
                let mut conflict = String::new();
                conflict.push_str("<<<<<<< HEAD\n");
                conflict.push_str(ours);
                if !conflict.ends_with('\n') {
                    conflict.push('\n');
                }
                conflict.push_str("=======\n");
                conflict.push_str(theirs);
                if !conflict.ends_with('\n') {
                    conflict.push('\n');
                }
                conflict.push_str(">>>>>>> merge\n");
                return Err(conflict);
            }
        }
    }
    let mut all: Vec<(usize, bool, &ChangeHunk)> = Vec::new();
    for h in &ho {
        all.push((h.base_start, true, h));
    }
    for h in &ht {
        all.push((h.base_start, false, h));
    }
    all.sort_by_key(|(pos, is_ours, _)| (*pos, !*is_ours));
    let mut out = String::new();
    let mut pos = 0usize;
    for (start, _, h) in all {
        while pos < start && pos < b.len() {
            out.push_str(&b[pos]);
            pos += 1;
        }
        for l in &h.replacement {
            out.push_str(l);
        }
        pos = (start + h.base_len).max(pos);
    }
    while pos < b.len() {
        out.push_str(&b[pos]);
        pos += 1;
    }
    Ok(out)
}

fn merge_maps(
    repo: &Repository,
    base: &BTreeMap<String, (u32, Oid)>,
    ours: &BTreeMap<String, (u32, Oid)>,
    theirs: &BTreeMap<String, (u32, Oid)>,
) -> Result<(BTreeMap<String, (u32, Oid)>, Vec<String>), String> {
    let mut paths: BTreeSet<String> = base.keys().cloned().collect();
    paths.extend(ours.keys().cloned());
    paths.extend(theirs.keys().cloned());
    let mut merged = BTreeMap::new();
    let mut conflicts = Vec::new();
    for path in paths {
        let b = base.get(&path);
        let o = ours.get(&path);
        let t = theirs.get(&path);
        if o == t {
            if let Some(v) = o {
                merged.insert(path, *v);
            }
            continue;
        }
        if o == b {
            if let Some(v) = t {
                merged.insert(path, *v);
            }
            continue;
        }
        if t == b {
            if let Some(v) = o {
                merged.insert(path, *v);
            }
            continue;
        }
        let base_oid = b.map(|(_, oid)| *oid);
        match (o, t) {
            (Some((om, oid_o)), Some((tm, oid_t))) => {
                let load = |oid: Oid| -> Result<String, String> {
                    let (kind, data) = repo.read_object(oid)?;
                    if kind != ObjectKind::Blob {
                        return Err(format!("merge: {path} is not a blob"));
                    }
                    Ok(String::from_utf8_lossy(&data).into_owned())
                };
                let base_s = match base_oid {
                    Some(oid) => load(oid)?,
                    None => String::new(),
                };
                let ours_s = load(*oid_o)?;
                let theirs_s = load(*oid_t)?;
                match merge_text(&base_s, &ours_s, &theirs_s) {
                    Ok(text) => {
                        let oid = repo.write_object(ObjectKind::Blob, text.as_bytes())?;
                        merged.insert(path, ((*om).min(*tm), oid));
                    }
                    Err(markers) => {
                        let _ = repo.write_worktree_file_raw(&path, markers.as_bytes());
                        conflicts.push(path);
                    }
                }
            }
            _ => {
                conflicts.push(path);
            }
        }
    }
    Ok((merged, conflicts))
}

fn perform_merge(repo: &Repository, target: Oid, message: Option<String>) -> Result<(), String> {
    let head = repo
        .head_oid()?
        .ok_or_else(|| "cannot merge without a current commit".to_string())?;
    if head == target || is_ancestor(repo, target, head)? {
        println!("Already up to date.");
        return Ok(());
    }
    if is_ancestor(repo, head, target)? {
        let commit = repo.read_commit(target)?;
        let files = repo.flatten_tree(commit.tree)?;
        let prev = repo.read_index()?;
        repo.checkout_files(&files, &prev)?;
        if let Some(b) = repo.current_branch() {
            repo.update_ref(&b, target)?;
        } else {
            repo.set_head_detached(target)?;
        }
        println!("Fast-forward");
        return Ok(());
    }
    let base_oid = merge_base(repo, head, target)?
        .ok_or_else(|| "refusing to merge unrelated histories".to_string())?;
    let base = repo.commit_files(base_oid)?;
    let ours = repo.commit_files(head)?;
    let theirs = repo.commit_files(target)?;
    let (merged, conflicts) = merge_maps(repo, &base, &ours, &theirs)?;
    if !conflicts.is_empty() {
        return Err(format!("merge conflict in: {}", conflicts.join(", ")));
    }
    let tree = repo.write_tree_from_files(&merged)?;
    let msg = message.unwrap_or_else(|| "Merge commit\n".to_string());
    let mut msg = msg;
    if !msg.ends_with('\n') {
        msg.push('\n');
    }
    let commit = Commit {
        tree,
        parents: vec![head, target],
        author: signature(repo, "AUTHOR"),
        committer: signature(repo, "COMMITTER"),
        message: msg,
    };
    let oid = repo.write_object(ObjectKind::Commit, &commit.encode())?;
    let prev = repo.read_index()?;
    repo.checkout_files(&merged, &prev)?;
    if let Some(b) = repo.current_branch() {
        repo.update_ref(&b, oid)?;
    } else {
        repo.set_head_detached(oid)?;
    }
    println!("Merge made by the three-way strategy.");
    Ok(())
}

pub fn cmd_merge(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut message = None;
    let mut target_rev = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-m" {
            i += 1;
            message = args.get(i).cloned();
        } else if a == "--no-ff" || a == "--ff" || a == "--no-edit" {
        } else if !a.starts_with('-') {
            target_rev = Some(a.clone());
        }
        i += 1;
    }
    let rev = target_rev.ok_or_else(|| "usage: r9-git merge <branch>".to_string())?;
    let target = repo.resolve_rev(&rev)?;
    perform_merge(repo, target, message)
}

// ---------- gc / repack ----------

pub fn cmd_gc(repo: &Repository, args: &[String], is_repack: bool) -> Result<(), String> {
    let mut factor = 2u64;
    let mut force = false;
    let mut aggressive = false;
    let mut full = false;
    let mut stats = false;
    let mut ai = 0usize;
    while ai < args.len() {
        let a = &args[ai];
        match a.as_str() {
            "--stats" => stats = true,
            "--force-full-repack" => force = true,
            "--aggressive" => aggressive = true,
            "--full" | "--all" => full = true,
            "--geometric" => {
                factor = 2;
                if let Some(next) = args.get(ai + 1) {
                    if next.chars().all(|c| c.is_ascii_digit()) && !next.is_empty() {
                        factor = next
                            .parse()
                            .map_err(|_| format!("invalid --geometric factor {next:?}"))?;
                        ai += 1;
                    }
                }
                if factor < 2 {
                    return Err("geometric factor must be at least 2".to_string());
                }
            }
            s if s.starts_with("--geometric=") => {
                let v = &s["--geometric=".len()..];
                factor = v.parse().map_err(|_| format!("invalid --geometric factor {v:?}"))?;
                if factor < 2 {
                    return Err("geometric factor must be at least 2".to_string());
                }
            }
            "--quiet" | "-q" => {}
            other => {
                return Err(format!(
                    "unknown {} option {other}",
                    if is_repack { "repack" } else { "gc" }
                ))
            }
        }
        ai += 1;
    }
    if (aggressive || full) && !force {
        return Err(
            "full repack refused: base packs are immutable; pass --force-full-repack explicitly"
                .to_string(),
        );
    }
    let opts = GcOptions {
        geometric_factor: factor,
        force_full_repack: force,
        aggressive,
        full,
        stats,
    };
    let outcome = repo.gc(&opts)?;
    if stats {
        let s = outcome.stats;
        println!(
            "paged_pack: hits={} misses={} evictions={} pages_resident={} capacity_pages={} page_size={}",
            s.hits, s.misses, s.evictions, s.pages_resident, s.capacity_pages, s.page_size
        );
        println!(
            "gc: packs_before={} packs_after={} merged_objects={} loose_removed={} new_pack={}",
            outcome.packs_before,
            outcome.packs_after,
            outcome.merged_objects,
            outcome.loose_removed,
            outcome
                .new_pack
                .as_ref()
                .map(|p| p.hash.clone())
                .unwrap_or_else(|| "none".to_string())
        );
    }
    Ok(())
}

// ---------- local clone / fetch / pull / push ----------

pub fn url_to_local_path(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file://") {
        if rest.starts_with('/') {
            return Some(PathBuf::from(rest));
        }
        if let Some(idx) = rest.find('/') {
            return Some(PathBuf::from(&rest[idx..]));
        }
        return Some(PathBuf::from(rest));
    }
    if url.contains("://") {
        return None;
    }
    Some(PathBuf::from(url))
}

fn copy_all_refs(src: &Repository, dst: &Repository) -> Result<(), String> {
    let heads = src.git_dir.join("refs/heads");
    let mut names = BTreeSet::new();
    collect_refs_under(&heads, &heads, &mut names)?;
    for name in names {
        if let Some(oid) = src.resolve_ref(&format!("refs/heads/{name}"))? {
            dst.update_ref(&format!("refs/heads/{name}"), oid)?;
        }
    }
    let tags = src.git_dir.join("refs/tags");
    let mut tnames = BTreeSet::new();
    collect_refs_under(&tags, &tags, &mut tnames)?;
    for name in tnames {
        if let Some(oid) = src.resolve_ref(&format!("refs/tags/{name}"))? {
            dst.update_ref(&format!("refs/tags/{name}"), oid)?;
        }
    }
    Ok(())
}

fn collect_refs_under(base: &Path, dir: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return Ok(()),
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_refs_under(base, &p, out)?;
        } else if p.is_file() {
            let rel = p.strip_prefix(base).map_err(|_| "ref path".to_string())?;
            let name = rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            if !name.is_empty() {
                out.insert(name);
            }
        }
    }
    Ok(())
}

pub fn cmd_clone(cache_mib: u64, args: &[String]) -> Result<(), String> {
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let url = positional
        .first()
        .ok_or_else(|| "usage: r9-git clone <repository> [<directory>]".to_string())?
        .to_string();
    let dest = match positional.get(1) {
        Some(d) => PathBuf::from(d.as_str()),
        None => {
            let trimmed = url.trim_end_matches('/');
            let base = trimmed.rsplit('/').next().unwrap_or("repo");
            PathBuf::from(base.strip_suffix(".git").unwrap_or(base))
        }
    };
    if dest.exists() && fs::read_dir(&dest).map(|mut r| r.next().is_some()).unwrap_or(false) {
        return Err(format!(
            "destination path '{}' already exists and is not empty",
            dest.display()
        ));
    }
    if let Some(local) = url_to_local_path(&url) {
        let abs_local = {
            let joined = if local.is_absolute() {
                local.clone()
            } else {
                std::env::current_dir()
                    .map_err(|e| format!("current_dir: {e}"))?
                    .join(&local)
            };
            normalize_path(&joined)
        };
        let src = Repository::open_with_cache_mib(&abs_local, cache_mib)?;
        let dst = Repository::init_with_cache_mib(&dest, cache_mib)?;
        dst.import_objects_from_git_dir(&src.git_dir)?;
        copy_all_refs(&src, &dst)?;
        match src.head_oid()? {
            Some(oid) => {
                if let Some(branch) = src.current_branch() {
                    dst.update_ref(&branch, oid)?;
                    dst.set_head_symbolic(&branch)?;
                } else {
                    dst.set_head_detached(oid)?;
                }
                let files = dst.commit_files(oid)?;
                dst.checkout_files(&files, &[])?;
            }
            None => {}
        }
        dst.set_config_value(
            "remote \"origin\"",
            "url",
            &abs_local.to_string_lossy(),
        )?;
        dst.set_config_value("remote \"origin\"", "fetch", "+refs/heads/*:refs/remotes/origin/*")?;
        println!("Cloning into '{}'...", dest.display());
        return Ok(());
    }
    crate::transport::clone_remote(&url, &dest, cache_mib)?;
    println!("Cloning into '{}'...", dest.display());
    Ok(())
}

fn resolve_remote_url(repo: &Repository, remote: &str) -> Result<String, String> {
    if let Some(url) = repo.remote_url(remote) {
        return Ok(url);
    }
    if url_to_local_path(remote).is_some() || remote.contains("://") {
        return Ok(remote.to_string());
    }
    Err(format!("unknown remote {remote:?}"))
}

fn fetch_local(repo: &Repository, remote: &str, url: &str, branch_hint: Option<&str>) -> Result<Vec<(String, Oid)>, String> {
    let path = url_to_local_path(url).ok_or_else(|| "not a local remote".to_string())?;
    let src = Repository::open_with_cache_mib(&path, repo.cache_mib)?;
    repo.import_objects_from_git_dir(&src.git_dir)?;
    let mut updated = Vec::new();
    for name in src.list_branches()? {
        if let Some(hint) = branch_hint {
            if name != hint {
                continue;
            }
        }
        if let Some(oid) = src.resolve_ref(&name)? {
            repo.update_ref(&format!("refs/remotes/{remote}/{name}"), oid)?;
            updated.push((name, oid));
        }
    }
    let fetch_head = repo.git_dir.join("FETCH_HEAD");
    let mut text = String::new();
    for (name, oid) in &updated {
        text.push_str(&format!(
            "{}\t\tbranch '{}' of {}\n",
            oid.to_hex(),
            name,
            url
        ));
    }
    let _ = fs::write(fetch_head, text);
    for (name, oid) in &updated {
        println!(" * [new ref] {remote}/{name} -> {}", oid.short_hex(7));
    }
    Ok(updated)
}

pub fn cmd_fetch(repo: &Repository, args: &[String]) -> Result<(), String> {
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let remote = positional.first().map(|s| s.as_str()).unwrap_or("origin");
    let branch_hint = positional.get(1).map(|s| s.as_str());
    let url = resolve_remote_url(repo, remote)?;
    if url_to_local_path(&url).is_some() {
        fetch_local(repo, remote, &url, branch_hint)?;
        Ok(())
    } else {
        crate::transport::fetch_remote(repo, remote, &url, branch_hint)
    }
}

pub fn cmd_pull(repo: &Repository, args: &[String]) -> Result<(), String> {
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let remote = positional.first().map(|s| s.as_str()).unwrap_or("origin");
    let branch = positional
        .get(1)
        .map(|s| s.to_string())
        .or_else(|| repo.current_branch())
        .ok_or_else(|| "cannot pull on detached HEAD without a branch".to_string())?;
    let url = resolve_remote_url(repo, remote)?;
    let updated = if url_to_local_path(&url).is_some() {
        fetch_local(repo, remote, &url, Some(&branch))?
    } else {
        crate::transport::fetch_remote(repo, remote, &url, Some(&branch))?;
        match repo.resolve_ref(&format!("refs/remotes/{remote}/{branch}"))? {
            Some(oid) => vec![(branch.clone(), oid)],
            None => Vec::new(),
        }
    };
    let target_oid = updated
        .iter()
        .find(|(n, _)| *n == branch)
        .map(|(_, o)| *o)
        .or(repo.resolve_ref(&format!("refs/remotes/{remote}/{branch}"))?)
        .ok_or_else(|| format!("couldn't find remote ref {branch}"))?;
    perform_merge(repo, target_oid, None)
}

pub fn cmd_push(repo: &Repository, args: &[String]) -> Result<(), String> {
    let mut force = false;
    let mut positional = Vec::new();
    for a in args {
        if a == "--force" || a == "-f" {
            force = true;
        } else if !a.starts_with('-') {
            positional.push(a.clone());
        }
    }
    let remote = positional.first().map(String::as_str).unwrap_or("origin");
    let branch = positional
        .get(1)
        .cloned()
        .or_else(|| repo.current_branch())
        .ok_or_else(|| "cannot push detached HEAD without a branch".to_string())?;
    let oid = repo
        .resolve_ref(&branch)?
        .ok_or_else(|| format!("unknown local branch {branch}"))?;
    let url = resolve_remote_url(repo, remote)?;
    let path = url_to_local_path(&url)
        .ok_or_else(|| "push over network transport not implemented yet".to_string())?;
    let dst = Repository::open_with_cache_mib(&path, repo.cache_mib)?;
    dst.import_objects_from_git_dir(&repo.git_dir)?;
    if let Some(existing) = dst.resolve_ref(&branch)? {
        if !force && !is_ancestor(&dst, existing, oid)? {
            return Err("non-fast-forward push refused (use --force)".to_string());
        }
        dst.update_ref(&branch, oid)?;
        println!("To {url}\n   {}..{}  {branch} -> {branch}", existing.short_hex(7), oid.short_hex(7));
    } else {
        dst.update_ref(&branch, oid)?;
        println!("To {url}\n * [new branch] {branch} -> {branch}");
    }
    Ok(())
}

// ---------- worktree ----------

pub fn cmd_worktree(repo: &Repository, args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => {
            println!("{}", abs_root(repo).display());
            let wt_root = repo.git_dir.join("worktrees");
            if let Ok(rd) = fs::read_dir(&wt_root) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    let gitfile = p.join("gitdir");
                    if let Ok(text) = fs::read_to_string(&gitfile) {
                        let path = text.trim().trim_end_matches("/.git");
                        println!("{}", normalize_path(Path::new(path)).display());
                    }
                }
            }
            Ok(())
        }
        "add" => {
            let mut new_branch: Option<String> = None;
            let mut positional = Vec::new();
            let mut i = 1;
            while i < args.len() {
                if args[i] == "-b" || args[i] == "-B" {
                    i += 1;
                    new_branch = args.get(i).cloned();
                } else if !args[i].starts_with('-') {
                    positional.push(args[i].clone());
                }
                i += 1;
            }
            let wt_path = positional
                .first()
                .ok_or_else(|| "usage: r9-git worktree add [-b <branch>] <path> [<commit-ish>]".to_string())?;
            let wt_dir = abs_root(repo).join(wt_path);
            if wt_dir.exists() {
                return Err(format!("worktree path {} already exists", wt_dir.display()));
            }
            let (branch, oid) = if let Some(b) = new_branch {
                let start = positional.get(1).map(String::as_str).unwrap_or("HEAD");
                let oid = repo.resolve_rev(start)?;
                repo.update_ref(&b, oid)?;
                (Some(b), oid)
            } else if let Some(rev) = positional.get(1) {
                if repo.resolve_ref(rev)?.is_some() && repository_branch_exists(repo, rev)? {
                    (Some(rev.clone()), repo.resolve_rev(rev)?)
                } else {
                    (None, repo.resolve_rev(rev)?)
                }
            } else {
                let branch = repo
                    .current_branch()
                    .ok_or_else(|| "detached HEAD worktree needs a branch or commit".to_string())?;
                let oid = repo.resolve_ref(&branch)?.ok_or_else(|| "no HEAD commit".to_string())?;
                (Some(branch), oid)
            };
            fs::create_dir_all(&wt_dir).map_err(|e| format!("create {}: {e}", wt_dir.display()))?;
            let name = wt_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("worktree")
                .to_string();
            let meta_dir = repo.git_dir.join("worktrees").join(&name);
            fs::create_dir_all(&meta_dir).map_err(|e| format!("create worktree meta: {e}"))?;
            fs::write(
                wt_dir.join(".git"),
                format!("gitdir: {}\n", meta_dir.display()),
            )
            .map_err(|e| format!("write worktree .git: {e}"))?;
            if let Some(b) = &branch {
                fs::write(meta_dir.join("HEAD"), format!("ref: refs/heads/{b}\n"))
                    .map_err(|e| format!("write worktree HEAD: {e}"))?;
            } else {
                fs::write(meta_dir.join("HEAD"), format!("{}\n", oid.to_hex()))
                    .map_err(|e| format!("write worktree HEAD: {e}"))?;
            }
            fs::write(meta_dir.join("commondir"), "../..\n")
                .map_err(|e| format!("write worktree commondir: {e}"))?;
            fs::write(meta_dir.join("gitdir"), format!("{}\n", wt_dir.join(".git").display()))
                .map_err(|e| format!("write worktree gitdir: {e}"))?;
            let files = repo.commit_files(oid)?;
            let wt_repo = Repository {
                root: wt_dir.clone(),
                git_dir: meta_dir.clone(),
                cache_mib: repo.cache_mib,
            };
            wt_repo.checkout_files(&files, &[])?;
            println!("Preparing worktree (checkout {})", oid.short_hex(7));
            Ok(())
        }
        "remove" => {
            let path = args
                .get(1)
                .ok_or_else(|| "usage: r9-git worktree remove <path>".to_string())?;
            let wt_dir = abs_root(repo).join(path);
            if wt_dir.exists() {
                fs::remove_dir_all(&wt_dir).map_err(|e| format!("remove {}: {e}", wt_dir.display()))?;
            }
            if let Some(name) = wt_dir.file_name().and_then(|s| s.to_str()) {
                let meta_dir = repo.git_dir.join("worktrees").join(name);
                if meta_dir.exists() {
                    let _ = fs::remove_dir_all(meta_dir);
                }
            }
            Ok(())
        }
        other => Err(format!("unknown worktree subcommand {other}")),
    }
}

fn repository_branch_exists(repo: &Repository, name: &str) -> Result<bool, String> {
    Ok(repo.list_branches()?.iter().any(|b| b == name))
}

// ---------- init / version / config ----------

pub fn cmd_init(cache_mib: u64, args: &[String]) -> Result<(), String> {
    let path = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or(".");
    let repo = Repository::init_with_cache_mib(path, cache_mib)?;
    println!(
        "Initialized empty Git repository in {}",
        repo.git_dir.display()
    );
    Ok(())
}

pub fn cmd_config(repo: &Repository, args: &[String]) -> Result<(), String> {
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    match positional.len() {
        0 => Err("usage: r9-git config <key> [<value>]".to_string()),
        1 => {
            let key = positional[0];
            let (section, name) = key
                .split_once('.')
                .ok_or_else(|| "config key must be section.name".to_string())?;
            if let Some(v) = repo.config_value(section, name) {
                println!("{v}");
            }
            Ok(())
        }
        _ => {
            let key = positional[0];
            let value = positional[1];
            let (section, name) = key
                .split_once('.')
                .ok_or_else(|| "config key must be section.name".to_string())?;
            repo.set_config_value(section, name, value)
        }
    }
}

pub fn print_version() {
    println!("r9-git version 0.1.0 (pure-rust gix-compatible packs, 64KiB paged pread)");
}

pub fn flush_stdout() {
    let _ = std::io::stdout().flush();
}
