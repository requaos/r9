//! Host integration pins for the NDB parser, `ndb/cs` and `ndb/dns` 9P
//! query files, and the RFC 1035 wire.

use nettools::ndb::answer_packet;
use nettools::ndb::cs::Cs;
use nettools::ndb::dns::{DnsFile, Message, RData, Record, TYPE_MX, db_answer};
use nettools::ndb::parse::Database;
use nettools::ndb::serve::QueryFs;
use r9_9p::{Msg, NOFID, Server};

fn rpc<H: r9_9p::Handler>(server: &mut Server<H>, handler: &mut H, msg: Msg) -> Msg {
    server.handle(msg, handler)
}

fn attach_and_write<H: r9_9p::Handler>(
    server: &mut Server<H>,
    handler: &mut H,
    name: &str,
    request: &[u8],
) -> Vec<u8> {
    let version = rpc(server, handler, Msg::Tversion { tag: 1, msize: 8192, version: b"9P2000".to_vec() });
    assert!(matches!(version, Msg::Rversion { .. }));
    let attach = rpc(
        server,
        handler,
        Msg::Tattach { tag: 2, fid: 0, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() },
    );
    assert!(matches!(attach, Msg::Rattach { .. }));
    let walk = rpc(
        server,
        handler,
        Msg::Twalk { tag: 3, fid: 0, newfid: 1, wname: vec![name.as_bytes().to_vec()] },
    );
    assert!(matches!(walk, Msg::Rwalk { .. }));
    assert!(matches!(rpc(server, handler, Msg::Topen { tag: 4, fid: 1, mode: r9_9p::ORDWR }), Msg::Ropen { .. }));
    let w = rpc(
        server,
        handler,
        Msg::Twrite { tag: 5, fid: 1, offset: 0, data: request.to_vec() },
    );
    assert!(matches!(w, Msg::Rwrite { .. }));
    match rpc(server, handler, Msg::Tread { tag: 6, fid: 1, offset: 0, count: 4096 }) {
        Msg::Rread { data, .. } => data,
        other => panic!("unexpected read reply: {other:?}"),
    }
}

#[test]
fn ndb_open_follows_the_database_chain() {
    let dir = std::env::temp_dir().join(format!("nettools-it-ndb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let common = dir.join("common");
    std::fs::write(&common, "ipnet=lab ip=10.9.0.0 ipmask=255.255.0.0\n\tdns=10.9.0.53\n").unwrap();
    let local = dir.join("local");
    std::fs::write(
        &local,
        format!(
            "database=\n\tfile={}\nip=10.9.1.7 sys=ada dom=ada.lab\n",
            common.display()
        ),
    )
    .unwrap();
    let db = Database::open(&local).unwrap();
    assert_eq!(db.files, vec![local.clone(), common]);
    assert_eq!(db.get_value("sys", "ada", "ip"), Some("10.9.1.7"));
    let info = db.ipinfo("sys", "ada", &["dns".into()]);
    assert_eq!(info, vec![("dns".into(), "10.9.0.53".into())]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cs_9p_translates_a_dial_string() {
    let db = Database::parse("ip=10.0.0.9 sys=mail dom=mail.lab\n").unwrap();
    let mut handler = QueryFs::new(Cs::new(db, "local"));
    let mut server = Server::new();
    let answer = attach_and_write(&mut server, &mut handler, "cs", b"tcp!mail!smtp");
    assert_eq!(answer, b"tcp!10.0.0.9!25\n");
}

#[test]
fn dns_9p_answers_and_wire_round_trips() {
    let db = Database::parse("ip=10.0.0.9 sys=mail dom=mail.lab\n\tmx=mail.lab\n").unwrap();
    let mut handler = QueryFs::new(DnsFile::new(db.clone(), Vec::new()));
    let mut server = Server::new();
    let answer = attach_and_write(&mut server, &mut handler, "dns", b"mail.lab A");
    assert!(String::from_utf8_lossy(&answer).contains("10.0.0.9"));

    let q = Message::query(77, "mail.lab", TYPE_MX);
    let wire = q.encode().unwrap();
    let decoded = Message::decode(&wire).unwrap();
    assert_eq!(decoded, q);

    let reply = answer_packet(&db, &wire, None).unwrap();
    let msg = Message::decode(&reply).unwrap();
    assert!(msg.answers.iter().any(|r| matches!(r.rdata, RData::Mx { .. })));

    let records: Vec<Record> = db_answer(&db, "10.0.0.9", nettools::ndb::dns::TYPE_PTR);
    assert!(records.iter().any(|r| r.rdata_text() == "mail.lab."));
}
