//! `/mail/lib/namefiles` alias expansion, as `upas/aliasmail` reads it.
//!
//! A namefile has one alias per line: the name, then the addresses it
//! expands to.  Names are case-insensitive; `#include file` reads another
//! list.  Loops are cut at a fixed depth.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use crate::rewrite::Resolver;

/// Alias definitions and the files they came from.
#[derive(Clone, Debug, Default)]
pub struct AliasDb {
    aliases: BTreeMap<String, Vec<String>>,
    files: Vec<PathBuf>,
}

impl AliasDb {
    /// An empty database.
    pub fn new() -> Self {
        Self::default()
    }

    /// The aliases.
    pub fn aliases(&self) -> &BTreeMap<String, Vec<String>> {
        &self.aliases
    }

    /// The files read.
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    /// Add one definition; later definitions replace earlier ones.
    pub fn insert(&mut self, name: &str, addresses: Vec<String>) {
        self.aliases.insert(name.to_ascii_lowercase(), addresses);
    }

    /// Read a `namefiles` list: each non-comment line names a file.
    /// Relative paths are resolved against the list's directory.
    pub fn load_lists(paths: &[PathBuf]) -> io::Result<Self> {
        let mut db = AliasDb::new();
        for path in paths {
            db.read_list(path, 0)?;
        }
        Ok(db)
    }

    /// Read one namefile into the database.
    pub fn load_file(path: &Path) -> io::Result<Self> {
        let mut db = AliasDb::new();
        db.read_namefile(path, 0)?;
        Ok(db)
    }

    fn read_list(&mut self, path: &Path, depth: usize) -> io::Result<()> {
        if depth > 8 {
            return Ok(());
        }
        let text = crate::util::read_text(path)?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let file =
                if Path::new(line).is_absolute() { PathBuf::from(line) } else { base.join(line) };
            if file.is_dir() {
                continue;
            }
            let _ = self.read_namefile(&file, depth + 1);
        }
        Ok(())
    }

    fn read_namefile(&mut self, path: &Path, depth: usize) -> io::Result<()> {
        if depth > 8 {
            return Ok(());
        }
        let text = crate::util::read_text(path)?;
        self.files.push(path.to_path_buf());
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') && !line.starts_with("#include") {
                continue;
            }
            let fields = crate::rewrite::split_fields(line);
            if fields.is_empty() {
                continue;
            }
            if fields[0].eq_ignore_ascii_case("#include") {
                if let Some(include) = fields.get(1) {
                    let file = if Path::new(include).is_absolute() {
                        PathBuf::from(include)
                    } else {
                        base.join(include)
                    };
                    let _ = self.read_namefile(&file, depth + 1);
                }
                continue;
            }
            let name = fields[0].to_ascii_lowercase();
            let mut values = Vec::new();
            for field in &fields[1..] {
                for value in field.split(',') {
                    let value = value.trim();
                    if !value.is_empty() {
                        values.push(value.to_owned());
                    }
                }
            }
            self.aliases.insert(name, values);
        }
        Ok(())
    }

    /// Expand one name.  Unknown names expand to themselves.
    pub fn expand(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        self.expand_into(name, 0, &mut seen, &mut out);
        if out.is_empty() {
            out.push(name.to_owned());
        }
        out
    }

    fn expand_into(
        &self,
        name: &str,
        depth: usize,
        seen: &mut BTreeSet<String>,
        out: &mut Vec<String>,
    ) {
        if depth > 16 {
            return;
        }
        let key = name.to_ascii_lowercase();
        let Some(values) = self.aliases.get(&key) else {
            out.push(name.to_owned());
            return;
        };
        if !seen.insert(key.clone()) {
            return;
        }
        for value in values {
            self.expand_into(value, depth + 1, seen, out);
        }
        seen.remove(&key);
    }

    /// `aliasmail`'s answer for one line: the alias expansion as written,
    /// or `local!name` when the name has none.
    pub fn translate_line(&self, name: &str) -> Vec<String> {
        let key = name.to_ascii_lowercase();
        match self.aliases.get(&key) {
            Some(values) if !values.is_empty() => values.clone(),
            _ => vec![format!("local!{}", name.to_ascii_lowercase())],
        }
    }
}

impl Resolver for AliasDb {
    fn expand_alias(&mut self, name: &str) -> Vec<String> {
        let key = name.to_ascii_lowercase();
        if self.aliases.contains_key(&key) { self.expand(name) } else { Vec::new() }
    }

    fn translate(&mut self, name: &str) -> Vec<String> {
        let key = name.to_ascii_lowercase();
        if self.aliases.contains_key(&key) {
            self.expand(name)
        } else {
            vec![format!("local!{}", name.to_ascii_lowercase())]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDir;

    #[test]
    fn namefiles_expand_recursively_and_survive_loops() {
        let dir = TempDir::new("aliases").unwrap();
        std::fs::write(
            dir.join("names"),
            "postmaster glenda@example.com\n\
             staff postmaster, bob@example.org\n\
             loop loop2\n\
             loop2 loop\n",
        )
        .unwrap();
        std::fs::write(dir.join("namefiles"), "names\n").unwrap();
        let db = AliasDb::load_lists(&[dir.join("namefiles")]).unwrap();
        assert_eq!(db.expand("POSTMASTER"), vec![String::from("glenda@example.com")]);
        assert_eq!(
            db.expand("staff"),
            vec![String::from("glenda@example.com"), String::from("bob@example.org")]
        );
        assert!(db.expand("loop").is_empty() || db.expand("loop").len() <= 1);
        assert_eq!(AliasDb::new().translate_line("nobody"), vec![String::from("local!nobody")]);
        assert_eq!(db.files().len(), 1);
    }

    #[test]
    fn include_and_case_insensitive_lookup() {
        let dir = TempDir::new("alias-include").unwrap();
        std::fs::write(dir.join("main"), "Admin Alice@Example.com\n#include extra\n").unwrap();
        std::fs::write(dir.join("extra"), "admin2 bob@example.com\n").unwrap();
        let db = AliasDb::load_file(&dir.join("main")).unwrap();
        assert_eq!(db.expand("admin"), vec![String::from("Alice@Example.com")]);
        assert_eq!(db.expand("admin2"), vec![String::from("bob@example.com")]);
    }
}
