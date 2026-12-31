#![allow(clippy::needless_range_loop)]

mod common;

use common::*;
use crypto::identity::RootPin;
use domstate::codec::{HardState, HARD_STATE_LEN};
use domstate::membership::{Endpoint, Membership, SignedBootstrapPermit, MEMBERSHIP_LEN};
use domstate::log::{validate_log_chain, EntryKind, LogEntry};
use domstate::machine::ReplyCache;
use domstate::raft::{ProposalOutcome, RaftError, RaftNode, Role};
use domstate::snapshot::{Snapshot, MAX_LIVE_STATE, MAX_STATE_PAYLOAD};
use domstate::storage::{AuthenticatedSnapshot, BootstrapMode, ConsensusStore};
use domstate::transport::{
    AppendEntries, AuthenticatedMessage, InstallSnapshot, RaftHeader, RaftMessage, RequestVote,
};
use domstate::{Id, ZERO_HASH};

fn can_error(result: domstate::Result<impl std::fmt::Debug>) -> String {
    match result {
        Ok(_) => panic!("expected rejection"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn membership_golden_vector_and_config_digest_match() {
    let f = fixture();
    let m = f.get("membership");
    let pin = fixture_pin(&f);
    let raw = decode_hex(m.get("record_hex").s());
    assert_eq!(raw.len(), MEMBERSHIP_LEN);
    let membership = Membership::decode(&raw).expect("golden membership decodes");
    assert_eq!(encode_hex(&membership.encode()), m.get("record_hex").s());
    assert_eq!(encode_hex(&membership.canonical_tbs()), m.get("canonical_tbs_hex").s());
    assert_eq!(encode_hex(&membership.config_digest), m.get("config_digest_hex").s());
    assert_eq!(encode_hex(&membership.signature), m.get("signature_hex").s());
    let config = membership.verify(&pin).expect("golden membership verifies");
    assert_eq!(config.config_digest, membership.config_digest);
    assert_eq!(config.quorum(), 2);
    assert_eq!(config.voters.len(), 3);
    assert!(config.contains(&id_from_hex(m.get("voter_node_ids_hex").arr()[0].s())));
    let permit = SignedBootstrapPermit::from_bytes(&raw, &pin).expect("golden permit verifies");
    assert_eq!(permit.config(), &config);
    assert_eq!(Membership::decode_verified(&raw, &pin).unwrap().1, config);
}

#[test]
fn membership_rejects_bad_signer_domain_cluster_sequence_duplicates_and_endpoints() {
    let f = fixture();
    let m = f.get("membership");
    let pin = fixture_pin(&f);
    let cases = m.get("tamper").arr();
    assert!(!cases.is_empty());
    for case in cases {
        let raw = decode_hex(case.get("record_hex").s());
        let got = Membership::decode(&raw)
            .and_then(|parsed| parsed.verify(&pin).map(|_| parsed));
        let text = can_error(got);
        let expected = case.get("expected_error").s();
        assert!(text.contains(expected), "case {}: expected '{expected}' in '{text}'", case.get("name").s());
    }

    let raw = decode_hex(m.get("record_hex").s());
    let good = Membership::decode(&raw).unwrap();
    let wrong_domain = RootPin { domain: crypto::identity::Domain([0xaa; 16]), ..pin };
    assert!(can_error(good.verify(&wrong_domain)).contains("domain"));
    let mut wrong_issuer = pin;
    wrong_issuer.key.issuer_id = crypto::identity::IssuerId::new([0xbb; 16]).unwrap();
    assert!(can_error(good.verify(&wrong_issuer)).contains("issuer"));
    let mut wrong_kid = pin;
    wrong_kid.key.kid = crypto::identity::KeyId::new(8).unwrap();
    assert!(can_error(good.verify(&wrong_kid)).contains("kid"));
    let mut wrong_key = pin;
    wrong_key.key.ed25519_pub = [0xcc; 32];
    assert!(can_error(good.verify(&wrong_key)).contains("signature"));

    // Sequence rollback / same-sequence replacement is refused by the static config helper.
    assert_eq!(good.membership_seq, 1);
    let mut higher = good.clone();
    higher.membership_seq = 2;
    assert!(higher.verify(&pin).is_err(), "changed seq without a new signature must fail");
}

#[test]
fn hard_state_log_snapshot_golden_and_tamper_rejection() {
    let f = fixture();
    let pin = fixture_pin(&f);
    let membership = fixture_membership(&f);
    let config = membership.verify(&pin).unwrap();

    let hard_json = f.get("raft").get("hard_state");
    let hard_raw = decode_hex(hard_json.get("record_hex").s());
    assert_eq!(hard_raw.len(), HARD_STATE_LEN);
    let hard = HardState::decode(&hard_raw).expect("golden hard state decodes");
    assert_eq!(encode_hex(&hard.encode()), hard_json.get("record_hex").s());
    assert_eq!(hard.current_term, 2);
    assert_eq!(hard.commit_index, 3);
    assert_eq!(hard.last_applied_index, 3);
    assert!(config.contains(&hard.local_node_id));
    assert_eq!(hard.config_digest, config.config_digest);
    for case in hard_json.get("tamper").arr() {
        let raw = decode_hex(case.get("record_hex").s());
        let text = can_error(HardState::decode(&raw));
        let expected = case.get("expected_error").s();
        assert!(text.contains(expected), "hard state {}: expected '{expected}' in '{text}'", case.get("name").s());
    }

    let entries_json = f.get("raft").get("log_entries").arr();
    let mut entries = Vec::new();
    for (i, entry_json) in entries_json.iter().enumerate() {
        let raw = decode_hex(entry_json.get("record_hex").s());
        let entry = LogEntry::decode(&raw).expect("golden log entry decodes");
        assert_eq!(entry.index, entry_json.get("index").i() as u64);
        assert_eq!(entry.term, entry_json.get("term").i() as u64);
        assert_eq!(entry.kind as u8, entry_json.get("kind").i() as u8);
        assert_eq!(encode_hex(&entry.encode()), entry_json.get("record_hex").s());
        for case in entry_json.get("tamper").arr() {
            let tampered = decode_hex(case.get("record_hex").s());
            let text = can_error(LogEntry::decode(&tampered));
            let expected = case.get("expected_error").s();
            assert!(text.contains(expected), "log[{i}] {}: expected '{expected}' in '{text}'", case.get("name").s());
        }
        entries.push(entry);
    }
    assert_eq!(entries.len(), 3);
    assert_eq!(encode_hex(&entries[0].entry_hash), "8e4834db7b2fc5109e41ad68ee996dc288b3eb802970cce3d2b675efef603516");
    assert_eq!(encode_hex(&entries[1].entry_hash), "7139fee46e8f036753afd074958b3699859076e54281a2ae819b4b4c72c9b74d");
    assert_eq!(encode_hex(&entries[2].entry_hash), "252aaa34a219766ba65721168747cc85edfa848c771d8ebae7f04e6cd166aab8");
    validate_log_chain(&entries, 1, &ZERO_HASH).expect("golden log chain valid");
    assert_eq!(entries[1].term, 2);
    assert_eq!(entries[1].kind, EntryKind::NoOp);
    assert_eq!(entries[2].kind, EntryKind::Command);

    let snap_json = f.get("raft").get("snapshot");
    let snap_raw = decode_hex(snap_json.get("record_hex").s());
    let snapshot = Snapshot::decode(&snap_raw).expect("golden snapshot decodes");
    assert_eq!(encode_hex(&snapshot.encode()), snap_json.get("record_hex").s());
    assert_eq!(encode_hex(&snapshot.digest), "aa17a0a1e49d84b151d7587ca73d3716414adfaa9701ea1cdafe7a66e81e6153");
    assert_eq!(snapshot.last_included_entry_hash, entries[0].entry_hash);
    snapshot.verify_against(&config).expect("snapshot matches config");
    for case in snap_json.get("tamper").arr() {
        let tampered = decode_hex(case.get("record_hex").s());
        let text = can_error(Snapshot::decode(&tampered));
        let expected = case.get("expected_error").s();
        assert!(text.contains(expected), "snapshot {}: expected '{expected}' in '{text}'", case.get("name").s());
    }
    assert_eq!(snapshot.state_payload, b"domstate-state-v1");
    assert_eq!(snapshot.live_state, b"reply:1");
    assert_eq!(snapshot.live_dedup_reply_count, 1);
    assert_eq!(snapshot.live_dedup_reply_bytes, 7);
    const { assert!(MAX_STATE_PAYLOAD == 16 * 1024 * 1024) };
    const { assert!(MAX_LIVE_STATE == 64 * 1024 * 1024) };
    const { assert!(domstate::log::MAX_LOG_PAYLOAD == 4 * 1024 * 1024) };
}

fn make_header_for(node: &FastNode, sender: Id, term: u64) -> RaftHeader {
    let config = node.store().config();
    RaftHeader {
        term,
        domain: config.domain,
        cluster_id: config.cluster_id,
        config_digest: config.config_digest,
        sender,
        sender_incarnation: 1,
    }
}

#[test]
fn dynamic_membership_and_wiped_voter_restart_are_rejected() {
    let f = fixture();
    let pin = fixture_pin(&f);
    let permit = fixture_permit(&f, &pin);
    let config = permit.config().clone();

    // A blank device has no initialized voter: ordinary open must refuse, not become term 0.
    let blank = WriteThroughDevice::new(2 * 1024 * 1024);
    let err = ConsensusStore::open_existing(blank, &pin).err().expect("blank store refused");
    assert!(err.to_string().contains("no initialized") || err.to_string().contains("wiped"));
    assert!(ConsensusStore::open_with_mode(
        WriteThroughDevice::new(2 * 1024 * 1024),
        &pin,
        BootstrapMode::OpenExisting,
        config.voters[0],
        1,
    )
    .is_err());

    let dev = WriteThroughDevice::new(2 * 1024 * 1024);
    let store = ConsensusStore::initialize(dev, &pin, &permit, config.voters[0], 1).unwrap();
    let missing = WriteThroughDevice::new(2 * 1024 * 1024);
    assert!(ConsensusStore::open_existing(missing, &pin).is_err());
    assert_eq!(store.config().config_digest, config.config_digest);

    let mut node = RaftNode::open(store, TestMachine::default(), 7, 0).unwrap();
    // A runtime membership record with a different signed config digest is not accepted.
    let seed = [0x44; 32];
    let test_pin = test_pin(&seed);
    let endpoints = [
        Endpoint { addr_family: 6, port: 7001, net_addr: [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1] },
        Endpoint { addr_family: 6, port: 7002, net_addr: [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,2] },
        Endpoint { addr_family: 6, port: 7003, net_addr: [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,3] },
    ];
    let replacement = sign_membership(&test_pin, &seed, 2, [0x51;16], config.voters, endpoints);
    let replacement_cfg = replacement.verify(&test_pin).unwrap();
    let sender = config.voters[1];
    let header = make_header_for(&node, sender, 1);
    let mut header = header;
    header.config_digest = replacement_cfg.config_digest;
    let vote = RequestVote { header, last_log_index: 0, last_log_term: 0 };
    let msg = AuthenticatedMessage {
        from: sender,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::RequestVote(vote),
    };
    let mut bus = TestBus::new();
    let err = node.handle_message(0, &msg, &mut bus).unwrap_err();
    assert!(matches!(err, RaftError::InvalidMessage));
    assert!(node.store().config().config_digest == config.config_digest);
}#[test]
fn raft_election_safety_single_leader_per_term() {
    let mut cluster = Cluster::new([1, 2, 3]);
    let leader = cluster.elect_leader().unwrap();
    assert_eq!(cluster.nodes[leader].role(), Role::Leader);
    let term = cluster.nodes[leader].current_term();
    let leaders = cluster.leaders_by_term();
    assert_eq!(leaders.get(&term).map(Vec::len), Some(1));
    assert!(cluster.nodes[leader].is_leader_ready());
    // A no-op of the current term is in the leader log before any service entry.
    let noop = cluster.nodes[leader]
        .store()
        .entries()
        .iter()
        .find(|e| e.term == term && e.kind == EntryKind::NoOp)
        .expect("current-term no-op");
    assert!(noop.index >= 1);
}

#[test]
fn raft_split_vote_recovers_without_double_leader() {
    let mut cluster = Cluster::new([11, 23, 37]);
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let mut held = Vec::new();
    let mut seen_term2 = false;
    for _ in 0..20_000 {
        let d0 = cluster.nodes[0].election_deadline_ns();
        let d1 = cluster.nodes[1].election_deadline_ns();
        cluster.now_ns = cluster.now_ns.max(d0.min(d1));
        for i in 0..2 {
            if cluster.nodes[i].election_deadline_ns() <= cluster.now_ns {
                cluster.nodes[i].tick(cluster.now_ns, &mut cluster.bus).unwrap();
            }
        }
        for q in cluster.bus.queues.values_mut() {
            while let Some(msg) = q.pop_front() {
                held.push(msg);
            }
        }
        let c0 = cluster.nodes[0].role() == Role::Candidate;
        let c1 = cluster.nodes[1].role() == Role::Candidate;
        let t0 = cluster.nodes[0].current_term();
        let t1 = cluster.nodes[1].current_term();
        if c0 && c1 && t0 == 2 && t1 == 2 {
            seen_term2 = true;
            break;
        }
        cluster.now_ns = cluster.now_ns.saturating_add(1_000_000);
    }
    assert!(seen_term2, "both candidates must reach term 2");
    assert!(cluster.nodes.iter().all(|n| n.role() != Role::Leader), "split term has no leader");
    assert!(!held.is_empty(), "split-vote requests were queued");
    // Heal the partitions and let the next election resolve to one leader.
    let leader = cluster.elect_leader().unwrap();
    assert_eq!(cluster.nodes[leader].role(), Role::Leader);
    let leaders = cluster.leaders_by_term();
    assert!(leaders.values().all(|v| v.len() <= 1));
    assert!(cluster.nodes[leader].is_leader_ready());
    let _ = ids;
}

#[test]
fn raft_log_matching_rejects_prev_hash_index_and_term_conflicts() {
    let f = fixture();
    let pin = fixture_pin(&f);
    let permit = fixture_permit(&f, &pin);
    let config = permit.config().clone();
    let mut cluster = Cluster::new([3, 5, 8]);
    let leader_idx = cluster.elect_leader().unwrap();
    let leader_id = cluster.nodes[leader_idx].local_id();
    let term = cluster.nodes[leader_idx].current_term();
    let mut bus = TestBus::new();
    let follower = (leader_idx + 1) % 3;
    let follower_id = cluster.nodes[follower].local_id();
    let header = RaftHeader {
        term,
        domain: config.domain,
        cluster_id: config.cluster_id,
        config_digest: config.config_digest,
        sender: leader_id,
        sender_incarnation: 1,
    };
    let before = cluster.nodes[follower].store().entries().len();

    // Wrong prev term at index 1.
    let bad_prev_term = AppendEntries {
        header: header.clone(),
        prev_log_index: 1,
        prev_log_term: 99,
        prev_log_hash: ZERO_HASH,
        entries: Vec::new(),
        leader_commit: 0,
    };
    let msg = AuthenticatedMessage {
        from: leader_id,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::AppendEntries(bad_prev_term),
    };
    cluster.nodes[follower].handle_message(cluster.now_ns, &msg, &mut bus).unwrap();
    assert_eq!(cluster.nodes[follower].store().entries().len(), before);
    let reply = bus.take_for(leader_id);
    assert_eq!(reply.len(), 1, "follower replies to rejected append");
    match &reply[0].message {
        RaftMessage::AppendEntriesReply(r) => assert!(!r.success),
        _ => panic!("expected AppendEntriesReply"),
    }

    // Bad prev index beyond the follower log.
    let bad_prev_index = AppendEntries {
        header: header.clone(),
        prev_log_index: 99,
        prev_log_term: term,
        prev_log_hash: ZERO_HASH,
        entries: Vec::new(),
        leader_commit: 0,
    };
    let msg = AuthenticatedMessage {
        from: leader_id,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::AppendEntries(bad_prev_index),
    };
    cluster.nodes[follower].handle_message(cluster.now_ns, &msg, &mut bus).unwrap();
    let reply = bus.take_for(leader_id);
    match &reply[0].message {
        RaftMessage::AppendEntriesReply(r) => assert!(!r.success),
        _ => panic!("expected reply"),
    }

    // Wrong prev hash at an existing matching index/term.
    let entry = cluster.nodes[follower].store().entries()[0].clone();
    let bad_prev_hash = AppendEntries {
        header,
        prev_log_index: entry.index,
        prev_log_term: entry.term,
        prev_log_hash: [0xee; 32],
        entries: Vec::new(),
        leader_commit: 0,
    };
    let msg = AuthenticatedMessage {
        from: leader_id,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::AppendEntries(bad_prev_hash),
    };
    cluster.nodes[follower].handle_message(cluster.now_ns, &msg, &mut bus).unwrap();
    let reply = bus.take_for(leader_id);
    match &reply[0].message {
        RaftMessage::AppendEntriesReply(r) => assert!(!r.success),
        _ => panic!("expected reply"),
    }
    let _ = follower_id;
}

#[test]
fn raft_leader_completeness_rejects_stale_candidate() {
    let f = fixture();
    let pin = fixture_pin(&f);
    let permit = fixture_permit(&f, &pin);
    let config = permit.config().clone();
    let mut cluster = Cluster::new([4, 9, 16]);
    let leader = cluster.elect_leader().unwrap();
    let term = cluster.nodes[leader].current_term();
    let stale = (leader + 1) % 3;
    let stale_id = cluster.nodes[stale].local_id();
    let up_to_date = (leader + 2) % 3;
    let last_log_index = cluster.nodes[leader].store().last_log_index();
    let last_log_term = cluster.nodes[leader].store().last_log_term();

    // A stale candidate asks for a vote in a higher term with an older log.
    let header = RaftHeader {
        term: term + 1,
        domain: config.domain,
        cluster_id: config.cluster_id,
        config_digest: config.config_digest,
        sender: stale_id,
        sender_incarnation: 1,
    };
    let vote = RequestVote {
        header,
        last_log_index: 0,
        last_log_term: 0,
    };
    let msg = AuthenticatedMessage {
        from: stale_id,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::RequestVote(vote),
    };
    let mut bus = TestBus::new();
    cluster.nodes[up_to_date].handle_message(cluster.now_ns, &msg, &mut bus).unwrap();
    let replies = bus.take_for(stale_id);
    assert_eq!(replies.len(), 1);
    match &replies[0].message {
        RaftMessage::RequestVoteReply(r) => assert!(!r.vote_granted, "stale candidate must be refused"),
        _ => panic!("expected RequestVoteReply"),
    }
    assert!(cluster.nodes[up_to_date].current_term() > term);
    assert_ne!(cluster.nodes[up_to_date].role(), Role::Leader);
    let _ = (last_log_index, last_log_term);
}

#[test]
fn raft_current_term_noop_required_before_service() {
    let mut cluster = Cluster::new([7, 13, 21]);
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let mut leader = None;
    'outer: for _ in 0..20_000 {
        cluster.tick_all().unwrap();
        for i in 0..3 {
            let msgs = cluster.bus.take_for(ids[i]);
            for msg in msgs {
                cluster.nodes[i].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
                if cluster.nodes[i].role() == Role::Leader {
                    leader = Some(i);
                    break 'outer;
                }
            }
        }
        if leader.is_some() {
            break;
        }
        cluster.advance(1_000_000);
    }
    let leader = leader.expect("leader elected");
    assert!(!cluster.nodes[leader].is_leader_ready(), "new leader must be pending no-op");
    let before_log = cluster.nodes[leader].store().entries().len();
    let outcome = cluster.nodes[leader].propose(cluster.now_ns, [0x11; 16], b"cmd".to_vec(), &mut cluster.bus);
    assert!(outcome.is_err(), "service before current-term no-op must be refused");
    assert_eq!(cluster.nodes[leader].store().entries().len(), before_log);
    assert_eq!(cluster.nodes[leader].machine().counter, 0);

    for _ in 0..20_000 {
        cluster.step().unwrap();
        if cluster.nodes[leader].is_leader_ready() {
            break;
        }
        cluster.advance(1_000_000);
    }
    assert!(cluster.nodes[leader].is_leader_ready());
    let term = cluster.nodes[leader].current_term();
    let log = cluster.nodes[leader].store().entries();
    let noop_pos = log.iter().position(|e| e.term == term && e.kind == EntryKind::NoOp).expect("no-op");
    let outcome = cluster.nodes[leader].propose(cluster.now_ns, [0x12; 16], b"cmd".to_vec(), &mut cluster.bus).unwrap();
    assert!(matches!(outcome, ProposalOutcome::Pending { .. }));
    for _ in 0..20_000 {
        cluster.step().unwrap();
        if cluster.nodes[leader].reply(&[0x12; 16]).is_some() {
            break;
        }
        cluster.advance(1_000_000);
    }
    let log = cluster.nodes[leader].store().entries();
    let cmd_pos = log.iter().position(|e| e.service_request_id == [0x12; 16]).expect("command");
    assert!(noop_pos < cmd_pos);
    assert_eq!(cluster.nodes[leader].machine().counter, 1);
}

#[test]
fn raft_commit_requires_quorum_and_local_apply() {
    let mut cluster = Cluster::new([2, 6, 10]);
    let leader = cluster.elect_leader().unwrap();
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let leader_id = ids[leader];
    let peers: Vec<usize> = (0..3).filter(|&i| i != leader).collect();
    let first = peers[0];
    let second = peers[1];
    let commit_before = cluster.nodes[leader].hard_state().commit_index;
    let counter_before = cluster.nodes[leader].machine().counter;
    let request_id = [0x22; 16];
    let outcome = cluster.nodes[leader]
        .propose(cluster.now_ns, request_id, b"quorum".to_vec(), &mut cluster.bus)
        .unwrap();
    assert!(matches!(outcome, ProposalOutcome::Pending { .. }));
    assert_eq!(cluster.nodes[leader].hard_state().commit_index, commit_before);
    assert_eq!(cluster.nodes[leader].machine().counter, counter_before);

    // Drop the second follower's messages and deliver only to the first follower,
    // then withhold its reply: two of three reached is not yet an applied success.
    cluster.bus.take_for(ids[second]);
    let msgs = cluster.bus.take_for(ids[first]);
    assert!(!msgs.is_empty());
    for msg in msgs {
        cluster.nodes[first].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
    }
    assert_eq!(cluster.nodes[leader].hard_state().commit_index, commit_before);
    assert_eq!(cluster.nodes[leader].machine().counter, counter_before);

    // Deliver the follower's acknowledgement: quorum 2 commits and applies locally.
    let replies = cluster.bus.take_for(leader_id);
    assert!(!replies.is_empty());
    for msg in replies {
        cluster.nodes[leader].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
    }
    assert!(cluster.nodes[leader].hard_state().commit_index > commit_before);
    assert_eq!(cluster.nodes[leader].machine().counter, counter_before + 1);
    assert!(cluster.nodes[leader].reply(&request_id).is_some());
}

#[test]
fn raft_no_quorum_refuses_write_and_stale_leader_fences() {
    let mut cluster = Cluster::new([5, 12, 19]);
    let leader = cluster.elect_leader().unwrap();
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let leader_id = ids[leader];
    let term = cluster.nodes[leader].current_term();
    let log_len = cluster.nodes[leader].store().entries().len();
    assert_eq!(cluster.nodes[leader].authoritative_read(cluster.now_ns, |m| m.counter).unwrap(), 0);
    // Isolate the leader: drop every queued message and advance past the quorum lease.
    for q in cluster.bus.queues.values_mut() {
        q.clear();
    }
    cluster.advance(1_000_000_000);
    let outcome = cluster.nodes[leader].propose(cluster.now_ns, [0x33; 16], b"noquorum".to_vec(), &mut cluster.bus);
    assert!(matches!(outcome, Err(RaftError::NoQuorum)), "isolated leader refuses writes: {outcome:?}");
    assert_eq!(cluster.nodes[leader].store().entries().len(), log_len);
    assert!(matches!(
        cluster.nodes[leader].authoritative_read(cluster.now_ns, |m| m.counter),
        Err(RaftError::NoQuorum)
    ));

    // A higher-term authenticated message fences the stale leader.
    let peer = (leader + 1) % 3;
    let peer_id = ids[peer];
    let f = fixture();
    let cfg = cluster.config.clone();
    let _ = f;
    let header = RaftHeader {
        term: term + 1,
        domain: cfg.domain,
        cluster_id: cfg.cluster_id,
        config_digest: cfg.config_digest,
        sender: peer_id,
        sender_incarnation: 1,
    };
    let msg = AuthenticatedMessage {
        from: peer_id,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::AppendEntries(AppendEntries {
            header,
            prev_log_index: 0,
            prev_log_term: 0,
            prev_log_hash: ZERO_HASH,
            entries: Vec::new(),
            leader_commit: 0,
        }),
    };
    cluster.nodes[leader].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
    assert_eq!(cluster.nodes[leader].role(), Role::Follower);
    assert_eq!(cluster.nodes[leader].current_term(), term + 1);
    let stale = cluster.nodes[leader].propose(cluster.now_ns, [0x34; 16], b"stale".to_vec(), &mut cluster.bus);
    assert!(matches!(stale, Err(RaftError::NotLeader { .. })), "stale leader refused: {stale:?}");
    assert!(matches!(
        cluster.nodes[leader].authoritative_read(cluster.now_ns, |m| m.counter),
        Err(RaftError::NotLeader { .. })
    ));
    let _ = leader_id;
}

#[test]
fn raft_follower_catchup_by_log_then_snapshot() {
    let mut cluster = Cluster::new([1, 4, 7]);
    let leader = cluster.elect_leader().unwrap();
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let lagging = (0..3).find(|&i| i != leader).unwrap();
    let other = (0..3).find(|&i| i != leader && i != lagging).unwrap();
    let lagging_id = ids[lagging];
    let other_id = ids[other];

    // Isolate the lagging follower while the leader + other commit a command.
    let drop_lagging = |bus: &mut TestBus| {
        for q in bus.queues.values_mut() {
            let mut kept = std::collections::VecDeque::new();
            while let Some(msg) = q.pop_front() {
                if msg.message.header().sender != lagging_id {
                    kept.push_back(msg);
                }
            }
            *q = kept;
        }
        bus.queues.remove(&lagging_id);
    };
    let req1 = [0x41; 16];
    cluster.nodes[leader].propose(cluster.now_ns, req1, b"one".to_vec(), &mut cluster.bus).unwrap();
    drop_lagging(&mut cluster.bus);
    // deliver round trips avoiding lagging
    for _ in 0..1000 {
        cluster.tick_all().unwrap();
        drop_lagging(&mut cluster.bus);
        for i in 0..3 {
            if i == lagging { continue; }
            let msgs = cluster.bus.take_for(ids[i]);
            for msg in msgs {
                cluster.nodes[i].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
            }
        }
        drop_lagging(&mut cluster.bus);
        if cluster.nodes[leader].reply(&req1).is_some() { break; }
        cluster.advance(1_000_000);
    }
    assert!(cluster.nodes[leader].reply(&req1).is_some(), "command committed with 2 nodes");
    assert!(cluster.nodes[lagging].reply(&req1).is_none());
    let _ = other;

    // Heal the lagging follower and let log catch-up deliver the missing command.
    for _ in 0..5000 {
        cluster.step().unwrap();
        if cluster.nodes[lagging].reply(&req1).is_some() { break; }
        cluster.advance(1_000_000);
    }
    assert!(cluster.nodes[lagging].reply(&req1).is_some(), "log catch-up");

    // Isolate again, commit a few more commands, force a snapshot on the leader,
    // then heal: the follower is behind the snapshot and must catch up by snapshot.
    let drop_lagging2 = |bus: &mut TestBus| {
        for q in bus.queues.values_mut() {
            let mut kept = std::collections::VecDeque::new();
            while let Some(msg) = q.pop_front() {
                if msg.message.header().sender != lagging_id {
                    kept.push_back(msg);
                }
            }
            *q = kept;
        }
        bus.queues.remove(&lagging_id);
    };
    for n in 0..3u8 {
        let req = [0x50 + n; 16];
        cluster.nodes[leader].propose(cluster.now_ns, req, b"more".to_vec(), &mut cluster.bus).unwrap();
        for _ in 0..2000 {
            cluster.tick_all().unwrap();
            drop_lagging2(&mut cluster.bus);
            for i in 0..3 {
                if i == lagging { continue; }
                let msgs = cluster.bus.take_for(ids[i]);
                for msg in msgs {
                    cluster.nodes[i].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
                }
            }
            drop_lagging2(&mut cluster.bus);
            if cluster.nodes[leader].reply(&req).is_some() { break; }
            cluster.advance(1_000_000);
        }
        assert!(cluster.nodes[leader].reply(&req).is_some());
    }
    cluster.nodes[leader].compact_now(cluster.now_ns).unwrap();
    let snap_idx = cluster.nodes[leader].snapshot().expect("leader snapshot").last_included_index;
    assert!(snap_idx >= 2);
    // Heal and drive until the lagging follower has a snapshot at or beyond the leader's.
    for _ in 0..10_000 {
        cluster.step().unwrap();
        if let Some(snap) = cluster.nodes[lagging].snapshot()
            && snap.last_included_index >= snap_idx
            && cluster.nodes[lagging].reply(&req1).is_some()
        {
            break;
        }
        cluster.advance(1_000_000);
    }
    let lag_snap = cluster.nodes[lagging].snapshot().expect("lagging follower installed snapshot");
    assert!(lag_snap.last_included_index >= snap_idx);
    assert!(cluster.nodes[lagging].reply(&req1).is_some(), "snapshot retains live replies");
    // After snapshot, further log replication continues.
    assert_eq!(cluster.nodes[lagging].machine().counter, cluster.nodes[leader].machine().counter);
    assert_eq!(cluster.nodes[lagging].store().config().endpoints, cluster.config.endpoints);
    let req_after = [0x60; 16];
    cluster.commit_command(leader, req_after, b"after".to_vec()).unwrap();
    assert_eq!(cluster.nodes[lagging].machine().counter, cluster.nodes[leader].machine().counter);
    let _ = other_id;
}

#[test]
fn raft_snapshot_transfer_requires_authenticated_peer_and_config_digest() {
    let mut cluster = Cluster::new([8, 14, 22]);
    let leader = cluster.elect_leader().unwrap();
    let follower = (leader + 1) % 3;
    let other = (leader + 2) % 3;
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let leader_id = ids[leader];
    let follower_id = ids[follower];
    let drop_follower = |bus: &mut TestBus| {
        for q in bus.queues.values_mut() {
            let mut kept = std::collections::VecDeque::new();
            while let Some(msg) = q.pop_front() {
                if msg.message.header().sender != follower_id {
                    kept.push_back(msg);
                }
            }
            *q = kept;
        }
        bus.queues.remove(&follower_id);
    };
    let req = [0x71; 16];
    cluster.nodes[leader].propose(cluster.now_ns, req, b"snap".to_vec(), &mut cluster.bus).unwrap();
    for _ in 0..2000 {
        cluster.tick_all().unwrap();
        drop_follower(&mut cluster.bus);
        for i in 0..3 {
            if i == follower { continue; }
            let msgs = cluster.bus.take_for(ids[i]);
            for msg in msgs {
                cluster.nodes[i].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
            }
        }
        drop_follower(&mut cluster.bus);
        if cluster.nodes[leader].reply(&req).is_some() { break; }
        cluster.advance(1_000_000);
    }
    assert!(cluster.nodes[leader].reply(&req).is_some());
    let _ = other;
    cluster.nodes[leader].compact_now(cluster.now_ns).unwrap();
    let snapshot = cluster.nodes[leader].snapshot().expect("snapshot").clone();
    let term = cluster.nodes[leader].current_term();
    let cfg = cluster.config.clone();
    let header = RaftHeader {
        term,
        domain: cfg.domain,
        cluster_id: cfg.cluster_id,
        config_digest: cfg.config_digest,
        sender: leader_id,
        sender_incarnation: 1,
    };
    let snapshot_msg = |header: RaftHeader, authenticated: bool| AuthenticatedMessage {
        from: leader_id,
        from_incarnation: 1,
        authenticated,
        message: RaftMessage::InstallSnapshot(InstallSnapshot { header, snapshot: snapshot.clone() }),
    };
    let mut bus = TestBus::new();
    let before = cluster.nodes[follower].snapshot().cloned();
    let unauth = snapshot_msg(header.clone(), false);
    assert!(cluster.nodes[follower].handle_message(cluster.now_ns, &unauth, &mut bus).is_err());
    assert_eq!(cluster.nodes[follower].snapshot().cloned(), before);
    let mut bad_digest_header = header.clone();
    bad_digest_header.config_digest = [0x99; 32];
    let bad = snapshot_msg(bad_digest_header, true);
    assert!(cluster.nodes[follower].handle_message(cluster.now_ns, &bad, &mut bus).is_err());
    assert_eq!(cluster.nodes[follower].snapshot().cloned(), before);
    let good = snapshot_msg(header, true);
    cluster.nodes[follower].handle_message(cluster.now_ns, &good, &mut bus).unwrap();
    assert!(cluster.nodes[follower].snapshot().is_some());
}

#[test]
fn raft_offline_replacement_requires_signed_new_static_config_and_snapshot() {
    let seed = [0x55; 32];
    let pin = test_pin(&seed);
    let voters = [[0x10; 16], [0x20; 16], [0x30; 16]];
    let mut voters = voters;
    voters.sort();
    let ep1 = [
        Endpoint { addr_family: 6, port: 9001, net_addr: [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1] },
        Endpoint { addr_family: 6, port: 9002, net_addr: [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,2] },
        Endpoint { addr_family: 6, port: 9003, net_addr: [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,3] },
    ];
    let mut ep2 = ep1;
    ep2[0].port = 9101;
    let old_signed = sign_membership(&pin, &seed, 1, [0x71; 16], voters, ep1);
    let old_permit = SignedBootstrapPermit::from_membership(old_signed.clone(), &pin).unwrap();
    let old_cfg = old_permit.config().clone();
    let dev = WriteThroughDevice::new(2 * 1024 * 1024);
    let old_store = ConsensusStore::initialize(dev, &pin, &old_permit, voters[0], 1).unwrap();
    let mut node = RaftNode::open(old_store, TestMachine::default(), 17, 0).unwrap();

    let new_signed = sign_membership(&pin, &seed, 2, [0x71; 16], voters, ep2);
    let new_permit = SignedBootstrapPermit::from_membership(new_signed.clone(), &pin).unwrap();
    let new_cfg = new_permit.config().clone();
    assert!(new_cfg.membership_seq > old_cfg.membership_seq);
    // A higher-seq signed record is not accepted at runtime.
    let sender = voters[1];
    let header = {
        let c = node.store().config();
        RaftHeader {
            term: node.current_term(),
            domain: c.domain,
            cluster_id: c.cluster_id,
            config_digest: new_cfg.config_digest,
            sender,
            sender_incarnation: 1,
        }
    };
    let runtime_msg = AuthenticatedMessage {
        from: sender,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::RequestVote(RequestVote {
            header,
            last_log_index: 0,
            last_log_term: 0,
        }),
    };
    let mut bus = TestBus::new();
    assert!(matches!(
        node.handle_message(0, &runtime_msg, &mut bus),
        Err(RaftError::InvalidMessage)
    ));
    assert_eq!(node.store().config().config_digest, old_cfg.config_digest);
    let device_bytes = node.store().dev().bytes();

    let entry1 = LogEntry::noop(1, 1, ZERO_HASH);
    let state = vec![0u8; 16]; // TestMachine snapshot (counter=0, commands=0)
    let live = ReplyCache::new().encode();
    let snapshot = Snapshot::new(
        1,
        1,
        entry1.entry_hash,
        new_cfg.domain,
        new_cfg.cluster_id,
        new_cfg.config_digest,
        state,
        live,
        0,
        0,
    )
    .unwrap();
    assert!(snapshot.verify_against(&old_cfg).is_err());
    let auth = AuthenticatedSnapshot {
        previous: old_cfg.clone(),
        replacement: new_permit.clone(),
        snapshot: snapshot.clone(),
        entries: Vec::new(),
    };
    // Same-sequence replacement is refused.
    let same_signed = sign_membership(&pin, &seed, 1, [0x71; 16], voters, ep2);
    let same_permit = SignedBootstrapPermit::from_membership(same_signed, &pin).unwrap();
    let bad_auth = AuthenticatedSnapshot {
        previous: old_cfg.clone(),
        replacement: same_permit,
        snapshot: snapshot.clone(),
        entries: Vec::new(),
    };
    let dev2 = WriteThroughDevice::from_bytes(device_bytes.clone());
    let err = ConsensusStore::offline_replace(dev2, &pin, &bad_auth, voters[0], 2)
        .err()
        .expect("same-seq replacement refused");
    assert!(err.to_string().contains("higher"));

    // Higher-sequence signed config plus an authenticated snapshot is accepted.
    let dev3 = WriteThroughDevice::from_bytes(device_bytes);
    let replaced = ConsensusStore::offline_replace(dev3, &pin, &auth, voters[0], 2).unwrap();
    assert_eq!(replaced.config().membership_seq, 2);
    assert_eq!(replaced.config().config_digest, new_cfg.config_digest);
    assert_eq!(replaced.config().endpoints, ep2);
    assert_eq!(replaced.snapshot().unwrap().digest, snapshot.digest);
    let recovered = ConsensusStore::open_existing(
        WriteThroughDevice::from_bytes(replaced.dev().bytes()),
        &pin,
    )
    .unwrap();
    assert_eq!(recovered.config().config_digest, new_cfg.config_digest);
    assert_eq!(recovered.config().membership_seq, 2);
    let restarted = RaftNode::open(recovered, TestMachine::default(), 19, 0).unwrap();
    assert_eq!(restarted.hard_state().snapshot_index, 1);
    assert_eq!(restarted.hard_state().last_applied_index, 1);
    assert_eq!(restarted.machine().counter, 0);

    // A wiped voter with no snapshot/state still refuses ordinary open.
    let wiped = WriteThroughDevice::new(2 * 1024 * 1024);
    assert!(ConsensusStore::open_existing(wiped, &pin).is_err());
    let _ = (old_signed, new_signed, old_permit);
}
