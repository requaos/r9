#![allow(clippy::needless_range_loop)]

mod common;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use common::*;
use crypto::identity::RootPin;
use domstate::log::EntryKind;
use domstate::membership::StaticConfig;
use domstate::raft::{ProposalOutcome, RaftError, RaftNode, Role};
use domstate::storage::ConsensusStore;
use domstate::transport::{AuthenticatedMessage, RaftMessage, Transport};
use domstate::Id;

type Node = RaftNode<WriteThroughDevice, TestMachine>;

struct LocalBus {
    out: Vec<(Id, Id, RaftMessage)>,
}

impl LocalBus {
    fn new() -> Self {
        Self { out: Vec::new() }
    }
}

impl Transport for LocalBus {
    fn send(&mut self, _from: Id, to: Id, message: RaftMessage) {
        let header = message.header();
        self.out.push((header.sender, to, message));
    }
    fn recv(&mut self, _to: Id) -> Vec<AuthenticatedMessage> {
        Vec::new()
    }
}

fn next_rand(state: &mut u64) -> u64 {
    let mut x = *state;
    if x == 0 {
        x = 0x9e37_79b9_7f4a_7c15;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

struct Harness {
    nodes: Vec<Option<Node>>,
    crashed_devices: [Option<Vec<u8>>; 3],
    seeds: [u64; 3],
    pin: RootPin,
    config: StaticConfig,
    bus: LocalBus,
    now_ns: u64,
    down_until: [u64; 3],
    delayed: VecDeque<(u64, usize, AuthenticatedMessage)>,
    blocked: [[bool; 3]; 3],
    committed_hashes: BTreeMap<u64, [u8; 32]>,
}

impl Harness {
    fn new(seed: u64) -> Self {
        let f = fixture();
        let pin = fixture_pin(&f);
        let permit = fixture_permit(&f, &pin);
        let config = permit.config().clone();
        let seeds = [
            seed.wrapping_mul(3).wrapping_add(1),
            seed.wrapping_mul(5).wrapping_add(7),
            seed.wrapping_mul(7).wrapping_add(13),
        ];
        let mut nodes = Vec::new();
        for i in 0..3 {
            let dev = WriteThroughDevice::new(2 * 1024 * 1024);
            let store = ConsensusStore::initialize(dev, &pin, &permit, config.voters[i], 1).unwrap();
            let node = RaftNode::open(store, TestMachine::default(), seeds[i], 0).unwrap();
            nodes.push(Some(node));
        }
        Self {
            nodes,
            crashed_devices: [None, None, None],
            seeds,
            pin,
            config,
            bus: LocalBus::new(),
            now_ns: 0,
            down_until: [0; 3],
            delayed: VecDeque::new(),
            blocked: [[false; 3]; 3],
            committed_hashes: BTreeMap::new(),
        }
    }

    fn alive(&self, i: usize) -> bool {
        self.nodes[i].is_some()
    }

    fn crash(&mut self, i: usize, until_ns: u64) {
        if let Some(node) = self.nodes[i].take() {
            let bytes = node.store().dev().bytes();
            self.crashed_devices[i] = Some(bytes);
            self.down_until[i] = until_ns;
        }
    }

    fn restart(&mut self, i: usize) -> Result<(), String> {
        let Some(bytes) = self.crashed_devices[i].take() else {
            return Err(format!("node {i} has no crashed device image"));
        };
        let dev = WriteThroughDevice::from_bytes(bytes);
        let store = ConsensusStore::open_existing(dev, &self.pin).map_err(|e| e.to_string())?;
        let node = RaftNode::open(store, TestMachine::default(), self.seeds[i], self.now_ns)
            .map_err(|e| e.to_string())?;
        self.nodes[i] = Some(node);
        self.down_until[i] = 0;
        Ok(())
    }

    fn heal(&mut self) -> Result<(), String> {
        self.blocked = [[false; 3]; 3];
        for i in 0..3 {
            if !self.alive(i) {
                self.restart(i)?;
            }
        }
        Ok(())
    }

    fn drain_messages(&mut self, fault: bool, rng: &mut u64) -> Result<(), String> {
        let mut rounds = 0usize;
        loop {
            rounds += 1;
            if rounds > 50_000 {
                return Err("message drain did not settle".into());
            }
            let mut batch: Vec<(usize, usize, RaftMessage)> = Vec::new();
            let now = self.now_ns;
            let mut keep_delayed = VecDeque::new();
            while let Some((due, to_idx, env)) = self.delayed.pop_front() {
                if due <= now {
                    let from_idx = self
                        .config
                        .voters
                        .iter()
                        .position(|v| *v == env.from)
                        .ok_or("delayed sender not a voter")?;
                    batch.push((from_idx, to_idx, env.message));
                } else {
                    keep_delayed.push_back((due, to_idx, env));
                }
            }
            self.delayed = keep_delayed;
            let drained: Vec<(Id, Id, RaftMessage)> = self.bus.out.drain(..).collect();
            for (from, to, msg) in drained {
                let Some(to_idx) = self.config.voters.iter().position(|v| *v == to) else {
                    continue;
                };
                let Some(from_idx) = self.config.voters.iter().position(|v| *v == from) else {
                    continue;
                };
                if !self.alive(from_idx) || !self.alive(to_idx) {
                    continue;
                }
                if self.blocked[from_idx][to_idx] || self.blocked[to_idx][from_idx] {
                    continue;
                }
                if fault {
                    let r = next_rand(rng) % 100;
                    if r < 8 {
                        continue;
                    }
                    if r < 22 {
                        let due = now + 1_000_000 + next_rand(rng) % 25_000_000;
                        let header = msg.header();
                        let env = AuthenticatedMessage {
                            from: header.sender,
                            from_incarnation: header.sender_incarnation,
                            authenticated: true,
                            message: msg,
                        };
                        self.delayed.push_back((due, to_idx, env.clone()));
                        if r < 15 {
                            self.delayed.push_back((due + 500_000, to_idx, env));
                        }
                        continue;
                    }
                    if r < 28 {
                        batch.push((from_idx, to_idx, msg.clone()));
                        batch.push((from_idx, to_idx, msg));
                        continue;
                    }
                }
                batch.push((from_idx, to_idx, msg));
            }
            if batch.is_empty() {
                break;
            }
            for i in (1..batch.len()).rev() {
                let j = (next_rand(rng) as usize) % (i + 1);
                batch.swap(i, j);
            }
            for (_from, to_idx, message) in batch {
                let Some(node) = self.nodes[to_idx].as_mut() else {
                    continue;
                };
                let header = message.header();
                let env = AuthenticatedMessage {
                    from: header.sender,
                    from_incarnation: header.sender_incarnation,
                    authenticated: true,
                    message,
                };
                node.handle_message(self.now_ns, &env, &mut self.bus)
                    .map_err(|e| format!("handle_message: {e:?}"))?;
            }
        }
        Ok(())
    }

    fn submit(&mut self, node_idx: usize, request_id: Id) -> Result<(), String> {
        let Some(node) = self.nodes[node_idx].as_mut() else {
            return Ok(());
        };
        let payload = vec![request_id[0], request_id[1]];
        match node.propose(self.now_ns, request_id, payload, &mut self.bus) {
            Ok(_)
            | Err(RaftError::NotLeader { .. })
            | Err(RaftError::NoQuorum)
            | Err(RaftError::JournalFull) => Ok(()),
            Err(e) => Err(format!("proposal error: {e:?}")),
        }
    }

    fn check_invariants(&mut self) -> Result<(), String> {
        let mut leaders: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for i in 0..3 {
            let Some(node) = self.nodes[i].as_ref() else { continue };
            if node.role() == Role::Leader {
                leaders.entry(node.current_term()).or_default().push(i);
            }
        }
        for (term, nodes) in &leaders {
            if nodes.len() > 1 {
                return Err(format!("two leaders in term {term}: {nodes:?}"));
            }
        }
        for i in 0..3 {
            let Some(node) = self.nodes[i].as_ref() else { continue };
            let hard = node.hard_state();
            if hard.last_applied_index > hard.commit_index {
                return Err(format!("node {i}: applied > commit"));
            }
            if node.snapshot().is_some() {
                return Err(format!("node {i}: unexpected snapshot during seed loop"));
            }
            let entries = node.store().entries();
            let mut noop_terms = BTreeSet::new();
            let mut committed_commands = 0u64;
            for entry in entries.iter().filter(|e| e.index <= hard.commit_index) {
                match self.committed_hashes.get(&entry.index) {
                    Some(hash) if *hash != entry.entry_hash => {
                        return Err(format!("node {i}: divergent committed hash at {}", entry.index));
                    }
                    None => {
                        self.committed_hashes.insert(entry.index, entry.entry_hash);
                    }
                    _ => {}
                }
                match entry.kind {
                    EntryKind::NoOp => {
                        noop_terms.insert(entry.term);
                    }
                    EntryKind::Command => {
                        if !noop_terms.contains(&entry.term) {
                            return Err(format!(
                                "node {i}: command term {} before current-term no-op",
                                entry.term
                            ));
                        }
                        committed_commands += 1;
                    }
                }
            }
            let machine = node.machine();
            if machine.commands_applied != committed_commands {
                return Err(format!(
                    "node {i}: machine applied {} vs committed commands {committed_commands}",
                    machine.commands_applied
                ));
            }
            if machine.apply_log.len() as u64 != hard.last_applied_index {
                return Err(format!(
                    "node {i}: apply_log len {} vs applied {}",
                    machine.apply_log.len(),
                    hard.last_applied_index
                ));
            }
            if machine.apply_log.windows(2).any(|w| w[0] >= w[1]) {
                return Err(format!("node {i}: apply order not strictly increasing"));
            }
            if machine.effects.values().any(|&count| count > 1) {
                return Err(format!("node {i}: duplicate request effect"));
            }
            if node.role() == Role::Leader && node.is_leader_ready() {
                let term = node.current_term();
                let has_noop = entries.iter().any(|e| {
                    e.index <= hard.commit_index && e.term == term && e.kind == EntryKind::NoOp
                });
                if !has_noop {
                    return Err(format!("node {i}: ready leader lacks committed current-term no-op"));
                }
            }
        }
        Ok(())
    }
}

fn set_partition(blocked: &mut [[bool; 3]; 3], choice: u64) {
    *blocked = [[false; 3]; 3];
    match choice % 6 {
        0 => {}
        1 => {
            for j in 0..3 {
                if j != 0 {
                    blocked[0][j] = true;
                    blocked[j][0] = true;
                }
            }
        }
        2 => {
            for j in 0..3 {
                if j != 1 {
                    blocked[1][j] = true;
                    blocked[j][1] = true;
                }
            }
        }
        3 => {
            for j in 0..3 {
                if j != 2 {
                    blocked[2][j] = true;
                    blocked[j][2] = true;
                }
            }
        }
        4 => {
            for i in 0..=1 {
                for j in 2..3 {
                    blocked[i][j] = true;
                    blocked[j][i] = true;
                }
            }
        }
        _ => {
            for i in 0..3 {
                for j in (i + 1)..3 {
                    blocked[i][j] = true;
                    blocked[j][i] = true;
                }
            }
        }
    }
}

fn run_seed(seed: u64) -> Result<(), String> {
    let mut h = Harness::new(seed);
    let mut rng = seed
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(0x517c_c1b7_2722_0a95)
        | 1;
    let fault_start = 100u64;
    let fault_end = 800u64;
    let submit_stop = 1_500u64;
    let total_steps = 2_000u64;
    let mut submitted = 0usize;
    for step in 0..total_steps {
        if step > 0 {
            h.now_ns += 4_000_000 + next_rand(&mut rng) % 3_000_000;
        }
        let in_fault = step >= fault_start && step < fault_end;
        if step == fault_end {
            h.heal()?;
        }
        if in_fault {
            if (step - fault_start).is_multiple_of(60) {
                let choice = next_rand(&mut rng);
                set_partition(&mut h.blocked, choice);
            }
            for i in 0..3 {
                if !h.alive(i) && h.now_ns >= h.down_until[i] {
                    h.restart(i)?;
                }
            }
            if step > fault_start + 20 && step % 97 == 0 {
                let alive: Vec<usize> = (0..3).filter(|&i| h.alive(i)).collect();
                if alive.len() >= 2 {
                    let victim = alive[(next_rand(&mut rng) as usize) % alive.len()];
                    let down = h.now_ns + 100_000_000 + next_rand(&mut rng) % 250_000_000;
                    h.crash(victim, down);
                }
            }
        }
        for i in 0..3 {
            if let Some(node) = h.nodes[i].as_mut() {
                node.tick(h.now_ns, &mut h.bus)
                    .map_err(|e| format!("seed {seed} step {step}: tick: {e:?}"))?;
            }
        }
        h.drain_messages(in_fault, &mut rng)
            .map_err(|e| format!("seed {seed} step {step}: {e}"))?;
        if step >= 5 && step < submit_stop && step % 24 == 0 {
            let alive: Vec<usize> = (0..3).filter(|&i| h.alive(i)).collect();
            if !alive.is_empty() {
                let victim = alive[(next_rand(&mut rng) as usize) % alive.len()];
                let mut id = [0u8; 16];
                id[0..8].copy_from_slice(&seed.to_le_bytes());
                id[8..16].copy_from_slice(&step.to_le_bytes());
                id[0] |= 1;
                h.submit(victim, id)?;
                submitted += 1;
            }
        }
        h.check_invariants()
            .map_err(|e| format!("seed {seed} step {step}: {e}"))?;
    }
    h.heal()?;
    h.blocked = [[false; 3]; 3];
    h.drain_messages(false, &mut rng)?;
    if submitted == 0 {
        return Err(format!("seed {seed}: no commands submitted"));
    }
    let mut commit = None;
    let mut entries = None;
    let mut counters = None;
    let mut effects = None;
    let mut ready_leaders = 0usize;
    for i in 0..3 {
        let node = h.nodes[i].as_ref().ok_or("node down at end")?;
        if node.role() == Role::Leader && node.is_leader_ready() {
            ready_leaders += 1;
        }
        let c = node.hard_state().commit_index;
        if let Some(prev) = commit {
            if prev != c {
                return Err(format!("seed {seed}: commit index not converged: {prev} vs {c}"));
            }
        } else {
            commit = Some(c);
        }
        let log: Vec<(u64, [u8; 32])> = node
            .store()
            .entries()
            .iter()
            .filter(|e| e.index <= c)
            .map(|e| (e.index, e.entry_hash))
            .collect();
        if let Some(prev) = &entries {
            if *prev != log {
                return Err(format!("seed {seed}: committed logs differ"));
            }
        } else {
            entries = Some(log);
        }
        if let Some(prev) = counters {
            if prev != node.machine().counter {
                return Err(format!("seed {seed}: machine states differ"));
            }
        } else {
            counters = Some(node.machine().counter);
        }
        if let Some(prev) = &effects {
            if prev != &node.machine().effects {
                return Err(format!("seed {seed}: machine effect maps differ"));
            }
        } else {
            effects = Some(node.machine().effects.clone());
        }
    }
    if ready_leaders != 1 {
        return Err(format!("seed {seed}: expected one ready leader at end, got {ready_leaders}"));
    }
    if commit.unwrap_or(0) == 0 {
        return Err(format!("seed {seed}: no committed entries"));
    }
    Ok(())
}

#[test]
fn raft_deterministic_fault_seeds() {
    for seed in 0..=255u64 {
        run_seed(seed).unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn raft_quorum_commit_and_no_quorum() {
    let mut cluster = Cluster::new([21, 22, 23]);
    let leader = cluster.elect_leader().unwrap();
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let peers: Vec<usize> = (0..3).filter(|&i| i != leader).collect();
    let isolated = peers[1];
    let req1 = [0xc1; 16];
    let outcome = cluster.nodes[leader]
        .propose(cluster.now_ns, req1, b"one".to_vec(), &mut cluster.bus)
        .unwrap();
    assert!(matches!(outcome, ProposalOutcome::Pending { .. }));
    for _ in 0..3000 {
        cluster.tick_all().unwrap();
        // Drop messages involving the isolated follower.
        for q in cluster.bus.queues.values_mut() {
            let mut kept = VecDeque::new();
            while let Some(msg) = q.pop_front() {
                if msg.from != ids[isolated] && msg.message.header().sender != ids[isolated] {
                    kept.push_back(msg);
                }
            }
            *q = kept;
        }
        cluster.bus.queues.remove(&ids[isolated]);
        cluster.deliver_all().unwrap();
        if cluster.nodes[leader].reply(&req1).is_some() {
            break;
        }
        cluster.advance(1_000_000);
    }
    assert!(cluster.nodes[leader].reply(&req1).is_some(), "one replica loss still quorum");
    assert_eq!(cluster.nodes[leader].machine().counter, 1);

    // Drop the second follower too: the isolated leader must refuse new writes.
    for q in cluster.bus.queues.values_mut() {
        q.clear();
    }
    cluster.advance(500_000_000);
    let before = cluster.nodes[leader].store().entries().len();
    let req2 = [0xc2; 16];
    let outcome = cluster.nodes[leader].propose(cluster.now_ns, req2, b"two".to_vec(), &mut cluster.bus);
    assert!(matches!(outcome, Err(RaftError::NoQuorum)), "isolated leader refuses: {outcome:?}");
    assert_eq!(cluster.nodes[leader].store().entries().len(), before);
    assert_eq!(cluster.nodes[leader].machine().counter, 1);
}

fn tick_and_deliver_only(cluster: &mut Cluster, alive: &[usize]) {
    for &i in alive {
        cluster.nodes[i].tick(cluster.now_ns, &mut cluster.bus).unwrap();
    }
    for q in cluster.bus.queues.values_mut() {
        let mut kept = VecDeque::new();
        while let Some(msg) = q.pop_front() {
            // messages are authenticated envelopes; sender is in the header
            let sender = msg.message.header().sender;
            if alive.iter().any(|&i| cluster.nodes[i].local_id() == sender)
                && alive.iter().any(|&i| cluster.nodes[i].local_id() == msg.from)
            {
                kept.push_back(msg);
            }
        }
        *q = kept;
    }
    for &i in alive {
        let id = cluster.nodes[i].local_id();
        let msgs = cluster.bus.take_for(id);
        for msg in msgs {
            cluster.nodes[i].handle_message(cluster.now_ns, &msg, &mut cluster.bus).unwrap();
        }
    }
}

#[test]
fn raft_one_replica_loss_and_leader_kill() {
    let mut cluster = Cluster::new([31, 37, 41]);
    let leader = cluster.elect_leader().unwrap();
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.local_id()).collect();
    let others: Vec<usize> = (0..3).filter(|&i| i != leader).collect();
    let req1 = [0xd1; 16];
    cluster.commit_command(leader, req1, b"one".to_vec()).unwrap();
    assert_eq!(cluster.nodes[leader].machine().counter, 1);

    // Kill the leader: only the two followers may elect and commit.
    let survivors = others.clone();
    let old_term = cluster.nodes[leader].current_term();
    let mut new_leader = None;
    for _ in 0..20_000 {
        tick_and_deliver_only(&mut cluster, &survivors);
        for &i in &survivors {
            if cluster.nodes[i].role() == Role::Leader && cluster.nodes[i].is_leader_ready() {
                new_leader = Some(i);
                break;
            }
        }
        if new_leader.is_some() {
            break;
        }
        cluster.advance(1_000_000);
    }
    let new_leader = new_leader.expect("surviving quorum elects a leader");
    assert!(cluster.nodes[new_leader].current_term() > old_term);
    let req2 = [0xd2; 16];
    let outcome = cluster.nodes[new_leader]
        .propose(cluster.now_ns, req2, b"two".to_vec(), &mut cluster.bus)
        .unwrap();
    assert!(matches!(outcome, ProposalOutcome::Pending { .. }));
    for _ in 0..5_000 {
        tick_and_deliver_only(&mut cluster, &survivors);
        if cluster.nodes[new_leader].reply(&req2).is_some() {
            break;
        }
        cluster.advance(1_000_000);
    }
    assert!(cluster.nodes[new_leader].reply(&req2).is_some());
    assert_eq!(cluster.nodes[new_leader].machine().counter, 2);
    let _ = ids;
}

#[test]
fn raft_leader_kill_during_noop_and_commit() {
    // Kill a leader before its current-term no-op commits.
    let mut cluster = Cluster::new([43, 47, 53]);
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
        cluster.advance(1_000_000);
    }
    let killed = leader.unwrap();
    assert!(!cluster.nodes[killed].is_leader_ready());
    let survivors: Vec<usize> = (0..3).filter(|&i| i != killed).collect();
    let mut new_leader = None;
    for _ in 0..20_000 {
        tick_and_deliver_only(&mut cluster, &survivors);
        for &i in &survivors {
            if cluster.nodes[i].role() == Role::Leader && cluster.nodes[i].is_leader_ready() {
                new_leader = Some(i);
                break;
            }
        }
        if new_leader.is_some() {
            break;
        }
        cluster.advance(1_000_000);
    }
    let new_leader = new_leader.expect("leader elected after pending no-op leader dies");
    assert!(cluster.nodes[new_leader].is_leader_ready());

    // Kill a leader during a proposed command before it reaches quorum.
    let req_killed = [0xe1; 16];
    assert!(matches!(
        cluster.nodes[new_leader]
            .propose(cluster.now_ns, req_killed, b"lost".to_vec(), &mut cluster.bus)
            .unwrap(),
        ProposalOutcome::Pending { .. }
    ));
    // Drop the killed leader's outgoing messages and elect from the other two.
    let killed2 = new_leader;
    let survivors2: Vec<usize> = (0..3).filter(|&i| i != killed2).collect();
    // Avoid waiting for the old killed leader; only fresh survivors tick.
    let mut third_leader = None;
    
    for _ in 0..20_000 {
        // Use only the two survivors; the old killed node remains frozen.
        tick_and_deliver_only(&mut cluster, &survivors2);
        for &i in &survivors2 {
            if cluster.nodes[i].role() == Role::Leader && cluster.nodes[i].is_leader_ready() {
                third_leader = Some(i);
                break;
            }
        }
        if third_leader.is_some() {
            break;
        }
        cluster.advance(1_000_000);
    }
    assert!(third_leader.is_some(), "remaining quorum elects after second leader kill");
    let _ = ids;
}
