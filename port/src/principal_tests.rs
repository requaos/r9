use crate::dat::{Chan, OREAD, OWRITE};
use crate::devcap::CapErr;
use crate::devcap_tests::ready;
use crate::migration_wire::{MAX_SNAP_BYTES, MigArch, MigWireError, ProcSnapHeader};
use crate::principal::*;
use crate::proc_mig::{self, NsMountEntry, ProcMigHooks, ProcSnapData, ProcSnapThread};
use crate::{Result, devcap, devcons, devproc, hmacsha1};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::idset64::IdSet64;
const WIDE: u64 = 9007199254740993;
const SERIAL: u64 = 4294967298;
const ADMIN: &[u8] = b"dom=abababababababababababababababab uid=9007199254740993";

fn block_for_groups(
    domain: Domain,
    uid: Uid,
    serial: Serial,
    sid: SessionId,
    issuer: IssuerId,
    groups: &[u64],
) -> Vec<u8> {
    let fields = CertificateFields {
        reference: CertificateRef { domain, issuer_id: issuer, serial },
        subject: Subject::User(uid),
        issuer_kid: KeyId::new(1).unwrap(),
        valid_from: 1,
        expires: 12,
        static_x25519_pub: [11; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[55; 32]),
    };
    let groups = IdSet64::from_sorted_unique(groups).unwrap();
    let leaf = BundledCertificate::sign(fields, &groups, &[33; 32]).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap();
    ParsedLogin::encode(&credential, sid, domain, &groups).unwrap()
}

fn block_for(
    domain: Domain,
    uid: Uid,
    serial: Serial,
    sid: SessionId,
    issuer: IssuerId,
) -> Vec<u8> {
    block_for_groups(domain, uid, serial, sid, issuer, &[0, 63, 64, 4294967297])
}
fn first() -> Principal {
    let block = block_for(
        Domain([0xab; 16]),
        Uid::new(WIDE).unwrap(),
        Serial::new(SERIAL).unwrap(),
        SessionId([1; 16]),
        IssuerId::new([4; 16]).unwrap(),
    );
    ParsedLogin::decode(&block).unwrap().login
}
fn second() -> Principal {
    Principal { sid: SessionId([2; 16]), ..first() }
}
fn bytes(p: Principal) -> Vec<u8> {
    block_for(p.leaf.domain, p.uid, p.leaf.serial, p.sid, p.leaf.issuer_id)
}
fn grant(pid: u64, p: Principal) -> Result<()> {
    p.validate().map_err(|_| EBADTEXT)?;
    crate::principal::grant(pid, bytes(p).into(), &p.to_text())
}

fn cap(name: &[u8]) -> Chan {
    devcap::walk(&devcap::attach(), name).unwrap()
}

fn post(data: &[u8], tagged: bool) -> Vec<u8> {
    let mut hash = hmacsha1::hmac_sha1(data, b"test-key").to_vec();
    if tagged {
        hash.extend_from_slice(b"principal");
        hash.extend_from_slice(&bytes(first()));
    }
    devcap::write(&mut cap(b"caphash"), &hash).unwrap();
    [data, b"@test-key"].concat()
}

#[test]
fn grant_is_explicit_authenticated_single_use_and_immutable() {
    let _g = ready();
    let tagged = [&[1; 20][..], b"principal"].concat();
    assert!(devcap::write(&mut cap(b"caphash"), &tagged).is_err());
    devcap::set_principal_issuer(|| true);
    let mut read = devcons::walk(&devcons::attach(), b"principal").unwrap();
    let mut text = [0; 512];
    assert_eq!(devcons::read(&mut read, &mut text, 0), Ok(0));
    assert!(devcons::open(&read, OWRITE).is_err());
    assert!(devcons::write(&mut read, b"none").is_err());
    let data = [b"glenda@alice@principal ".as_slice(), &first().to_text()].concat();
    let present = |s: &[u8]| devcap::write(&mut cap(b"capuse"), s);
    assert!(present(&post(&data, false)).is_err());
    assert!(present(&post(b"glenda@alice@principal uid=7", true)).is_err());
    let issued = post(&data, true);
    let mut wrong = issued.clone();
    wrong[data.len() - 1] = b'0';
    assert!(present(&wrong).is_err());
    assert_eq!(of(42), None);
    assert_eq!(devcons::current_user().unwrap(), b"glenda");
    let second = post(&[b"alice@bob@principal ".as_slice(), &first().to_text()].concat(), true);
    let plain = post(b"alice@bob", false);
    present(&issued).unwrap();
    assert!(present(&issued).is_err());
    for s in [&second, &plain] {
        assert!(matches!(present(s), Err(CapErr::Static(EALREADY))));
        assert!(present(s).is_err());
    }
    assert_eq!(devcons::current_user().unwrap(), b"alice");
    let n = devcons::read(&mut read, &mut text, 0).unwrap() as usize;
    assert_eq!(&text[..n], first().to_text());
    assert_eq!(devcons::read(&mut read, &mut text, 4), Ok((n - 4) as u64));
    assert_eq!(&text[..n - 4], &first().to_text()[4..]);
    let mut user = devcons::walk(&devcons::attach(), b"user").unwrap();
    devcons::write(&mut user, b"none").unwrap();
    assert_eq!(devcons::current_user().unwrap(), b"none");
    assert_eq!(of(42), Some(first()));
    assert_eq!(sessions(), Err(ENOSESSION));
    assert_eq!(self_logout(), Err(ENOSESSION));
    exit(42);
}

#[test]
fn bound_hostowner_cannot_mint_or_rename_and_admin_revoke_is_domain_scoped() {
    let _g = ready();
    devcap::set_principal_issuer(|| true);
    grant(42, first()).unwrap();
    grant(
        43,
        ParsedLogin::decode(&block_for(
            Domain([1; 16]),
            first().uid,
            first().leaf.serial,
            second().sid,
            first().leaf.issuer_id,
        ))
        .unwrap()
        .login,
    )
    .unwrap();
    let hash = [&[1; 20][..], b"principal"].concat();
    assert!(devcap::write(&mut cap(b"caphash"), &hash).is_err());
    let mut owner = devcons::walk(&devcons::attach(), b"hostowner").unwrap();
    assert!(devcons::write(&mut owner, b"bob").is_err());
    assert_eq!(devcons::hostowner(), b"glenda");
    assert_eq!(Selector::parse(b"uid=7"), Err(EBADSEL));
    assert_eq!(sessions().unwrap().len(), 1);
    revoke(&Selector::parse(ADMIN).unwrap(), |pid| {
        assert_eq!(pid, 42);
        Ok(())
    })
    .unwrap();
    assert_eq!(for_snapshot(42), Err(EREVOKED));
    assert!(for_snapshot(43).is_ok());
    reset();
}

#[test]
fn inherited_identity_cannot_be_replaced_or_outlive_exit() {
    let _g = ready();
    assert_eq!(grant(0, first()), Err(EPID));
    assert_eq!(grant(1 << 32, first()), Err(EPID));
    assert_eq!(
        grant(
            1,
            Principal {
                leaf: CertificateRef { domain: Domain([0; 16]), ..first().leaf },
                ..first()
            }
        ),
        Err(EBADTEXT)
    );
    fork(1, 2).unwrap();
    assert_eq!(of(2), None);
    grant(1, first()).unwrap();
    assert_eq!(fork(1, 1 << 32), Err(EPID));
    fork(1, 2).unwrap();
    fork(2, 3).unwrap();
    let other = Principal { uid: Uid::new(9).unwrap(), ..second() };
    grant(4, other).unwrap();
    assert_eq!(fork(4, 2), Err(EALREADY));
    assert_eq!(grant(2, other), Err(EALREADY));
    assert!(check_member(Some(first()), 4, b"bob").is_err());
    assert!(check_member(Some(first()), 3, b"none").is_err());
    assert!(check_member(Some(first()), 99, b"alice").is_err());
    exit(1);
    assert_eq!(of(2), Some(first()));
    assert_eq!(of(3), Some(first()));
    exit(2);
    exit(3);
    assert_eq!(grant(2, other), Err(EDUPSESSION));
    grant(2, Principal { sid: SessionId([3; 16]), ..other }).unwrap();
    assert_eq!(of(2).unwrap().uid.get(), 9);
    reset();
}

#[test]
fn revoke_serializes_with_fork_and_does_not_sweep_a_new_login() {
    let _g = ready();
    for bad in ["", "uid=", "serial=-1", "uid=4294967296", "uid=1 uid=2", "foo=7"] {
        assert_eq!(Selector::parse(bad.as_bytes()), Err(EBADSEL));
    }
    grant(10, first()).unwrap();
    fork(10, 11).unwrap();
    grant(
        12,
        Principal {
            uid: Uid::new(8).unwrap(),
            leaf: CertificateRef { issuer_id: IssuerId::new([9; 16]).unwrap(), ..first().leaf },
            sid: SessionId([3; 16]),
            ..first()
        },
    )
    .unwrap();
    grant(
        13,
        Principal {
            leaf: CertificateRef { serial: Serial::new(2).unwrap(), ..first().leaf },
            sid: SessionId([4; 16]),
            ..first()
        },
    )
    .unwrap();
    let both = Selector::parse(b"dom=abababababababababababababababab issuer=04040404040404040404040404040404 serial=4294967298").unwrap();
    assert!(Selector::parse(b"dom=abababababababababababababababab serial=4294967298").is_err());
    assert!(!both.matches(&Principal {
        leaf: CertificateRef { issuer_id: IssuerId::new([9; 16]).unwrap(), ..first().leaf },
        ..first()
    }));
    let mut killed = vec![];
    revoke(&both, |pid| {
        assert_eq!(for_snapshot(pid), Err(EREVOKED));
        assert_eq!(of(pid), Some(first()));
        assert_eq!(fork(pid, 15), Err(EFORKREVOKED));
        if killed.is_empty() {
            assert_eq!(grant(14, first()), Err(EREVOKED));
            grant(14, second())?;
        }
        killed.push(pid);
        Ok(())
    })
    .unwrap();
    assert_eq!(killed, [10, 11]);
    assert_eq!(for_snapshot(14), Ok(Some(second())));
    assert_eq!(for_snapshot(12).unwrap().unwrap().uid.get(), 8);
    assert_eq!(for_snapshot(13).unwrap().unwrap().leaf.serial.get(), 2);
    let serial = Selector::parse(
        b"dom=abababababababababababababababab issuer=04040404040404040404040404040404 serial=2",
    )
    .unwrap();
    revoke(&serial, |pid| {
        assert_eq!(pid, 13);
        exit(pid);
        Err("devproc: no such process")
    })
    .unwrap();
    revoke(&serial, |_| panic!("duplicate kill")).unwrap();
    reset();
}

#[test]
fn session_id_is_mandatory_and_cannot_join_an_existing_login() {
    let _g = ready();
    let text = first().to_text();
    assert_eq!(
        crate::principal::grant(42, bytes(first()).into(), &text[..text.len() - 37]),
        Err(EBADTEXT)
    );
    assert_eq!(
        crate::principal::grant(42, bytes(first()).into(), &second().to_text()),
        Err(EBADTEXT)
    );
    assert_eq!(grant(42, Principal { sid: SessionId([0; 16]), ..first() }), Err(EBADTEXT));
    grant(42, first()).unwrap();
    assert_eq!(grant(43, first()), Err(EDUPSESSION));
    assert_eq!(grant(43, Principal { uid: Uid::new(9).unwrap(), ..first() }), Err(EDUPSESSION));
    assert_eq!(of(43), None);
    reset();
}

#[test]
fn view_mailbox_requires_the_owning_compositor_and_current_generation() {
    let _guard = ready();
    let mut buf = [0; 512];
    assert!(write_view(b"serve").is_err());
    grant(42, first()).unwrap();
    write_view(b"serve").unwrap();
    assert!(write_view(b"serve").is_err());
    assert!(write_view(b"publish 1 00112233445566778899aabbccddeeff").is_err());
    let original = sessions().unwrap()[0];
    let detached = set_display(original, None).unwrap();
    fork(42, 43).unwrap();
    exit(42);
    grant(42, second()).unwrap();
    assert!(read_view(&mut buf).is_err());
    write_view(b"serve").unwrap();
    let sid = "01010101010101010101010101010101";
    let guest = sessions().unwrap().into_iter().find(|s| s.sid == detached.sid).unwrap();
    let window = set_display(guest, Some(DisplayMode::Window)).unwrap();
    let send = format!("send {sid} {} key 65", window.generation);
    assert!(write_view(send.as_bytes()).is_err());
    write_for(43, b"serve").unwrap();
    let offer = format!("offer {sid} {} aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", window.generation);
    assert!(write_for(43, offer.as_bytes()).is_err());
    write_view(offer.as_bytes()).unwrap();
    assert!(write_view(send.as_bytes()).is_err());
    write_for(43, format!("ready {}", window.generation).as_bytes()).unwrap();
    write_view(send.as_bytes()).unwrap();
    let len = read_view(&mut buf).unwrap() as usize;
    assert!(std::str::from_utf8(&buf[..len]).unwrap().contains("window ready"));
    set_display(window, None).unwrap();
    assert!(write_view(send.as_bytes()).is_err());
    let len = read_view(&mut buf).unwrap() as usize;
    assert_eq!(&buf[..len], b"self 1 local -\n");
    reset();
}

#[test]
fn two_logins_share_a_cert_but_not_lifetime_or_display() {
    let _g = ready();
    grant(42, first()).unwrap();
    fork(42, 43).unwrap();
    let original_view = sessions().unwrap()[0];
    let detached = set_display(original_view, None).unwrap();
    assert_eq!(detached.display, None);
    assert_eq!(for_snapshot(43), Ok(Some(first())));
    fork(43, 44).unwrap();
    exit(42);
    grant(42, second()).unwrap();
    let visible = sessions().unwrap();
    assert_eq!(visible.len(), 2);
    assert!(visible.contains(&detached));
    let original = visible.into_iter().find(|s| s.sid == second().sid).unwrap();
    let window = set_display(detached, Some(DisplayMode::Window)).unwrap();
    assert_eq!(set_display(detached, Some(DisplayMode::Fullscreen)), Err(ESTALE));
    assert_eq!(set_display(window, Some(DisplayMode::Fullscreen)), Err(EATTACHED));
    let closed = set_display(window, None).unwrap();
    let full = set_display(closed, Some(DisplayMode::Fullscreen)).unwrap();
    assert_eq!(set_display(window, None), Err(ESTALE));
    assert!(sessions().unwrap().contains(&original));
    assert!(sessions().unwrap().contains(&full));
    assert!(check_member(Some(second()), 43, b"alice").is_err());
    let mut killed = Vec::new();
    revoke(&self_logout().unwrap(), |pid| {
        killed.push(pid);
        Ok(())
    })
    .unwrap();
    assert_eq!(killed, [42]);
    assert_eq!(sessions(), Err(EREVOKED));
    assert_eq!(for_snapshot(43), Ok(Some(first())));
    assert_eq!(for_snapshot(44), Ok(Some(first())));
    exit(42);
    grant(42, Principal { sid: SessionId([3; 16]), ..first() }).unwrap();
    let survivor = sessions().unwrap().into_iter().find(|s| s.sid == first().sid).unwrap();
    assert_eq!(survivor.display, None);
    assert!(survivor.generation > full.generation);
    set_display(survivor, Some(DisplayMode::Window)).unwrap();
    reset();
}

#[test]
fn logout_ends_only_its_tree_and_admin_revocation_also_reaches_detached_jobs() {
    let _g = ready();
    grant(42, first()).unwrap();
    fork(42, 43).unwrap();
    fork(43, 44).unwrap();
    grant(45, second()).unwrap();
    grant(46, Principal { uid: Uid::new(8).unwrap(), sid: SessionId([3; 16]), ..first() }).unwrap();
    assert_eq!(sessions().unwrap().len(), 2);
    let mine = sessions().unwrap().into_iter().find(|s| s.sid == first().sid).unwrap();
    let other = sessions().unwrap().into_iter().find(|s| s.sid == second().sid).unwrap();
    assert_eq!(set_display(other, None), Err(ENOSESSION));
    let mut killed = Vec::new();
    set_display(mine, None).unwrap();
    revoke(&self_logout().unwrap(), |pid| {
        killed.push(pid);
        Ok(())
    })
    .unwrap();
    assert_eq!(killed, [42, 43, 44]);
    assert_eq!(for_snapshot(45), Ok(Some(second())));
    assert_eq!(fork(43, 47), Err(EFORKREVOKED));
    exit(42);
    grant(42, Principal { sid: SessionId([4; 16]), ..first() }).unwrap();
    let more = sessions().unwrap().into_iter().find(|s| s.sid == SessionId([4; 16])).unwrap();
    set_display(more, None).unwrap();
    revoke(&Selector::parse(ADMIN).unwrap(), |pid| {
        killed.push(pid);
        Ok(())
    })
    .unwrap();
    assert_eq!(&killed[3..], &[45, 42]);
    assert_eq!(for_snapshot(46).unwrap().unwrap().uid.get(), 8);
    reset();
}

fn snapshot() -> ProcSnapData {
    ProcSnapData {
        arch: MigArch::X86_64,
        pid: 17,
        sec_flags: 0,
        frozen: true,
        threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 9], stack: vec![2; 16] }],
        fds: vec![],
        ns_mounts: vec![NsMountEntry {
            mount_slot: 1,
            flags: 0,
            spec: b"srv".to_vec(),
            mount_point: b"/n".to_vec(),
        }],
        ext: None,
    }
}

struct Frozen;
impl ProcMigHooks for Frozen {
    fn capture_proc_snap(&self, pid: u64) -> Result<ProcSnapData> {
        assert_eq!(pid, 17);
        Ok(snapshot())
    }
    fn set_dirty_tracking(&self, _: u64, _: bool) -> Result<()> {
        unreachable!()
    }
    fn freeze_group(&self, _: u64) -> Result<()> {
        unreachable!()
    }
    fn thaw_group(&self, _: u64) -> Result<()> {
        unreachable!()
    }
    fn harvest_dirty_mm(&self, _: u64, _: bool) -> Result<proc_mig::ProcDirtyData> {
        unreachable!()
    }
}

#[test]
fn device_rechecks_writer_and_blocks_snapshot_after_revoke() {
    let _g = ready();
    static KILLED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
    devproc::set_proc_hooks(devproc::ProcHooks {
        list: Vec::new,
        info: |_, _| false,
        set_pri: |_, _| unreachable!(),
        set_private: |_| unreachable!(),
        waitstop: |_| unreachable!(),
        ns: |_, _| false,
        kill: |pid| {
            KILLED.lock().unwrap().push(pid);
            Ok(())
        },
    });
    proc_mig::set_hooks(&Frozen);
    grant(17, first()).unwrap();
    fork(17, 18).unwrap();
    grant(19, Principal { uid: Uid::new(8).unwrap(), sid: SessionId([3; 16]), ..first() }).unwrap();
    let dir = devproc::walk(&devproc::attach(), b"17").unwrap();
    let mut snap = devproc::open(&devproc::walk(&dir, b"snap").unwrap(), OREAD).unwrap();
    let mut buf = [0; 4096];
    let n = devproc::read(&mut snap, &mut buf, 0).unwrap() as usize;
    assert_eq!(proc_mig::snapshot_principal(&buf[..n]), Ok(first()));
    devcap::remove(&cap(b"caphash")).unwrap();
    let mut ctl = devcap::open(&cap(b"revoke"), OWRITE).unwrap();
    devcons::tests::set_stub_user(b"alice");
    assert!(devcap::open(&ctl, OWRITE).is_err());
    assert!(devcap::write(&mut ctl, ADMIN).is_err());
    devcons::tests::set_stub_user(b"glenda");
    grant(42, second()).unwrap();
    assert!(devcap::write(&mut ctl, ADMIN).is_err());
    assert!(devcap::write(&mut ctl, b"self uid=7").is_err());
    let mut mine = devcap::open(&cap(b"revoke"), OWRITE).unwrap();
    devcap::write(&mut mine, b"self\n").unwrap();
    assert_eq!(*KILLED.lock().unwrap(), [42]);
    assert_eq!(for_snapshot(17), Ok(Some(first())));
    exit(42);
    devcap::write(&mut ctl, ADMIN).unwrap();
    devcap::write(&mut ctl, ADMIN).unwrap();
    assert_eq!(*KILLED.lock().unwrap(), [42, 17, 18]);
    assert_eq!(devproc::read(&mut snap, &mut buf, 64), Err(EREVOKED));
    reset();
}

#[test]
fn trailer_is_exact_bounded_and_never_silently_downgraded() {
    let _g = ready();
    grant(42, first()).unwrap();
    let mut d = snapshot();
    let block = block_for(
        first().leaf.domain,
        first().uid,
        first().leaf.serial,
        first().sid,
        first().leaf.issuer_id,
    );
    let snap = proc_mig::encode_proc_snap(&d, &block).unwrap();
    assert_eq!(proc_mig::snapshot_principal(&snap), Ok(first()));
    assert!(proc_mig::encode_identified(&d, None::<Principal>).is_err());
    assert!(proc_mig::encode_proc_snap(&d, &[]).is_err());
    let at = snap.len() - block.len();
    assert_eq!(&snap[at..at + 8], b"R9LOGIN\0");
    assert_eq!(&snap[at + 64..at + 80], &first().sid.0);
    // Old R9PSNAP1 magic/versions, old R9LOGIN3, nonzero reserved/version bytes.
    let mut old = snap.clone();
    old[..8].copy_from_slice(b"R9PSNAP1");
    assert!(proc_mig::snapshot_principal(&old).is_err());
    for (i, value) in [(8, 1), (9, 1), (22, 1), (48, 1), (snap.len() - 1, 255)] {
        let mut bad = snap.clone();
        bad[i] = value;
        assert!(proc_mig::snapshot_principal(&bad).is_err());
    }
    let mut bad = snap.clone();
    bad[at..at + 8].copy_from_slice(b"R9LOGIN3");
    assert!(proc_mig::snapshot_principal(&bad).is_err());
    let mut bad = snap.clone();
    bad[at + 64..at + 80].fill(0);
    assert!(proc_mig::snapshot_principal(&bad).is_err());
    assert!(proc_mig::snapshot_principal(&snap[..snap.len() - 1]).is_err());
    assert!(proc_mig::snapshot_principal(&[snap.as_slice(), &[0]].concat()).is_err());
    d.threads[0].stack.resize(MAX_SNAP_BYTES as usize - 600, 0);
    let _ = proc_mig::encode_proc_snap(&d, &block);
    let mut oversized = snapshot();
    oversized.threads[0].stack.resize(MAX_SNAP_BYTES as usize, 0);
    assert!(proc_mig::encode_proc_snap(&oversized, &block).is_err());
}

#[test]
fn continuation_requires_single_arm64_thread_and_consistent_progress() {
    let _guard = ready();
    grant(42, first()).unwrap();
    let mut job = snapshot();
    job.arch = MigArch::Aarch64;
    let mut regs = vec![0; 808];
    let count = (1u64 << 32) + 7;
    let sum = ((count as u128) * (count as u128 + 1) / 2) as u64;
    for (index, value) in [(19, count), (20, sum), (21, count - 7), (22, 7), (32, 0x10010)] {
        regs[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
    }
    job.threads[0].regs = regs;
    let encode = |job: &ProcSnapData| proc_mig::encode_identified(job, Some(first())).unwrap();
    let bytes = encode(&job);
    assert_eq!(checksum_resume(&bytes).unwrap(), ChecksumResume { count, sum, step: 16 });
    for word in [19, 20, 21, 22, 32] {
        let mut bad = bytes.clone();
        bad[80 + 8 * word] ^= 1;
        assert!(checksum_resume(&bad).is_err());
    }
    job.arch = MigArch::X86_64;
    assert!(checksum_resume(&encode(&job)).is_err());
    job.arch = MigArch::Aarch64;
    job.threads.push(ProcSnapThread { slot: 1, ..job.threads[0].clone() });
    assert!(checksum_resume(&encode(&job)).is_err());
    reset();
}

#[test]
fn current_allows_reads_bound_effective_groups_and_returns_none_unbound() {
    let _g = ready();
    assert_eq!(current_allows(4242, "gpu"), None);
    let p = first();
    let block = block_for_groups(
        p.leaf.domain,
        p.uid,
        p.leaf.serial,
        p.sid,
        p.leaf.issuer_id,
        &[3, 64],
    );
    let login = ParsedLogin::decode(&block).unwrap().login;
    crate::principal::grant(4242, block.into(), &login.to_text()).unwrap();
    assert_eq!(current_allows(4242, "gpu"), Some(true));
    assert_eq!(current_allows(4242, "members"), Some(false));
    assert_eq!(current_allows(4242, "net_admin"), Some(false));
    assert_eq!(current_allows(4242, "net"), Some(false));
    fork(4242, 4243).unwrap();
    assert_eq!(current_allows(4243, "gpu"), Some(true));
    exit(4243);
    exit(4242);
    let block = block_for_groups(
        p.leaf.domain,
        p.uid,
        p.leaf.serial,
        SessionId([2; 16]),
        p.leaf.issuer_id,
        &[5, 6],
    );
    let login = ParsedLogin::decode(&block).unwrap().login;
    crate::principal::grant(4244, block.into(), &login.to_text()).unwrap();
    assert_eq!(current_allows(4244, "net_admin"), Some(true));
    assert_eq!(current_allows(4244, "net"), Some(true));
    assert_eq!(current_allows(4244, "gpu"), Some(false));
    exit(4244);
    crate::principal::test_support::with(4300, &["net_admin"], || {
        assert_eq!(current_allows(4300, "net_admin"), Some(true));
        assert_eq!(current_allows(4300, "net"), Some(false));
    });
    assert_eq!(current_allows(4300, "net_admin"), None);
    reset();
}
