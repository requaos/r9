//! `/lib/namespace`: the name space a new process wakes into.
//!
//! One command a line (`bind`, `mount`, `unmount`, `cd`, `clear`,
//! `import`, and `.` for an include), options before operands, single
//! quotes grouping and `$name` expanded outside them.  The donor is
//! `sys/src/libauth/newns.c`; [`load`] is its `newns(user, file)` and
//! [`add`] its `addns`.
//!
//! The operations are a trait — [`NamespaceOps`] — so parsing and order
//! are pinned on the host; `LiveNamespace` is `std::os::r9`'s calls.

/// The flags of a `bind` or `mount` line.  No `after` and no `before`
/// is `MREPL`; either is a union that tries its member first or last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NsFlags {
    pub after: bool,
    pub before: bool,
    pub create: bool,
    pub cache: bool,
}

impl NsFlags {
    /// `MREPL`: neither union flag was given.
    pub fn replace(self) -> bool {
        !self.after && !self.before
    }
}

/// What a namespace file does to a name space.
pub trait NamespaceOps {
    /// A new, empty namespace and environment (`RFENVG|RFCNAMEG`).
    fn new_namespace(&mut self) -> Result<(), String>;
    /// A new, empty namespace, keeping the environment (`RFCNAMEG`).
    fn clear_namespace(&mut self) -> Result<(), String>;
    fn bind(&mut self, source: &str, target: &str, flags: NsFlags) -> Result<(), String>;
    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: NsFlags,
    ) -> Result<(), String>;
    fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String>;
    fn chdir(&mut self, path: &str) -> Result<(), String>;
    fn import(
        &mut self,
        system: &str,
        tree: &str,
        target: &str,
        flags: NsFlags,
    ) -> Result<(), String>;
    /// An include, or one of `#e`'s files for `$name`.
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String>;
    /// `#e/<name>`, the first value of a list.
    fn env(&mut self, name: &str) -> Option<String>;
    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String>;
}

/// A line's longest argument, the donor's `MAXARG`.
const MAX_ARG: usize = 10 * 28;
/// The donor's `ANAMELEN`.
const MAX_NAME: usize = 28;
/// Includes within includes; the donor has no limit and recurses.
const MAX_DEPTH: usize = 32;

/// `newns(user, file)`: a fresh namespace and environment with `user`
/// and `home`, then `file`'s commands.
pub fn load<O: NamespaceOps>(ops: &mut O, user: &str, file: &str) -> Result<(), String> {
    ops.new_namespace()?;
    ops.set_env("user", user)?;
    ops.set_env("home", &format!("/usr/{user}"))?;
    load_file(ops, file, 0)
}

/// `addns(user, file)`: `file`'s commands in the namespace that is.
pub fn add<O: NamespaceOps>(ops: &mut O, file: &str) -> Result<(), String> {
    load_file(ops, file, 0)
}

fn load_file<O: NamespaceOps>(ops: &mut O, path: &str, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("{path}: includes nested more than {MAX_DEPTH} deep"));
    }
    let bytes = ops.read_file(path)?;
    let text = String::from_utf8_lossy(&bytes);
    for (number, line) in text.lines().enumerate() {
        let line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let raw = split_args(line).map_err(|error| format!("{path}:{}: {error}", number + 1))?;
        let args = raw
            .iter()
            .map(|argument| expand(ops, argument))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("{path}:{}: {error}", number + 1))?;
        apply(ops, &args, depth)
            .map_err(|error| format!("{path}:{}: {error}", number + 1))?;
    }
    Ok(())
}

/// A line into raw arguments: space, tab and carriage return separate,
/// single quotes group and are kept for [`expand`].
fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut arguments = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quote = false;
    for character in line.chars() {
        if in_quote {
            current.push(character);
            if character == '\'' {
                in_quote = false;
            }
        } else {
            match character {
                '\'' => {
                    current.push(character);
                    in_quote = true;
                    in_token = true;
                }
                ' ' | '\t' | '\r' => {
                    if in_token {
                        arguments.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                other => {
                    current.push(other);
                    in_token = true;
                }
            }
        }
    }
    if in_quote {
        return Err("unterminated quote".into());
    }
    if in_token {
        arguments.push(current);
    }
    Ok(arguments)
}

/// `$name` outside single quotes and Plan 9 unquoting in one pass, as the
/// donor's `expandarg` + `unquote`: the name runs to one of `/ . ! ' $`, an
/// unknown name is empty, expanded bytes stand literally, and a doubled quote
/// inside single quotes emits one quote.  The whole argument is at most
/// [`MAX_ARG`] bytes.
fn expand<O: NamespaceOps>(ops: &mut O, argument: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = argument;
    let mut in_quote = false;
    while !rest.is_empty() {
        if in_quote {
            let Some(index) = rest.find('\'') else {
                out.push_str(rest);
                break;
            };
            out.push_str(&rest[..index]);
            let after = &rest[index + 1..];
            if let Some(after_second) = after.strip_prefix('\'') {
                out.push('\'');
                rest = after_second;
            } else {
                in_quote = false;
                rest = after;
            }
            continue;
        }
        let Some((index, character)) = rest.char_indices().find(|&(_, c)| c == '\'' || c == '$')
        else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..index]);
        let after = &rest[index + 1..];
        if character == '\'' {
            in_quote = true;
            rest = after;
            continue;
        }
        let end = after
            .find(['/', '.', '!', '\'', '$'])
            .unwrap_or(after.len());
        let name = &after[..end];
        if !name.is_empty()
            && name.len() < MAX_NAME
            && let Some(value) = ops.env(name)
        {
            let value = value.split('\0').next().unwrap_or("");
            out.push_str(value);
        }
        rest = &after[end..];
    }
    if out.len() >= MAX_ARG {
        return Err(format!("argument longer than {MAX_ARG} bytes"));
    }
    Ok(out)
}

/// One parsed line: its command, its flags, its operands.
fn command(args: &[String]) -> Option<(&str, NsFlags, &[String])> {
    let name = args.first()?.as_str();
    let mut flags = NsFlags::default();
    let mut index = 1;
    while index < args.len() && args[index].starts_with('-') && args[index] != "-" {
        if args[index] == "--" {
            index += 1;
            break;
        }
        for letter in args[index][1..].chars() {
            match letter {
                'a' => flags.after = true,
                'b' => flags.before = true,
                'c' => flags.create = true,
                'C' => flags.cache = true,
                _ => return None,
            }
        }
        index += 1;
    }
    Some((name, flags, &args[index..]))
}

fn apply<O: NamespaceOps>(ops: &mut O, args: &[String], depth: usize) -> Result<(), String> {
    let Some((name, flags, operands)) = command(args) else {
        return Ok(());
    };
    match (name, operands) {
        (".", [file]) => {
            let _ = load_file(ops, file, depth + 1);
        }
        ("clear", []) => ops.clear_namespace()?,
        ("bind", [source, target]) => ops.bind(source, target, flags)?,
        ("mount", [source, target]) => ops.mount(source, target, "", flags)?,
        ("mount", [source, target, aname]) => ops.mount(source, target, aname, flags)?,
        ("unmount", [target]) => ops.unmount(None, target)?,
        ("unmount", [source, target]) => ops.unmount(Some(source), target)?,
        ("cd", [path]) => ops.chdir(path)?,
        ("import", [system, tree]) => ops.import(system, tree, tree, flags)?,
        ("import", [system, tree, target]) => ops.import(system, tree, target, flags)?,
        // The donor silently skips a command whose shape it does not know.
        _ => {}
    }
    Ok(())
}

/// The live namespace: `std::os::r9`'s calls and `#e`'s files.
#[cfg(target_os = "r9")]
pub struct LiveNamespace;

#[cfg(target_os = "r9")]
impl NamespaceOps for LiveNamespace {
    fn new_namespace(&mut self) -> Result<(), String> {
        use std::os::r9::{Rfork, rfork_self};
        rfork_self(Rfork::RFENVG | Rfork::RFCNAMEG).map_err(|error| error.to_string())
    }

    fn clear_namespace(&mut self) -> Result<(), String> {
        use std::os::r9::{Rfork, rfork_self};
        rfork_self(Rfork::RFCNAMEG).map_err(|error| error.to_string())
    }

    fn bind(&mut self, source: &str, target: &str, flags: NsFlags) -> Result<(), String> {
        use std::os::r9::bind;
        use std::path::Path;
        bind(Path::new(source), Path::new(target), mount_flags(flags))
            .map_err(|error| error.to_string())
    }

    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: NsFlags,
    ) -> Result<(), String> {
        use std::os::fd::AsFd;
        use std::os::r9::mount;
        use std::path::Path;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(source)
            .map_err(|error| error.to_string())?;
        mount(file.as_fd(), None, Path::new(target), mount_flags(flags), aname)
            .map_err(|error| error.to_string())
    }

    fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String> {
        use std::os::r9::unmount;
        use std::path::Path;
        let source = source.map(Path::new);
        unmount(source, Path::new(target)).map_err(|error| error.to_string())
    }

    fn chdir(&mut self, path: &str) -> Result<(), String> {
        std::env::set_current_dir(path).map_err(|error| error.to_string())
    }

    fn import(
        &mut self,
        _system: &str,
        _tree: &str,
        _target: &str,
        _flags: NsFlags,
    ) -> Result<(), String> {
        Err("import: no exportfs client in this namespace".into())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|error| error.to_string())
    }

    fn env(&mut self, name: &str) -> Option<String> {
        let bytes = std::fs::read(format!("#e/{name}")).ok()?;
        let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
        Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
    }

    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
        std::fs::write(format!("#e/{name}"), value).map_err(|error| error.to_string())
    }
}

#[cfg(target_os = "r9")]
fn mount_flags(flags: NsFlags) -> std::os::r9::MountFlags {
    use std::os::r9::MountFlags;
    let mut result = MountFlags::MREPL;
    if flags.after {
        result = MountFlags::MAFTER;
    }
    if flags.before {
        result = result.union(MountFlags::MBEFORE);
    }
    if flags.create {
        result = result.union(MountFlags::MCREATE);
    }
    if flags.cache {
        result = result.union(MountFlags::MCACHE);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Mock {
        log: Vec<String>,
        files: HashMap<String, String>,
        env: HashMap<String, String>,
    }

    impl Mock {
        fn with(files: &[(&str, &str)]) -> Mock {
            let mut mock = Mock::default();
            for (path, text) in files {
                mock.files.insert((*path).into(), (*text).into());
            }
            mock.env.insert("user".into(), "glenda".into());
            mock.env.insert("cputype".into(), "amd64".into());
            mock.env.insert("objtype".into(), "amd64".into());
            mock
        }
    }

    impl NamespaceOps for Mock {
        fn new_namespace(&mut self) -> Result<(), String> {
            self.log.push("new".into());
            Ok(())
        }

        fn clear_namespace(&mut self) -> Result<(), String> {
            self.log.push("clear".into());
            Ok(())
        }

        fn bind(&mut self, source: &str, target: &str, flags: NsFlags) -> Result<(), String> {
            self.log.push(format!("bind {} {} {}", flag_word(flags), source, target));
            Ok(())
        }

        fn mount(
            &mut self,
            source: &str,
            target: &str,
            aname: &str,
            flags: NsFlags,
        ) -> Result<(), String> {
            self.log
                .push(format!("mount {} {} {} {}", flag_word(flags), source, target, aname));
            Ok(())
        }

        fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String> {
            self.log.push(format!("unmount {} {}", source.unwrap_or("-"), target));
            Ok(())
        }

        fn chdir(&mut self, path: &str) -> Result<(), String> {
            self.log.push(format!("cd {path}"));
            Ok(())
        }

        fn import(
            &mut self,
            system: &str,
            tree: &str,
            target: &str,
            flags: NsFlags,
        ) -> Result<(), String> {
            self.log
                .push(format!("import {} {system} {tree} {target}", flag_word(flags)));
            Ok(())
        }

        fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.files
                .get(path)
                .map(|text| text.as_bytes().to_vec())
                .ok_or_else(|| format!("can't open {path}"))
        }

        fn env(&mut self, name: &str) -> Option<String> {
            self.env.get(name).cloned()
        }

        fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
            self.log.push(format!("setenv {name}={value}"));
            self.env.insert(name.into(), value.into());
            Ok(())
        }
    }

    fn flag_word(flags: NsFlags) -> &'static str {
        match (flags.after, flags.before, flags.create, flags.cache) {
            (false, false, false, false) => "repl",
            (true, false, false, false) => "after",
            (false, true, false, false) => "before",
            (false, false, true, false) => "repl,create",
            (true, true, false, false) => "after,before",
            (true, true, true, true) => "after,before,create,cache",
            _ => "other",
        }
    }

    #[test]
    fn load_sets_the_environment_and_reads_the_file_in_order() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "# a comment\n\
             \n\
             bind -a /a /b\n\
             mount -c /srv/x /n/x aname\n\
             unmount /n/x\n\
             unmount /a /b\n\
             cd /usr/$user\n\
             clear\n",
        )]);
        load(&mut mock, "glenda", "/lib/namespace").unwrap();
        assert_eq!(
            mock.log,
            vec![
                "new",
                "setenv user=glenda",
                "setenv home=/usr/glenda",
                "bind after /a /b",
                "mount repl,create /srv/x /n/x aname",
                "unmount - /n/x",
                "unmount /a /b",
                "cd /usr/glenda",
                "clear",
            ]
        );
    }

    #[test]
    fn an_include_is_read_where_it_stands() {
        let mut mock = Mock::with(&[
            ("/lib/namespace", "bind /a /b\n. /lib/extra\ncd /end\n"),
            ("/lib/extra", "bind -b /x /y\ncd /inner\n"),
        ]);
        add(&mut mock, "/lib/namespace").unwrap();
        assert_eq!(
            mock.log,
            vec!["bind repl /a /b", "bind before /x /y", "cd /inner", "cd /end"]
        );
    }

    #[test]
    fn a_missing_include_is_skipped_like_the_donor() {
        let mut mock = Mock::with(&[("/lib/namespace", ". /lib/none\ncd /after\n")]);
        add(&mut mock, "/lib/namespace").unwrap();
        assert_eq!(mock.log, vec!["cd /after"]);
    }

    #[test]
    fn dollar_names_expand_outside_quotes_and_stop_at_terminators() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind /usr/$user /n/$cputype/$objtype\n\
             bind '/usr/$user' /literal\n\
             bind /x/$unknown/y /z\n",
        )]);
        add(&mut mock, "/lib/namespace").unwrap();
        assert_eq!(
            mock.log,
            vec![
                "bind repl /usr/glenda /n/amd64/amd64",
                "bind repl /usr/$user /literal",
                "bind repl /x//y /z",
            ]
        );
    }

    #[test]
    fn a_doubled_quote_is_one_quote_and_flags_are_bundled() {
        let mut mock = Mock::with(&[("/lib/namespace", "bind -abcC '/a''b' /t\n")]);
        add(&mut mock, "/lib/namespace").unwrap();
        assert_eq!(mock.log, vec!["bind after,before,create,cache /a'b /t"]);
    }

    #[test]
    fn import_mounts_at_the_tree_without_a_fourth_word() {
        let mut mock = Mock::with(&[
            ("/lib/namespace", "import tcp!x /n/remote\nimport -a tcp!y /tree /n/dest\n"),
        ]);
        add(&mut mock, "/lib/namespace").unwrap();
        assert_eq!(
            mock.log,
            vec![
                "import repl tcp!x /n/remote /n/remote",
                "import after tcp!y /tree /n/dest",
            ]
        );
    }

    #[test]
    fn a_wrong_arity_or_unknown_flag_is_skipped() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind only-one\nmount -z /a /b\nbogus /a /b\nbind /a /b /c\ncd\n",
        )]);
        add(&mut mock, "/lib/namespace").unwrap();
        assert!(mock.log.is_empty(), "{:?}", mock.log);
    }

    #[test]
    fn quotes_group_spaces() {
        assert_eq!(
            split_args("bind '/a b' /c").unwrap(),
            vec!["bind".to_string(), "'/a b'".to_string(), "/c".to_string()]
        );
        assert!(split_args("bind 'unterminated").is_err());
    }

    #[test]
    fn the_argument_length_is_the_donors() {
        let mut mock = Mock::default();
        let long = "x".repeat(MAX_ARG);
        assert!(expand(&mut mock, &long).is_err());
        assert!(expand(&mut mock, &"x".repeat(MAX_ARG - 1)).is_ok());
    }

    #[test]
    fn empty_and_escaped_quotes_and_quoted_env_values_preserve_plan9_rules() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "mount /srv/x /n/x ''\n\
             bind '''' ''/t\n\
             cd /usr/$user\n",
        )]);
        mock.env.insert("user".into(), "o'neil".into());
        add(&mut mock, "/lib/namespace").unwrap();
        assert_eq!(
            mock.log,
            vec![
                "mount repl /srv/x /n/x ",
                "bind repl ' /t",
                "cd /usr/o'neil",
            ]
        );
        let quoted_near_limit = format!("'{}'", "x".repeat(MAX_ARG - 1));
        assert_eq!(expand(&mut mock, &quoted_near_limit).unwrap().len(), MAX_ARG - 1);
    }
}
