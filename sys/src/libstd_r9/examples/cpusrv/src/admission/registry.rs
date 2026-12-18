//! One serialized owner per serving domain. Transport handles are local, never wire SIDs.

use super::{Checkpoint, Identity, Service, Session, Source, State, View};
use crate::pump::Hangup;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Login(u64);

struct Entry {
    session: Session,
    hangup: Hangup,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.session.state = State::Closed;
        (self.hangup)();
    }
}

pub struct Registry {
    entries: BTreeMap<Login, Entry>,
    capacity: usize,
    last: Option<(Checkpoint, u64)>,
}

impl Registry {
    pub fn new(capacity: usize) -> Self {
        Self { entries: BTreeMap::new(), capacity, last: None }
    }

    /// Register after the handshake reply. Failed registration also tears down the transport.
    pub fn register(
        &mut self,
        session: Session,
        hangup: Hangup,
        view: Result<View<'_, impl Source>, String>,
    ) -> Result<Login, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut entry = Entry { session, hangup };
        self.refresh(view, Some(&mut entry.session))?;
        if entry.session.state != State::Active || self.entries.len() >= self.capacity {
            return Err("v2 registration refused".into());
        }
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| "v2 local login IDs exhausted")?;
        self.entries.insert(Login(id), entry);
        Ok(Login(id))
    }

    pub fn detach(&mut self, login: Login) -> Result<(), String> {
        self.entries.get_mut(&login).ok_or("unknown v2 login")?.session.detach();
        Ok(())
    }

    pub fn close(&mut self, login: Login) -> bool {
        self.entries.remove(&login).is_some()
    }

    /// Run on publication changes and clock ticks even with no incoming requests.
    pub fn recheck(
        &mut self,
        view: Result<View<'_, impl Source>, String>,
    ) -> Result<usize, String> {
        self.refresh(view, None)
    }

    fn refresh(
        &mut self,
        view: Result<View<'_, impl Source>, String>,
        candidate: Option<&mut Session>,
    ) -> Result<usize, String> {
        let mut revoked = Vec::new();
        let mut admission = Ok(());
        let result = view.and_then(|view| {
            let changed = match self.last {
                None => true,
                Some((previous, now)) => {
                    if view.now_unix < now {
                        return Err("v2 clock rollback".into());
                    }
                    view.witnessed.check_successor(previous).map_err(|_| "publication rollback")?;
                    view.witnessed != previous
                }
            };
            view.decide(|current| {
                if changed {
                    for (&login, entry) in &mut self.entries {
                        if entry.session.check_binding(&current).is_err() {
                            revoked.push(login);
                        }
                    }
                }
                if let Some(session) = candidate {
                    admission = session.check_binding(&current);
                }
                Ok(())
            })?;
            self.last = Some((view.witnessed, view.now_unix));
            Ok(())
        });
        // Hangup may perform I/O, so run it only after releasing publication locks.
        if let Err(error) = result {
            self.entries.clear();
            return Err(error);
        }
        for &login in &revoked {
            self.close(login);
        }
        admission?;
        Ok(revoked.len())
    }

    /// Start one bounded effect after checking the publication and login together.
    pub fn dispatch<T>(
        &mut self,
        login: Login,
        service: Service,
        user: &str,
        view: Result<View<'_, impl Source>, String>,
        effect: impl FnOnce(&Identity) -> Result<T, String>,
    ) -> Result<T, String> {
        self.recheck(view)?;
        let session = &self.entries.get(&login).ok_or("unknown v2 login")?.session;
        effect(session.require_active(service, user)?)
    }
}
