# Phase 13 permission suites

`tools/perm-suites/` is a stand-alone host workspace (never a member of the
kernel workspace) that exercises the landed permission stack end to end:
`fossilsrv` over `r9-9p`, `venti`, `r9-rbac`, `r9-roads`, `roadssrv`,
`domctl`, `upas`, `chat-rs`, and `port::lease`.

The harness runs entirely in process. Authorities are real `domctl`-signed
`R9RBAC01` policies and real `roadssrv` FROST 2-of-3 ceremonies; 9P requests
are encoded and decoded through the shared wire codec before a handler sees
them. No kernel image, vde switch, or external service is required.

## Suites

| Requirement | Test file | Coverage |
| --- | --- | --- |
| `PERM-01` | `tests/suite1_sharing.rs` | Pairwise enclave, `stooges` team read/write, outsider refusal, explicit principal deny, real `/adm/ctl` `rbac-reload` promotion/demotion on an attached fid. |
| `PERM-02` | `tests/suite2_leases.rs` | Three-reader `QTLEASED` cohort, `Tlease_revoke` to `sharers \ {writer}`, dirty flush + `Rlease_ack`, coherent reread, 5 s `LEASE_ACK_TIMEOUT` fencing of one tenant only (`TEST_POOLED_FENCE`), stale/forged capability refusal. |
| `PERM-03` | `tests/suite3_federation.rs` | `partner.r9` flat leaf into `lab.r9`, high-partition mapped UID, unregistered guest attenuation, FROST-signed `revoked.roar` denial on ingress and on an active capability. |
| `PERM-05` | `tests/suite5_mail_chat.rs` | `fossilsrv` storage ACL on `/mail/box/curly/mbox`, native `upas::MailFs` RBAC on `/mail/fs/mbox`, live `upas` policy demotion on an open body fid, private `chat-rs` room ACLs, `ANON_UID` denial, public room visibility, and live chat member demotion. |

Suite 4 is intentionally absent: Phase 6 covers `RFNOLEGACY` / `DIST-16` and
the retired `RFCKEY` path is not tested here. Suite 6 (delegated authority
lifecycle) is also outside phase 13.

There are 14 host tests: 3 + 3 + 3 + 5.

## Run

From the repository root, inside the pinned dev shell:

```sh
nix develop --command cargo test --manifest-path tools/perm-suites/Cargo.toml
nix develop --command cargo clippy --manifest-path tools/perm-suites/Cargo.toml --all-targets
```

Run the test command twice consecutively for the phase's reproducibility
check. `tools/perm-suites` has its own `Cargo.lock` and `target/`; nothing is
added to the root workspace and no file outside this directory is changed.

## Fixture layout

`src/fixture.rs` provides:

- `DomainAuthority`: `lab.r9`, `kid=1`, domctl-issued CA, initial CRL, and
  native leaf certificates for `larry`, `curly`, `moe`, `bob`, `eve`, and
  `dan` (UIDs 1001, 1002, 1003, 1004, 1005, 1006).
- `PartnerAuthority`: `partner.r9`, `kid=7`, a real RFC 9591 FROST 2-of-3
  dealer, flat `R9-ROADS-01` leaf issuance, and FROST-signed CRLs.
- `compile_lab_policy` / `lab_policy_bytes` / `compile_federated_policy`:
  Nix `mesh.rbac.*` sources compiled by `domctl::rbac_compile`, signed through
  `domctl::rbac_wire`, and re-verified before use.
- `FossilImage`: a serialized Venti/Fossil image. Each principal opens a 9P
  session over a copy, and `persist` writes changes back for the next
  connection.
- `P9Session`: a type-generic 9P client that encodes every `Msg`, decodes it,
  calls `r9_9p::Server::handle`, and decodes the reply.
- `LeaseLab`, `ClientCache`, `LeaseCapability`: the `port::lease` table, hub,
  per-client cache, and the generation/client splice check.
- `PRIVATE_MBOX` and `compile_mail_policy`: the shared storage/mail policy.
  Suite 5 drives the real `fossilsrv` handler and the real `upas::MailFs`
  directly; `upas` owns its `r9-rbac` attach, per-fid principal, listing
  filter, and live `reload_policy`.
- `ChatServer`: the real `chat-rs` server with the `lobby` and `pair_ab`
  rooms.

### Note on federated UID derivation

Two landed derivations are visible in the stack:

- `r9-roads::verify_federated_cert` derives its ingress UID from the
  **provider** domain hash.
- `domctl`'s policy compiler derives each principal row's `mapped_local_uid`
  from the **local** domain hash.

Both values stay in the federated partition (`>= 0x8000_0000`) and neither
can collide with a native UID. The file server indexes a federated caller on
the signed policy row, so the harness passes `policy_mapped_uid`/`ingress_uname`
to `fossilsrv` and keeps the `r9-roads` value as an independent invariant.
Do not "fix" one derivation by changing the other without a signed policy and
wire-compatibility decision.

## Mapping to the 12-node minimega cluster

`cluster_topology.mm` defines the baseline 12 guests on VLANs 10 (storage),
20 (mesh), and 30 (display):

| Node | Role | Suite participation |
| --- | --- | --- |
| `da01` | `glenda` / `dan`, domctl CA and CRL publisher | Signs Suite 1 policies; hosts `roadssrv` FROST material for Suite 3. |
| `fossil01` | Mutable file server, Venti-backed | Serves Suites 1, 2, 3; `/adm/ctl` `rbac-reload`. |
| `venti01`..`venti03` | CAS arenas | Suite 2 block reads and Suite 1 object persistence. |
| `cpu01` | `larry` | Suite 1 owner/pair/team; Suite 2 reader and writer; Suite 5 `term01` session. |
| `cpu02` | `curly` | Suite 1 pair reader and explicit-deny subject; Suite 2 writer/reader. |
| `cpu03` | `moe` | Suite 1 team owner and group lead; Suite 2 reader; Suite 5 public-post peer. |
| `cpu04` | `bob` | Suite 2 pooled sibling tenant; Suite 1 audit outsider. |
| `cpu05` | `eve` | Suite 1/3/5 adversarial outsider; Suite 2 silent tenant that is fenced. |
| `cpu06` | `alice` (`partner.r9`) | Suite 3 federated leaf; `roadssrv` mirror and `revoked.roar`. |
| `term01` | `rio` / `r9-gpui` terminal | Suite 5 interactive chat and mail reading. |

`term02` in the original specification is an optional 13th node. The baseline
12-node topology folds Moe's interactive surface into `cpu03`; add a second
terminal template only when the venue has capacity.

### Phase 6 Wave 3 gate

Before `beacon` / `discover` close, these tests run only as the host harness
above. Once Wave 3 lands, the same fixtures map one-for-one onto the cluster:

1. Boot `cluster_topology.mm`; wait for `da01` to publish the domain CA,
   `fossil01`'s `/n/dom/lab.r9`, and `venti01..03` arenas.
2. Copy the signed policy bytes (`lab_policy_bytes`) to
   `/n/dom/lab.r9/rbac.policy`; write `rbac-reload /n/dom/lab.r9/rbac.policy`
   to `/adm/ctl` on `fossil01`.
3. Run the Suite 1 assertions from `cpu01`/`cpu02`/`cpu03` and the outsider
   probes from `cpu05`.
4. Run Suite 2 from `cpu01..03` against `fossil01`; drop `Tlease_revoke` on
   `cpu05` to exercise the 5 s fence while `cpu04` keeps its pooled channel.
5. Run Suite 3 from `cpu06`: present the `partner.r9` leaf through
   `roadssrv`, mount `/n/dom/lab.r9`, and republish `revoked.roar` from
   `da01` in the Suite 3 revocation leg.
6. Run Suite 5 from `term01` (Larry's rio session) and `cpu02`/`cpu03` for
   Curly/Moe; `cpu05` probes private mail and chat rooms.

The same assertions, node assignment, and denial expectations are used in
both venues; only the transport changes from an in-memory `P9Session` to the
mesh-backed `9P2000.aead` channel.
