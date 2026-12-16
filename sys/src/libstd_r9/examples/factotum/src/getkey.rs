//! The key prompt (`factotum -g`, Harvey `util.c` `promptforkey`,
//! `readcons`, `sendkey`), the vault passphrase prompt, and libauth's
//! `auth_getkey` retry around a `needkey` rpc reply.
//!
//! The console is behind [`Cons`] so host tests can drive a fake one; the r9
//! shell plugs in `/dev/cons` and `/dev/consctl`.

use r9_cmdlib::quote;

use crate::attr::{AttrKind, AttrList};
use crate::keyring::zeroize_string;

/// A console: `/dev/cons` plus `rawon`/`rawoff` on `/dev/consctl`.
pub trait Cons {
    /// Write prompt text.
    fn write(&mut self, text: &str);
    /// Read one byte; `None` at end of file or on error.
    fn read_byte(&mut self) -> Option<u8>;
    /// Switch raw (no echo) mode on or off.
    fn set_raw(&mut self, raw: bool);
}

/// `readcons`: prompt for one line.  `\b` erases, `^U` restarts the line,
/// DEL or end of file cancels (`None`), and an empty line takes `def`.
/// `raw` turns echo off for the line (a `!` field).
pub fn readcons(
    cons: &mut impl Cons,
    prompt: &str,
    def: Option<&str>,
    raw: bool,
) -> Option<String> {
    let show = |cons: &mut dyn FnMut(&str)| match def {
        Some(d) => cons(&format!("{prompt}[{d}]: ")),
        None => cons(&format!("{prompt}: ")),
    };
    show(&mut |t| cons.write(t));
    if raw {
        cons.set_raw(true);
    }
    let mut line = String::new();
    let result = loop {
        match cons.read_byte() {
            None | Some(0x7f) => {
                zeroize_string(&mut line);
                break None;
            }
            Some(b'\n' | b'\r') => {
                if line.is_empty()
                    && let Some(d) = def
                {
                    line.push_str(d);
                }
                break Some(line);
            }
            Some(b'\x08') => {
                line.pop();
            }
            Some(0x15) => {
                zeroize_string(&mut line);
                cons.write("\n");
                show(&mut |t| cons.write(t));
            }
            Some(b) => line.push(b as char),
        }
    };
    if raw {
        cons.set_raw(false);
        cons.write("\n");
    }
    result
}

/// `promptforkey`: fill every `name?` query of `params` from the console,
/// public fields first and `!` fields with echo off, and return the
/// `key ...` ctl line.  `user` is the default for a `user?` field.
pub fn prompt_for_key(cons: &mut impl Cons, params: &str, user: &str) -> Result<String, String> {
    let mut attr = AttrList::parse(params);
    let mut shown = String::from("\n!Adding key:");
    for a in attr.iter() {
        if a.kind != AttrKind::Query && !a.name.starts_with('!') {
            shown.push_str(&format!(" {}={}", quote(&a.name), quote(&a.val)));
        }
    }
    shown.push('\n');
    cons.write(&shown);
    for private in [false, true] {
        for a in attr.0.iter_mut() {
            if a.kind != AttrKind::Query || a.name.starts_with('!') != private {
                continue;
            }
            let name = a.name.trim_start_matches('!').to_string();
            let def = (name == "user").then_some(user);
            let val = readcons(cons, &name, def, private)
                .ok_or_else(|| "user terminated key input".to_string())?;
            a.val = val;
            a.kind = AttrKind::Nameval;
        }
    }
    cons.write("!\n");
    let line = format!("key {}", attr.fmt_attrs());
    for a in attr.0.iter_mut() {
        zeroize_string(&mut a.val);
    }
    Ok(line)
}

/// Harvey's secstore start-up loop, for a vault: prompt for the passphrase
/// with echo off until `try_open` accepts it.  An empty passphrase (or
/// end of file) cancels.
pub fn unlock_prompt(
    cons: &mut impl Cons,
    vault: &str,
    mut try_open: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    loop {
        let Some(mut pass) = readcons(cons, &format!("passphrase for {vault}"), None, true) else {
            return Err("cancel".to_string());
        };
        if pass.is_empty() {
            return Err("cancel".to_string());
        }
        let result = try_open(pass.as_bytes());
        zeroize_string(&mut pass);
        match result {
            Ok(()) => return Ok(()),
            Err(e) => {
                cons.write(&format!("factotum: {e}\nEnter an empty passphrase to quit.\n"));
            }
        }
    }
}

/// libauth `auth_rpc`'s `needkey` loop: send `request` through `rpc`; on a
/// `needkey <params>` reply run `getkey(params)` (`auth_getkey`, which runs
/// `factotum -g`) and try again, at most `tries` times.
pub fn rpc_with_getkey(
    mut rpc: impl FnMut(&[u8]) -> Result<Vec<u8>, String>,
    request: &[u8],
    mut getkey: impl FnMut(&str) -> Result<(), String>,
    tries: usize,
) -> Result<Vec<u8>, String> {
    let mut left = tries;
    loop {
        let reply = rpc(request)?;
        let Some(params) = reply.strip_prefix(b"needkey ") else {
            return Ok(reply);
        };
        if left == 0 {
            return Ok(reply);
        }
        left -= 1;
        getkey(&String::from_utf8_lossy(params))?;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A scripted console: input bytes and a transcript of output and raw
    /// switches.
    pub struct FakeCons {
        pub input: Vec<u8>,
        pub pos: usize,
        pub out: String,
        pub raw: bool,
        pub raw_bytes: Vec<u8>,
    }

    impl FakeCons {
        pub fn new(input: &[u8]) -> FakeCons {
            FakeCons {
                input: input.to_vec(),
                pos: 0,
                out: String::new(),
                raw: false,
                raw_bytes: Vec::new(),
            }
        }
    }

    impl Cons for FakeCons {
        fn write(&mut self, text: &str) {
            self.out.push_str(text);
        }
        fn read_byte(&mut self) -> Option<u8> {
            let b = *self.input.get(self.pos)?;
            self.pos += 1;
            if self.raw {
                self.raw_bytes.push(b);
            }
            Some(b)
        }
        fn set_raw(&mut self, raw: bool) {
            self.out.push_str(if raw { "<rawon>" } else { "<rawoff>" });
            self.raw = raw;
        }
    }

    #[test]
    fn prompt_for_key_fills_queries_and_hides_bang_fields() {
        let mut cons = FakeCons::new(b"\nhunter\x082\n");
        let line =
            prompt_for_key(&mut cons, "proto=pass dom=r9 user? !password?", "glenda").unwrap();
        assert_eq!(line, "key proto=pass dom=r9 user=glenda !password=hunte2");
        assert!(
            cons.out.starts_with("\n!Adding key: proto=pass dom=r9\nuser[glenda]: "),
            "{}",
            cons.out
        );
        assert!(cons.out.contains("password: <rawon>"), "{}", cons.out);
        assert!(cons.out.ends_with("<rawoff>\n!\n"), "{}", cons.out);
        assert_eq!(cons.raw_bytes, b"hunter\x082\n", "only the ! field is read raw");
        assert!(!cons.out.contains("hunte"), "a ! field is never echoed");
    }

    #[test]
    fn line_kill_and_cancel() {
        let mut cons = FakeCons::new(b"wrong\x15alice\n");
        assert_eq!(readcons(&mut cons, "user", None, false).as_deref(), Some("alice"));
        assert!(cons.out.ends_with("user: \nuser: "));
        let mut cons = FakeCons::new(b"abc");
        assert_eq!(readcons(&mut cons, "x", None, true), None, "end of file cancels");
        assert!(cons.out.ends_with("<rawoff>\n"), "raw mode is always switched off");
        let mut cons = FakeCons::new(b"ab\x7f");
        assert!(prompt_for_key(&mut cons, "proto=pass user?", "g").is_err());
    }

    #[test]
    fn unlock_prompt_retries_until_the_passphrase_opens() {
        let mut cons = FakeCons::new(b"bad\ngood\n");
        let mut tried = Vec::new();
        let result = unlock_prompt(&mut cons, "/usr/alice/lib/mesh.vault", |p| {
            tried.push(p.to_vec());
            if p == b"good" { Ok(()) } else { Err("wrong passphrase".to_string()) }
        });
        assert_eq!(result, Ok(()));
        assert_eq!(tried, [b"bad".to_vec(), b"good".to_vec()]);
        assert!(cons.out.contains("Enter an empty passphrase to quit."));
        let mut cons = FakeCons::new(b"\n");
        assert_eq!(unlock_prompt(&mut cons, "v", |_| Ok(())), Err("cancel".to_string()));
    }

    #[test]
    fn needkey_runs_getkey_then_retries() {
        let mut replies = vec![b"needkey proto=pass user?".to_vec(), b"ok".to_vec()].into_iter();
        let mut asked = Vec::new();
        let reply = rpc_with_getkey(
            |_| Ok(replies.next().unwrap()),
            b"start proto=pass",
            |p| {
                asked.push(p.to_string());
                Ok(())
            },
            1,
        )
        .unwrap();
        assert_eq!(reply, b"ok");
        assert_eq!(asked, ["proto=pass user?"]);
        let stuck = rpc_with_getkey(|_| Ok(b"needkey x?".to_vec()), b"r", |_| Ok(()), 2).unwrap();
        assert_eq!(stuck, b"needkey x?", "the retry is bounded");
        assert!(
            rpc_with_getkey(|_| Ok(b"needkey x?".to_vec()), b"r", |_| Err("no".into()), 1).is_err()
        );
    }
}
