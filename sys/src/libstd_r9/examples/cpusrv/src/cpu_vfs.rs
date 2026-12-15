//! Phase 2: the synthetic `/mnt/cpu` clone directory.

#![forbid(unsafe_code)]

use std::fmt::Write as _;

/// The qid path of `/mnt/cpu/clone`.
pub const QCLONE: u64 = 1;
/// The status qid path.
pub const QSTATUS: u64 = 2;
/// The first per-session qid path.
pub const QSESSION: u64 = 0x1000;

/// One allocated reverse session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CpuSession {
    pub sid: u64,
    pub principal_uid: u32,
    pub uname: String,
    pub peer_node_id: [u8; 16],
    pub epoch: u16,
    pub created_unix: u64,
    pub msize: u32,
    pub cmd: String,
    pub term_cap_nonce: [u8; 16],
    pub configured: bool,
    pub last_note: Option<String>,
}

/// The `/mnt/cpu` state machine.
#[derive(Clone, Debug)]
pub struct CpuVfs {
    epoch: u16,
    next_sid: u64,
    sessions: Vec<CpuSession>,
}

impl CpuVfs {
    /// A namespace at `epoch`.
    pub fn new(epoch: u16) -> Self {
        Self { epoch, next_sid: 1, sessions: Vec::new() }
    }

    /// Allocate a clone session and return its id.
    pub fn open_clone(
        &mut self,
        principal_uid: u32,
        uname: &str,
        peer_node_id: [u8; 16],
        created_unix: u64,
        nonce: [u8; 16],
    ) -> u64 {
        let sid = self.next_sid;
        self.next_sid += 1;
        self.sessions.push(CpuSession {
            sid,
            principal_uid,
            uname: uname.to_string(),
            peer_node_id,
            epoch: self.epoch,
            created_unix,
            msize: 65_536,
            cmd: "rio".to_string(),
            term_cap_nonce: nonce,
            configured: false,
            last_note: None,
        });
        sid
    }

    /// Handle `write <sid>/ctl`: `reverse-aead msize=<M> cmd=<C>\n`.
    pub fn write_ctl(&mut self, sid: u64, text: &str) -> Result<String, String> {
        let session = self
            .sessions
            .iter_mut()
            .find(|s| s.sid == sid)
            .ok_or_else(|| "no such session".to_string())?;
        if session.configured {
            return Err("session ctl already configured".to_string());
        }
        let line = text.trim();
        let mut parts = line.split_whitespace();
        if parts.next() != Some("reverse-aead") {
            return Err("expected reverse-aead ctl".to_string());
        }
        let mut msize = session.msize;
        let mut cmd = session.cmd.clone();
        for part in parts {
            if let Some(value) = part.strip_prefix("msize=") {
                msize = value.parse().map_err(|_| "bad msize".to_string())?;
            } else if let Some(value) = part.strip_prefix("cmd=") {
                if value.is_empty()
                    || value.len() > 64
                    || value.starts_with('-')
                    || value.contains("..")
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
                {
                    return Err("bad cmd".to_string());
                }
                cmd = value.to_string();
            } else {
                return Err("unknown ctl option".to_string());
            }
        }
        if !(16_384..=1_048_576).contains(&msize) {
            return Err("msize out of range".to_string());
        }
        session.msize = msize;
        session.cmd = cmd;
        session.configured = true;
        Ok(format!(
            "OK R9CPU1 sid={} epoch={} nonce={}\n",
            session.sid,
            session.epoch,
            hex(&session.term_cap_nonce)
        ))
    }

    /// `write <sid>/note`: forward an interrupt or hangup.
    pub fn write_note(&mut self, sid: u64, text: &str) -> Result<(), String> {
        let session = self
            .sessions
            .iter_mut()
            .find(|s| s.sid == sid)
            .ok_or_else(|| "no such session".to_string())?;
        match text.trim() {
            "interrupt" | "hangup" | "kill" => {
                session.last_note = Some(text.trim().to_string());
                Ok(())
            }
            _ => Err("unknown note".to_string()),
        }
    }

    /// The `status` file at `now`.
    pub fn status(&self, now_unix: u64) -> String {
        let mut out = String::new();
        for session in &self.sessions {
            let uptime = now_unix.saturating_sub(session.created_unix);
            let _ = writeln!(
                out,
                "{} {} {} {} {}",
                session.sid,
                session.principal_uid,
                session.uname,
                hex(&session.peer_node_id),
                uptime
            );
        }
        out
    }

    /// A session by id.
    pub fn session(&self, sid: u64) -> Option<&CpuSession> {
        self.sessions.iter().find(|s| s.sid == sid)
    }

    /// The qid path and file kind for a session child.
    pub fn session_path(sid: u64, note: bool) -> u64 {
        QSESSION + sid * 2 + u64::from(note)
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_then_ctl_returns_the_reverse_grant() {
        let mut vfs = CpuVfs::new(4);
        let sid = vfs.open_clone(1001, "alice", [0x11; 16], 1_000, [0xAB; 16]);
        assert_eq!(sid, 1);
        let reply = vfs.write_ctl(sid, "reverse-aead msize=65536 cmd=rio\n").expect("ctl");
        assert_eq!(reply, "OK R9CPU1 sid=1 epoch=4 nonce=abababababababababababababababab\n");
        let session = vfs.session(sid).expect("session");
        assert!(session.configured);
        assert_eq!(session.msize, 65_536);
        assert_eq!(session.cmd, "rio");
        assert_eq!(vfs.status(1_120), "1 1001 alice 11111111111111111111111111111111 120\n");

        assert_eq!(
            vfs.write_ctl(sid, "reverse-aead msize=65536 cmd=rc\n"),
            Err("session ctl already configured".to_string())
        );
        assert_eq!(
            vfs.write_ctl(99, "reverse-aead msize=65536 cmd=rio\n"),
            Err("no such session".to_string())
        );
    }

    #[test]
    fn ctl_is_validated_and_notes_reach_the_session() {
        let mut vfs = CpuVfs::new(1);
        let sid = vfs.open_clone(1001, "alice", [0x22; 16], 0, [0; 16]);
        assert_eq!(
            vfs.write_ctl(sid, "reverse-aead msize=100 cmd=rio\n"),
            Err("msize out of range".to_string())
        );
        assert_eq!(vfs.write_ctl(sid, "no\n"), Err("expected reverse-aead ctl".to_string()));
        assert_eq!(
            vfs.write_ctl(sid, "reverse-aead cmd=rio;rm\n"),
            Err("bad cmd".to_string())
        );
        assert_eq!(
            vfs.write_ctl(sid, "reverse-aead unknown=1\n"),
            Err("unknown ctl option".to_string())
        );
        assert_eq!(vfs.write_note(sid, "interrupt"), Ok(()));
        assert_eq!(vfs.session(sid).expect("session").last_note.as_deref(), Some("interrupt"));
        assert_eq!(vfs.write_note(sid, "bogus"), Err("unknown note".to_string()));
        assert_eq!(CpuVfs::session_path(1, false), QSESSION + 2);
        assert_eq!(CpuVfs::session_path(1, true), QSESSION + 3);
    }
}
