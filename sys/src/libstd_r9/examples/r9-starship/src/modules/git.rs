//! Git modules without `mmap` or `libgit2`: direct `.git/HEAD`, refs,
//! packed-refs and index parsing over the [`PromptEnv`] seam, with an
//! optional timeout-guarded `/bin/git` status refinement.

use std::collections::BTreeMap;

use crate::format::{MapContext, expand_with};
use crate::modules::{ModuleTable, PromptContext, PromptEnv};
use crate::style::Palette;
use crate::toml_config::StarshipConfig;

/// A discovered git repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitRepo {
    pub git_dir: String,
    pub worktree: Option<String>,
    pub head_ref: Option<String>,
    pub head_commit: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
}

/// Working-tree/index status counters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatus {
    pub conflicted: usize,
    pub ahead: usize,
    pub behind: usize,
    pub untracked: usize,
    pub stashed: usize,
    pub modified: usize,
    pub staged: usize,
    pub renamed: usize,
    pub deleted: usize,
}

impl GitStatus {
    pub fn is_empty(&self) -> bool {
        self.conflicted == 0
            && self.ahead == 0
            && self.behind == 0
            && self.untracked == 0
            && self.stashed == 0
            && self.modified == 0
            && self.staged == 0
            && self.renamed == 0
            && self.deleted == 0
    }
}

/// Finds the repository containing `cwd`, walking parent directories.
pub fn find_repo(env: &dyn PromptEnv, cwd: &str) -> Option<GitRepo> {
    let mut current = Some(normalize_dir(cwd));
    while let Some(dir) = current {
        let dot_git = join_path(&dir, ".git");
        if let Some(head) = env.read_file(&join_path(&dot_git, "HEAD")) {
            return Some(build_repo(env, &dot_git, Some(dir), Some(head)));
        }
        if let Some(dot_git_text) = env.read_file(&dot_git)
            && let Some(target) = dot_git_text.trim().strip_prefix("gitdir:")
        {
            let target = target.trim();
            let git_dir = if target.starts_with('/') { target.to_owned() } else { join_path(&dir, target) };
            if env.read_file(&join_path(&git_dir, "HEAD")).is_some() || env.is_dir(&git_dir) {
                return Some(build_repo(env, &git_dir, Some(dir), None));
            }
        }
        if env.is_dir(&dot_git) {
            return Some(build_repo(env, &dot_git, Some(dir), None));
        }
        if let Some(head) = env.read_file(&join_path(&dir, "HEAD"))
            && (env.is_dir(&join_path(&dir, "refs")) || env.is_dir(&join_path(&dir, "objects")))
        {
            return Some(build_repo(env, &dir, None, Some(head)));
        }
        current = parent_dir(&dir);
    }
    None
}

fn build_repo(
    env: &dyn PromptEnv,
    git_dir: &str,
    worktree: Option<String>,
    head_text: Option<String>,
) -> GitRepo {
    let head = head_text
        .or_else(|| env.read_file(&join_path(git_dir, "HEAD")))
        .unwrap_or_default();
    let trimmed = head.trim();
    let mut repo = GitRepo {
        git_dir: git_dir.to_owned(),
        worktree,
        ..GitRepo::default()
    };
    if let Some(rest) = trimmed.strip_prefix("ref:") {
        let refname = rest.trim().to_owned();
        repo.head_commit = resolve_ref(env, git_dir, &refname, 0);
        repo.branch = Some(
            refname
                .strip_prefix("refs/heads/")
                .unwrap_or(refname.as_str())
                .to_owned(),
        );
        repo.head_ref = Some(refname);
    } else if !trimmed.is_empty() && is_hex_commit(trimmed) {
        repo.head_commit = Some(trimmed.to_owned());
        repo.detached = true;
    }
    repo
}

/// Resolves a ref from loose files, then `packed-refs`.
pub fn resolve_ref(env: &dyn PromptEnv, git_dir: &str, refname: &str, depth: usize) -> Option<String> {
    if depth > 8 {
        return None;
    }
    if let Some(content) = env.read_file(&join_path(git_dir, refname)) {
        let trimmed = content.trim();
        if let Some(rest) = trimmed.strip_prefix("ref:") {
            return resolve_ref(env, git_dir, rest.trim(), depth + 1);
        }
        if !trimmed.is_empty() && is_hex_commit(trimmed) {
            return Some(trimmed.to_owned());
        }
    }
    let packed = env.read_file(&join_path(git_dir, "packed-refs"))?;
    for line in packed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        let mut parts = line.split_whitespace();
        if let (Some(hash), Some(name)) = (parts.next(), parts.next())
            && name == refname
            && is_hex_commit(hash)
        {
            return Some(hash.to_owned());
        }
    }
    None
}

fn is_hex_commit(text: &str) -> bool {
    text.len() >= 7 && text.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn normalize_dir(path: &str) -> String {
    if path.is_empty() {
        return "/".into();
    }
    if path.len() > 1 { path.trim_end_matches('/').to_owned() } else { path.to_owned() }
}

fn parent_dir(path: &str) -> Option<String> {
    if path == "/" || path.is_empty() {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) => Some("/".into()),
        Some(index) => Some(trimmed[..index].to_owned()),
        None => None,
    }
}

fn join_path(dir: &str, name: &str) -> String {
    if name.starts_with('/') {
        return name.to_owned();
    }
    if dir == "/" || dir.is_empty() {
        format!("/{name}")
    } else {
        format!("{}/{}", dir.trim_end_matches('/'), name)
    }
}

pub fn render_branch(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["git_branch", "gitBranch"]);
    if table.disabled() {
        return String::new();
    }
    let cwd = context.cwd.clone().unwrap_or_else(|| env.cwd());
    let Some(repo) = find_repo(env, &cwd) else { return String::new() };
    let only_attached = table.get_bool(&["only_attached", "onlyAttached"], false);
    let branch_name = if let Some(branch) = repo.branch {
        branch
    } else if repo.detached {
        if only_attached {
            return String::new();
        }
        match repo.head_commit.as_deref() {
            Some(commit) => commit.chars().take(7).collect(),
            None => return String::new(),
        }
    } else {
        return String::new();
    };
    let truncation_length = table.get_i64(&["truncation_length", "truncationLength"], 32);
    let branch = truncate_branch(&branch_name, truncation_length);
    let symbol = table.get_str(&["symbol"], " ");
    let style = table.get_str(&["style"], "bold purple");
    let format = table.get_str(&["format"], "[$symbol$branch]($style) ");
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("branch", branch);
    if let Some(commit) = repo.head_commit {
        vars.set_literal("commit", commit);
    }
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

fn truncate_branch(branch: &str, limit: i64) -> String {
    if limit <= 0 {
        return branch.to_owned();
    }
    let limit = limit as usize;
    let chars: Vec<char> = branch.chars().collect();
    if chars.len() <= limit {
        return branch.to_owned();
    }
    let mut truncated: String = chars.into_iter().take(limit).collect();
    truncated.push('…');
    truncated
}

pub fn render_status(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["git_status", "gitStatus"]);
    if table.disabled() {
        return String::new();
    }
    let cwd = context.cwd.clone().unwrap_or_else(|| env.cwd());
    let Some(repo) = find_repo(env, &cwd) else { return String::new() };
    let status = compute_status(env, &repo, config.command_timeout());
    if status.is_empty() {
        return String::new();
    }
    let style = table.get_str(&["style"], "bold red");
    let format = table.get_str(&["format"], "([$all_status$ahead_behind]($style) )");
    let conflicted = symbol(&table, &["conflicted"], "🏳 ", status.conflicted, &status);
    let staged = symbol(&table, &["staged"], "+", status.staged, &status);
    let modified = symbol(&table, &["modified"], "!", status.modified, &status);
    let deleted = symbol(&table, &["deleted"], "✘", status.deleted, &status);
    let renamed = symbol(&table, &["renamed"], "»", status.renamed, &status);
    let untracked = symbol(&table, &["untracked"], "?", status.untracked, &status);
    let stashed = symbol(&table, &["stashed"], "$", status.stashed, &status);
    let ahead = if status.ahead > 0 {
        substitute_symbol(&table.get_str(&["ahead"], "⇡${count}"), status.ahead, &status)
    } else {
        String::new()
    };
    let behind = if status.behind > 0 {
        substitute_symbol(&table.get_str(&["behind"], "⇣${count}"), status.behind, &status)
    } else {
        String::new()
    };
    let diverged = if status.ahead > 0 && status.behind > 0 {
        substitute_symbol(
            &table.get_str(&["diverged"], "⇕⇡${ahead_count}⇣${behind_count}"),
            status.ahead + status.behind,
            &status,
        )
    } else {
        String::new()
    };
    let ahead_behind = if !diverged.is_empty() {
        diverged.clone()
    } else if !ahead.is_empty() {
        ahead.clone()
    } else {
        behind.clone()
    };
    let all_status = [&conflicted, &staged, &renamed, &deleted, &modified, &untracked, &stashed]
        .iter()
        .map(|part| part.as_str())
        .collect::<String>();
    let mut vars = MapContext::new();
    vars.set_literal("conflicted", conflicted);
    vars.set_literal("staged", staged);
    vars.set_literal("modified", modified);
    vars.set_literal("deleted", deleted);
    vars.set_literal("renamed", renamed);
    vars.set_literal("untracked", untracked);
    vars.set_literal("stashed", stashed);
    vars.set_literal("ahead", ahead);
    vars.set_literal("behind", behind);
    vars.set_literal("diverged", diverged);
    vars.set_literal("ahead_behind", ahead_behind);
    vars.set_literal("all_status", all_status);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

fn symbol(
    table: &ModuleTable<'_>,
    keys: &[&str],
    default: &str,
    count: usize,
    status: &GitStatus,
) -> String {
    if count == 0 {
        return String::new();
    }
    substitute_symbol(&table.get_str(keys, default), count, status)
}

fn substitute_symbol(template: &str, count: usize, status: &GitStatus) -> String {
    template
        .replace("${count}", &count.to_string())
        .replace("$count", &count.to_string())
        .replace("${ahead_count}", &status.ahead.to_string())
        .replace("$ahead_count", &status.ahead.to_string())
        .replace("${behind_count}", &status.behind.to_string())
        .replace("$behind_count", &status.behind.to_string())
}

/// Computes status from the index/worktree, then refines it with a
/// timeout-bounded `git status --porcelain` when available.
pub fn compute_status(env: &dyn PromptEnv, repo: &GitRepo, timeout_ms: u64) -> GitStatus {
    let stashed = if stash_exists(env, repo) { 1 } else { 0 };
    let mut fallback = GitStatus { stashed, ..GitStatus::default() };

    if let Some(worktree) = &repo.worktree {
        let index_bytes = env.read_file_bytes(&join_path(&repo.git_dir, "index"));
        let entries = index_bytes.as_deref().and_then(parse_index).unwrap_or_default();
        let index: BTreeMap<String, IndexEntry> =
            entries.into_iter().map(|entry| (entry.path.clone(), entry)).collect();
        let files = collect_worktree_files(env, worktree);
        for relative in &files {
            match index.get(relative) {
                None => fallback.untracked += 1,
                Some(entry) => {
                    let full = join_path(worktree, relative);
                    if let Some(bytes) = env.read_file_bytes(&full)
                        && (bytes.len() as u32 != entry.size || git_blob_sha1(&bytes) != entry.sha1)
                    {
                        fallback.modified += 1;
                    }
                }
            }
        }
        for path in index.keys() {
            if !env.exists(&join_path(worktree, path)) {
                fallback.deleted += 1;
            }
        }

        let outcome = env.run_command(
            "git",
            &["-C", worktree, "status", "--porcelain=v1", "--branch", "--untracked-files=all"],
            timeout_ms,
        );
        if outcome.success && !outcome.timed_out {
            let mut refined = parse_porcelain(&outcome.stdout);
            refined.stashed = stashed;
            return refined;
        }
    }
    fallback
}

fn stash_exists(env: &dyn PromptEnv, repo: &GitRepo) -> bool {
    let stash_ref = join_path(&repo.git_dir, "refs/stash");
    if env.exists(&stash_ref) || env.read_file(&stash_ref).is_some_and(|text| !text.trim().is_empty()) {
        return true;
    }
    if env.exists(&join_path(&repo.git_dir, "logs/refs/stash")) {
        return true;
    }
    env.read_file(&join_path(&repo.git_dir, "packed-refs"))
        .is_some_and(|text| text.lines().any(|line| line.split_whitespace().nth(1) == Some("refs/stash")))
}

fn collect_worktree_files(env: &dyn PromptEnv, root: &str) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![(root.to_owned(), String::new(), 0usize)];
    while let Some((dir, relative, depth)) = stack.pop() {
        if depth > 32 || files.len() >= 20_000 {
            continue;
        }
        for entry in env.list_dir(&dir) {
            if entry == ".git" {
                continue;
            }
            let full = join_path(&dir, &entry);
            let child_relative =
                if relative.is_empty() { entry.clone() } else { format!("{relative}/{entry}") };
            if env.is_dir(&full) {
                stack.push((full, child_relative, depth + 1));
            } else {
                files.push(child_relative);
                if files.len() >= 20_000 {
                    break;
                }
            }
        }
    }
    files.sort();
    files
}

struct IndexEntry {
    path: String,
    sha1: [u8; 20],
    size: u32,
}

fn be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parses a git index (DIRC v2/v3) without memory mapping.
fn parse_index(bytes: &[u8]) -> Option<Vec<IndexEntry>> {
    if bytes.len() < 12 || &bytes[0..4] != b"DIRC" {
        return None;
    }
    let version = be_u32(bytes, 4)?;
    if version != 2 && version != 3 {
        return None;
    }
    let count = be_u32(bytes, 8)? as usize;
    let mut position = 12usize;
    let mut entries = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        if position.checked_add(62)? > bytes.len() {
            return None;
        }
        let header = &bytes[position..];
        let size = be_u32(header, 36)?;
        let sha1: [u8; 20] = header[40..60].try_into().ok()?;
        let flags = u16::from_be_bytes([header[60], header[61]]);
        let mut name_start = position + 62;
        if flags & 0x4000 != 0 {
            name_start += 2;
        }
        if name_start > bytes.len() {
            return None;
        }
        let name_length = (flags & 0x0fff) as usize;
        let name_end = if name_length < 0x0fff {
            let end = name_start.checked_add(name_length)?;
            if end > bytes.len() {
                return None;
            }
            end
        } else {
            let mut end = name_start;
            while end < bytes.len() && bytes[end] != 0 {
                end += 1;
            }
            end
        };
        let path = std::str::from_utf8(&bytes[name_start..name_end]).ok()?.to_owned();
        let header_len = name_start - position;
        let entry_len = (header_len + path.len() + 1 + 7) & !7;
        position = position.checked_add(entry_len)?;
        if position > bytes.len() {
            return None;
        }
        entries.push(IndexEntry { path, sha1, size });
    }
    Some(entries)
}

/// Parses `git status --porcelain=v1 --branch` output.
pub fn parse_porcelain(output: &str) -> GitStatus {
    let mut status = GitStatus::default();
    for line in output.lines() {
        if let Some(header) = line.strip_prefix("## ") {
            if let Some(start) = header.find('[')
                && let Some(end) = header[start..].find(']')
            {
                let inside = &header[start + 1..start + end];
                for part in inside.split(',') {
                    let part = part.trim();
                    if let Some(value) = part.strip_prefix("ahead ") {
                        status.ahead = value.trim().parse().unwrap_or(0);
                    } else if let Some(value) = part.strip_prefix("behind ") {
                        status.behind = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            continue;
        }
        if line.len() < 2 {
            continue;
        }
        let bytes = line.as_bytes();
        let x = bytes[0] as char;
        let y = bytes[1] as char;
        if x == '?' && y == '?' {
            status.untracked += 1;
            continue;
        }
        if x == '!' && y == '!' {
            continue;
        }
        if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
            status.conflicted += 1;
            continue;
        }
        match x {
            'R' | 'C' => status.renamed += 1,
            'A' | 'M' | 'T' => status.staged += 1,
            'D' => status.deleted += 1,
            _ => {}
        }
        match y {
            'M' | 'T' => status.modified += 1,
            'D' => status.deleted += 1,
            'R' | 'C' => status.renamed += 1,
            _ => {}
        }
    }
    status
}

fn git_blob_sha1(content: &[u8]) -> [u8; 20] {
    let mut data = format!("blob {}\0", content.len()).into_bytes();
    data.extend_from_slice(content);
    sha1(&data)
}

/// Pure-Rust SHA-1 for git object hashes.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0 = 0x6745_2301u32;
    let mut h1 = 0xefcd_ab89u32;
    let mut h2 = 0x98ba_dcfeu32;
    let mut h3 = 0x1032_5476u32;
    let mut h4 = 0xc3d2_e1f0u32;
    let bit_length = (data.len() as u64) * 8;
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut words = [0u32; 80];
        for (index, word) in words.iter_mut().enumerate().take(16) {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..80 {
            words[index] = (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                .rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (index, &word) in words.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::CommandOutcome;
    use crate::modules::test_support::MockEnv;

    fn head_hash() -> &'static str {
        "0123456789abcdef0123456789abcdef01234567"
    }

    fn repo_env() -> MockEnv {
        let mut env = MockEnv::new("/repo/sub");
        env.set_file("/repo/.git/HEAD", "ref: refs/heads/main\n");
        env.set_file("/repo/.git/refs/heads/main", &format!("{}\n", head_hash()));
        env
    }

    fn index_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"DIRC");
        out.extend_from_slice(&2u32.to_be_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for (path, content) in entries {
            let start = out.len();
            let mut header = [0u8; 62];
            header[36..40].copy_from_slice(&(content.len() as u32).to_be_bytes());
            header[40..60].copy_from_slice(&git_blob_sha1_helper(content));
            let flags = path.len().min(0x0fff) as u16;
            header[60..62].copy_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(&header);
            out.extend_from_slice(path.as_bytes());
            out.push(0);
            while (out.len() - start) % 8 != 0 {
                out.push(0);
            }
        }
        out
    }

    fn git_blob_sha1_helper(content: &[u8]) -> [u8; 20] {
        git_blob_sha1_for_tests(content)
    }

    fn git_blob_sha1_for_tests(content: &[u8]) -> [u8; 20] {
        let mut data = format!("blob {}\0", content.len()).into_bytes();
        data.extend_from_slice(content);
        sha1(&data)
    }

    #[test]
    fn sha1_matches_known_vectors() {
        let digest = sha1(b"abc");
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
        let blob = git_blob_sha1_for_tests(b"hello\n");
        let hex: String = blob.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, "ce013625030ba8dba906f756967f9e9ca394464a");
    }

    #[test]
    fn finds_repo_walking_parents_and_resolves_packed_refs() {
        let mut env = MockEnv::new("/repo/deep/sub");
        env.set_file("/repo/.git/HEAD", "ref: refs/heads/main\n");
        env.set_file(
            "/repo/.git/packed-refs",
            &format!("# pack-refs with: peeled fully-peeled\n{} refs/heads/main\n", head_hash()),
        );
        let repo = find_repo(&env, "/repo/deep/sub").unwrap();
        assert_eq!(repo.worktree.as_deref(), Some("/repo"));
        assert_eq!(repo.branch.as_deref(), Some("main"));
        assert_eq!(repo.head_commit.as_deref(), Some(head_hash()));
        assert!(!repo.detached);
    }

    #[test]
    fn handles_detached_head_and_unborn_branch_and_bare_repo() {
        let palette = Palette::default();
        let config = StarshipConfig::from_toml(
            "[git_branch]\nsymbol = \"git:\"\nformat = \"$symbol$branch\"\nstyle = \"none\"\n",
        )
        .unwrap();

        let mut detached = MockEnv::new("/repo");
        detached.set_file("/repo/.git/HEAD", &format!("{}\n", head_hash()));
        let out = render_branch(&config, &detached, &PromptContext::default(), &palette);
        assert_eq!(out, "git:0123456");
        let only = StarshipConfig::from_toml(
            "[git_branch]\nonly_attached = true\nsymbol = \"git:\"\nformat = \"$symbol$branch\"\n",
        )
        .unwrap();
        assert!(render_branch(&only, &detached, &PromptContext::default(), &palette).is_empty());

        let mut unborn = MockEnv::new("/unborn");
        unborn.set_file("/unborn/.git/HEAD", "ref: refs/heads/feature\n");
        let out = render_branch(&config, &unborn, &PromptContext::default(), &palette);
        assert_eq!(out, "git:feature");

        let mut bare = MockEnv::new("/bare");
        bare.set_file("/bare/HEAD", "ref: refs/heads/main\n");
        bare.set_file("/bare/refs/heads/main", &format!("{}\n", head_hash()));
        let repo = find_repo(&bare, "/bare").unwrap();
        assert!(repo.worktree.is_none());
        let out = render_branch(&config, &bare, &PromptContext::default(), &palette);
        assert_eq!(out, "git:main");
    }

    #[test]
    fn branch_truncates_and_respects_disabled() {
        let palette = Palette::default();
        let mut env = MockEnv::new("/repo");
        env.set_file("/repo/.git/HEAD", "ref: refs/heads/feature-very-long-name\n");
        let config = StarshipConfig::from_toml(
            "[git_branch]\nsymbol = \"git:\"\nformat = \"$symbol$branch\"\ntruncation_length = 7\n",
        )
        .unwrap();
        assert_eq!(
            render_branch(&config, &env, &PromptContext::default(), &palette),
            "git:feature…"
        );
        let disabled = StarshipConfig::from_toml("[git_branch]\ndisabled = true\n").unwrap();
        assert!(render_branch(&disabled, &env, &PromptContext::default(), &palette).is_empty());
    }

    #[test]
    fn detects_clean_modified_deleted_untracked_and_stashed_worktrees() {
        let palette = Palette::default();
        let config = StarshipConfig::from_toml(
            "[git_status]\nformat = \"$all_status\"\nmodified = \"M${count}\"\ndeleted = \"D${count}\"\nuntracked = \"U${count}\"\nstashed = \"S${count}\"\nstaged = \"A${count}\"\nconflicted = \"C${count}\"\nrenamed = \"R${count}\"\n",
        )
        .unwrap();

        let mut clean = repo_env();
        clean.set_file_bytes("/repo/.git/index", index_bytes(&[("hello.txt", b"hello")]));
        clean.set_file("/repo/hello.txt", "hello");
        assert_eq!(render_status(&config, &clean, &PromptContext::default(), &palette), "");

        let mut modified = repo_env();
        modified.set_file_bytes("/repo/.git/index", index_bytes(&[("hello.txt", b"hello")]));
        modified.set_file("/repo/hello.txt", "world");
        assert_eq!(render_status(&config, &modified, &PromptContext::default(), &palette), "M1");

        let mut deleted = repo_env();
        deleted.set_file_bytes("/repo/.git/index", index_bytes(&[("gone.txt", b"bye")]));
        assert_eq!(render_status(&config, &deleted, &PromptContext::default(), &palette), "D1");

        let mut untracked = repo_env();
        untracked.set_file_bytes("/repo/.git/index", index_bytes(&[]));
        untracked.set_file("/repo/new.txt", "new");
        assert_eq!(render_status(&config, &untracked, &PromptContext::default(), &palette), "U1");

        let mut stashed = repo_env();
        stashed.set_file_bytes("/repo/.git/index", index_bytes(&[]));
        stashed.set_file("/repo/.git/refs/stash", &format!("{}\n", head_hash()));
        assert_eq!(render_status(&config, &stashed, &PromptContext::default(), &palette), "S1");
    }

    #[test]
    fn parses_porcelain_and_prefers_git_command_result() {
        let status = parse_porcelain(
            "## main...origin/main [ahead 1, behind 2]\n M modified.txt\n?? new.txt\nR  old -> new\nUU conflict.txt\n",
        );
        assert_eq!(status.ahead, 1);
        assert_eq!(status.behind, 2);
        assert_eq!(status.modified, 1);
        assert_eq!(status.untracked, 1);
        assert_eq!(status.renamed, 1);
        assert_eq!(status.conflicted, 1);

        let palette = Palette::default();
        let env = repo_env();
        env.push_command(CommandOutcome::ok(
            "## main...origin/main [ahead 3, behind 4]\n M a\n?? b\n",
        ));
        let config = StarshipConfig::from_toml(
            "[git_status]\nformat = \"$all_status|$ahead_behind\"\nmodified = \"M${count}\"\nuntracked = \"U${count}\"\nahead = \"^${count}\"\nbehind = \"v${count}\"\ndiverged = \"^${ahead_count}v${behind_count}\"\n",
        )
        .unwrap();
        let out = render_status(&config, &env, &PromptContext::default(), &palette);
        assert_eq!(out, "M1U1|^3v4");
    }

    #[test]
    fn git_status_disabled_is_empty() {
        let palette = Palette::default();
        let env = repo_env();
        let config = StarshipConfig::from_toml("[git_status]\ndisabled = true\n").unwrap();
        assert!(render_status(&config, &env, &PromptContext::default(), &palette).is_empty());
    }
}
