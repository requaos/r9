# Dead Code & Retire Hitlist for W3_C (73 hits)

| File:Line | Match | Snippet |
|---|---|---|
| `sys/src/lib/r9-venus/src/tests.rs:266` | `retired` | `ctx.wait_fence(fence).expect("retired");` |
| `sys/src/lib/r9-gpui/tests/platform.rs:164` | `retired` | `ctx.wait_fence(frame.fence.unwrap()).expect("fence retired");` |
| `sys/src/libstd_r9/examples/cat/src/lib.rs:303` | `xxx` | `assert_eq!(out, b"xxx");` |
| `sys/src/libstd_r9/examples/coreutils/src/cmd/histogram.rs:74` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/nettools/src/cli.rs:76` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/nettools/src/ip/mod.rs:62` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/nettools/src/remote/mod.rs:57` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/sdtest/src/main.rs:42` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/swapstress/src/main.rs:35` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/discover/src/lib.rs:220` | `shim` | `/// The outer 40-byte overlay shim (`MeshRouteHeader`): its `hop_limit` is` |
| `sys/src/libstd_r9/examples/discover/src/lib.rs:820` | `shim` | `let hop0 = relay_hop(hop1).expect("D's outgoing shim carries zero");` |
| `sys/src/libstd_r9/examples/discover/src/lib.rs:830` | `shim` | `let shim = RouteShim {` |
| `sys/src/libstd_r9/examples/discover/src/lib.rs:838` | `shim` | `let bytes = shim.encode();` |
| `sys/src/libstd_r9/examples/discover/src/lib.rs:840` | `shim` | `let back = RouteShim::decode(&bytes).expect("the shim decodes");` |
| `sys/src/libstd_r9/examples/discover/src/lib.rs:841` | `shim` | `assert_eq!(back, shim);` |
| `sys/src/libstd_r9/examples/bigblock/src/main.rs:60` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/perfbench/src/main.rs:222` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/rio/src/desktop.rs:992` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:68` | `retired` | `StageError::RetiredGeneration(g) => write!(f, "key generation {g} is retired"),` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:125` | `retired` | `retired: BTreeSet<u32>,` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:146` | `retired` | `retired: BTreeSet::new(),` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:155` | `retired` | `/// Install RX key material for `generation`.  A retired generation can` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:158` | `retired` | `if self.retired.contains(&generation) {` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:166` | `retired` | `self.retired.contains(&generation)` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:237` | `retired` | `if self.retired.contains(&seal.key_generation) {` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:272` | `retired` | `if self.retired.contains(&ticket.key_generation) {` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:295` | `retired` | `self.retired.insert(retiring_gen);` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:319` | `retired` | `self.retired.insert(retiring_gen);` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:366` | `retired` | `self.retired.clear();` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:593` | `retired` | `retired: BTreeSet<u32>,` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:615` | `retired` | `retired: BTreeSet::new(),` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:627` | `retired` | `if self.retired.contains(&generation) {` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:635` | `retired` | `self.retired.contains(&generation)` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:701` | `retired` | `if self.retired.contains(&seal.key_generation) {` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:739` | `retired` | `if self.retired.contains(&ticket.key_generation) {` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:767` | `retired` | `self.retired.insert(retiring_gen);` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:781` | `retired` | `if self.retired.contains(&ticket.key_gen) {` |
| `sys/src/libstd_r9/examples/migd/src/pager_stage.rs:812` | `retired` | `self.retired.clear();` |
| `sys/src/libstd_r9/examples/factotum/src/ndb.rs:193` | `harvey` | `parse_cs_attr("authdom=DEMO-harvey auth=127.0.0.1\n", "auth"),` |
| `sys/src/libstd_r9/examples/factotum/src/ndb.rs:202` | `harvey` | `auth=harvey authdom=DEMO-harvey` |
| `sys/src/libstd_r9/examples/factotum/src/ndb.rs:203` | `harvey` | `sys=harvey` |
| `sys/src/libstd_r9/examples/factotum/src/ndb.rs:208` | `harvey` | `lookup_ndb_auth(ndb, "DEMO-harvey"),` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:356` | `harvey` | `let a = AttrList::parse("proto=p9sk1 user? user=bootes dom='DEMO harvey' !password='s''p'");` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:359` | `harvey` | `assert_eq!(a.find_val("dom"), Some("DEMO harvey"));` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:363` | `harvey` | `assert_eq!(a.fmt_attrs(), "proto=p9sk1 user=bootes dom='DEMO harvey' !password='s''p'");` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:370` | `harvey` | `let key_pub = AttrList::parse("proto=p9sk1 dom=DEMO-harvey user=bootes");` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:375` | `harvey` | `&AttrList::parse("proto=p9sk1 role=server dom=DEMO-harvey user?"),` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:386` | `harvey` | `let client_only = AttrList::parse("proto=p9sk1 dom=DEMO-harvey user=bootes role=client");` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:388` | `harvey` | `&AttrList::parse("proto=p9sk1 role=server dom=DEMO-harvey"),` |
| `sys/src/libstd_r9/examples/factotum/src/attr.rs:393` | `harvey` | `&AttrList::parse("proto=p9sk1 role=client dom=DEMO-harvey"),` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:649` | `harvey` | `env.add_user("DEMO-harvey", "bootes", "server-secret-pw");` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:650` | `harvey` | `env.add_user("DEMO-harvey", "norbert", "client-secret-pw");` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:677` | `harvey` | `b"key proto=p9sk1 dom=DEMO-harvey user=bootes !password=server-secret-pw\n"` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:685` | `harvey` | `b"key proto=p9sk1 dom=DEMO-harvey user=norbert !password=client-secret-pw\n"` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:726` | `harvey` | `// Server -> Client: "p9sk1@DEMO-harvey\0"` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:728` | `harvey` | `assert_eq!(protos, b"ok p9sk1@DEMO-harvey\0");` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:733` | `harvey` | `// Client -> Server: "p9sk1 DEMO-harvey\0"` |
| `sys/src/libstd_r9/examples/factotum/src/fs.rs:735` | `harvey` | `assert_eq!(chosen, b"ok p9sk1 DEMO-harvey\0");` |
| `sys/src/libstd_r9/examples/factotum/src/wire.rs:305` | `harvey` | `authdom: b"DEMO-harvey".to_vec(),` |
| `sys/src/libstd_r9/examples/factotum/src/wire.rs:336` | `harvey` | `raw[60..71].copy_from_slice(b"DEMO-harvey");` |
| `sys/src/libstd_r9/examples/factotum/src/wire.rs:340` | `harvey` | `assert_eq!(nvr.authdom, b"DEMO-harvey");` |
| `sys/src/libstd_r9/examples/elftest/src/main.rs:47` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/gateprobes/tests/probes.rs:34` | `harvey` | `assert!(text == "hello aarch64 harvey\n" \|\| text == "hello amd64 harvey\n");` |
| `sys/src/libstd_r9/examples/gateprobes/src/probes/smoke.rs:18` | `harvey` | `format!("hello {arch} harvey")` |
| `sys/src/libstd_r9/examples/gateprobes/src/probes/smoke.rs:420` | `harvey` | `assert_eq!(hello_line("aarch64"), "hello aarch64 harvey");` |
| `sys/src/libstd_r9/examples/gateprobes/src/probes/smoke.rs:421` | `harvey` | `assert_eq!(hello_line("amd64"), "hello amd64 harvey");` |
| `sys/src/libstd_r9/examples/gateprobes/src/auth/wire.rs:307` | `harvey` | `authdom: b"DEMO-harvey".to_vec(),` |
| `sys/src/libstd_r9/examples/gateprobes/src/auth/wire.rs:338` | `harvey` | `raw[60..71].copy_from_slice(b"DEMO-harvey");` |
| `sys/src/libstd_r9/examples/gateprobes/src/auth/wire.rs:342` | `harvey` | `assert_eq!(nvr.authdom, b"DEMO-harvey");` |
| `sys/src/libstd_r9/examples/r9sl/src/mem.rs:214` | `shim` | `/// Plan 9 syscall shim with the same bounds contract.` |
| `sys/src/libstd_r9/examples/beacon/src/main.rs:319` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/examples/beacon/src/main.rs:327` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs:865` | `bring-up` | `/// at bring-up (`platform/virt/timer.rs`, plan 09-14); the read touches` |
