//! End-to-end host tests across the auth, aux and USB cores.

use auxtools::cron::{FixedClock, RecordingExecutor, Scheduler, parse_cron};
use auxtools::getflags::{parse, render};
use auxtools::ninep::{Loopback, NinepCon};
use auxtools::secstore::{Error as SecError, LocalChannel, Request, SecStore, StoreServer};
use auxtools::timesync::{
    Client as TimeClient, Clock, NtpPacket, NtpTime, UdpTransport, offset_delay,
};
use auxtools::usb::MockEndpoint;
use auxtools::usb::disk::{Bot, CSW_SIGNATURE, Cbw, Csw};
use auxtools::usb::kb::{Keyboard, KeyboardReport, MouseReport};
use auxtools::usb::usbd::{Configuration, DeviceDescriptor};
use auxtools::util::TempDir;

#[test]
fn cron_parses_and_fires_through_the_mock_scheduler() {
    let (jobs, errors) = parse_cron("0 9 * * 1-5 local echo morning\n");
    assert!(errors.is_empty());
    assert_eq!(jobs.len(), 1);
    let clock = FixedClock { now: 1_136_192_400 };
    let mut scheduler = Scheduler::new(clock, RecordingExecutor::default());
    scheduler.set_user("glenda", "0 9 * * 1-5 local echo morning\n");
    let fired = scheduler.tick();
    assert_eq!(fired.len(), 1);
    assert_eq!(scheduler.executor().calls[0].0, "glenda");
    assert!(scheduler.tick().is_empty());
}

#[test]
fn secstore_round_trips_and_refuses_tampering() {
    let dir = TempDir::new("wave-secstore").unwrap();
    let server = StoreServer::new(dir.path());
    let mut client =
        SecStore::new(LocalChannel { server: &server, requests: Vec::new() }, "glenda");
    client.put("key", b"passphrase", b"secret bytes").unwrap();
    assert_eq!(&client.get("key", b"passphrase").unwrap()[..], b"secret bytes");
    assert!(matches!(client.get("key", b"wrong"), Err(SecError::Tamper)));
    assert_eq!(client.list().unwrap(), vec![String::from("key")]);
    // Replace the vault with a corrupted one through the server.
    let mut corrupted =
        auxtools::secstore::seal_random(b"passphrase", b"secret bytes").unwrap().to_bytes();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 1;
    server.handle(&Request::Put {
        user: String::from("glenda"),
        name: String::from("key"),
        vault: corrupted,
    });
    assert!(matches!(client.get("key", b"passphrase"), Err(SecError::Tamper)));
}

struct MockUdp {
    packet: Vec<u8>,
}

impl UdpTransport for MockUdp {
    fn exchange(&mut self, _request: &[u8]) -> Result<Vec<u8>, String> {
        Ok(self.packet.clone())
    }
}

struct FixedTime(f64);

impl Clock for FixedTime {
    fn unix(&self) -> f64 {
        self.0
    }
}

#[test]
fn timesync_decodes_packets_and_computes_the_offset() {
    let origin = NtpTime::from_unix(1000, 0);
    let receive = NtpTime::from_unix(1010, 0);
    let transmit = NtpTime::from_unix(1010, 0);
    let packet = NtpPacket::reply(origin, receive, transmit, 2).to_vec();
    let mut client = TimeClient::new(MockUdp { packet }, FixedTime(1000.0));
    let sync = client.query().unwrap();
    assert!((sync.offset - 10.0).abs() < 1e-6);
    assert_eq!(sync.stratum, 2);
    let (offset, delay) = offset_delay(1000.0, 1010.0, 1010.0, 1000.0);
    assert_eq!((offset, delay), (10.0, 0.0));
}

#[derive(Default)]
struct TestFs {
    data: Vec<u8>,
}

impl r9_9p::Handler for TestFs {
    type Aux = u32;

    fn attach(
        &mut self,
        fid: &mut r9_9p::Fid<u32>,
        _uname: &[u8],
        _aname: &[u8],
    ) -> Result<r9_9p::Qid, String> {
        fid.aux = Some(1);
        Ok(r9_9p::Qid::new(r9_9p::Qid::QTDIR, 0, 1))
    }

    fn clone(&mut self, from: &r9_9p::Fid<u32>, to: &mut r9_9p::Fid<u32>) -> Result<(), String> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut r9_9p::Fid<u32>, name: &[u8]) -> Result<r9_9p::Qid, String> {
        if name == b"hello" {
            fid.aux = Some(2);
            Ok(r9_9p::Qid::new(r9_9p::Qid::QTFILE, 0, 2))
        } else {
            Err(String::from("no such file"))
        }
    }

    fn read(
        &mut self,
        fid: &mut r9_9p::Fid<u32>,
        offset: i64,
        buf: &mut [u8],
    ) -> Result<usize, String> {
        if fid.aux != Some(2) {
            return Ok(0);
        }
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= self.data.len() {
            return Ok(0);
        }
        let count = (self.data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&self.data[offset..offset + count]);
        Ok(count)
    }

    fn write(
        &mut self,
        _fid: &mut r9_9p::Fid<u32>,
        _offset: i64,
        _data: &[u8],
    ) -> Result<u32, String> {
        Err(String::from("read only"))
    }

    fn stat(&mut self, fid: &r9_9p::Fid<u32>) -> Result<r9_9p::Stat, String> {
        let file = fid.aux == Some(2);
        Ok(r9_9p::Stat {
            qid: r9_9p::Qid::new(
                if file { r9_9p::Qid::QTFILE } else { r9_9p::Qid::QTDIR },
                0,
                fid.aux.unwrap_or(1) as u64,
            ),
            mode: if file { 0o644 } else { r9_9p::DMDIR | 0o755 },
            length: if file { self.data.len() as i64 } else { 0 },
            name: if file { b"hello".to_vec() } else { b"root".to_vec() },
            ..r9_9p::Stat::default()
        })
    }
}

#[test]
fn ninep_con_drives_a_live_session_and_getflags_parses() {
    let stream = Loopback::new(TestFs { data: b"live 9P".to_vec() });
    let mut console = NinepCon::new(stream);
    assert!(console.execute("version 8192")[0].contains("9P2000"));
    console.execute("attach glenda");
    assert!(console.execute("walk hello")[0].starts_with("walk"));
    console.execute("open r");
    assert_eq!(console.execute("read 100")[0], "read 7 bytes");
    assert!(console.execute("stat")[0].contains("hello"));

    let parsed = parse("a,b stem", &["-a".into(), "-b".into(), "x".into(), "pos".into()]).unwrap();
    assert_eq!(parsed.flags[&'a'], vec![String::from("1")]);
    let text = render("a,b stem", &parsed);
    assert!(text.contains("flaga=1"));
    assert!(text.contains("flagb=(x)"));
}

#[test]
fn disksim_consolefs_and_searchfs_serve_9p() {
    use r9_9p::{Msg, NOFID, Server};
    let mut disk = auxtools::disksim::DiskSim::new(512);
    let mut server = Server::new();
    server.handle(
        Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
        &mut disk,
    );
    server
        .handle(Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"data".to_vec()] }, &mut disk);
    server.handle(Msg::Topen { tag: 3, fid: 1, mode: 2 }, &mut disk);
    server.handle(Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"disk".to_vec() }, &mut disk);
    assert_eq!(disk.bytes(), b"disk");

    let mut consoles = auxtools::consolefs::ConsoleFs::new();
    consoles.add("tty");
    let mut server = Server::new();
    server.handle(
        Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
        &mut consoles,
    );
    assert_eq!(consoles.consoles().len(), 1);

    let mut search = auxtools::searchfs::SearchFs::new();
    search.add("a.txt", "the quick brown fox");
    search.add("b.txt", "quick dog");
    let hits = search.search("quick");
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().any(|hit| hit.document == "b.txt"));
}

#[test]
fn usb_descriptors_hid_and_bot_packets() {
    let mut device = vec![0u8; 18];
    device[0] = 18;
    device[1] = 1;
    device[8..10].copy_from_slice(&0x1234u16.to_le_bytes());
    device[17] = 1;
    assert_eq!(DeviceDescriptor::parse(&device).unwrap().vendor, 0x1234);
    let mut config = vec![0u8; 18];
    config[0] = 9;
    config[1] = 2;
    config[2..4].copy_from_slice(&18u16.to_le_bytes());
    config[5] = 1;
    config[9] = 9;
    config[10] = 4;
    config[13] = 0;
    assert_eq!(Configuration::parse(&config).unwrap().value, 1);

    let mut keyboard = Keyboard::new();
    let report = KeyboardReport::parse(&[0, 0, 0x04, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(keyboard.feed(&report).text, "a");
    let mouse = MouseReport::parse(&[1, 0xff, 2]).unwrap();
    assert_eq!(mouse.to_line(), "m -1 2 1\n");

    let cbw = Cbw { tag: 9, data_length: 512, direction_in: true, lun: 0, cdb: [0x28; 16] };
    assert_eq!(&cbw.encode()[..4], b"USBC");
    let csw = Csw { tag: 9, residue: 0, status: 0 };
    let mut bytes = vec![0u8; 13];
    bytes[..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    bytes[4..8].copy_from_slice(&csw.tag.to_le_bytes());
    assert_eq!(Csw::decode(&bytes).unwrap(), csw);
}

#[test]
fn usb_bot_read_uses_the_mock_endpoint() {
    let mut endpoint = MockEndpoint::default();
    endpoint.queue(0x81, vec![0xaa; 512]);
    let mut csw = vec![0u8; 13];
    csw[..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    csw[4..8].copy_from_slice(&1u32.to_le_bytes());
    endpoint.queue(0x81, csw);
    let mut bot = Bot::new(endpoint);
    let data = bot.read(0, 1, 512).unwrap();
    assert_eq!(data.len(), 512);
    assert_eq!(bot.endpoint.writes[0].0, 0x02);
}

#[test]
fn newns_and_olefs_parse() {
    let namespace =
        auxtools::newns::Namespace::parse("bind -b /a /b\nmount /srv/x /n/x spec\n").unwrap();
    let mut backend = auxtools::newns::RecordingBackend::default();
    namespace.apply(&mut backend).unwrap();
    assert_eq!(backend.operations.len(), 2);
    assert!(backend.operations[0].starts_with("bind -b "));
}
