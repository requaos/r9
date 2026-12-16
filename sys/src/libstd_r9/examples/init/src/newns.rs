//! `/lib/namespace`: the name space a new process wakes into.
//!
//! One command a line (`bind`, `mount`, `unmount`, `cd`, `clear`,
//! `import`, and `.` for an include), options before operands, single
//! quotes grouping and `$name` expanded outside them.  The donor is
//! `sys/src/libauth/newns.c`; [`load`] is its `newns(user, file)` and
//! [`add`] its `addns`.  As there, a line that fails is skipped and the
//! file goes on; its failure is kept in the [`Report`] for the caller to
//! print, where the donor prints it only under `newnsdebug`.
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
    /// The donor's `famount`, which on r9 is the no-auth mount: identity is
    /// the kernel's 9P2000.aead (mesh), never a Plan 9 p9any exchange here.
    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: NsFlags,
    ) -> Result<(), String>;
    fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String>;
    fn chdir(&mut self, path: &str) -> Result<(), String>;
    /// The working directory, for the donor's "make sure we managed to cd
    /// into the new name space".
    fn cwd(&mut self) -> Option<String> {
        None
    }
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
/// The donor's `NARG`: a line of this many words or more is skipped.
const NARG: usize = 15;
/// Includes within includes; the donor has no limit and recurses.
const MAX_DEPTH: usize = 32;

/// The lines that failed, each `file:line: what: why`, in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub errors: Vec<String>,
}

/// `newns(user, file)`: the file is opened first (a file that will not
/// open changes nothing), then a fresh namespace and environment with
/// `user` and `home`, then the file's commands.  `None` is
/// `/lib/namespace`.  Without a rooted `cd` the old directory is entered
/// again in the new name space, or `/`.
pub fn load<O: NamespaceOps>(
    ops: &mut O,
    user: &str,
    file: Option<&str>,
) -> Result<Report, String> {
    let file = file.unwrap_or("/lib/namespace");
    let bytes = ops.read_file(file).map_err(|error| format!("can't open {file}: {error}"))?;
    let dir = ops.cwd();
    ops.new_namespace()?;
    let mut report = Report::default();
    if let Err(error) = ops.set_env("user", user) {
        report.errors.push(format!("setenv user: {error}"));
    }
    if let Err(error) = ops.set_env("home", &format!("/usr/{user}")) {
        report.errors.push(format!("setenv home: {error}"));
    }
    let cdroot = run_file(ops, file, &bytes, 0, &mut report);
    if !cdroot && dir.is_none_or(|dir| ops.chdir(&dir).is_err()) {
        let _ = ops.chdir("/");
    }
    Ok(report)
}

/// `addns(user, file)`: the file's commands in the namespace that is.  The
/// donor has no default file for it.
pub fn add<O: NamespaceOps>(ops: &mut O, file: Option<&str>) -> Result<Report, String> {
    let Some(file) = file else {
        return Err("no namespace file specified".into());
    };
    let bytes = ops.read_file(file).map_err(|error| format!("can't open {file}: {error}"))?;
    let mut report = Report::default();
    run_file(ops, file, &bytes, 0, &mut report);
    Ok(report)
}

/// The donor's `nsfile`: every line, whatever the one before did; true
/// when a line `cd`'d to a rooted directory.
fn run_file<O: NamespaceOps>(
    ops: &mut O,
    path: &str,
    bytes: &[u8],
    depth: usize,
    report: &mut Report,
) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut cdroot = false;
    for (number, line) in text.lines().enumerate() {
        let line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = format!("{path}:{}", number + 1);
        let args = split_args(line).and_then(|raw| {
            raw.iter().map(|argument| expand(ops, argument)).collect::<Result<Vec<_>, _>>()
        });
        let args = match args {
            Ok(args) => args,
            Err(error) => {
                report.errors.push(format!("{at}: {error}; line skipped"));
                continue;
            }
        };
        match apply(ops, &args, depth, report) {
            Ok(rooted) => cdroot |= rooted,
            Err(error) => report.errors.push(format!("{at}: {error}")),
        }
    }
    cdroot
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
    if arguments.len() >= NARG {
        return Err(format!("more than {} words", NARG - 1));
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
        let end = after.find(['/', '.', '!', '\'', '$']).unwrap_or(after.len());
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

/// The donor's `nsop`: one line, answering whether it was a rooted `cd`.
/// A shape the donor does not know is skipped without a word, as there.
fn apply<O: NamespaceOps>(
    ops: &mut O,
    args: &[String],
    depth: usize,
    report: &mut Report,
) -> Result<bool, String> {
    let Some((name, flags, operands)) = command(args) else {
        return Ok(false);
    };
    let what = |verb: &str, error: String| format!("{verb} {}: {error}", operands.join(" "));
    match (name, operands) {
        (".", [file]) => {
            if depth >= MAX_DEPTH {
                return Err(format!(". {file}: includes nested more than {MAX_DEPTH} deep"));
            }
            // An include that will not open is skipped silently, as the donor's.
            if let Ok(bytes) = ops.read_file(file) {
                return Ok(run_file(ops, file, &bytes, depth + 1, report));
            }
        }
        ("clear", []) => ops.clear_namespace().map_err(|error| format!("clear: {error}"))?,
        ("bind", [source, target]) => {
            ops.bind(source, target, flags).map_err(|error| what("bind", error))?
        }
        ("mount", [source, target]) => {
            ops.mount(source, target, "", flags).map_err(|error| what("mount", error))?
        }
        ("mount", [source, target, aname]) => {
            ops.mount(source, target, aname, flags).map_err(|error| what("mount", error))?
        }
        ("unmount", [target]) => {
            ops.unmount(None, target).map_err(|error| what("unmount", error))?
        }
        ("unmount", [source, target]) => {
            ops.unmount(Some(source), target).map_err(|error| what("unmount", error))?
        }
        ("cd", [path]) => {
            ops.chdir(path).map_err(|error| what("cd", error))?;
            return Ok(path.starts_with('/'));
        }
        ("import", [system, tree]) => {
            ops.import(system, tree, tree, flags).map_err(|error| what("import", error))?
        }
        ("import", [system, tree, target]) => {
            ops.import(system, tree, target, flags).map_err(|error| what("import", error))?
        }
        _ => {}
    }
    Ok(false)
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

    /// No Plan 9 auth protocol: the mount is made with no auth descriptor
    /// under the kernel's rules (RFNOLEGACY refuses a legacy conversation),
    /// and a server that wants auth refuses the attach in its own words.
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

    fn cwd(&mut self) -> Option<String> {
        std::env::current_dir().ok().map(|dir| dir.display().to_string())
    }

    fn import(
        &mut self,
        _system: &str,
        _tree: &str,
        _target: &str,
        _flags: NsFlags,
    ) -> Result<(), String> {
        Err("no exportfs client in this namespace".into())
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
    use std::collections::{HashMap, HashSet};

    #[derive(Default)]
    struct Mock {
        log: Vec<String>,
        files: HashMap<String, String>,
        env: HashMap<String, String>,
        failing: HashSet<String>,
        cwd: Option<String>,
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

        fn fails(mut self, target: &str) -> Mock {
            self.failing.insert(target.into());
            self
        }

        fn result(&self, target: &str) -> Result<(), String> {
            if self.failing.contains(target) {
                Err(format!("'{target}' does not exist"))
            } else {
                Ok(())
            }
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
            self.result(target)
        }

        fn mount(
            &mut self,
            source: &str,
            target: &str,
            aname: &str,
            flags: NsFlags,
        ) -> Result<(), String> {
            self.log.push(format!("mount {} {} {} {}", flag_word(flags), source, target, aname));
            self.result(target)
        }

        fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String> {
            self.log.push(format!("unmount {} {}", source.unwrap_or("-"), target));
            self.result(target)
        }

        fn chdir(&mut self, path: &str) -> Result<(), String> {
            self.log.push(format!("cd {path}"));
            self.result(path)
        }

        fn cwd(&mut self) -> Option<String> {
            self.cwd.clone()
        }

        fn import(
            &mut self,
            system: &str,
            tree: &str,
            target: &str,
            flags: NsFlags,
        ) -> Result<(), String> {
            self.log.push(format!("import {} {system} {tree} {target}", flag_word(flags)));
            self.result(target)
        }

        fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.files
                .get(path)
                .map(|text| text.as_bytes().to_vec())
                .ok_or_else(|| format!("'{path}' does not exist"))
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
        let report = load(&mut mock, "glenda", None).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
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
    fn a_failing_line_is_reported_and_the_rest_still_runs() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind '#l' /net\nmount /srv/none /n/none\nbind /boot /n/b\n",
        )])
        .fails("/net")
        .fails("/n/none");
        let report = load(&mut mock, "glenda", None).unwrap();
        assert!(mock.log.contains(&"bind repl /boot /n/b".to_string()), "{:?}", mock.log);
        assert_eq!(
            report.errors,
            vec![
                "/lib/namespace:1: bind #l /net: '/net' does not exist",
                "/lib/namespace:2: mount /srv/none /n/none: '/n/none' does not exist",
            ]
        );
    }

    #[test]
    fn a_namespace_file_that_will_not_open_changes_nothing() {
        let mut mock = Mock::with(&[]);
        let error = load(&mut mock, "glenda", Some("/lib/missing")).unwrap_err();
        assert!(error.starts_with("can't open /lib/missing"), "{error}");
        assert!(mock.log.is_empty(), "no rfork, no setenv: {:?}", mock.log);
        assert_eq!(add(&mut mock, None).unwrap_err(), "no namespace file specified");
    }

    #[test]
    fn without_a_rooted_cd_the_old_directory_is_entered_again() {
        let mut mock = Mock::with(&[("/lib/namespace", "bind /a /b\n")]);
        mock.cwd = Some("/usr/glenda".into());
        load(&mut mock, "glenda", None).unwrap();
        assert_eq!(mock.log.last().map(String::as_str), Some("cd /usr/glenda"));

        let mut gone = Mock::with(&[("/lib/namespace", "bind /a /b\n")]).fails("/old");
        gone.cwd = Some("/old".into());
        load(&mut gone, "glenda", None).unwrap();
        assert_eq!(gone.log[gone.log.len() - 2..], ["cd /old", "cd /"]);

        let mut rooted = Mock::with(&[("/lib/namespace", "cd /tmp\nbind /a /b\n")]);
        rooted.cwd = Some("/usr/glenda".into());
        load(&mut rooted, "glenda", None).unwrap();
        assert_eq!(rooted.log.last().map(String::as_str), Some("bind repl /a /b"));
    }

    #[test]
    fn an_include_is_read_where_it_stands() {
        let mut mock = Mock::with(&[
            ("/lib/namespace", "bind /a /b\n. /lib/extra\ncd /end\n"),
            ("/lib/extra", "bind -b /x /y\ncd /inner\n"),
        ]);
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["bind repl /a /b", "bind before /x /y", "cd /inner", "cd /end"]);
    }

    #[test]
    fn a_missing_include_is_skipped_like_the_donor() {
        let mut mock = Mock::with(&[("/lib/namespace", ". /lib/none\ncd /after\n")]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["cd /after"]);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn an_include_loop_stops_and_is_reported() {
        let mut mock = Mock::with(&[("/lib/namespace", ". /lib/namespace\n")]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert!(report.errors[0].contains("nested"));
    }

    #[test]
    fn dollar_names_expand_outside_quotes_and_stop_at_terminators() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind /usr/$user /n/$cputype/$objtype\n\
             bind '/usr/$user' /literal\n\
             bind /x/$unknown/y /z\n",
        )]);
        add(&mut mock, Some("/lib/namespace")).unwrap();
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
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["bind after,before,create,cache /a'b /t"]);
    }

    #[test]
    fn import_mounts_at_the_tree_without_a_fourth_word() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "import tcp!x /n/remote\nimport -a tcp!y /tree /n/dest\n",
        )]);
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(
            mock.log,
            vec!["import repl tcp!x /n/remote /n/remote", "import after tcp!y /tree /n/dest",]
        );
    }

    #[test]
    fn a_wrong_arity_or_unknown_flag_is_skipped() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind only-one\nmount -z /a /b\nbogus /a /b\nbind /a /b /c\ncd\n",
        )]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert!(mock.log.is_empty(), "{:?}", mock.log);
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn a_line_that_does_not_parse_is_skipped_and_the_next_runs() {
        let words = vec!["w"; NARG].join(" ");
        let text = format!("bind 'unterminated /a\n{words}\nbind /a /b\n");
        let mut mock = Mock::with(&[("/lib/namespace", &text)]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["bind repl /a /b"]);
        assert_eq!(report.errors.len(), 2, "{report:?}");
        assert!(report.errors[0].starts_with("/lib/namespace:1: unterminated quote"));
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
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["mount repl /srv/x /n/x ", "bind repl ' /t", "cd /usr/o'neil",]);
        let quoted_near_limit = format!("'{}'", "x".repeat(MAX_ARG - 1));
        assert_eq!(expand(&mut mock, &quoted_near_limit).unwrap().len(), MAX_ARG - 1);
    }
}
