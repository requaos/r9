//! Host pins for the persistent DHCP lifecycle: pure state transitions,
//! scripted transport exchanges and `/net` writes through MockNet.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use nettools::addr::{Ip, Mac};
use nettools::ip::config::{IfaceConfig, NetConfigurator};
use nettools::ip::dhcp::{
    BOOTREPLY, DHCPACK, DHCPDISCOVER, DHCPNAK, DHCPOFFER, DHCPREQUEST, DHCP_TIMEOUT, DhcpMessage,
    DhcpTransport, Lease, LeaseTable,
};
use nettools::ip::lifecycle::{
    self, Clock, Configurator, ConfiguratorGuard, DhcpLifecycle, ExchangeKind, Generation,
    LifecycleConfig, LifecycleDriver, LifecycleEvent, LifecycleState, LifecycleStatus, LinkMonitor,
    LinkObservation, TransportFactory, parse_status_fields, status_path,
};
use nettools::netio::{MockNet, NetFs};

const MAC: Mac = Mac([0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e]);

fn ip(s: &str) -> Ip {
    s.parse().unwrap()
}

#[derive(Clone)]
struct FakeClock(Rc<Cell<u64>>);

impl FakeClock {
    fn new(now: u64) -> FakeClock {
        FakeClock(Rc::new(Cell::new(now)))
    }

    fn set(&self, now: u64) {
        self.0.set(now);
    }
}

impl Clock for FakeClock {
    fn now_ms(&mut self) -> u64 {
        self.0.get()
    }
}

struct SharedNet(Rc<RefCell<MockNet>>);

impl NetFs for SharedNet {
    fn read(&mut self, path: &str) -> io::Result<Vec<u8>> {
        self.0.borrow_mut().read(path)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().write(path, data)
    }

    fn list(&self, dir: &str) -> io::Result<Vec<String>> {
        self.0.borrow().list(dir)
    }
}

fn table(lease_secs: u32) -> LeaseTable {
    let mut t = LeaseTable::new(ip("10.0.2.15"), ip("10.0.2.30"), ip("255.255.255.0"), lease_secs);
    t.gateway = Some(ip("10.0.2.2"));
    t.dns = vec![ip("10.0.2.3")];
    t
}

#[derive(Clone, Debug)]
struct LeaseOverride {
    ip: Ip,
    gateway: Ip,
    mask: Ip,
    lease_secs: u32,
    dns: Vec<Ip>,
}

#[derive(Clone, Debug)]
struct ServerState {
    table: LeaseTable,
    server_ip: Ip,
    now_ms: u64,
    silent: bool,
    force_nak: bool,
    offer_overrides: VecDeque<Ip>,
    ack_overrides: VecDeque<LeaseOverride>,
    link: LinkObservation,
    link_after_discover: Option<LinkObservation>,
    requests: Vec<DhcpMessage>,
}

#[allow(clippy::too_many_arguments)]
fn reply(
    req: &DhcpMessage,
    kind: u8,
    ip: Ip,
    server: Ip,
    lease_secs: u32,
    mask: Ip,
    gateway: Option<Ip>,
    dns: &[Ip],
) -> Vec<u8> {
    let mut m = DhcpMessage {
        op: BOOTREPLY,
        xid: req.xid,
        flags: req.flags,
        ciaddr: req.ciaddr,
        yiaddr: ip,
        siaddr: server,
        ..DhcpMessage::default()
    };
    if let Some(mac) = req.mac() {
        m.set_mac(mac);
    }
    m.push_u8(nettools::ip::dhcp::OPT_MESSAGE_TYPE, kind);
    m.push_ip(nettools::ip::dhcp::OPT_SERVER_ID, server);
    if kind != DHCPNAK {
        m.push_u32(nettools::ip::dhcp::OPT_LEASE_TIME, lease_secs);
        m.push_ip(nettools::ip::dhcp::OPT_SUBNET_MASK, mask);
        if let Some(gw) = gateway {
            m.push_ip(nettools::ip::dhcp::OPT_ROUTER, gw);
        }
        if !dns.is_empty() {
            let mut bytes = Vec::new();
            for d in dns {
                if let Ip::V4(a) = d {
                    bytes.extend_from_slice(a);
                }
            }
            m.push(nettools::ip::dhcp::OPT_DNS, &bytes);
        }
    }
    m.encode()
}

struct TestTransport {
    state: Rc<RefCell<ServerState>>,
    replies: VecDeque<Result<Vec<u8>, String>>,
}

impl DhcpTransport for TestTransport {
    fn send(&mut self, packet: &[u8]) -> Result<(), String> {
        let req = DhcpMessage::decode(packet)?;
        let kind = req.msg_type();
        let mut st = self.state.borrow_mut();
        st.requests.push(req.clone());
        if kind == Some(DHCPDISCOVER)
            && let Some(obs) = st.link_after_discover.take()
        {
            st.link = obs;
        }
        if st.silent {
            return Ok(());
        }
        let mac = req.mac().unwrap_or(MAC);
        let host = req.hostname().unwrap_or_default();
        let server = st.server_ip;
        let lease_secs = st.table.lease_secs;
        let mask = st.table.mask;
        let gateway = st.table.gateway;
        let dns = st.table.dns.clone();
        let now_secs = st.now_ms / 1000;
        match kind {
            Some(DHCPDISCOVER) => {
                let ip = if let Some(ip) = st.offer_overrides.pop_front() {
                    ip
                } else {
                    match st.table.allocate(mac, &host, req.requested_ip(), now_secs) {
                        Some(ip) => ip,
                        None => return Ok(()),
                    }
                };
                let wire = reply(&req, DHCPOFFER, ip, server, lease_secs, mask, gateway, &dns);
                self.replies.push_back(Ok(wire));
            }
            Some(DHCPREQUEST) => {
                if st.force_nak {
                    st.force_nak = false;
                    let wire = reply(&req, DHCPNAK, Ip::V4([0; 4]), server, lease_secs, mask, None, &[]);
                    self.replies.push_back(Ok(wire));
                    return Ok(());
                }
                if let Some(ov) = st.ack_overrides.pop_front() {
                    let wire =
                        reply(&req, DHCPACK, ov.ip, server, ov.lease_secs, ov.mask, Some(ov.gateway), &ov.dns);
                    self.replies.push_back(Ok(wire));
                    return Ok(());
                }
                if let Some(wire) = st.table.answer(packet, now_secs, server) {
                    self.replies.push_back(Ok(wire));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn recv(&mut self, _timeout_ms: u64) -> Result<Vec<u8>, String> {
        self.replies.pop_front().unwrap_or_else(|| Err(DHCP_TIMEOUT.into()))
    }
}

struct TestTransportFactory {
    state: Rc<RefCell<ServerState>>,
    open_failures: Rc<Cell<u32>>,
}

impl TransportFactory for TestTransportFactory {
    fn open(&mut self, _iface: &str) -> Result<Box<dyn DhcpTransport>, String> {
        let remaining = self.open_failures.get();
        if remaining > 0 {
            self.open_failures.set(remaining - 1);
            return Err(format!("spawn failed (remaining {remaining})"));
        }
        Ok(Box::new(TestTransport { state: self.state.clone(), replies: VecDeque::new() }))
    }
}

struct TestLinkMonitor {
    state: Rc<RefCell<ServerState>>,
}

impl LinkMonitor for TestLinkMonitor {
    fn observe(&mut self) -> Result<LinkObservation, String> {
        Ok(self.state.borrow().link)
    }
}

type TestDriver =
    LifecycleDriver<FakeClock, TestTransportFactory, NetConfigurator<SharedNet>, TestLinkMonitor>;

struct Harness {
    clock: FakeClock,
    state: Rc<RefCell<ServerState>>,
    net: Rc<RefCell<MockNet>>,
    open_failures: Rc<Cell<u32>>,
    driver: TestDriver,
}

fn harness(link: LinkObservation, lease_secs: u32) -> Harness {
    let clock = FakeClock::new(0);
    let state = Rc::new(RefCell::new(ServerState {
        table: table(lease_secs),
        server_ip: ip("10.0.2.2"),
        now_ms: 0,
        silent: false,
        force_nak: false,
        offer_overrides: VecDeque::new(),
        ack_overrides: VecDeque::new(),
        link,
        link_after_discover: None,
        requests: Vec::new(),
    }));
    let open_failures = Rc::new(Cell::new(0u32));
    let mut mock = MockNet::new();
    mock.proto("ipifc");
    mock.set("ndb", "");
    let net = Rc::new(RefCell::new(mock));
    let machine = DhcpLifecycle::new(LifecycleConfig {
        iface: "ether0".into(),
        hostname: "r9".into(),
        retry_base_ms: 1000,
        retry_max_ms: 4000,
        xid_seed: 0x1111_2222,
    });
    let base = IfaceConfig { media: "ether".into(), dev: "/net/ether0".into(), ..IfaceConfig::default() };
    let configurator = NetConfigurator::new(SharedNet(net.clone()), base, "r9");
    let transport = TestTransportFactory { state: state.clone(), open_failures: open_failures.clone() };
    let monitor = TestLinkMonitor { state: state.clone() };
    let driver = LifecycleDriver::new(machine, clock.clone(), transport, configurator, monitor, MAC, "r9");
    Harness { clock, state, net, open_failures, driver }
}

impl Harness {
    fn advance(&mut self, now: u64) {
        self.clock.set(now);
        self.state.borrow_mut().now_ms = now;
    }

    fn log(&self) -> Vec<String> {
        self.net
            .borrow()
            .log
            .iter()
            .map(|(path, data)| format!("{path}: {}", String::from_utf8_lossy(data)))
            .collect()
    }

    fn file(&self, path: &str) -> String {
        self.net
            .borrow()
            .get(path)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default()
    }

    fn status(&self, now: u64) -> LifecycleStatus {
        self.driver.machine.status(now)
    }
}

fn ready(link_gen: u64, assoc_gen: u64) -> LinkObservation {
    LinkObservation { link_up: true, associated: true, link_gen, assoc_gen }
}

fn log_index(log: &[String], needle: &str) -> Option<usize> {
    log.iter().position(|line| line.contains(needle))
}

#[test]
fn lifecycle_dora_renew_rebind_and_no_duplicates() {
    let mut h = harness(ready(5, 1), 100);
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    let status = h.status(0);
    assert_eq!(status.ip, Some(ip("10.0.2.15")));
    assert_eq!(status.gateway, Some(ip("10.0.2.2")));
    assert_eq!(status.mask, Some(ip("255.255.255.0")));
    assert_eq!(status.lease_secs, Some(100));
    assert_eq!((status.t1_secs, status.t2_secs), (Some(50), Some(87)));
    assert_eq!(status.link_gen, 5);
    assert_eq!(status.assoc_gen, 1);
    assert!(status.error.is_none());

    let log = h.log();
    assert_eq!(
        log,
        vec![
            "ipifc/1/ctl: bind ether /net/ether0",
            "ipifc/1/ctl: add :: ::",
            "ipifc/1/ctl: remove :: ::",
            "ipifc/1/ctl: add 10.0.2.15 255.255.255.0",
            "iproute: add 0.0.0.0 0.0.0.0 10.0.2.2",
            "ndb: ip=10.0.2.15 sys=r9 dns=10.0.2.3\n",
        ]
    );
    {
        let st = h.state.borrow();
        assert_eq!(st.requests.len(), 2);
        assert_eq!(st.requests[0].msg_type(), Some(DHCPDISCOVER));
        assert_eq!(st.requests[1].msg_type(), Some(DHCPREQUEST));
    }
    let after_bound_log_len = log.len();

    h.advance(50_000);
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Renewed { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    assert_eq!(h.log().len(), after_bound_log_len, "same-lease renewal must not re-add");
    {
        let st = h.state.borrow();
        let last = st.requests.last().unwrap();
        assert_eq!(last.msg_type(), Some(DHCPREQUEST));
        assert_eq!(last.ciaddr, ip("10.0.2.15"));
        assert_eq!(last.flags, 0);
        assert_eq!(last.requested_ip(), None);
    }

    h.advance(50_000 + 87_000);
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Rebound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    assert_eq!(h.log().len(), after_bound_log_len, "same-lease rebind must not re-add");
    {
        let st = h.state.borrow();
        let last = st.requests.last().unwrap();
        assert_eq!(last.ciaddr, ip("10.0.2.15"));
        assert_eq!(last.flags, 0x8000);
    }
    let log = h.log();
    assert_eq!(log.iter().filter(|l| l.contains("add 10.0.2.15")).count(), 1);
    assert_eq!(log.iter().filter(|l| l.contains("iproute: add")).count(), 1);
}

#[test]
fn link_loss_removes_old_config_and_reconnect_uses_fresh_generation() {
    let mut h = harness(ready(5, 1), 100);
    h.driver.poll();
    assert_eq!(h.file("ndb"), "ip=10.0.2.15 sys=r9 dns=10.0.2.3\n");

    h.advance(1_000);
    {
        let mut st = h.state.borrow_mut();
        st.link = LinkObservation { link_up: false, associated: true, link_gen: 6, assoc_gen: 1 };
        st.table.leases.clear();
        st.table.start = ip("10.0.2.20");
        st.table.end = ip("10.0.2.30");
    }
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::LinkLost { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Disconnected);
    let status = h.status(1_000);
    assert_eq!(status.ip, None);
    assert_eq!(status.lease_secs, None);
    let log = h.log();
    let remove_addr = log_index(&log, "ipifc/1/ctl: remove 10.0.2.15 255.255.255.0").unwrap();
    let remove_route = log_index(&log, "iproute: remove 0.0.0.0 0.0.0.0 10.0.2.2").unwrap();
    assert!(remove_addr < remove_route, "{log:?}");
    assert!(h.file("ndb").trim_matches('\0').is_empty(), "{:?}", h.file("ndb"));

    h.advance(2_000);
    h.state.borrow_mut().link = ready(7, 1);
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.generation(), Generation::new(7, 1));
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    assert_eq!(h.status(2_000).ip, Some(ip("10.0.2.20")));
    let log = h.log();
    assert_eq!(log.iter().filter(|l| l.contains("add 10.0.2.20 255.255.255.0")).count(), 1);
    assert_eq!(h.file("ndb"), "ip=10.0.2.20 sys=r9 dns=10.0.2.3\n");
    let old_remove = log_index(&log, "ipifc/1/ctl: remove 10.0.2.15 255.255.255.0").unwrap();
    let new_add = log_index(&log, "ipifc/1/ctl: add 10.0.2.20 255.255.255.0").unwrap();
    assert!(old_remove < new_add);
    assert!(
        !log[old_remove + 1..].iter().any(|l| l.contains("add 10.0.2.15 255.255.255.0")),
        "{log:?}"
    );
}

#[test]
fn renew_nak_drops_lease_and_restarts_discovery() {
    let mut h = harness(ready(5, 1), 100);
    h.driver.poll();
    h.advance(50_000);
    h.state.borrow_mut().force_nak = true;
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(e, LifecycleEvent::Nak { kind: ExchangeKind::Renew, .. })),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    let log = h.log();
    let first_add = log_index(&log, "ipifc/1/ctl: add 10.0.2.15 255.255.255.0").unwrap();
    let old_remove = log_index(&log, "ipifc/1/ctl: remove 10.0.2.15 255.255.255.0").unwrap();
    let second_add = log
        .iter()
        .rposition(|l| l.contains("add 10.0.2.15 255.255.255.0"))
        .unwrap();
    let old_route_remove = log_index(&log, "iproute: remove 0.0.0.0 0.0.0.0 10.0.2.2").unwrap();
    assert!(first_add < old_remove && old_remove < second_add, "{log:?}");
    assert!(old_route_remove < second_add, "{log:?}");
}

#[test]
fn expiry_removes_lease_and_rediscovers() {
    let mut h = harness(ready(5, 1), 4);
    h.driver.poll();
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    h.advance(4_000);
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(e, LifecycleEvent::Expired { ip: expired } if *expired == ip("10.0.2.15"))),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    let log = h.log();
    let remove = log_index(&log, "ipifc/1/ctl: remove 10.0.2.15 255.255.255.0").unwrap();
    let add_again = log
        .iter()
        .rposition(|l| l.contains("add 10.0.2.15 255.255.255.0"))
        .unwrap();
    assert!(remove < add_again, "{log:?}");
}

#[test]
fn stale_generation_result_is_discarded_during_dora() {
    let mut h = harness(ready(1, 1), 100);
    {
        let mut st = h.state.borrow_mut();
        st.link_after_discover = Some(ready(2, 1));
        st.offer_overrides.push_back(ip("10.0.2.15"));
        st.offer_overrides.push_back(ip("10.0.2.21"));
        st.ack_overrides.push_back(LeaseOverride {
            ip: ip("10.0.2.15"),
            gateway: ip("10.0.2.2"),
            mask: ip("255.255.255.0"),
            lease_secs: 100,
            dns: vec![ip("10.0.2.3")],
        });
        st.ack_overrides.push_back(LeaseOverride {
            ip: ip("10.0.2.21"),
            gateway: ip("10.0.2.2"),
            mask: ip("255.255.255.0"),
            lease_secs: 100,
            dns: vec![ip("10.0.2.3")],
        });
    }
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(
            e,
            LifecycleEvent::StaleResultDiscarded {
                kind: ExchangeKind::Discover,
                token_generation,
                current_generation,
            } if *token_generation == Generation::new(1, 1)
                && *current_generation == Generation::new(2, 1)
        )),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::GenerationChanged { .. })), "{events:?}");
    assert!(
        events.iter().any(|e| matches!(e, LifecycleEvent::Bound { ip: bound, .. } if *bound == ip("10.0.2.21"))),
        "{events:?}"
    );
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    assert_eq!(h.driver.machine.generation(), Generation::new(2, 1));
    assert_eq!(h.status(0).ip, Some(ip("10.0.2.21")));
    let log = h.log();
    assert!(!log.iter().any(|l| l.contains("add 10.0.2.15")), "{log:?}");
    assert!(log.iter().any(|l| l.contains("add 10.0.2.21 255.255.255.0")), "{log:?}");
    assert_eq!(h.state.borrow().requests.len(), 4, "old DORA plus the new generation's DORA");
}

#[test]
fn spawn_and_timeout_failures_surface_and_backoff() {
    let mut h = harness(ready(5, 1), 100);
    h.open_failures.set(1);
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(e, LifecycleEvent::Failure { attempt: 1, retry_in_ms: 1000, .. })),
        "{events:?}"
    );
    let status = h.status(0);
    assert_eq!(status.state, LifecycleState::Error);
    assert!(status.error.as_deref().unwrap_or("").contains("spawn failed"), "{status:?}");
    assert_eq!(status.retry_count, 1);
    assert!(events.iter().any(|e| e.is_error()));

    h.advance(500);
    let events = h.driver.poll();
    assert!(events.is_empty(), "backoff must hold before retrying: {events:?}");
    assert_eq!(h.status(500).state, LifecycleState::Error);

    h.advance(1_000);
    h.state.borrow_mut().silent = true;
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(e, LifecycleEvent::Failure { attempt: 2, retry_in_ms: 2000, .. })),
        "{events:?}"
    );
    let status = h.status(1_000);
    assert_eq!(status.state, LifecycleState::Error);
    assert!(status.error.as_deref().unwrap_or("").contains("timeout"), "{status:?}");
    assert_eq!(status.retry_count, 2);

    h.advance(3_000);
    h.state.borrow_mut().silent = false;
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    let status = h.status(3_000);
    assert_eq!(status.state, LifecycleState::Bound);
    assert_eq!(status.retry_count, 0);
    assert!(status.error.is_none());
    assert_eq!(status.ip, Some(ip("10.0.2.15")));
}

#[test]
fn address_replacement_removes_old_address_and_default_route() {
    let mut h = harness(ready(5, 1), 100);
    h.driver.poll();
    h.advance(50_000);
    h.state.borrow_mut().ack_overrides.push_back(LeaseOverride {
        ip: ip("10.0.2.25"),
        gateway: ip("10.0.2.254"),
        mask: ip("255.255.255.0"),
        lease_secs: 100,
        dns: vec![ip("10.0.2.53")],
    });
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(e, LifecycleEvent::LeaseRemoved { reason, .. } if reason == "address replacement")),
        "{events:?}"
    );
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    assert_eq!(h.status(50_000).ip, Some(ip("10.0.2.25")));
    let log = h.log();
    let remove_addr = log_index(&log, "ipifc/1/ctl: remove 10.0.2.15 255.255.255.0").unwrap();
    let remove_route = log_index(&log, "iproute: remove 0.0.0.0 0.0.0.0 10.0.2.2").unwrap();
    let add_addr = log_index(&log, "ipifc/1/ctl: add 10.0.2.25 255.255.255.0").unwrap();
    let add_route = log_index(&log, "iproute: add 0.0.0.0 0.0.0.0 10.0.2.254").unwrap();
    assert!(remove_addr < remove_route && remove_route < add_addr && add_addr < add_route, "{log:?}");
    let ndb = h.file("ndb");
    assert!(ndb.contains("ip=10.0.2.25"), "{ndb:?}");
    assert!(!ndb.contains("10.0.2.15"), "{ndb:?}");
}

#[test]
fn pure_state_machine_waits_for_link_and_rejects_stale_and_concurrent() {
    let mut m = DhcpLifecycle::new(LifecycleConfig {
        iface: "ether0".into(),
        hostname: "r9".into(),
        retry_base_ms: 1000,
        retry_max_ms: 4000,
        xid_seed: 7,
    });
    assert_eq!(m.state(), LifecycleState::Disconnected);
    let waiting = LinkObservation { link_up: true, associated: false, link_gen: 1, assoc_gen: 0 };
    assert!(m.observe_link(0, waiting).is_empty());
    assert_eq!(m.state(), LifecycleState::WaitingForLink);
    assert!(m.tick(100).is_empty(), "no DORA before association/link confirmation");
    let actions = m.observe_link(200, ready(1, 1));
    let first = match &actions[0] {
        lifecycle::Action::Discover { token } => *token,
        other => panic!("expected discover, got {other:?}"),
    };
    assert_eq!(first.generation, Generation::new(1, 1));
    assert_eq!(m.in_flight(), Some(first));
    assert!(m.tick(300).is_empty(), "second configurator cannot start while one is in flight");
    assert!(m.observe_link(300, ready(1, 1)).is_empty());

    let lease = Lease {
        ip: ip("10.0.2.15"),
        server: ip("10.0.2.2"),
        mask: Some(ip("255.255.255.0")),
        routers: vec![ip("10.0.2.2")],
        dns: vec![ip("10.0.2.3")],
        domain: None,
        lease_secs: 100,
        t1_secs: 50,
        t2_secs: 87,
    };
    let actions = m.complete_exchange(first, Ok(lease.clone()), 400);
    assert!(matches!(actions.as_slice(), [lifecycle::Action::Apply { .. }]));
    assert_eq!(m.state(), LifecycleState::Bound);

    let renew_actions = m.tick(50_400);
    let renew_token = match &renew_actions[0] {
        lifecycle::Action::Renew { token, .. } => *token,
        other => panic!("expected renew, got {other:?}"),
    };
    let loss_actions = m
        .observe_link(50_500, LinkObservation { link_up: false, associated: true, link_gen: 2, assoc_gen: 1 });
    assert!(matches!(loss_actions.as_slice(), [lifecycle::Action::Remove { .. }]));
    assert_eq!(m.state(), LifecycleState::Disconnected);
    assert_eq!(m.lease(), None);
    assert!(m.in_flight().is_none());
    assert!(m.complete_exchange(renew_token, Ok(lease.clone()), 50_600).is_empty(), "stale renew ignored");
    assert!(m.take_events().iter().any(|e| matches!(e, LifecycleEvent::StaleResultDiscarded { .. })));

    let fresh_actions = m.observe_link(50_700, ready(3, 1));
    let fresh = match &fresh_actions[0] {
        lifecycle::Action::Discover { token } => *token,
        other => panic!("expected fresh discover, got {other:?}"),
    };
    assert_eq!(fresh.generation, Generation::new(3, 1));
    assert!(m.complete_exchange(first, Ok(lease.clone()), 50_800).is_empty(), "old generation ignored");
    let replaced = m.complete_exchange(fresh, Ok(lease), 50_900);
    assert!(matches!(replaced.as_slice(), [lifecycle::Action::Apply { .. }]));
    assert_eq!(m.state(), LifecycleState::Bound);
}

#[test]
fn pure_state_machine_backoff_is_bounded() {
    let mut m = DhcpLifecycle::new(LifecycleConfig {
        iface: "ether0".into(),
        hostname: "r9".into(),
        retry_base_ms: 1000,
        retry_max_ms: 4000,
        xid_seed: 7,
    });
    let actions = m.observe_link(0, ready(1, 1));
    let mut token = match &actions[0] {
        lifecycle::Action::Discover { token } => *token,
        other => panic!("expected discover, got {other:?}"),
    };
    let expected = [(1u32, 1000u64, 1000u64), (2, 2000, 3000), (3, 4000, 7000), (4, 4000, 11000)];
    let mut now = 0u64;
    for (attempt, delay, retry_at) in expected {
        assert!(m.complete_exchange(token, Err("dhcp recv: timeout".into()), now).is_empty());
        assert_eq!(m.state(), LifecycleState::Error);
        assert_eq!(m.last_error(), Some("dhcp recv: timeout"));
        assert_eq!(m.retry_attempts(), attempt);
        assert_eq!(m.retry_at_ms(), Some(retry_at));
        let status = m.status(now);
        assert_eq!(status.state, LifecycleState::Error);
        assert_eq!(status.retry_count, attempt);
        assert!(status.error.is_some());
        assert!(m.tick(now + delay - 1).is_empty(), "no tight retry");
        let retry = m.tick(now + delay);
        assert_eq!(retry.len(), 1);
        token = match &retry[0] {
            lifecycle::Action::Discover { token } => *token,
            other => panic!("expected discover retry, got {other:?}"),
        };
        now += delay;
    }
    let events = m.take_events();
    assert_eq!(events.iter().filter(|e| matches!(e, LifecycleEvent::Failure { .. })).count(), 4);
}

#[test]
fn configurator_guard_rejects_concurrent_and_cleans_lock_file() {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("nettools-lifecycle-guard-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let guard = ConfiguratorGuard::acquire_in(&dir, "ether0").unwrap();
    let lock = dir.join("ipconfig-ether0.lock");
    assert!(lock.exists(), "live lock file created");
    let err = ConfiguratorGuard::acquire_in(&dir, "ether0").expect_err("second configurator refused");
    assert!(err.contains("already active"), "{err}");
    let _other = ConfiguratorGuard::acquire_in(&dir, "ether1").unwrap();
    drop(guard);
    assert!(!lock.exists(), "lock removed on drop");
    let again = ConfiguratorGuard::acquire_in(&dir, "ether0").unwrap();
    drop(again);

    let manual = dir.join("ipconfig-ether7.lock");
    std::fs::write(&manual, "pid=1\n").unwrap();
    let err = ConfiguratorGuard::acquire_in(&dir, "ether7").expect_err("existing lock refused");
    assert!(err.contains("lock"), "{err}");
    assert!(ConfiguratorGuard::acquire("ether7").is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn status_file_round_trip_and_paths() {
    let status = LifecycleStatus {
        iface: "ether1".into(),
        state: LifecycleState::Bound,
        link_gen: 9,
        assoc_gen: 2,
        ip: Some(ip("10.0.2.25")),
        mask: Some(ip("255.255.255.0")),
        gateway: Some(ip("10.0.2.1")),
        lease_secs: Some(3600),
        t1_secs: Some(1800),
        t2_secs: Some(3150),
        retry_count: 0,
        error: None,
        updated_ms: 123_456,
    };
    let text = status.to_status_text();
    let fields = parse_status_fields(&text);
    assert_eq!(fields.get("iface").map(String::as_str), Some("ether1"));
    assert_eq!(fields.get("state").map(String::as_str), Some("bound"));
    assert_eq!(fields.get("link_gen").map(String::as_str), Some("9"));
    assert_eq!(fields.get("ip").map(String::as_str), Some("10.0.2.25"));
    assert_eq!(fields.get("mask").map(String::as_str), Some("255.255.255.0"));
    assert_eq!(fields.get("gateway").map(String::as_str), Some("10.0.2.1"));
    assert_eq!(fields.get("lease_secs").map(String::as_str), Some("3600"));
    assert_eq!(fields.get("error").map(String::as_str), Some(""));
    assert_eq!(fields.get("updated_ms").map(String::as_str), Some("123456"));
    assert_eq!(LifecycleStatus::parse(&text).unwrap(), status);
    assert_eq!(lifecycle::iface_name("/net/ether1"), "ether1");
    assert_eq!(status_path("ether1"), "/tmp/ipconfig-ether1.status");
    assert_eq!(lifecycle::log_path("ether1"), "/tmp/ipconfig-ether1.log");

    let error_status = LifecycleStatus {
        state: LifecycleState::Error,
        error: Some("timeout\nretry".into()),
        ip: None,
        mask: None,
        gateway: None,
        lease_secs: None,
        t1_secs: None,
        t2_secs: None,
        retry_count: 2,
        ..status
    };
    let text = error_status.to_status_text();
    assert!(!text.lines().any(|line| line == "retry"));
    assert_eq!(LifecycleStatus::parse(&text).unwrap().error.as_deref(), Some("timeout retry"));
}

struct GatedConfigurator {
    net: NetConfigurator<SharedNet>,
    present: Rc<Cell<bool>>,
    bind_calls: Rc<Cell<u32>>,
    reset_calls: Rc<Cell<u32>>,
}

impl Configurator for GatedConfigurator {
    fn apply_lease(&mut self, lease: &Lease) -> Result<(), String> {
        if !self.present.get() {
            return Err("no such interface".into());
        }
        self.net.apply_lease(lease)
    }

    fn remove_lease(&mut self, lease: &Lease) -> Result<(), String> {
        self.net.remove_lease(lease)
    }

    fn preconfig_begin(&mut self) -> Result<(), String> {
        if !self.present.get() {
            return Err("no such interface".into());
        }
        self.net.preconfig_begin()
    }

    fn preconfig_end(&mut self) -> Result<(), String> {
        self.net.preconfig_end()
    }

    fn bind_interface(&mut self) -> Result<(), String> {
        self.bind_calls.set(self.bind_calls.get() + 1);
        if !self.present.get() {
            self.net.reset_binding();
            return Err("bind ether /net/ether1: no such interface".into());
        }
        self.net.bind().map(|_| ())
    }

    fn reset_binding(&mut self) {
        self.reset_calls.set(self.reset_calls.get() + 1);
        self.net.reset_binding();
    }

    fn mac(&mut self) -> Option<Mac> {
        None
    }
}

struct GatedLinkMonitor {
    present: Rc<Cell<bool>>,
    link: Rc<Cell<LinkObservation>>,
}

impl LinkMonitor for GatedLinkMonitor {
    fn observe(&mut self) -> Result<LinkObservation, String> {
        if !self.present.get() {
            return Err("interface missing: no such interface ether1".into());
        }
        Ok(self.link.get())
    }
}

type GatedDriver =
    LifecycleDriver<FakeClock, TestTransportFactory, GatedConfigurator, GatedLinkMonitor>;

struct GatedHarness {
    clock: FakeClock,
    present: Rc<Cell<bool>>,
    link: Rc<Cell<LinkObservation>>,
    state: Rc<RefCell<ServerState>>,
    net: Rc<RefCell<MockNet>>,
    bind_calls: Rc<Cell<u32>>,
    reset_calls: Rc<Cell<u32>>,
    driver: GatedDriver,
}

fn gated_harness(present: bool, link: LinkObservation, lease_secs: u32, ipv6: bool) -> GatedHarness {
    let clock = FakeClock::new(0);
    let present = Rc::new(Cell::new(present));
    let link_cell = Rc::new(Cell::new(link));
    let state = Rc::new(RefCell::new(ServerState {
        table: table(lease_secs),
        server_ip: ip("10.0.2.2"),
        now_ms: 0,
        silent: false,
        force_nak: false,
        offer_overrides: VecDeque::new(),
        ack_overrides: VecDeque::new(),
        link,
        link_after_discover: None,
        requests: Vec::new(),
    }));
    let mut mock = MockNet::new();
    mock.proto("ipifc");
    mock.set("ndb", "");
    let net = Rc::new(RefCell::new(mock));
    let base = IfaceConfig {
        media: "ether".into(),
        dev: "/net/ether1".into(),
        ipv6,
        ..IfaceConfig::default()
    };
    let bind_calls = Rc::new(Cell::new(0u32));
    let reset_calls = Rc::new(Cell::new(0u32));
    let configurator = GatedConfigurator {
        net: NetConfigurator::new(SharedNet(net.clone()), base, "r9"),
        present: present.clone(),
        bind_calls: bind_calls.clone(),
        reset_calls: reset_calls.clone(),
    };
    let transport = TestTransportFactory { state: state.clone(), open_failures: Rc::new(Cell::new(0)) };
    let monitor = GatedLinkMonitor { present: present.clone(), link: link_cell.clone() };
    let machine = DhcpLifecycle::new(LifecycleConfig {
        iface: "ether1".into(),
        hostname: "r9".into(),
        retry_base_ms: 1000,
        retry_max_ms: 4000,
        xid_seed: 0x3333_4444,
    });
    let driver = LifecycleDriver::new(machine, clock.clone(), transport, configurator, monitor, MAC, "r9");
    GatedHarness { clock, present, link: link_cell, state, net, bind_calls, reset_calls, driver }
}

impl GatedHarness {
    fn log(&self) -> Vec<String> {
        self.net
            .borrow()
            .log
            .iter()
            .map(|(path, data)| format!("{path}: {}", String::from_utf8_lossy(data)))
            .collect()
    }
}

#[test]
fn interface_not_yet_published_waits_then_binds_and_configures() {
    let mut h = gated_harness(false, ready(1, 1), 100, true);
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(
            e,
            LifecycleEvent::InterfaceWaiting { attempt: 1, retry_in_ms: 200, .. }
        )),
        "{events:?}"
    );
    assert_eq!(h.driver.machine.state(), LifecycleState::WaitingInterface);
    let status = h.driver.machine.status(0);
    assert_eq!(status.state, LifecycleState::WaitingInterface);
    assert!(status.error.as_deref().unwrap_or("").contains("no such interface"), "{status:?}");
    assert_eq!(status.state.as_str(), "waiting_interface");
    assert_eq!(h.bind_calls.get(), 1);

    h.clock.set(100);
    let events = h.driver.poll();
    assert!(events.is_empty(), "bind retry must respect backoff: {events:?}");
    assert_eq!(h.bind_calls.get(), 1);
    assert_eq!(h.driver.machine.state(), LifecycleState::WaitingInterface);

    h.clock.set(200);
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(
            e,
            LifecycleEvent::InterfaceWaiting { attempt: 2, retry_in_ms: 400, .. }
        )),
        "{events:?}"
    );
    assert_eq!(h.bind_calls.get(), 2);

    h.clock.set(600);
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(
            e,
            LifecycleEvent::InterfaceWaiting { attempt: 3, retry_in_ms: 800, .. }
        )),
        "{events:?}"
    );
    h.clock.set(1_400);
    let events = h.driver.poll();
    assert!(
        events.iter().any(|e| matches!(
            e,
            LifecycleEvent::InterfaceWaiting { attempt: 4, retry_in_ms: 1000, .. }
        )),
        "bind backoff caps at 1s: {events:?}"
    );
    assert_eq!(h.bind_calls.get(), 4);
    assert_eq!(h.log().len(), 0, "failed binds do not touch /net");

    h.present.set(true);
    h.clock.set(2_400);
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::InterfaceBound { iface } if iface == "ether1")), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    let status = h.driver.machine.status(2_400);
    assert_eq!(status.state, LifecycleState::Bound);
    assert_eq!(status.ip, Some(ip("10.0.2.15")));
    assert!(status.error.is_none());
    assert_eq!(status.link_gen, 1);
    let log = h.log();
    assert_eq!(
        log[0..4],
        [
            "ipifc/1/ctl: bind ether /net/ether1",
            "ipifc/1/ctl: ra6 recvra 1",
            "ipifc/1/ctl: add :: ::",
            "ipifc/1/ctl: remove :: ::",
        ]
    );
    assert!(log.iter().any(|l| l.contains("add 10.0.2.15 255.255.255.0")), "{log:?}");
    assert_eq!(log.iter().filter(|l| l.contains("bind ether /net/ether1")).count(), 1);
    assert_eq!(h.bind_calls.get(), 5);
}

#[test]
fn device_disappearance_returns_to_waiting_interface_and_rebinds() {
    let mut h = gated_harness(true, ready(1, 1), 100, true);
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    assert!(h.driver.is_bound());
    assert!(h.log().iter().any(|l| l.contains("ipifc/1/ctl: ra6 recvra 1")));

    h.present.set(false);
    h.clock.set(1_000);
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::InterfaceWaiting { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::WaitingInterface);
    assert!(!h.driver.is_bound());
    let status = h.driver.machine.status(1_000);
    assert_eq!(status.state, LifecycleState::WaitingInterface);
    assert_eq!(status.ip, None);
    assert!(status.error.as_deref().unwrap_or("").contains("interface"), "{status:?}");
    let log = h.log();
    let remove_addr = log_index(&log, "ipifc/1/ctl: remove 10.0.2.15 255.255.255.0").unwrap();
    let remove_route = log_index(&log, "iproute: remove 0.0.0.0 0.0.0.0 10.0.2.2").unwrap();
    assert!(remove_addr < remove_route, "{log:?}");
    assert!(h.reset_calls.get() >= 1);
    assert_eq!(h.state.borrow().requests.len(), 2);

    h.present.set(true);
    h.link.set(ready(2, 1));
    h.state.borrow_mut().link = ready(2, 1);
    h.clock.set(1_200);
    {
        let mut st = h.state.borrow_mut();
        st.now_ms = 1_200;
        st.table.leases.clear();
        st.table.start = ip("10.0.2.20");
        st.table.end = ip("10.0.2.30");
    }
    let events = h.driver.poll();
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::InterfaceBound { iface } if iface == "ether1")), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, LifecycleEvent::Bound { .. })), "{events:?}");
    assert_eq!(h.driver.machine.state(), LifecycleState::Bound);
    assert_eq!(h.driver.machine.generation(), Generation::new(2, 1));
    let status = h.driver.machine.status(1_200);
    assert_eq!(status.ip, Some(ip("10.0.2.20")));
    assert!(status.error.is_none());
    let log = h.log();
    let rebind_at = log.iter().rposition(|l| l.contains("bind ether /net/ether1")).unwrap();
    let ra6_at = log.iter().rposition(|l| l.contains("ra6 recvra 1")).unwrap();
    let add_new = log_index(&log, "ipifc/1/ctl: add 10.0.2.20 255.255.255.0")
        .or_else(|| log.iter().rposition(|l| l.contains("add 10.0.2.20 255.255.255.0")))
        .unwrap();
    assert!(rebind_at < ra6_at && ra6_at < add_new, "{log:?}");
    assert!(remove_addr < rebind_at, "{log:?}");
    assert_eq!(log.iter().filter(|l| l.contains("bind ether /net/ether1")).count(), 2);
}

struct BindFailNet {
    inner: SharedNet,
    fail_bind: Rc<Cell<bool>>,
}

impl NetFs for BindFailNet {
    fn read(&mut self, path: &str) -> io::Result<Vec<u8>> {
        self.inner.read(path)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
        if self.fail_bind.get() && data.starts_with(b"bind ") {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no such interface ether1"));
        }
        self.inner.write(path, data)
    }

    fn list(&self, dir: &str) -> io::Result<Vec<String>> {
        self.inner.list(dir)
    }
}

#[test]
fn net_configurator_bind_failure_is_recoverable() {
    let mut mock = MockNet::new();
    mock.proto("ipifc");
    let shared = Rc::new(RefCell::new(mock));
    let fail_bind = Rc::new(Cell::new(true));
    let base = IfaceConfig {
        media: "ether".into(),
        dev: "/net/ether1".into(),
        ipv6: true,
        ..IfaceConfig::default()
    };
    let mut nc = NetConfigurator::new(
        BindFailNet { inner: SharedNet(shared.clone()), fail_bind: fail_bind.clone() },
        base,
        "r9",
    );
    let err = nc.bind().unwrap_err();
    assert!(err.contains("no such interface"), "{err}");
    assert!(!nc.is_bound());
    assert!(nc.conv().is_none());
    fail_bind.set(false);
    let conv = nc.bind().unwrap();
    assert!(conv.starts_with("ipifc/"));
    assert!(nc.is_bound());
    let log: Vec<String> = shared
        .borrow()
        .log
        .iter()
        .map(|(p, d)| format!("{p}: {}", String::from_utf8_lossy(d)))
        .collect();
    assert!(log.iter().any(|l| l.ends_with("ctl: bind ether /net/ether1")), "{log:?}");
    assert!(log.iter().any(|l| l.ends_with("ctl: ra6 recvra 1")), "{log:?}");
}

#[test]
fn net_configurator_binds_ipv6_and_handles_two_interfaces() {
    let mut mock = MockNet::new();
    mock.proto("ipifc");
    mock.set("ether0/addr", "02:00:00:00:00:01\n");
    mock.set("ether1/addr", "02:00:00:00:00:02\n");
    let cfg0 = IfaceConfig {
        media: "ether".into(),
        dev: "/net/ether0".into(),
        laddr: Some(ip("10.0.0.2")),
        mask: Some(ip("255.255.255.0")),
        ipv6: true,
        ..IfaceConfig::default()
    };
    let cfg1 = IfaceConfig {
        media: "ether".into(),
        dev: "/net/ether1".into(),
        ipv6: true,
        ..IfaceConfig::default()
    };
    assert_eq!(
        nettools::ip::config::read_mac(&mut mock, "/net/ether0/addr"),
        Some(Mac([2, 0, 0, 0, 0, 1]))
    );
    assert_eq!(
        nettools::ip::config::read_mac(&mut mock, "/net/ether1"),
        Some(Mac([2, 0, 0, 0, 0, 2]))
    );
    let conv0 = nettools::ip::config::apply(&mut mock, &cfg0).unwrap();
    let conv1 = nettools::ip::config::apply(&mut mock, &cfg1).unwrap();
    assert_ne!(conv0, conv1);
    assert_eq!(mock.read_str(&format!("{conv0}/ctl")).unwrap(), "ra6 recvra 1");
    assert_eq!(mock.read_str(&format!("{conv1}/ctl")).unwrap(), "ra6 recvra 1");
    let log: Vec<String> =
        mock.log.iter().map(|(p, d)| format!("{p}: {}", String::from_utf8_lossy(d))).collect();
    assert_eq!(
        log,
        vec![
            "ipifc/1/ctl: bind ether /net/ether0",
            "ipifc/1/ctl: add 10.0.0.2 255.255.255.0",
            "ipifc/1/ctl: ra6 recvra 1",
            "ndb: ip=10.0.0.2 sys=r9\n",
            "ipifc/2/ctl: bind ether /net/ether1",
            "ipifc/2/ctl: ra6 recvra 1",
        ]
    );
    let mut nc = NetConfigurator::new(SharedNet(Rc::new(RefCell::new(mock))), cfg1, "r9");
    assert_eq!(nc.bind().unwrap(), "ipifc/3");
    assert_eq!(nc.conv(), Some("ipifc/3"));
}
