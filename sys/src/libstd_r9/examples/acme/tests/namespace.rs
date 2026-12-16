//! A command's name space: Harvey's `fsysmount` sequence over a fake
//! name-space API, and the argv a command line becomes.

use std::io;

use acme::exec::{Bind, MNT_ACME, Namespace, command_argv, mount_acme};

#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    refuse_wsys: bool,
    refuse_dev: bool,
}

impl Namespace for Fake {
    fn new_group(&mut self) -> io::Result<()> {
        self.calls.push("rfork RFNAMEG".into());
        Ok(())
    }

    fn mount(&mut self, old: &str, flag: Bind, aname: &str) -> io::Result<()> {
        self.calls.push(format!("mount {old} {flag:?} '{aname}'"));
        Ok(())
    }

    fn bind(&mut self, new: &str, old: &str, flag: Bind) -> io::Result<()> {
        self.calls.push(format!("bind {new} {old} {flag:?}"));
        if (old == "/mnt/wsys" && self.refuse_wsys) || (old == "/dev" && self.refuse_dev) {
            return Err(io::Error::other("refused"));
        }
        Ok(())
    }
}

#[test]
fn mount_acme_mirrors_harvey_fsysmount() {
    let mut ns = Fake::default();
    mount_acme(&mut ns).unwrap();
    assert_eq!(MNT_ACME, "/mnt/acme");
    assert_eq!(
        ns.calls,
        [
            "rfork RFNAMEG",
            "mount /mnt/acme Repl ''",
            "bind /mnt/acme /mnt/wsys Repl",
            "bind /mnt/acme /dev Before",
        ]
    );
}

#[test]
fn a_missing_wsys_is_ignored_but_dev_is_required() {
    let mut ns = Fake { refuse_wsys: true, ..Fake::default() };
    mount_acme(&mut ns).unwrap();
    assert_eq!(ns.calls.len(), 4);
    let mut ns = Fake { refuse_dev: true, ..Fake::default() };
    assert!(mount_acme(&mut ns).is_err());
}

#[test]
fn plain_commands_exec_from_bin_and_shell_lines_go_to_rc() {
    assert_eq!(command_argv("ls -l /tmp"), ["/bin/ls", "-l", "/tmp"]);
    assert_eq!(command_argv("/bin/date"), ["/bin/date"]);
    assert_eq!(command_argv("./run x"), ["./run", "x"]);
    assert_eq!(command_argv("ls | wc"), ["/bin/rc", "-c", "ls | wc"]);
    assert_eq!(command_argv("echo $home"), ["/bin/rc", "-c", "echo $home"]);
    assert!(command_argv("   ").is_empty());
}
