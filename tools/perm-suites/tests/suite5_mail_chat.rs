//! Suite 5 (`PERM-05`): private `upas` mailbox isolation and `chat-rs`
//! room visibility, including live member demotion.

#![forbid(unsafe_code)]

use chat_rs::{ChatServer, RoomMode};
use perm_suites::fixture::*;
use r9_9p::{OREAD, OWRITE};

#[test]
fn private_mailboxes_and_chat_rooms_exclude_non_members() {
    let mut larry_mail = P9Session::new(MailboxGate::new(LARRY_UID, PRIVATE_MBOX));
    let root = larry_mail.attach("larry", "/").expect("larry mailbox attach");
    let mbox = larry_mail.walk(root, &["mbox"]).expect("mailbox");
    let message = larry_mail.walk(mbox, &["1"]).expect("message 1");
    let subject = larry_mail.walk(message, &["subject"]).expect("subject file");
    larry_mail.open(subject, OREAD).expect("subject open");
    assert_eq!(larry_mail.read_all(subject).expect("subject read"), b"Suite 5 private mail");

    let mut curly_mail = P9Session::new(MailboxGate::new(LARRY_UID, PRIVATE_MBOX));
    assert!(
        curly_mail.attach("curly", "/").is_err(),
        "curly cannot attach to larry's private mailbox"
    );
    let mut eve_mail = P9Session::new(MailboxGate::new(LARRY_UID, PRIVATE_MBOX));
    assert!(eve_mail.attach("eve", "/").is_err(), "eve cannot attach to larry's mailbox");
    let mut anon_mail = P9Session::new(MailboxGate::new(LARRY_UID, PRIVATE_MBOX));
    assert!(anon_mail.attach("", "/").is_err(), "ANON_UID cannot attach to a private mailbox");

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
    assert!(anon.walk(anon_root, &["pair_ab"]).is_err(), "ANON_UID cannot traverse a private room");
    assert!(anon.walk(anon_root, &["lobby"]).is_err(), "ANON_UID is denied public chat too");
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

    let rooms = server.summaries(chat_rs::Principal::native(LARRY_UID));
    assert!(rooms.iter().any(|room| room.name == "lobby" && room.mode == RoomMode::Public));
    let pair = server
        .room_info(chat_rs::Principal::native(LARRY_UID), "pair_ab")
        .expect("pair_ab metadata");
    assert_eq!(pair.mode, RoomMode::Private);
    assert!(pair.members.contains(&CURLY_UID), "curly is a full pair_ab member again");
}
