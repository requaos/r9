//! Suite 5 (`PERM-05`): production `fossilsrv`/`upas` mailbox ACLs and
//! `chat-rs` room visibility, including live member demotion.

#![forbid(unsafe_code)]

use chat_rs::{ChatServer, RoomMode};
use perm_suites::fixture::*;
use r9_9p::{OREAD, OWRITE};
use upas::{MailFs, default_principal};

fn expect_denied<T: std::fmt::Debug>(result: WireResult<T>) {
    let error = result.expect_err("the authorization layer must fail closed");
    assert_eq!(error, "permission denied");
}

#[test]
fn fossilsrv_mailbox_acl_isolates_curly() {
    let authority = DomainAuthority::lab();
    let policy = compile_mail_policy(&authority, 1, true);
    let image = FossilImage::seeded();

    let mut curly = image.open(&policy);
    let root = curly.attach("native:1002", "/").expect("curly attach");
    let mbox =
        curly.walk_path(root, &["mail", "box", "curly", "mbox"]).expect("curly mailbox walk");
    curly.open(mbox, OREAD).expect("curly mailbox open");
    assert_eq!(curly.read_all(mbox).expect("curly mailbox read"), PRIVATE_MBOX);

    let mut moe = image.open(&policy);
    let root = moe.attach("native:1003", "/").expect("moe attach");
    expect_denied(moe.walk_path(root, &["mail", "box", "curly", "mbox"]));

    let mut anonymous = image.open(&policy);
    let root = anonymous.attach("", "/").expect("anonymous attach");
    expect_denied(anonymous.walk_path(root, &["mail", "box", "curly", "mbox"]));
}

#[test]
fn native_upas_rbac_enforces_mailbox_permissions() {
    let authority = DomainAuthority::lab();
    let policy = compile_mail_policy(&authority, 1, true);
    let mail = MailFs::with_mbox_rbac(PRIVATE_MBOX, policy, default_principal);
    let mut session = P9Session::new(mail);

    let root = session.attach("curly", "/").expect("curly mail attach");
    let body = session.walk_path(root, &["mbox", "1", "body"]).expect("curly body walk");
    session.open(body, OREAD).expect("curly body open");
    let body_bytes = session.read_all(body).expect("curly body read");
    assert_eq!(body_bytes, b"Larry private mailbox body.\n");

    for (name, uname) in [("moe", "moe"), ("eve", "eve"), ("anonymous", "")] {
        let root = session.attach(uname, "/").unwrap_or_else(|error| {
            panic!("{name} attach: {error}");
        });
        expect_denied(session.walk(root, &["mbox"]));
    }
}

#[test]
fn native_upas_reload_demotes_an_open_body_fid() {
    let authority = DomainAuthority::lab();
    let policy_v1 = compile_mail_policy(&authority, 1, true);
    let policy_v2 = compile_mail_policy(&authority, 2, false);
    let policy_v3 = compile_mail_policy(&authority, 3, true);
    let mail = MailFs::with_mbox_rbac(PRIVATE_MBOX, policy_v1, default_principal);
    let mut session = P9Session::new(mail);

    let root = session.attach("curly", "/").expect("curly mail attach");
    let body = session.walk_path(root, &["mbox", "1", "body"]).expect("curly body walk");
    session.open(body, OREAD).expect("curly body open");
    assert_eq!(session.read_all(body).expect("curly body read"), b"Larry private mailbox body.\n");

    session.handler_mut().reload_policy(policy_v2).expect("live upas policy demotion");
    expect_denied(session.read(body, 0, 8192));

    session.handler_mut().reload_policy(policy_v3).expect("live upas policy promotion");
    assert_eq!(
        session.read_all(body).expect("promoted body read"),
        b"Larry private mailbox body.\n"
    );
}

#[test]
fn private_chat_rooms_exclude_non_members() {
    let server = ChatServer::seeded();
    let mut larry = P9Session::new(server.clone());
    let larry_root = larry.attach("larry", "/").expect("larry chat attach");
    let pair = larry.walk(larry_root, &["pair_ab"]).expect("pair_ab room");
    let post = larry.walk(pair, &["post"]).expect("pair_ab post file");
    larry.open(post, OWRITE).expect("larry post open");
    larry.write(post, 0, b"pair secret").expect("larry posts to pair_ab");

    let mut curly = P9Session::new(server.clone());
    let curly_root = curly.attach("curly", "/").expect("curly chat attach");
    let pair = curly.walk(curly_root, &["pair_ab"]).expect("curly pair_ab room");
    let log = curly.walk(pair, &["log"]).expect("curly pair_ab log");
    curly.open(log, OREAD).expect("curly log open");
    let transcript = String::from_utf8(curly.read_all(log).expect("curly reads pair_ab")).unwrap();
    assert!(transcript.contains("pair secret"));

    let mut eve = P9Session::new(server.clone());
    let eve_root = eve.attach("eve", "/").expect("eve chat attach");
    assert!(
        eve.walk(eve_root, &["pair_ab"]).is_err(),
        "a non-member cannot traverse a private room"
    );

    let mut anon = P9Session::new(server.clone());
    let anon_root = anon.attach("", "/").expect("anonymous chat attach");
    assert!(
        anon.walk(anon_root, &["pair_ab"]).is_err(),
        "anonymous cannot traverse a private room"
    );
    assert!(anon.walk(anon_root, &["lobby"]).is_err(), "anonymous is denied public chat too");
}

#[test]
fn public_room_visibility_and_live_demotion_on_an_open_post() {
    let server = ChatServer::seeded();
    let mut eve = P9Session::new(server.clone());
    let eve_root = eve.attach("eve", "/").expect("eve chat attach");
    let lobby = eve.walk(eve_root, &["lobby"]).expect("public lobby walk");
    let log = eve.walk(lobby, &["log"]).expect("lobby log walk");
    eve.open(log, OREAD).expect("public log open");
    let _ = eve.read_all(log).expect("public log read");
    let post = eve.walk(lobby, &["post"]).expect("public post walk");
    eve.open(post, OWRITE).expect("public post open");
    eve.write(post, 0, b"eve in the lobby").expect("public post write");

    let mut larry = P9Session::new(server.clone());
    let larry_root = larry.attach("larry", "/").expect("larry chat attach");
    let pair = larry.walk(larry_root, &["pair_ab"]).expect("pair_ab room");
    let ctl = larry.walk(pair, &["ctl"]).expect("pair_ab ctl");
    larry.open(ctl, OWRITE).expect("pair_ab ctl open");

    let mut curly = P9Session::new(server.clone());
    let curly_root = curly.attach("curly", "/").expect("curly chat attach");
    let pair = curly.walk(curly_root, &["pair_ab"]).expect("curly pair_ab room");
    let curly_post = curly.walk(pair, &["post"]).expect("curly open post before demotion");
    curly.open(curly_post, OWRITE).expect("curly post open");
    curly.write(curly_post, 0, b"before demotion").expect("curly posts before demotion");

    larry.write(ctl, 0, b"remove 1002\n").expect("owner removes curly");
    assert!(
        curly.write(curly_post, 0, b"after demotion").is_err(),
        "the already-open post fid must be denied immediately after demotion"
    );

    larry.write(ctl, 0, b"add 1002 both\n").expect("owner re-adds curly");
    curly.write(curly_post, 0, b"after promotion").expect("promotion applies without reconnect");

    let rooms = server.summaries(chat_rs::Principal::native(uid(LARRY_UID)));
    assert!(rooms.iter().any(|room| room.name == "lobby" && room.mode == RoomMode::Public));
    let pair = server
        .room_info(chat_rs::Principal::native(uid(LARRY_UID)), "pair_ab")
        .expect("pair_ab metadata");
    assert_eq!(pair.mode, RoomMode::Private);
    assert!(pair.members.contains(&uid(CURLY_UID)), "curly is a full pair_ab member again");
}
