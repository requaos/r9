# Phase 13 permission suites

`tools/perm-suites/` is a stand-alone host workspace (never a member of the
kernel workspace) that exercises the landed permission stack end to end:
`fossilsrv` over `r9-9p`, `venti`, `r9-rbac`, `r9-roads`, `roadssrv`,
`domctl`, `upas`, `chat-rs`, and `port::lease`.

The harness runs entirely in process. Authorities are real canonical
`R9RBAC\0\0` policy images signed over a verified `R9US` serving directory and
real `roadssrv` FROST 2-of-3 ceremonies; credentials are canonical
`R9MC`/`R9CRED\0\0`, CRLs are canonical `R9CRL\0\0\0`, and 9P requests are
encoded and decoded through the shared wire codec before a handler sees them.
No kernel image, vde switch, or external service is required.

## Suites

| Requirement | Test file | Coverage |
| --- | --- | --- |
| `PERM-01` | `tests/suite1_sharing.rs` | Pairwise enclave, `stooges` team read/write, outsider refusal, explicit principal deny, real `/adm/ctl` `rbac-reload` promotion/demotion on an attached fid. |
| `PERM-02` | `tests/suite2_leases.rs` | Three-reader `QTLEASED` cohort, `Tlease_revoke` to `sharers \ {writer}`, dirty flush + `Rlease_ack`, coherent reread, 5 s `LEASE_ACK_TIMEOUT` fencing of one tenant only (`TEST_POOLED_FENCE`), stale/forged capability refusal. |
| `PERM-03` | `tests/suite3_federation.rs` | `partner.r9` flat canonical leaf into `lab.r9`, explicit full-width mapped UID and projected group/claim, absent-row and Tier-0 attenuation, FROST-signed canonical `revoked.roar` denial on ingress and on an active capability. |
| `PERM-05` | `tests/suite5_mail_chat.rs` | `fossilsrv` storage ACL on `/mail/box/curly/mbox`, native `upas::MailFs` RBAC on `/mail/fs/mbox`, live `upas` policy demotion on an open body fid, private `chat-rs` room ACLs, anonymous denial, public room visibility, and live chat member demotion. |

Suite 4 is intentionally absent: Phase 6 covers `RFNOLEGACY` / `DIST-16` and
the retired `RFCKEY` path is not tested here. Suite 6 (delegated authority
lifecycle) is also outside phase 13.

There are 17 host tests: 3 + 3 + 3 + 5 canonical suites plus 3 old-format
rejection gates in `tests/canonical_rejections.rs`.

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

- `DomainAuthority`: `lab.r9`, `kid=1`, a signed `R9US` serving directory,
  canonical initial `R9CRL\0\0\0`, and native `R9MC`/`R9CRED\0\0`
  credentials for `larry`, `curly`, `moe`, `bob`, `eve`, and `dan` (full-width
  UIDs 1001, 1002, 1003, 1004, 1005, 1006). Directory labels include full-width
  user/group IDs and are verified before every compile/sign/decode.
- `PartnerAuthority`: `partner.r9`, `kid=7`, a real RFC 9591 FROST 2-of-3
  dealer, flat canonical `R9MC` credential issuance, and FROST-signed canonical
  `R9CRL\0\0\0` CRLs with deterministic peer keys and nonces.
- `compile_lab_policy` / `lab_policy_bytes` / `compile_federated_policy`:
  Nix `mesh.rbac.*` sources compiled against the verified directory by
  `domctl::rbac_compile`, signed with canonical `encode_signed_policy`, and
  re-verified with `decode_and_verify` before use.
- `FossilImage`: a serialized Venti/Fossil image. Each principal opens a 9P
  session over a copy (or `open_fs` for an explicit verified federated
  `RbacCaller`), and `persist` writes changes back for the next connection.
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

### Note on explicit federated identity

There is no hash-derived federated UID, high-bit partition, numeric anonymous
sentinel, or transient guest principal. The signed policy's explicit
`PrincipalTable` row binds `(provider_slot, origin uid)` to a full-width
`mapped_uid`, projected group allowlist, and folded roles/overrides; the
directory block binds every mapped UID and GID label. Foreign credentials carry
full-width origin `IdSet64` grants that are projected by signed
`ProjectionTable` rows and activate `groupClaims` only from the effective
serving group set, bounded by the provider ceiling. A verified identity absent
from `PrincipalTable` is denied; Tier-0 exposure comes only from explicit
anonymous or explicitly configured guest principals. The harness passes an
explicit `RbacCaller` (provider slot, origin UID, granted groups) to the raw
fossil filesystem for federation checks; `fossilsrv`'s 9P attach names remain
unverified native-only.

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
2. Copy the signed policy bytes (`lab_policy_bytes`) and the authority's
   `directory_body`/`directory_signature` to `/n/dom/lab.r9/rbac.policy`,
   `/n/dom/lab.r9/users`, and `/n/dom/lab.r9/users.sig`; write
   `rbac-reload /n/dom/lab.r9/rbac.policy` to `/adm/ctl` on `fossil01`.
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
