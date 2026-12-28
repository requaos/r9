//! Suite 1 (`PERM-01`): pair and team file sharing plus live group
//! leadership changes on an attached 9P session.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use perm_suites::fixture::*;
use r9_9p::{ORDWR, OREAD, OWRITE};

fn open_path<H: r9_9p::Handler>(
    session: &mut P9Session<H>,
    root: u32,
    names: &[&str],
    mode: u8,
) -> WireResult<u32> {
    let fid = session
        .walk_path(root, names)
        .map_err(|error| format!("walk {}: {error}", names.join("/")))?;
    session.open(fid, mode).map_err(|error| format!("open {}: {error}", names.join("/")))?;
    Ok(fid)
}

#[test]
fn pairwise_enclave_owner_reader_and_outsiders() {
    let authority = DomainAuthority::lab();
    let policy = compile_lab_policy(&authority, 1, true);
    let image = FossilImage::seeded();

    let mut larry = image.open(&policy);
    let root = larry.attach("native:1001", "/").expect("larry attach");
    let spec = open_path(&mut larry, root, &["usr", "larry", "shared_ab", "spec.txt"], ORDWR)
        .expect("owner opens pair file");
    assert_eq!(larry.read_all(spec).expect("owner read"), b"Confidential_AB_Payload_9481");
    larry.write(spec, 0, b"Confidential_AB_Payload_9481").expect("owner write");

    let private = larry.walk_path(root, &["usr", "larry", "private"]).expect("owner private dir");
    larry.create(private, "owner.txt", 0, OWRITE).expect("owner create");
    let private_file =
        open_path(&mut larry, root, &["usr", "larry", "private", "owner.txt"], ORDWR)
            .expect("owner private file");
    larry.write(private_file, 0, b"owner-only").expect("owner private write");

    let image = FossilImage::persist(larry);

    let mut curly = image.open(&policy);
    let root = curly.attach("native:1002", "/").expect("curly attach");
    let read_fid = open_path(&mut curly, root, &["usr", "larry", "shared_ab", "spec.txt"], OREAD)
        .expect("pair reader open");
    assert_eq!(
        curly.read_all(read_fid).expect("pair reader read"),
        b"Confidential_AB_Payload_9481"
    );
    let write_fid = curly
        .walk_path(root, &["usr", "larry", "shared_ab", "spec.txt"])
        .expect("pair writer walk");
    assert!(
        curly.open(write_fid, ORDWR).is_err(),
        "pair_ab grants read, not write; curly must not open for writing"
    );

    let mut moe = image.open(&policy);
    let root = moe.attach("native:1003", "/").expect("moe attach");
    assert!(
        moe.walk(root, &["usr", "larry", "shared_ab"]).is_err(),
        "moe is outside pair_ab and must not traverse it"
    );

    let mut eve = image.open(&policy);
    let root = eve.attach("native:1005", "/").expect("eve attach");
    assert!(eve.walk(root, &["usr"]).is_err(), "eve has no team grant and must not traverse /usr");
}

#[test]
fn team_group_write_and_explicit_deny_override() {
    let authority = DomainAuthority::lab();
    let policy = compile_lab_policy(&authority, 1, true);
    let image = FossilImage::seeded();

    let mut larry = image.open(&policy);
    let root = larry.attach("native:1001", "/").expect("larry attach");
    let plan = open_path(&mut larry, root, &["usr", "moe", "collab", "plan.txt"], ORDWR)
        .expect("stooge opens team plan");
    larry.write(plan, 0, b"Larry_Approved").expect("stooge team write");

    let mut moe = image.open(&policy);
    let root = moe.attach("native:1003", "/").expect("moe attach");
    let team = moe.walk_path(root, &["usr", "moe", "collab"]).expect("owner team dir");
    moe.create(team, "decision.txt", 0, OWRITE).expect("owner team create");
    let decision = open_path(&mut moe, root, &["usr", "moe", "collab", "decision.txt"], ORDWR)
        .expect("owner decision");
    moe.write(decision, 0, b"ship-it").expect("owner team write");

    let image = FossilImage::persist(larry);

    let mut curly = image.open(&policy);
    let root = curly.attach("native:1002", "/").expect("curly attach");
    let read_fid = open_path(&mut curly, root, &["usr", "moe", "collab", "plan.txt"], OREAD)
        .expect("inherited stooges read");
    assert_eq!(curly.read_all(read_fid).expect("team read"), b"Larry_Approved");
    let write_fid =
        curly.walk_path(root, &["usr", "moe", "collab", "plan.txt"]).expect("curly team walk");
    assert!(
        curly.open(write_fid, ORDWR).is_err(),
        "the explicit principal deny must beat curly's inherited stooges write"
    );

    let mut eve = image.open(&policy);
    let root = eve.attach("native:1005", "/").expect("eve attach");
    assert!(eve.walk(root, &["usr", "moe", "collab"]).is_err(), "eve has no team grant");
}

fn temp_policy_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("r9-perm-suites-{tag}-{}-{nanos}", std::process::id()))
}

#[test]
fn rbac_reload_demotes_and_promotes_without_reconnect() {
    let authority = DomainAuthority::lab();
    let policy_v1 = compile_lab_policy(&authority, 1, true);
    let image = FossilImage::seeded();

    let dir = temp_policy_dir("rbac-reload");
    std::fs::create_dir_all(&dir).expect("temp policy dir");
    let v2_path = dir.join("policy-v2.bin");
    let v3_path = dir.join("policy-v3.bin");
    std::fs::write(&v2_path, lab_policy_bytes(&authority, 2, false)).expect("write v2");
    std::fs::write(&v3_path, lab_policy_bytes(&authority, 3, true)).expect("write v3");
    std::fs::write(dir.join("users"), authority.directory_body())
        .expect("write canonical serving directory");
    std::fs::write(dir.join("users.sig"), authority.directory_signature())
        .expect("write canonical directory signature");

    let mut session = image.open_with_trust(&policy_v1, Some(authority.public));
    let root = session.attach("native:1001", "/").expect("larry attach");
    let plan = open_path(&mut session, root, &["usr", "moe", "collab", "plan.txt"], ORDWR)
        .expect("larry holds the team plan open");
    let ctl = session.walk(root, &["adm", "ctl"]).expect("control file walk");
    session.open(ctl, OWRITE).expect("control file open");

    let first_generation =
        session.handler().fs().expect("filesystem").rbac_policy_gen().expect("policy attached");

    let demote = format!("rbac-reload {}\n", v2_path.display());
    session.write(ctl, 0, demote.as_bytes()).expect("rbac-reload demotion");
    let second_generation =
        session.handler().fs().expect("filesystem").rbac_policy_gen().expect("policy attached");
    assert!(second_generation > first_generation);
    assert!(
        session.write(plan, 0, b"demoted-write").is_err(),
        "the already-open fid must fail closed on the next write after demotion"
    );

    let promote = format!("rbac-reload {}\n", v3_path.display());
    session.write(ctl, 0, promote.as_bytes()).expect("rbac-reload promotion");
    session.write(plan, 0, b"promoted-write").expect("promotion applies on the same fid");
    let read = session.read(plan, 0, 64).expect("promoted read");
    assert_eq!(read, b"promoted-write");

    let _ = std::fs::remove_dir_all(dir);
}
