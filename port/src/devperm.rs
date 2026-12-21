//! Shared Plan 9 caller/owner checks for `#G` and `#I`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use crate::Result;
use crate::dat::{OMASK, ORDWR, OREAD, OWRITE};

/// The caller identity captured for one device operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub user: Vec<u8>,
    pub is_eve: bool,
    pub pid: u64,
    pub noteid: u64,
    pub(crate) single_user: bool,
}

impl Caller {
    pub fn current() -> Caller {
        #[cfg(any(test, feature = "test-support"))]
        {
            if let Some(caller) = testing::get() {
                return caller;
            }
            return Caller::single_user();
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            Caller::from_hooks()
        }
    }

    #[cfg(not(any(test, feature = "test-support")))]
    pub(crate) fn from_hooks() -> Caller {
        match crate::devcons::current_user() {
            Ok(user) => Caller {
                user,
                is_eve: crate::devcons::iseve().unwrap_or(false),
                pid: crate::kproc::current_pid().unwrap_or(0),
                noteid: crate::devproc::current_noteid().unwrap_or(0),
                single_user: false,
            },
            Err(_) => Caller::single_user(),
        }
    }

    pub(crate) fn single_user() -> Caller {
        Caller {
            user: b"glenda".to_vec(),
            is_eve: false,
            pid: 0,
            noteid: 0,
            single_user: true,
        }
    }

    pub(crate) fn is_single_user(&self) -> bool {
        self.single_user
    }
}

/// One resource's owner metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerMeta {
    pub user: Vec<u8>,
    pub pid: u64,
    pub noteid: u64,
    pub perm: u32,
}

impl OwnerMeta {
    pub fn from_caller(caller: &Caller, perm: u32) -> OwnerMeta {
        OwnerMeta {
            user: caller.user.clone(),
            pid: caller.pid,
            noteid: caller.noteid,
            perm,
        }
    }

    pub fn from_current(perm: u32) -> OwnerMeta {
        OwnerMeta::from_caller(&Caller::current(), perm)
    }

    pub fn reassign(&mut self, caller: &Caller, perm: u32) {
        *self = OwnerMeta::from_caller(caller, perm);
    }
}

fn mode_need(mode: u32) -> u32 {
    match mode & OMASK {
        OREAD => 4,
        OWRITE => 2,
        ORDWR => 6,
        _ => 1,
    }
}

/// Standard Plan 9 `devpermcheck`: owner bits for the owner, group bits for
/// eve, other bits for everyone else.  A single-user host with no user hooks
/// passes, matching `devsrv`.
pub fn devpermcheck(caller: &Caller, owner: &OwnerMeta, mode: u32) -> Result<()> {
    if caller.single_user {
        return Ok(());
    }
    let bits = if caller.user == owner.user {
        (owner.perm >> 6) & 7
    } else if caller.is_eve {
        (owner.perm >> 3) & 7
    } else {
        owner.perm & 7
    };
    let need = mode_need(mode);
    if bits & need == need { Ok(()) } else { Err("permission denied") }
}

/// User `none` may touch only its own process unless it is eve.
pub fn nonone(caller: &Caller, owner: &OwnerMeta) -> Result<()> {
    if caller.single_user {
        return Ok(());
    }
    if caller.user == b"none" && !caller.is_eve && caller.pid != owner.pid {
        return Err("permission denied");
    }
    Ok(())
}

/// Strict process isolation: the caller must share the owner's note group
/// when it has one, else the owner's pid.  Only an explicit eve override
/// (the frozen `state.bin` migration read) skips this check.
pub fn strict_owner_match(
    caller: &Caller,
    owner: &OwnerMeta,
    allow_eve_override: bool,
) -> Result<()> {
    if caller.single_user {
        return Ok(());
    }
    if allow_eve_override && caller.is_eve {
        return Ok(());
    }
    let same = if owner.noteid != 0 {
        caller.noteid == owner.noteid
    } else {
        caller.pid == owner.pid
    };
    if same { Ok(()) } else { Err("permission denied") }
}

/// Full open-time check: Plan 9 permission bits, `nonone`, and strict
/// noteid/pid isolation.
pub fn check_open(
    caller: &Caller,
    owner: &OwnerMeta,
    mode: u32,
    allow_eve_override: bool,
) -> Result<()> {
    if caller.single_user {
        return Ok(());
    }
    devpermcheck(caller, owner, mode)?;
    nonone(caller, owner)?;
    strict_owner_match(caller, owner, allow_eve_override)
}

/// Hostowner-only gate.
pub fn require_eve(caller: &Caller) -> Result<()> {
    if caller.single_user || caller.is_eve {
        Ok(())
    } else {
        Err("permission denied")
    }
}

/// When a verified principal session is bound, its capability must allow the
/// operation; eve and sessions without a bound principal keep the old path.
pub fn require_capability_when_bound(caller: &Caller, capability: &str) -> Result<()> {
    if caller.single_user || caller.is_eve {
        return Ok(());
    }
    if crate::principal::current_allows(caller.pid, capability) == Some(false) {
        Err("permission denied")
    } else {
        Ok(())
    }
}

/// Admin action: eve or a bound principal carrying the named admin capability.
pub fn require_admin(caller: &Caller, capability: &str) -> Result<()> {
    if caller.single_user || caller.is_eve {
        return Ok(());
    }
    if crate::principal::current_allows(caller.pid, capability) == Some(true) {
        Ok(())
    } else {
        Err("permission denied")
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use super::Caller;
    use std::cell::RefCell;

    thread_local! {
        static CALLER: RefCell<Option<Caller>> = const { RefCell::new(None) };
    }

    pub(crate) fn get() -> Option<Caller> {
        CALLER.with(|slot| slot.borrow().clone())
    }

    pub fn caller(user: &[u8], is_eve: bool, pid: u64, noteid: u64) -> Caller {
        Caller {
            user: user.to_vec(),
            is_eve,
            pid,
            noteid,
            single_user: false,
        }
    }

    pub(crate) struct CallerGuard {
        prev: Option<Caller>,
    }

    impl Drop for CallerGuard {
        fn drop(&mut self) {
            CALLER.with(|slot| *slot.borrow_mut() = self.prev.take());
        }
    }

    pub(crate) fn enter(caller: Caller) -> CallerGuard {
        let prev = CALLER.with(|slot| slot.borrow_mut().replace(caller));
        CallerGuard { prev }
    }

    pub fn with<R>(caller: Caller, f: impl FnOnce() -> R) -> R {
        let _guard = enter(caller);
        f()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{caller, with};
    use super::*;

    fn owner(user: &[u8], pid: u64, noteid: u64, perm: u32) -> OwnerMeta {
        OwnerMeta { user: user.to_vec(), pid, noteid, perm }
    }

    #[test]
    fn devpermcheck_owner_eve_and_other_classes() {
        let o = owner(b"glenda", 10, 100, 0o660);
        let glenda = caller(b"glenda", false, 11, 100);
        let eve = caller(b"eve", true, 12, 0);
        let other = caller(b"bob", false, 13, 0);
        assert_eq!(devpermcheck(&glenda, &o, OREAD), Ok(()));
        assert_eq!(devpermcheck(&glenda, &o, OWRITE), Ok(()));
        assert_eq!(devpermcheck(&eve, &o, ORDWR), Ok(()));
        assert_eq!(devpermcheck(&other, &o, OREAD), Err("permission denied"));

        let all = owner(b"glenda", 10, 100, 0o644);
        assert_eq!(devpermcheck(&other, &all, OREAD), Ok(()));
        assert_eq!(devpermcheck(&other, &all, OWRITE), Err("permission denied"));
        assert!(devpermcheck(&Caller::single_user(), &o, OWRITE).is_ok());
    }

    #[test]
    fn nonone_allows_only_the_same_pid_unless_eve() {
        let o = owner(b"none", 20, 0, 0o660);
        let same = caller(b"none", false, 20, 0);
        let other = caller(b"none", false, 21, 0);
        let eve = caller(b"none", true, 22, 0);
        assert_eq!(nonone(&same, &o), Ok(()));
        assert_eq!(nonone(&other, &o), Err("permission denied"));
        assert_eq!(nonone(&eve, &o), Ok(()));
    }

    #[test]
    fn strict_owner_matches_noteid_then_pid_and_eve_override() {
        let o = owner(b"glenda", 10, 70, 0o660);
        let sibling = caller(b"glenda", false, 11, 70);
        let other_group = caller(b"glenda", false, 11, 71);
        let eve_other = caller(b"eve", true, 12, 99);
        assert_eq!(strict_owner_match(&sibling, &o, false), Ok(()));
        assert_eq!(strict_owner_match(&other_group, &o, false), Err("permission denied"));
        assert_eq!(strict_owner_match(&eve_other, &o, false), Err("permission denied"));
        assert_eq!(strict_owner_match(&eve_other, &o, true), Ok(()));

        let no_group = owner(b"glenda", 10, 0, 0o660);
        assert_eq!(strict_owner_match(&caller(b"glenda", false, 10, 0), &no_group, false), Ok(()));
        assert_eq!(strict_owner_match(&caller(b"glenda", false, 11, 0), &no_group, false), Err("permission denied"));
    }

    #[test]
    fn open_check_covers_perm_nonone_and_isolation() {
        let o = owner(b"glenda", 10, 70, 0o660);
        with(caller(b"bob", false, 10, 70), || {
            assert_eq!(check_open(&Caller::current(), &o, OREAD, false), Err("permission denied"));
        });
        with(caller(b"glenda", false, 11, 71), || {
            assert_eq!(check_open(&Caller::current(), &o, OREAD, false), Err("permission denied"));
        });
        with(caller(b"glenda", false, 11, 70), || {
            assert_eq!(check_open(&Caller::current(), &o, OREAD, false), Ok(()));
        });
        with(caller(b"eve", true, 12, 99), || {
            assert_eq!(check_open(&Caller::current(), &o, OREAD, false), Err("permission denied"));
            assert_eq!(check_open(&Caller::current(), &o, OREAD, true), Ok(()));
        });
    }
}
