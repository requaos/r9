//! Host tests for the 9P chat server, transcript framing and Suite 5
//! isolation.

use chat_rs::{ChatClient, ChatServer, MemberPerms, Principal, RoomMode, loopback, uid_for_name};
use crypto::identity::Uid;

fn client(server: &ChatServer, user: &str) -> ChatClient {
    let (client, _handle) = loopback(server.clone(), user).expect("client connects");
    client
}

#[test]
fn multi_user_room_creation_and_transcript() {
    let server = ChatServer::new();
    let mut larry = client(&server, "larry");
    larry.write_file("ctl", b"new lounge public\n").expect("larry creates the lounge");

    let rooms = larry.list_rooms().unwrap();
    assert_eq!(rooms.len(), 1);
    assert_eq!(rooms[0].name, "lounge");
    assert_eq!(rooms[0].mode, RoomMode::Public);

    let mut curly = client(&server, "curly");
    assert!(curly.list_rooms().unwrap().iter().any(|room| room.name == "lounge"));
    curly.post("lounge", "hello from curly").expect("public room accepts a peer");
    larry.post("lounge", "hello from larry").expect("owner posts too");

    let messages = larry.transcript("lounge").unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].body, "hello from curly");
    assert_eq!(messages[0].sender, "curly");
    assert_eq!(messages[1].body, "hello from larry");
    assert_eq!(messages[1].sender, "larry");

    let mut moe = client(&server, "moe");
    let seen = moe.transcript("lounge").unwrap();
    assert_eq!(seen.len(), 2);
}

#[test]
fn private_membership_and_read_only_rights_are_enforced() {
    let server = ChatServer::new();
    let mut larry = client(&server, "larry");
    larry.write_file("ctl", b"new ops private\n").unwrap();
    larry.write_file("ops/ctl", b"add 1002 read\nadd 1003 post\n").unwrap();

    let mut curly = client(&server, "curly");
    curly.post("ops", "curly should not post").unwrap_err();
    larry.post("ops", "owner can post").unwrap();
    assert_eq!(curly.transcript("ops").unwrap().len(), 1);

    let mut moe = client(&server, "moe");
    moe.transcript("ops").unwrap_err();
    moe.post("ops", "moe can post without reading").unwrap();
    larry.post("ops", "owner can still post").unwrap();
    assert_eq!(larry.transcript("ops").unwrap().len(), 3);
    assert!(server.room_info(Principal::native(Uid::new(1003).unwrap()), "ops").is_none());
}

#[test]
fn suite5_private_room_is_hidden_from_moe_and_the_anonymous_uid() {
    let server = ChatServer::seeded();
    let mut larry = client(&server, "larry");
    larry
        .post("pair_ab", "Confidential_AB_Payload_9481")
        .expect("larry holds the pair_ab member role");

    let mut curly = client(&server, "curly");
    let messages = curly.transcript("pair_ab").unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].body, "Confidential_AB_Payload_9481");

    let mut moe = client(&server, "moe");
    assert_eq!(moe.transcript("pair_ab").unwrap_err(), "permission denied");
    assert!(moe.list_rooms().unwrap().iter().all(|room| room.name != "pair_ab"));
    let ctl = moe.read_file("ctl").unwrap();
    let ctl = String::from_utf8_lossy(&ctl);
    assert!(!ctl.contains("pair_ab"));
    assert!(!ctl.contains("Confidential_AB_Payload_9481"));

    let mut anon = client(&server, "none");
    assert_eq!(anon.read_file("ctl").unwrap_err(), "permission denied");
    assert_eq!(anon.transcript("pair_ab").unwrap_err(), "permission denied");
    assert_eq!(anon.transcript("lobby").unwrap_err(), "permission denied");
    assert_eq!(anon.post("lobby", "leak").unwrap_err(), "permission denied");
}

#[test]
fn direct_server_api_never_leaks_private_messages() {
    let server = ChatServer::seeded();
    let larry = Principal::native(uid_for_name("larry"));
    let curly = Principal::native(uid_for_name("curly"));
    let moe = Principal::native(uid_for_name("moe"));
    let eve = Principal::native(uid_for_name("eve"));
    let anon = Principal::anonymous();

    server.append(larry, "pair_ab", "secret").unwrap();
    assert_eq!(server.transcript(moe, "pair_ab").unwrap_err(), "permission denied");
    assert_eq!(server.transcript(eve, "pair_ab").unwrap_err(), "permission denied");
    assert_eq!(server.transcript(anon, "pair_ab").unwrap_err(), "permission denied");
    assert_eq!(server.append(moe, "pair_ab", "intrusion").unwrap_err(), "permission denied");
    assert_eq!(server.append(anon, "pair_ab", "intrusion").unwrap_err(), "permission denied");

    let summaries = server.summaries(moe);
    assert!(summaries.iter().all(|room| room.name != "pair_ab"));
    assert_eq!(server.room_info(curly, "pair_ab").unwrap().messages, 1);
    assert!(server.room_info(anon, "pair_ab").is_none());
}

#[test]
fn membership_changes_are_recompiled_into_the_policy() {
    let server = ChatServer::seeded();
    let moe = Principal::native(uid_for_name("moe"));
    assert!(server.transcript(moe, "pair_ab").is_err());
    let moe_uid = moe.uid().unwrap();
    server.add_member("pair_ab", moe_uid, MemberPerms::BOTH).unwrap();
    assert!(server.transcript(moe, "pair_ab").is_ok());
    server.remove_member("pair_ab", moe_uid).unwrap();
    assert!(server.transcript(moe, "pair_ab").is_err());
}
