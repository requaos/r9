# WP6 no-compatibility audit

- **Snapshot timestamp:** 2026-12-28T17:17:44Z (local 2026-12-28 12:17 EST)
- **Worktree:** `/Users/neilskinner/code/r9-wt-canonical`
- **HEAD:** `6e8fe628fb0417704bebccdf46eb5da057343e1c` (working tree dirty; WP1–WP6 agents active)
- **Mode:** read-only on production code/docs; only this report was written.
- **Concurrency note:** other cleanup agents continued editing during the audit. By 17:20:59Z `crypto/src/cert.rs` and `crypto/src/userdir.rs` had already been deleted and `domctl/src/{lib,main,invite,render_utf8}.rs` and `r9-rebuild/src/bootstrap.rs` had further edits relative to the snapshot. All findings/counts below are from the 17:17:44Z snapshot; re-run this audit after the concurrent cleanup wave settles.

## Commands run

From repository root, with `--glob '!target/**' --glob '!**/target/**' --glob '!.planning/**'` for code searches:

1. **WP6 final regex** (plan line 776): `MeshBeaconV1|MeshBeaconV2|R9MSH[12]|R9CRED02|R9CRL002|R9IDSET1|R9GRANT2|R9LOGIN3|R9ENROL2|R9QR[12]|R9POP002|R9RBAC0[12]|R9QE0001|R9GROUP1|r9mesh[123]|start2 proto=noise_ik|mesh_id_v2|profile-v2|serve-v2|session-v2|mount-v2|export-v2|invite-v2|issue-v2|stage-v2|noiseIkV2|offlineV2`
2. **Production old identifiers:** old contract magics/labels/symbols including `R9MSH1/2`, `R9QR1/2`, `R9EB1`, `R9PP`, `R9VAULT` (old `\n` vs canonical `\0`), `R9CR`, `R9PAIR01`, `R9LIST01`, `R9WIT001`, `R9ACK002`, `R9ISSU01`, `R9CLAIM2`, `R9EXPR02`, `R9PSNAP1`, old `R9MC`/`R9US` version/labels, `r9meshN`, `r9enroll://v[12]`, old `r9 mesh * v2` labels, `r9-vault-v1*`, `r9 rbac * v1/v2`, `mesh_id_v2`, `R9RBAC0[12]`.
3. **Old API/CLI/config compatibility surface:** `invite-v2|stage-v2|serve-v2|session-v2|mount-v2|export-v2|profile-v2|issue-v2|issue-cert-v2|start2|factotum -2|decode_and_verify_v2|DecodedPolicyV2|noise_ik/v2|noise_ik_v2|enrollment_v2|ALL_V1|vaultVersion|noiseIkV2|offlineV2|allowV3Principal|LegacyGroups64|allowed_groups64_ceiling|R9RBAC01|R9RBAC02`, plus extra checks for `groups64|allowedGroups64Ceiling|claimRoleMap`.
4. **Legacy crypto symbols:** `MeshCert|SignedCrlHeader|RoaringCrl|RoaringSet|crypto::userdir|proto/noise_ik/legacy_bridge`; plus `crypto::cert::` helper-import sweep.
5. **Manifests/features:** all 150 `Cargo.toml`/lock files under the tree (`[features]`, `optional = true`, stale package names); `inst/Cargo.toml` feature/comment review.
6. **Fixtures/gates/manifests:** `rg -a` over `gates/`, `xtask/`, `nix/`, `xtask/fixtures/desktop/mesh/*` binary magic checks, installer fixtures/gate, launcher/gate CLI usage.
7. **Appendix C C.1–C.7** exact searches and `tools/publish-wiki.py::canonical_files()` page count; `tools/check-docs-terminology.py`.

## Count summary

| Search | Lines | Files | Docs + HowItWorks | Non-doc/README |
|---|---:|---:|---:|---:|
| WP6 final regex | 457 | 122 | 276 (54 files) | 181 (68 files) |
| Old API/CLI/config compatibility surface | 236 | 75 | 128 (28 files) | 108 (47 files) |
| Production old identifiers (broad) | 669 | 161 | 320 (62 files) | 349 (99 files) |
| Legacy crypto symbols | 521 | 72 | 332 (39 files) | 189 (33 files) |

Deduplicated across the four requested search sets: **620 unique non-doc/README matches in 144 files**. Classification of those 620:

- **(a) Defect — production/gate/current fixture/obsolete positive legacy test:** **192** matches across 36 files.
- **(b) Deliberate negative/rejection — tests, rejection-only guards, negative gate checks:** **330** matches.
- **(c1) Documentation / README / historical reference:** **4** non-canonical README matches (all canonical docs matches are separately counted below; all are WP7/doc).
- **(c2) Approved canonical/independent namespace/regex false positive/rejection-rationale comment:** **94** matches.

Additional old-surface findings outside those four regex sets (Appendix C): **2** gate RBAC fixtures still use `groups64`; **1** gate enrollment URI fixture still uses `r9enroll://v1/`; **2** installer fixture rows and **1** installer gate phrase still require `profile-v2`; **~60** launcher/gate references still invoke legacy `domctl init-ca|issue-cert|inspect`; **5** old `groups_mask` API/display references; **1** obsolete Cargo feature (`inst` `gui`); **1** interim feature (`r9-desktop-config` `shell-ext`); **44** files still import `crypto::cert::` legacy helper re-exports.

### Documentation / Appendix C counts

- Canonical publication page set (`tools/publish-wiki.py`): **77 pages** = **76 hand-written** + `docs/r9-nix-options-reference.md` generated. Directory page counts: architecture 9, configuration 3, desktop 2, development 4, experiments 20, history 22, mesh 7, protocols 1, reference 4, storage 2, userland 1, root README 1, generated 1.
- Appendix C results:
  - **C.1 old wire/RBAC identifiers:** 143 lines across **18 files** (top: `docs/mesh/identity-and-credential-formats.md` 71, `docs/mesh/discovery-and-enrollment.md` 16, `docs/protocols/9p2000-aead.md` 10, `docs/mesh/rbac-and-quotas.md` 6, `docs/mesh/roads.md` 5, `docs/mesh/domains-and-domctl.md` 5).
  - **C.2 URI versions:** 4 lines across **2 files** (`identity-and-credential-formats.md` 3, `applications-and-terminal.md` 1).
  - **C.3 cryptographic labels:** 21 lines across **4 files** (includes canonical labels needing review, not all retired).
  - **C.4 versioned API/CLI/module surfaces:** 35 lines across **9 files** (top: `identity-and-credential-formats.md` 13, `cpu-service.md` 6, `discovery-and-enrollment.md` 5; includes `ALL_V1` mentions).
  - **C.5 planning shorthand:** 135 lines across **35 files** (top: `development/self-hosting.md` 27, `protocols/9p2000-aead.md` 11, `history/timeline.md` 11).
  - **C.6 planning-link labels:** 24 lines across **14 files**.
  - **C.7 raw planning references:** 113 lines across **34 files**.
- `tools/check-docs-terminology.py` at snapshot: **exit 1, 349 findings** (baseline `terminology-baseline.txt`: 354 lines); top files: `docs/mesh/identity-and-credential-formats.md` 118, `docs/mesh/discovery-and-enrollment.md` 34, `HowItWorks.md` 21, `docs/mesh/domains-and-domctl.md` 17, `docs/protocols/9p2000-aead.md` 16, `docs/mesh/cpu-service.md` 16. This is WP7 cleanup, not a WP6 blocker by itself, but canonical docs still fail the terminology gate.
- WP6 final regex documentation matches: **276 lines / 54 files** (plus 2 in `HowItWorks.md` included in the 54; full per-file counts in Appendix B).

### Cargo features / optional dependencies / locks

- **Obsolete feature defect:** `sys/src/libstd_r9/examples/inst/Cargo.toml:13-17` retains `gui = []`, with comment "Kept for callers that used the old stub". No `cfg(feature = "gui")` or `--features gui` user was found in-tree; remove the feature (and any external callers) per WP6 task 8.
- **Interim feature (not legacy-named):** `sys/src/lib/r9-desktop-config/Cargo.toml:15-19` `shell-ext` is still gated for fields pending `r9-nixcfg` typed projection. It does not name a legacy/interim surface, but WP6 task 8 owner review should decide whether it remains.
- **Optional dependencies:** only `sys/src/libstd_r9/examples/cmdlib/Cargo.toml:15` (`init` optional, enabled by current `live` feature for running-process identity). Current, not a legacy/ interim selector.
- Lock files: no retired legacy/interim package names found; `r9-enroll` is the current canonical crate name. No stale feature entries in manifests or lock/workspace metadata beyond `inst` `gui`.
- Stale manifest comment: `crypto/Cargo.toml:101` still says "Ed25519 strict verification and signing for MeshCert and the signed CRL".

### Current fixtures/gates/manifests result

- Desktop mesh fixtures `xtask/fixtures/desktop/mesh/{glenda.vault,login.keys,revoked.roar,users,users.sig}` and new credential companion are **canonical** by magic inspection (`R9VAULT\0`, `R9CRED\0\0`+`R9MC\0`, `R9CRL\0\0\0`, `R9US\0\0`); no old identifiers found in them. `login.keys` uses `mesh_ca`/`mesh_users`/`mesh_crl`.
- Old-identifier gate/fixture/manifest defects remain: `gates/mesh/rbac-telemetry*.nix`, `gates/nix/r9pkgs-switch/join.r9join`, `xtask/fixtures/installer/*.tsv`, `gates/installer/validate-fixtures.sh`, launcher/gate legacy domctl CLI, stale gate/manifest/source comments (exact lines in Appendix C/P0–P2 below).

## Prioritized exact fix list grouped by owner/file

### P0 — blocks WP6 exit gate

**P0-1 Owner: crypto (WP6 group A).** Delete the three legacy production modules and their positive legacy tests, migrate helper consumers:
- `crypto/src/lib.rs:16,17,26` still export `pub mod cert; pub mod crl; pub mod userdir;`.
- `crypto/src/cert.rs` snapshot: legacy 152-byte `MeshCert`/`R9CR`/`SignedCrlHeader`/`RoaringSet`/`RoaringCrl` module with `SIGNED_CRL_MAGIC = b"R9CR"` at `:26`, `MeshCert` `:221`, `SignedCrlHeader` `:644`, `RoaringSet` `:954`, `RoaringCrl` `:1144`; legacy helper re-exports at `:12-15` (`DalekEd25519`/`Ed25519Signer`/`Ed25519Verifier`, `hash_auth_domain`/`authority_binding_id` etc.). Delete module/reexports; keep canonical crypto in `crypto::key`, `crypto::mac`, `crypto::identity`, `crypto::beacon`, `crypto::noise_ik`.
- `crypto/src/crl.rs` snapshot: legacy `SignedCrlHeader`/`RoaringCrl`/`MeshCert` imports `:19-21`, `CrlStamp::of(&SignedCrlHeader)` `:44`, `CrlFloor::{admit,raise}` `:195,214`, `decode_crl` `:229-241`, `recheck` `:251`. **Keep** canonical freshness helpers (`EPOCH_SECS`, `MAX_CRL_AGE_EPOCHS`, `CrlStamp` fields, `Stale`, `Freshness`, `freshness`, `current_epoch`, `Advance`/`Rollback` as used by `identity/revocation.rs`, `noise_ik.rs:150`, `vault/identity.rs:9,304,387`, `r9-roads/src/lib.rs:15`); delete legacy header/CRL parts and update comment `:5,:55`.
- `crypto/src/userdir.rs` snapshot: legacy `SignedUsersHeader`/`UserDirectory`/`RowId`/`verify_signed`/`interactive_name` module (`:6,10,26` and whole file). `valid_name` already exists canonically at `crypto/src/identity.rs:30`; move any needed helper there and delete `userdir`.
- `crypto/tests/cert.rs`, `crypto/tests/cert_chain.rs`, `crypto/tests/crl.rs`: **positive legacy tests** (line lists Appendix A) must be deleted/rewritten; `crypto/tests/identity_directory.rs:5` uses legacy `SignedUsersHeader` only to fabricate old rejection bytes — inline the old bytes locally per contract §8 instead of importing legacy code. `crypto/tests/identity_envelopes/v2.rs` is a canonical/negative test file under a legacy `v2` name (see P2 observation).
- `crypto/Cargo.toml:101` stale comment update.
- Migrate all `crypto::cert::` helper imports as listed in Appendix C (44 files). Production: `r9-identity-store/src/{bin/witness.rs:4,witness.rs:4,7}`, `r9-pkgstore/src/lib.rs:9`, `r9-rbac/src/{codec.rs:7,membership.rs:12,membership/writer.rs:9}`, `domctl/src/{rbac_cmd.rs:9,rbac_compile.rs:9,2495,rbac_wire.rs:8,15}`, `fossilsrv/src/policy.rs:13,157`, `nettools/src/remote/ssh2.rs:13`, `tools/perm-suites/src/fixture.rs:15`, etc. Use `crypto::key`/`crypto::mac`.

**P0-2 Owner: crypto/r9-rbac (blocks userdir deletion).**
- `sys/src/lib/r9-rbac/src/codec.rs:175,1221,1233` are production calls to `crypto::userdir::valid_name`; switch to `crypto::identity::valid_name` (`crypto/src/identity.rs:30`). No other non-legacy production `userdir` calls exist once factotum/domctl migrate.

**P0-3 Owner: domctl/authority CLI + gates/launcher (coordinate with crypto).**
- `sys/src/libstd_r9/examples/domctl/src/lib.rs` snapshot still ships legacy PKI/CRL/directory core: imports `:31-37`, doc `:6,10`, `node_ctl_line` `:119`, `issue_cert` `:161-188`, `pack_crl_at` `:204-230`, `next_crl_seq`/`crl_epoch` `:232-255` (both parse `b"R9CR"`), `decode_cert_file`/`inspect_cert`/`inspect_crl` `:267-325`, `users_*` `:330-400`, and legacy positive tests `:419-520` (e.g. `:436`).
- `domctl/src/main.rs:12-18` imports and `:25-42` usage and `:73-85` dispatch still expose retired `init-ca`, `issue-cert`, `pack-crl`, `inspect`, `users`; `cmd_inspect` `:209` branches on `b"R9CR"`. New canonical `domctl/src/issue.rs` exists but is not wired into `main.rs`; wire canonical issuance/CRL/directory commands before deleting legacy core, or update all callers.
- Gate/launcher callers of retired domctl CLI (must migrate in same commit): `nix/launch/r9-vm.sh:532,533,537,564,567,577`; `nix/gates/mesh-telemetry-x64.sh:48,66,69,71,73,75`; `nix/gates/mesh-telemetry-a64.sh:58,76,79,81,83,85`; `nix/gates/cpu-session-x64.sh:69,77,78,80,82`; `nix/gates/mesh-two-vm-l2-a64.sh:144,156,159,161,168,170`; `nix/gates/smoke-r9-auth-x64.sh:71,81,84,86,91`; `gates/mesh/two-vm-l2-b.expect:64`; `gates/mesh/l2-b.tail:44`. `gates/nix/auth-x64.nix:7,25` and `nix/gates/smoke-r9-auth-x64.sh:3,11,14,192,194` pass markers/comments must change with this migration.
- `sys/src/libstd_r9/examples/enroll/src/lib.rs:349` emits retired `domctl users add/sign` instructions; update to canonical directory/CLI once wired. Comment cleanup: `sys/src/libstd_r9/examples/meshsession/src/peers.rs:4` (`domctl issue-cert`).

**P0-4 Owner: factotum (WP6 group D explicit).**
- `sys/src/libstd_r9/examples/factotum/src/proto/noise_ik/legacy_bridge.rs` still exists and is compiled: `sys/src/libstd_r9/examples/factotum/src/proto/noise_ik.rs:194-198` (`mod legacy_bridge; pub(crate) use ...`). Delete bridge/imports (`legacy_bridge.rs:7-12,26,35-43,119,156-158` etc).
- `factotum/src/vault.rs:23` imports `MeshCert`/`CertFlags`, `:32` imports bridge `is_user_cert/key_chain/load_users/verify_cert`, `:35,366` `crypto::userdir::interactive_name`; `CheckedId.cert: MeshCert` `:234`, `check_mesh_id` `:241-290` (`MeshCert::from_bytes` `:254`), `check_login` `:354-372`, `unlock` `:390-480` (`:423` check_mesh_id, `:475` is_user_cert). Migrate vault unlock/login to canonical `vault/identity.rs`, `crypto::identity::{ParsedCredential,VerifiedDirectory}` and canonical CRL/Noise verification; then delete legacy path. Note production vault HKDF labels are already canonical at `:133-137` (`r9 vault\0`, `r9 vault encryption\0`, `r9 vault authentication\0`); test-only old labels at `:516,519,520` stay negative tests.

**P0-5 Owner: r9-rebuild (coordinate with crypto/domctl).**
- `sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs` snapshot still mints legacy 152-byte certs and CRLs for genesis 1A/1B: imports `:31-34`, doc `:13`, `mint_cert` `:238-263` (call sites `:654,665,676,825`), `write_initial_crl` `:268-292` (call site `:757`), `RoaringSerials` `:294-302`. Replace genesis with canonical identity/CRL issuance or remove retired 1A/1B identity path per contract/WP6 groups; keep rejection guard `legacy_join_file` `:897-911` (negative/rejection detail at `:900-907`) and canonical join scenario 2.
- Update `r9-rebuild/tests/lb2.rs`: legacy positive tests/imports at `:6,7,447,519,526,527` are obsolete with legacy core; negative assertions at `:706-708,904,952` remain valid rejection coverage. `bootstrap.rs:17` is canonical `R9VAULT` mention; `:19` is rejection rationale.

**P0-6 Owner: gates/fixtures.**
- `gates/mesh/rbac-telemetry.nix:5` and `gates/mesh/rbac-telemetry-v2.nix:5` use retired `groups64`; gate consumers `nix/gates/mesh-telemetry-x64.sh:91,97,101` and `nix/gates/mesh-telemetry-a64.sh:101,107` will fail compile. Rewrite both fixtures in canonical RBAC schema (directory labels/decimal GIDs + `groupCeiling`/`groupClaims`), rename the `-v2` fixture name if treated as retired naming, and fix gate comments `nix/gates/mesh-telemetry-x64.sh:4`, `...-a64.sh:4` (`R9RBAC01`).
- `gates/nix/r9pkgs-switch/join.r9join:1` is an old `r9enroll://v1/...` URI fixture; regenerate canonical `r9enroll://` bundle/URI and update references `gates/nix/r9pkgs-switch-x64.nix:45`, `gates/nix/r9pkgs-switch-a64.nix:46`, `gates/nix/r9pkgs-switch-a64-node.nix:12`, `gates/nix/r9pkgs-switch-gen2.node.nix:9`, `gates/nix/r9pkgs-switch-hookfail.node.nix:10`.
- `xtask/fixtures/installer/acceptance-checklist.tsv:25,34`, `xtask/fixtures/installer/negative-matrix.tsv:35`, and `gates/installer/validate-fixtures.sh:87` require retired `profile-v2` compatibility; rewrite fixture rows and gate phrase checks together with WP7 doc updates (`docs/installer/mesh-enrollment-and-r9term.md:18-19,230,246,249,255`; `docs/installer/acceptance.md:72,175,293`).

### P1 — high priority cleanup/completion

- **Owner: domctl (API vestige).** `domctl/src/invite.rs:27-28` public `InviteSummary.groups_mask` "legacy display mask"; `domctl/src/render_utf8.rs:39` masks to `0xFFFF`; `meshsetup/src/main.rs:328` writes it; update tests `domctl/src/render_draw.rs:242`, `domctl/tests/qr_draw_e2e.rs:102`. Remove field/mask display and present canonical full-width group data or omit mask.
- **Owner: crypto/r9-rbac/etc.** `crypto::cert` helper re-export migration (P0-1 list; 44 files) is mostly mechanical but wide; do it before deleting `cert.rs` re-exports.
- **Owner: various source comments (stale current claims, not historical rationale).** `fossil/src/fs.rs:293`, `sys/src/libstd_r9/examples/fossilsrv/src/main.rs:13`, `handler.rs:6`, `roadssrv/src/vfs.rs:4` (still says 500-byte `R9EB1` bundle), `xtask/src/main.rs:329`, `xtask/manifests/arm64/suite.toml:61`, `bootfs.toml:52`, `xtask/fixtures/root/build/x86_64/root-tree/rc/bin/cpurc:7`, `nix/gates/boot-r9-bootstrap.sh:10`, `boot-r9-bootstrap-x64.sh:11`, `nix/gates/cpu-session-x64.sh:8`, `scripts/kvm-evidence.sh:45`, `gates/mesh/two-vm-l2-b.expect:58`, `two-vm-l2-common.tcl:203`, `sys/src/libstd_r9/examples/roadssrv/src/types.rs:4-6` (partly rejection rationale), `sys/src/lib/r9-roads/src/wire.rs:3-4` (rejection rationale), `crypto/src/crl.rs:55`, root `README.md:251`.
- **Owner: manifests.** Remove `inst/Cargo.toml:13-17` `gui` obsolete feature; resolve `r9-desktop-config` `shell-ext` interim feature (`sys/src/lib/r9-desktop-config/Cargo.toml:15-19`); update `crypto/Cargo.toml:101` comment.
- **Owner: tests/negative-test hygiene.** `crypto/tests/identity_directory.rs:5` must stop importing legacy `SignedUsersHeader`; `sys/src/libstd_r9/examples/factotum/src/vault.rs:516,519,520,577,590` negative old-label tests can stay but should reference local bytes after legacy modules are gone. `r9-rebuild/tests/lb2.rs` rewrite positive legacy genesis assertions.

### P2 — low priority / observations

- Legacy `v2`-named test files/modules remain while contents are canonical/rejection tests: `crypto/tests/identity_envelopes/v2.rs` (referenced via `#[path = "identity_envelopes/v2.rs"] mod v2;` in `crypto/tests/identity_envelopes.rs:6-7`) and `port/tests/proc_snap_wire_v2_test.rs`; `gates/mesh/rbac-telemetry-v2.nix`. Not matched by the requested regexes (except file names), consider renaming in final cleanup.
- `ALL_V1` production/doc matches: treated as canonical 16-bit permission mask constant (`r9-rbac/src/lib.rs:62,96`), not a legacy alias; flagged here only because Appendix C.4 includes it. If owner wants rename, update all 36 call sites/tests and WP7 docs together.
- Canonical false positives to approve/ignore: `R9MC`/`R9US` canonical magics (`crypto/src/identity/wire.rs:11,45` and canonical comments/assertions), `R9VAULT\0` canonical (`factotum/src/vault.rs:8,40,539`, `vault/identity/tests.rs:558`, `meshsetup/tests/provisioning.rs:202`, `enroll/src/lib.rs:11`), `R9CR` ACPI creator ID (`x86_64/src/platform/q35/acpi.rs:1016`), `R9_PHASE_RESTART2` phase label (`nix/gates/mesh-discovery-*.{sh,nix}`), `tools/check-docs-terminology.py` intentional banned-token list, `tools/perm-suites` canonical fixture/README names.
- Approved production rejection guards (not compatibility acceptance): factotum `main.rs:25-28`, `rpc.rs:438`, `meshkey.rs:802-803`; discover `main.rs:183`; inst `widget/flow.rs:1530`; r9-nixcfg `schema/security_mesh.rs:350-351,426,542`; `rbac_quota.rs:97,378,487`; nix module `security-mesh.nix:45-47`; domctl `rbac_compile.rs:1516-1547,1628-1633,1717-1719,1889-1890`; beacon `lib.rs:355`; migctl `discovery.rs:343`; r9-rebuild `bootstrap.rs:900-907`. If strict "no old literals in production decoders" is enforced beyond decoder constants, convert these to generic unknown-field rejection plus negative tests while preserving fail-closed behavior.

### WP7 — documentation (owner: WP7 docs groups, not WP6 code blocker)

- All canonical docs and `HowItWorks.md` matches are classified **(c1) WP7**. Counts: Appendix C table above; checker 349 findings vs baseline 354; top files `identity-and-credential-formats.md` (118 checker findings; 71 C.1 lines), `discovery-and-enrollment.md` (34; 16 C.1), `HowItWorks.md` (21), `domains-and-domctl.md` (17), `9p2000-aead.md` (16), `cpu-service.md` (16). `docs/installer/*` still documents `profile-v2` (lines above).
- Root `README.md:251`, `tools/mig-verify/README.md:202`, `gates/mig/README.md:66,90` are non-published READMEs; update during docs cleanup. `sys/src/lib/r9-issuer/README.md:56` correctly documents rejection of old `R9ISSU01` (approved).

## Category (b) notable detail

All 330 non-doc (b) matches are listed line-by-line in Appendix A. They are deliberate negative/rejection tests or rejection-only guards; none accepts, aliases, or falls back to old formats. Two items require migration when legacy modules are removed:
1. `crypto/tests/identity_directory.rs:5,37,40` — negative tests currently fabricate old bytes with legacy `SignedUsersHeader`; replace with local old-format bytes (contract §8).
2. `sys/src/libstd_r9/examples/r9-rebuild/tests/lb2.rs` — keep rejection cases `:706-708,904,952`; remove/replace positive legacy genesis assertions `:447,519,526` (classified (a)).

Gates negative test: `gates/mig/mig_orchestrator.py:29,552,564,574,850,879,883,893` asserts rejection of `R9PSNAP1` snapshots; approved deliberate negative gate behavior. `gates/mig/README.md:66,90` describes it.

## Appendix A — Exhaustive classified non-doc matches (620 unique)

*Note: 620 unique matched lines from the four requested regex sets, excluding `docs/`, `HowItWorks.md`, `.planning/`, and `target/`. Line numbers are exact matched lines at the snapshot. README/doc matches appearing in the four sets are included under (c1); `docs/`/HowItWorks matches are summarized in Appendix B as all (c) WP7.*

### (a) Defect — production / gate / current fixture / obsolete positive-legacy test

- `./crypto/Cargo.toml`: 101
- `./crypto/src/cert.rs`: 3, 4, 26, 38, 47, 144, 181, 221, 248, 249, 251, 253, 254, 337, 341, 568, 571, 616, 618, 628, 632, 644, 645, 674, 675, 677, 730, 741, 767, 772, 799, 812, 885, 920, 935, 936, 954, 961, 963, 964, 968, 969, 1044, 1138, 1142, 1144, 1146, 1148, 1153, 1171, 1173, 1183, 1186, 1194, 1196, 1206, 1209, 1214
- `./crypto/src/crl.rs`: 5, 20, 21, 44, 195, 214, 229, 230, 239, 240, 241, 251
- `./crypto/src/userdir.rs`: 6, 10
- `./crypto/tests/cert.rs`: 1, 6, 7, 31, 32, 73, 75, 201, 217, 224, 231, 237, 248, 267, 274, 278, 287, 294, 301, 306
- `./crypto/tests/cert_chain.rs`: 1, 8, 9, 58, 83, 84, 103, 444, 445, 446, 469, 482, 496, 510, 525, 528
- `./crypto/tests/crl.rs`: 7, 26, 27, 28, 45, 47
- `./fossil/src/fs.rs`: 293
- `./gates/installer/validate-fixtures.sh`: 87
- `./gates/mesh/two-vm-l2-b.expect`: 58
- `./gates/mesh/two-vm-l2-common.tcl`: 203
- `./gates/nix/auth-x64.nix`: 7, 25
- `./gates/nix/r9pkgs-switch/join.r9join`: 1
- `./nix/gates/boot-r9-bootstrap-x64.sh`: 11
- `./nix/gates/boot-r9-bootstrap.sh`: 10
- `./nix/gates/cpu-session-x64.sh`: 8
- `./nix/gates/mesh-telemetry-a64.sh`: 4
- `./nix/gates/mesh-telemetry-x64.sh`: 4
- `./nix/gates/smoke-r9-auth-x64.sh`: 3, 11, 14, 192, 194
- `./scripts/kvm-evidence.sh`: 45
- `./sys/src/lib/r9-rbac/src/codec.rs`: 175, 1221, 1233
- `./sys/src/libstd_r9/examples/domctl/src/lib.rs`: 6, 10, 32, 33, 37, 119, 161, 174, 175, 217, 218, 219, 241, 252, 268, 271, 278, 284, 311, 315, 316
- `./sys/src/libstd_r9/examples/domctl/src/main.rs`: 14, 209
- `./sys/src/libstd_r9/examples/factotum/src/proto/noise_ik/legacy_bridge.rs`: 7, 12, 26, 35, 37, 38, 43, 119, 156, 157, 158
- `./sys/src/libstd_r9/examples/factotum/src/vault.rs`: 23, 35, 234, 254
- `./sys/src/libstd_r9/examples/fossilsrv/src/handler.rs`: 6
- `./sys/src/libstd_r9/examples/fossilsrv/src/main.rs`: 13
- `./sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs`: 13, 32, 33, 248, 249, 275, 276, 300
- `./sys/src/libstd_r9/examples/roadssrv/src/vfs.rs`: 4
- `./xtask/fixtures/installer/acceptance-checklist.tsv`: 25, 34
- `./xtask/fixtures/installer/negative-matrix.tsv`: 35
- `./xtask/fixtures/root/build/x86_64/root-tree/rc/bin/cpurc`: 7
- `./xtask/manifests/arm64/bootfs.toml`: 52
- `./xtask/manifests/arm64/suite.toml`: 61
- `./xtask/src/main.rs`: 329

Subtotal: 192 non-doc matches

### (b) Deliberate negative / rejection (tests, rejection guards, negative gate checks)

- `./crypto/src/noise_ik/tests.rs`: 404, 421, 452
- `./crypto/tests/beacon.rs`: 569
- `./crypto/tests/identity.rs`: 241, 242
- `./crypto/tests/identity_directory.rs`: 5, 37, 40
- `./crypto/tests/identity_envelopes.rs`: 197, 198, 199, 200, 202, 205, 208, 236, 240, 252, 254, 296
- `./crypto/tests/identity_envelopes/revocation.rs`: 220, 225, 248
- `./crypto/tests/identity_envelopes/v2.rs`: 156, 442, 449
- `./crypto/tests/noise_ik.rs`: 391, 394, 412, 414, 436, 445
- `./ds/tests/idset64.rs`: 50, 53
- `./fossil/tests/rbac.rs`: 611, 627, 652, 664
- `./gates/mig/mig_orchestrator.py`: 29, 552, 564, 574, 850, 879, 883, 893
- `./port/src/mesh.rs`: 3302, 3320
- `./port/src/principal_tests.rs`: 506, 508, 516
- `./port/tests/aead_exportfs.rs`: 404
- `./port/tests/exportfs_rbac_reclaim.rs`: 123, 188, 232
- `./port/tests/migration_wire_test.rs`: 828, 854
- `./port/tests/proc_mig_test.rs`: 742, 744, 749, 750, 941, 1117, 1126, 1140
- `./port/tests/proc_snap_wire_v2_test.rs`: 493, 502
- `./port/tests/reclaim_batch_test.rs`: 414
- `./sys/src/lib/r9-identity-store/src/tests.rs`: 657, 681, 682, 700, 712, 739
- `./sys/src/lib/r9-identity-transport/tests/framing.rs`: 234
- `./sys/src/lib/r9-issuer/src/storage.rs`: 247
- `./sys/src/lib/r9-issuer/tests/lifecycle.rs`: 263
- `./sys/src/lib/r9-nixcfg/src/schema/security_mesh.rs`: 350, 351, 426, 542, 937, 938, 939, 941, 942
- `./sys/src/lib/r9-nixcfg/tests/security_mesh.rs`: 35, 36, 37, 39, 40, 61, 65
- `./sys/src/lib/r9-rbac/tests/canonical_codec.rs`: 513, 520, 527, 529, 535, 537, 543, 546, 557, 569, 589, 599, 617, 893
- `./sys/src/lib/r9-roads/src/lib.rs`: 850
- `./sys/src/libstd_r9/examples/beacon/src/lib.rs`: 973, 1008, 1046, 1131
- `./sys/src/libstd_r9/examples/beacon/tests/canonical.rs`: 217, 253
- `./sys/src/libstd_r9/examples/cpusrv/src/e2e/admission/public.rs`: 281
- `./sys/src/libstd_r9/examples/crlsync/src/tests.rs`: 272, 280, 287
- `./sys/src/libstd_r9/examples/discover/src/lib.rs`: 1530, 1533, 1551, 1571, 1577, 1579, 2035, 2038, 2041
- `./sys/src/libstd_r9/examples/domctl/tests/cli.rs`: 11, 50, 51
- `./sys/src/libstd_r9/examples/domctl/tests/rbac_membership.rs`: 122, 123, 124
- `./sys/src/libstd_r9/examples/enroll/src/tests.rs`: 192, 230, 267, 283
- `./sys/src/libstd_r9/examples/enroll/tests/offline.rs`: 563, 585, 590, 601, 602, 603, 604, 609, 612, 615, 618, 632
- `./sys/src/libstd_r9/examples/enrollsrv/src/issue/durable/tests.rs`: 11, 12, 13, 14
- `./sys/src/libstd_r9/examples/enrollsrv/src/namespace.rs`: 464
- `./sys/src/libstd_r9/examples/enrollsrv/src/wire_bundle.rs`: 71
- `./sys/src/libstd_r9/examples/enrollsrv/tests/issue.rs`: 482, 510, 511, 514, 520, 531, 532, 534, 537, 540, 543, 554, 557, 824, 869, 936
- `./sys/src/libstd_r9/examples/factotum/src/fs.rs`: 571, 574
- `./sys/src/libstd_r9/examples/factotum/src/lib.rs`: 1139, 1479, 1485, 1537, 1557
- `./sys/src/libstd_r9/examples/factotum/src/login/tests.rs`: 342, 350, 382, 390, 421, 803
- `./sys/src/libstd_r9/examples/factotum/src/main.rs`: 25, 27, 28, 1017
- `./sys/src/libstd_r9/examples/factotum/src/meshkey.rs`: 802, 803
- `./sys/src/libstd_r9/examples/factotum/src/meshkey_tests.rs`: 481, 526
- `./sys/src/libstd_r9/examples/factotum/src/migration.rs`: 288, 297
- `./sys/src/libstd_r9/examples/factotum/src/rpc.rs`: 438, 936, 958
- `./sys/src/libstd_r9/examples/factotum/src/vault.rs`: 516, 519, 520, 577, 590
- `./sys/src/libstd_r9/examples/factotum/src/vault/identity/tests.rs`: 236, 285, 308, 588
- `./sys/src/libstd_r9/examples/fossilsrv/src/policy.rs`: 320, 329
- `./sys/src/libstd_r9/examples/inst/src/lib.rs`: 977
- `./sys/src/libstd_r9/examples/inst/src/widget/flow.rs`: 1530
- `./sys/src/libstd_r9/examples/inst/tests/widget.rs`: 164
- `./sys/src/libstd_r9/examples/meshsession/src/segmented/tests.rs`: 169, 359, 360, 361, 415, 418
- `./sys/src/libstd_r9/examples/meshsession/src/tests.rs`: 255, 256
- `./sys/src/libstd_r9/examples/meshsetup/tests/cli.rs`: 105, 106, 121
- `./sys/src/libstd_r9/examples/meshsetup/tests/provisioning.rs`: 203, 256, 403, 405, 406, 438, 439, 440, 443, 627, 805, 868, 871, 907
- `./sys/src/libstd_r9/examples/migctl/tests/drain.rs`: 420, 539
- `./sys/src/libstd_r9/examples/nettools/src/remote/exec/tests.rs`: 24, 31
- `./sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs`: 900, 901, 902, 903, 904, 907
- `./sys/src/libstd_r9/examples/r9-rebuild/tests/lb2.rs`: 7, 447, 519, 526, 706, 707, 708, 904, 952
- `./sys/src/libstd_r9/examples/roadssrv/src/signing.rs`: 848
- `./sys/src/libstd_r9/examples/roadssrv/tests/roadssrv_gates.rs`: 135
- `./sys/src/libstd_r9/examples/upas/tests/mailfs.rs`: 736, 743
- `./tools/check-docs-terminology.py`: 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 43, 44, 45, 128, 133, 134, 135, 138
- `./tools/mig-verify/src/proc_wire.rs`: 385, 387, 394
- `./tools/mig-verify/tests/m8_proc_live_swap.rs`: 281, 282, 285, 286
- `./tools/nixcfg-parity/tests/options.rs`: 259, 260, 261, 263, 264
- `./tools/perm-suites/tests/canonical_rejections.rs`: 34, 58, 78, 122, 144, 150, 161
- `./tools/r9term/crates/r9term-android-ffi/src/enroll.rs`: 475, 478, 479, 482, 486
- `./tools/r9term/crates/r9term-desktop/src/cli.rs`: 457, 501, 502, 503
- `./tools/r9term/crates/r9term-desktop/tests/enrolled.rs`: 478, 771, 810, 815
- `./tools/r9term/crates/r9term-proto/src/handshake.rs`: 1251, 1275
- `./tools/r9term/crates/r9term-proto/tests/enrollment.rs`: 357, 434, 452, 453, 459, 465, 467, 469, 483
- `./tools/r9term/crates/r9term-vfs/src/server.rs`: 553
- `./tools/tests/test_check_docs_terminology.py`: 19, 25, 26, 27, 28

Subtotal: 330 non-doc matches

### (c1) Documentation / README / historical reference (WP7 or non-published docs)

- `./README.md`: 251
- `./gates/mig/README.md`: 66, 90
- `./tools/mig-verify/README.md`: 202

Subtotal: 4 non-doc matches

### (c2) Approved canonical / independent namespace / regex false positive / rejection rationale comment (not a defect)

- `./crypto/src/identity.rs`: 1
- `./crypto/src/identity/credential.rs`: 171, 305
- `./crypto/src/identity/directory.rs`: 1
- `./crypto/src/identity/wire.rs`: 3, 4, 11, 45
- `./crypto/src/userdir.rs`: 26
- `./crypto/tests/identity.rs`: 158
- `./crypto/tests/identity_directory.rs`: 24, 65
- `./crypto/tests/identity_envelopes.rs`: 42, 99, 157, 273
- `./crypto/tests/identity_envelopes/v2.rs`: 437
- `./fossil/tests/rbac.rs`: 157
- `./gates/nix/mesh-discovery-a64.nix`: 43
- `./gates/nix/mesh-discovery-x64.nix`: 43
- `./nix/gates/mesh-discovery-a64.sh`: 83
- `./nix/gates/mesh-discovery-x64.sh`: 72
- `./port/src/mesh.rs`: 213, 3186, 3548
- `./port/tests/audit_t2a_exportfs.rs`: 237
- `./port/tests/exportfs_rbac_reclaim.rs`: 201, 203, 573
- `./port/tests/mesh_stats_namespace.rs`: 173, 174
- `./sys/src/lib/r9-issuer/README.md`: 56
- `./sys/src/lib/r9-rbac/src/lib.rs`: 62, 96
- `./sys/src/lib/r9-rbac/src/membership.rs`: 4
- `./sys/src/lib/r9-rbac/src/membership/writer.rs`: 26
- `./sys/src/lib/r9-rbac/tests/quota.rs`: 70, 359, 396
- `./sys/src/lib/r9-roads/src/lib.rs`: 299, 306, 728, 846
- `./sys/src/lib/r9-roads/src/wire.rs`: 4
- `./sys/src/libstd_r9/examples/chat-rs/src/srv.rs`: 339
- `./sys/src/libstd_r9/examples/domctl/src/issue.rs`: 177
- `./sys/src/libstd_r9/examples/domctl/src/rbac_compile.rs`: 276, 531, 750
- `./sys/src/libstd_r9/examples/domctl/tests/rbac_membership.rs`: 103
- `./sys/src/libstd_r9/examples/enroll/src/lib.rs`: 11
- `./sys/src/libstd_r9/examples/factotum/src/login.rs`: 6
- `./sys/src/libstd_r9/examples/factotum/src/meshkey_tests.rs`: 590
- `./sys/src/libstd_r9/examples/factotum/src/vault.rs`: 8, 40, 539
- `./sys/src/libstd_r9/examples/factotum/src/vault/identity.rs`: 2
- `./sys/src/libstd_r9/examples/factotum/src/vault/identity/tests.rs`: 558
- `./sys/src/libstd_r9/examples/fossilsrv/src/policy.rs`: 60
- `./sys/src/libstd_r9/examples/fossilsrv/tests/handler.rs`: 82, 105
- `./sys/src/libstd_r9/examples/meshsetup/src/directory.rs`: 1
- `./sys/src/libstd_r9/examples/meshsetup/tests/provisioning.rs`: 202, 242
- `./sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs`: 17, 19
- `./sys/src/libstd_r9/examples/roadssrv/src/types.rs`: 4, 6, 99
- `./sys/src/libstd_r9/examples/roadssrv/tests/frost.rs`: 150, 506
- `./sys/src/libstd_r9/examples/roadssrv/tests/roadssrv_gates.rs`: 80
- `./sys/src/libstd_r9/examples/roadssrv/tests/vfs.rs`: 431, 671
- `./sys/src/libstd_r9/examples/upas/tests/mailfs.rs`: 457, 467
- `./tools/perm-suites/README.md`: 9, 11, 48, 49, 54
- `./tools/perm-suites/src/fixture.rs`: 5, 152, 153, 182, 236, 251, 275, 560, 614
- `./tools/perm-suites/tests/canonical_rejections.rs`: 118
- `./tools/perm-suites/tests/suite3_federation.rs`: 97
- `./tools/r9term/crates/r9term-proto/src/handshake.rs`: 1258
- `./x86_64/src/platform/q35/acpi.rs`: 1016

Subtotal: 94 non-doc matches


## Appendix B — Documentation / Appendix C match counts (all (c), WP7 / docs)


Canonical publication page set from `tools/publish-wiki.py::canonical_files()`: **77 pages** = **76 hand-written** + `docs/r9-nix-options-reference.md` generated.

Appendix C totals:

- **C.1 old mesh/RBAC wire identifiers**: 143 matching lines across 18 files
- **C.2 URI versions**: 4 matching lines across 2 files
- **C.3 cryptographic labels**: 21 matching lines across 4 files
- **C.4 versioned API/CLI/module surfaces**: 35 matching lines across 9 files
- **C.5 planning shorthand**: 135 matching lines across 35 files
- **C.6 planning-link labels**: 24 matching lines across 14 files
- **C.7 raw planning references**: 113 matching lines across 34 files

#### C.1 per-file match counts
```text
docs/mesh/identity-and-credential-formats.md: 71
docs/mesh/discovery-and-enrollment.md: 16
docs/protocols/9p2000-aead.md: 10
docs/mesh/rbac-and-quotas.md: 6
docs/experiments/minimega/suites/discovery.md: 5
docs/mesh/domains-and-domctl.md: 5
docs/mesh/roads.md: 5
docs/history/events/distributed-mesh.md: 4
docs/reference/glossary.md: 4
docs/architecture/data-structures.md: 3
docs/mesh/cpu-service.md: 3
docs/architecture/live-process-migration.md: 2
docs/history/events/identity-enrollment-migration.md: 2
docs/history/events/mesh-telemetry.md: 2
docs/reference/decisions.md: 2
docs/desktop/applications-and-terminal.md: 1
docs/mesh/telemetry-and-meshviz.md: 1
docs/storage/fossil-and-venti.md: 1
```

#### C.2 per-file match counts
```text
docs/mesh/identity-and-credential-formats.md: 3
docs/desktop/applications-and-terminal.md: 1
```

#### C.3 per-file match counts
```text
docs/mesh/identity-and-credential-formats.md: 15
docs/mesh/domains-and-domctl.md: 3
docs/protocols/9p2000-aead.md: 2
docs/mesh/rbac-and-quotas.md: 1
```

#### C.4 per-file match counts
```text
docs/mesh/identity-and-credential-formats.md: 13
docs/mesh/cpu-service.md: 6
docs/mesh/discovery-and-enrollment.md: 5
docs/mesh/domains-and-domctl.md: 4
docs/mesh/roads.md: 2
docs/protocols/9p2000-aead.md: 2
docs/desktop/applications-and-terminal.md: 1
docs/history/events/identity-enrollment-migration.md: 1
docs/mesh/rbac-and-quotas.md: 1
```

#### C.5 per-file match counts
```text
docs/development/self-hosting.md: 27
docs/history/timeline.md: 11
docs/protocols/9p2000-aead.md: 11
docs/history/events/minimega-experiments.md: 8
docs/experiments/minimega/suites/cpusrv.md: 7
docs/history/events/mesh-telemetry.md: 6
docs/experiments/minimega/suites/migration-proc.md: 5
docs/history/events/aead-resilience.md: 5
docs/history/events/identity-enrollment-migration.md: 5
docs/architecture/live-process-migration.md: 4
docs/mesh/cpu-service.md: 4
docs/reference/source-map.md: 4
docs/desktop/applications-and-terminal.md: 3
docs/experiments/minimega/README.md: 3
docs/history/events/early-smp-memory.md: 3
docs/history/events/track-p-harvey-retirement.md: 3
docs/reference/status-and-roadmap.md: 3
docs/development/testing-and-ci.md: 2
docs/experiments/minimega/suites/discovery.md: 2
docs/experiments/minimega/suites/migration-gpu.md: 2
docs/history/events/appearance-ornaments.md: 2
docs/mesh/telemetry-and-meshviz.md: 2
docs/architecture/security.md: 1
docs/experiments/minimega/suites/migration-vm.md: 1
docs/experiments/minimega/suites/permissions-isolation.md: 1
docs/history/events/distributed-mesh.md: 1
docs/history/events/legacy-v1-boot-revival.md: 1
docs/history/events/libstd-elf64-factotum.md: 1
docs/history/events/modern-shell-desktop.md: 1
docs/history/events/physical-hardware.md: 1
docs/history/events/v3-foundations.md: 1
docs/mesh/discovery-and-enrollment.md: 1
docs/mesh/domains-and-domctl.md: 1
docs/reference/glossary.md: 1
docs/userland/rc.md: 1
```

#### C.6 per-file match counts
```text
docs/experiments/minimega/suites/migration-proc.md: 5
docs/experiments/minimega/suites/discovery.md: 3
docs/history/events/identity-enrollment-migration.md: 3
docs/experiments/minimega/suites/migration-gpu.md: 2
docs/history/timeline.md: 2
docs/architecture/live-process-migration.md: 1
docs/architecture/security.md: 1
docs/experiments/minimega/suites/control.md: 1
docs/experiments/minimega/suites/fleet.md: 1
docs/experiments/minimega/suites/migration-vm.md: 1
docs/experiments/minimega/suites/telemetry.md: 1
docs/history/events/declarative-desktop-launch.md: 1
docs/history/events/post-retirement-audit.md: 1
docs/userland/rc.md: 1
```

#### C.7 per-file match counts
```text
docs/history/events/legacy-v21-system-desktop.md: 9
docs/history/events/v3-foundations.md: 7
docs/history/events/distributed-mesh.md: 6
docs/history/events/legacy-v1-boot-revival.md: 6
docs/history/events/track-p-harvey-retirement.md: 6
docs/history/events/declarative-desktop-launch.md: 5
docs/history/events/early-smp-memory.md: 5
docs/history/events/identity-enrollment-migration.md: 5
docs/history/events/legacy-v2-core-network.md: 5
docs/history/events/libstd-elf64-factotum.md: 5
docs/history/events/memory-reclaim.md: 5
docs/history/events/storage-engine-root.md: 5
docs/history/timeline.md: 5
docs/reference/source-map.md: 5
docs/history/events/post-retirement-audit.md: 4
docs/history/events/smp-scale-out.md: 4
docs/history/events/native-self-hosting.md: 3
docs/development/self-hosting.md: 2
docs/experiments/minimega/suites/discovery.md: 2
docs/history/events/aead-resilience.md: 2
docs/protocols/9p2000-aead.md: 2
docs/reference/decisions.md: 2
docs/reference/status-and-roadmap.md: 2
docs/architecture/live-process-migration.md: 1
docs/architecture/security.md: 1
docs/experiments/minimega/README.md: 1
docs/experiments/minimega/suites/permissions-federation.md: 1
docs/experiments/minimega/suites/permissions-leases.md: 1
docs/experiments/minimega/suites/permissions-messaging.md: 1
docs/experiments/minimega/suites/permissions-sharing.md: 1
docs/history/events/modern-shell-desktop.md: 1
docs/reference/glossary.md: 1
docs/storage/fossil-and-venti.md: 1
docs/userland/rc.md: 1
```

#### WP6 final regex — documentation matches (276 lines, 54 files)
```text
./docs/mesh/identity-and-credential-formats.md: 56
./docs/mesh/discovery-and-enrollment.md: 14
./docs/r9-inst-cmd-design.md: 14
./docs/r9-domctl-rbac-design.md: 12
./docs/r9term-android-plan.md: 12
./docs/r9-mesh-service-discovery.md: 11
./docs/domctl-qr-invite-design.md: 10
./docs/installer/mesh-enrollment-and-r9term.md: 8
./docs/r9-rbac-stacked-acl-spec.md: 8
./docs/mesh-telemetry/Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md: 7
./docs/protocols/9p2000-aead.md: 7
./docs/mesh-telemetry/VERIFICATION.md: 6
./docs/mesh/cpu-service.md: 6
./docs/r9-m8-cluster-verification-plan.md: 6
./docs/r9-nixcfg-rebuild-plan.md: 6
./docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md: 5
./docs/mesh/rbac-and-quotas.md: 5
./docs/proc-migration/wave-0-port-contract.md: 5
./docs/r9-nix-host-module-parity-plan.md: 5
./docs/mesh/domains-and-domctl.md: 4
./docs/r9-adr-008-aligned-migration-plan.md: 4
./docs/r9-gpui-2b-vdbar-vdesk-plan.md: 4
./docs/architecture/data-structures.md: 3
./docs/cpusrv-r9cpu-daemon-design.md: 3
./docs/history/events/identity-enrollment-migration.md: 3
./docs/installer/acceptance.md: 3
./docs/mesh-telemetry/decisions/policy.md: 3
./docs/mesh-telemetry/mesh-telemetry-implementation-plan.md: 3
./docs/r9-m5-migd-aead-pager-plan.md: 3
./docs/r9-roads-federated-identity-spec.md: 3
./docs/reference/glossary.md: 3
./HowItWorks.md: 2
./docs/architecture/live-process-migration.md: 2
./docs/desktop/applications-and-terminal.md: 2
./docs/enrollsrv-claim-responder-design.md: 2
./docs/experiments/minimega/suites/discovery.md: 2
./docs/history/events/distributed-mesh.md: 2
./docs/history/events/mesh-telemetry.md: 2
./docs/nixcfg-coverage/wave-1b-security-mesh-mig.md: 2
./docs/proc-migration/README.md: 2
./docs/r9-rebuild-cmd-design.md: 2
./docs/threat-model.md: 2
./docs/installer/networking-and-remote-packages.md: 1
./docs/mesh-telemetry/HANDOFF.md: 1
./docs/mesh-telemetry/Plan r9 R9MS Telemetry Record & Four-Class RBAC Multiplier Exposition.md: 1
./docs/mesh-telemetry/decisions/baseline.md: 1
./docs/mesh/telemetry-and-meshviz.md: 1
./docs/minimega-experiments/EXPERIMENTS.md: 1
./docs/r9-m6-gpu-venus-mig-plan.md: 1
./docs/r9-m7-vm-r9sl-mig-plan.md: 1
./docs/r9-roadssrv-daemon-design.md: 1
./docs/r9term-handshake-r9cpu-design.md: 1
./docs/reference/decisions.md: 1
./docs/storage/fossil-and-venti.md: 1
```


## Appendix C — Extra matches outside the four requested regex sets


These are real retired/interim surfaces found by the additional old-config/old-CLI/helper-export scans, with exact locations and classification.

#### (a) Defect — current gate fixtures/config and production API vestiges

- `gates/mesh/rbac-telemetry.nix:5` and `gates/mesh/rbac-telemetry-v2.nix:5` use retired `mesh.rbac.groups64`; the consumers are `nix/gates/mesh-telemetry-x64.sh:91,97` and `nix/gates/mesh-telemetry-a64.sh:101,107` (both also use old `domctl issue-cert ... groups=0x4` at lines 66-75 / 76-85 and `init-ca` at 48 / 58). Rename the `-v2` fixture if its filename is also retired (as its content is a second canonical scenario) and regenerate both from canonical RBAC schema.
- `domctl/src/invite.rs:27-28` retains the public `InviteSummary.groups_mask: u64` field described as a legacy display mask; `domctl/src/render_utf8.rs:39` masks it to `0xFFFF` for display, `meshsetup/src/main.rs:328` sets it, and tests construct it at `domctl/src/render_draw.rs:242` and `domctl/tests/qr_draw_e2e.rs:102`. Remove the field and render full-width group information from the canonical credential/QR or omit the mask display.
- `crypto/src/lib.rs:16,17,26` still publicly export legacy `cert`, `crl`, and `userdir` modules (see P0-1).
- `sys/src/libstd_r9/examples/enroll/src/lib.rs:349` tells operators to run retired `domctl users add` / `domctl users sign` commands; replace with canonical signed-directory workflow/CLI once owner command is wired.
- `sys/src/libstd_r9/examples/meshsession/src/peers.rs:4` source doc still describes peer cert naming via retired `domctl issue-cert`.
- `nix` launcher/gates using retired `domctl init-ca` / `issue-cert` / `inspect` / `users` commands: `nix/launch/r9-vm.sh:532,533,537,564,567,577`; `nix/gates/mesh-telemetry-x64.sh:48,66,69,71,73,75`; `nix/gates/mesh-telemetry-a64.sh:58,76,79,81,83,85`; `nix/gates/cpu-session-x64.sh:69,77,78,80,82`; `nix/gates/mesh-two-vm-l2-a64.sh:144,156,159,161,168,170`; `nix/gates/smoke-r9-auth-x64.sh:71,81,84,86,91`; `gates/mesh/two-vm-l2-b.expect:64`; `gates/mesh/l2-b.tail:44`. These depend on the legacy domctl core/CLI being deleted in P0-2 and must migrate together.
- `gates/mesh/rbac-telemetry*.nix` comment strings: `nix/gates/mesh-telemetry-x64.sh:4` and `...-a64.sh:4` still say `R9RBAC01`.
- `xtask/fixtures/installer/acceptance-checklist.tsv:25,34`, `xtask/fixtures/installer/negative-matrix.tsv:35`, and `gates/installer/validate-fixtures.sh:87` retain/require the retired `profile-v2` compatibility claim; update fixture rows and gate phrase list together with WP7 doc rewrite of `docs/installer/mesh-enrollment-and-r9term.md:18-19,230,246,249,255` and `docs/installer/acceptance.md:72,175,293`.
- `gates/nix/r9pkgs-switch/join.r9join:1` is an old `r9enroll://v1/` enrollment URI; it is mounted by `gates/nix/r9pkgs-switch-x64.nix:45` and `gates/nix/r9pkgs-switch-a64.nix:46`, consumed by `gates/nix/r9pkgs-switch-a64-node.nix:12`, `gates/nix/r9pkgs-switch-gen2.node.nix:9`, and `gates/nix/r9pkgs-switch-hookfail.node.nix:10`. Regenerate canonical `r9enroll://` bundle/URI fixture using canonical generator.
- `crypto::cert::` legacy helper re-exports (WP6 A: remove helper re-exports) are imported by 44 files; production/non-test imports: `crypto/examples/is5_crl.rs:2`; `sys/src/lib/r9-identity-store/src/bin/witness.rs:4`; `sys/src/lib/r9-identity-store/src/witness.rs:4,7`; `sys/src/lib/r9-pkgstore/src/lib.rs:9`; `sys/src/lib/r9-rbac/src/codec.rs:7`; `sys/src/lib/r9-rbac/src/membership.rs:12`; `sys/src/lib/r9-rbac/src/membership/writer.rs:9`; `sys/src/libstd_r9/examples/domctl/src/lib.rs:31,422`; `sys/src/libstd_r9/examples/domctl/src/main.rs:12`; `sys/src/libstd_r9/examples/domctl/src/rbac_cmd.rs:9`; `sys/src/libstd_r9/examples/domctl/src/rbac_compile.rs:9,2495`; `sys/src/libstd_r9/examples/domctl/src/rbac_wire.rs:8,15`; `sys/src/libstd_r9/examples/fossilsrv/src/policy.rs:13,157`; `sys/src/libstd_r9/examples/nettools/src/remote/ssh2.rs:13`; `sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs:31`; `sys/src/libstd_r9/examples/roadssrv/src/frost.rs:5` (comment); `tools/perm-suites/src/fixture.rs:15`; test files: `fossil/tests/rbac.rs:7,601`; `crypto/tests/identity*.rs` and `crypto/tests/identity_envelopes*.rs`; `sys/src/lib/r9-rbac/tests/{canonical_codec.rs:3,42,membership.rs:1,quota.rs:3,24}`; `sys/src/lib/r9-identity-store/src/tests.rs:2`; `sys/src/lib/r9-identity-store/tests/custodian.rs:3`; `sys/src/libstd_r9/examples/factotum/src/vault/identity/tests.rs:3`; `sys/src/libstd_r9/examples/domctl/tests/{rbac_domctl_gates.rs:9,rbac_membership.rs:1}`; `sys/src/libstd_r9/examples/fossilsrv/tests/handler.rs:7`; `sys/src/libstd_r9/examples/r9-rebuild/tests/lb2.rs:6,527`; `sys/src/libstd_r9/examples/upas/tests/mailfs.rs:5`; `tools/perm-suites/tests/canonical_rejections.rs:5`; `tools/r9term/crates/r9term-android-ffi/src/enroll.rs:327`; `tools/r9term/crates/r9term-proto/tests/enrollment.rs:1`; `crypto/tests/cert.rs`, `cert_chain.rs`, `crl.rs`, `identity.rs:1`, `identity_directory.rs:1`. Replace with `crypto::key::{DalekEd25519,Ed25519Signer,Ed25519Verifier}` and `crypto::mac::{hash_auth_domain,...}`; keep legacy-only symbols only in removed files/tests.
- `sys/src/libstd_r9/examples/r9-rebuild/tests/lb2.rs:447,519,526` assert legacy genesis cert/CRL positive behavior (and imports at 6/7); these are obsolete positive legacy tests, not negative tests; update/remove with P0-3.
- `crypto/tests/identity_directory.rs:5` imports legacy `crypto::userdir::SignedUsersHeader` to fabricate old-format rejection bytes; after deleting userdir, inline the old bytes/header locally (contract §8) instead of importing legacy production module.
- Low-priority stale source/manifest/gate comments naming retired identifiers: `crypto/Cargo.toml:101`; `fossil/src/fs.rs:293`; `sys/src/libstd_r9/examples/fossilsrv/src/main.rs:13`; `handler.rs:6`; `roadssrv/src/vfs.rs:4`; `xtask/manifests/arm64/suite.toml:61`; `bootfs.toml:52`; `xtask/src/main.rs:329`; `xtask/fixtures/root/build/x86_64/root-tree/rc/bin/cpurc:7`; `nix/gates/boot-r9-bootstrap.sh:10`; `nix/gates/boot-r9-bootstrap-x64.sh:11`; `nix/gates/cpu-session-x64.sh:8`; `scripts/kvm-evidence.sh:45`; `gates/mesh/two-vm-l2-b.expect:58`; `two-vm-l2-common.tcl:203`; `gates/nix/auth-x64.nix:7,25` and `nix/gates/smoke-r9-auth-x64.sh:3,11,14,192,194` (pass markers change with functional gate migration); `sys/src/libstd_r9/examples/roadssrv/src/types.rs:4-6` and `sys/src/lib/r9-roads/src/wire.rs:3-4` are rejection-rationale comments (approved non-defect but may reword); root `README.md:251` docs (WP7/README owner).

#### (b) Deliberate negative/rejection guards outside the four regexes (approved, fail-closed)

- `nix/modules/r9/security-mesh.nix:45-47` (`rbacRetiredKeyAbsent` rejects `groups64`, `allowedGroups64Ceiling`, `claimRoleMap`).
- `sys/src/lib/r9-nixcfg/src/rbac_quota.rs:97,378,487` (retired RBAC key rejection) with negative tests at `:873-876`.
- `sys/src/libstd_r9/examples/domctl/src/rbac_compile.rs:1516-1547,1628-1633,1717-1719,1889-1890` (RemovedField errors); negative tests `domctl/tests/rbac_domctl_gates.rs:610-623`, `domctl/src/rbac_wire.rs:263`.
- `nixcfg` parity/config negative tests: `tools/nixcfg-parity/tests/options.rs:259-264`; `tools/nixcfg-parity/tests/rbac.rs:60-63`; `sys/src/lib/r9-nixcfg/tests/security_mesh.rs:35-40,61,65`; `sys/src/lib/r9-nixcfg/tests/rbac.rs:50-52,68-71`; `tools/perm-suites/tests/canonical_rejections.rs:168-171`; `sys/src/lib/r9-nixcfg/src/schema/security_mesh.rs:937-942` (embedded unit test).
- `sys/src/libstd_r9/examples/beacon/src/lib.rs:355` rejects old mask flags (`-s|--serial-mask|--group-mask|--groups-mask`); tests at `:1108-1110`.
- `sys/src/libstd_r9/examples/migctl/src/discovery.rs:343` rejects legacy descriptor keys (`groups_mask|req_group|req_group_mask|groups|cert_serial|serial_id`); test `migctl/tests/drain.rs:341`.
- All remaining `(b)` matches are in Appendix A (negative/rejection test lines and rejection-only production guards). Production guards contain literals but do not accept, translate, or fall back; contract §8 strict reading ("production decoders must not contain them") applies specifically to old decoder constants. If the owner wants zero retired literals in production code, these guards can delegate to generic unknown-field rejection while retaining the same fail-closed tests.

#### (c) Approved canonical/independent/false-positive matches (not defects)

- `R9MC` (`crypto/src/identity/wire.rs:11` and canonical identity docs/assertions), `R9US` (`wire.rs:45` and canonical directory/format assertions), `R9VAULT\0` (`factotum/src/vault.rs:8,40,539`, `vault/identity/tests.rs:558`, `meshsetup/tests/provisioning.rs:202`, `enroll/src/lib.rs:11`), `R9CRL\0\0\0`/`R9US` canonical comments (`factotum/src/login.rs:6`; `domctl/src/issue.rs:177`; `roadssrv/src/types.rs:4,99`; `meshsetup/src/directory.rs:1`; `r9-rbac/src/membership.rs:4`; `membership/writer.rs:26`; `fossilsrv/src/policy.rs:60`; `port/src/mesh.rs:213`; `crypto/src/identity/credential.rs:171,305`; `crypto/src/identity.rs:1`; `crypto/src/identity/directory.rs:1`) are canonical magics/labels, excluded by contract from old identifiers.
- `PermMask::ALL_V1` (`sys/src/lib/r9-rbac/src/lib.rs:62,96` and all call sites/tests) is the canonical 16-bit full permission mask (WP0 `rbac.md` bits 0..=12); it is not a legacy alias despite `ALL_V1` appearing in the Appendix C.4 search. Keep unless owner explicitly renames the constant.
- `R9_PHASE_RESTART2` (`nix/gates/mesh-discovery-x64.sh:72`, `a64.sh:83`, `gates/nix/mesh-discovery-{x64,a64}.nix:43`) is gate phase "restart 2", not factotum `start2`.
- `R9CR` at `x86_64/src/platform/q35/acpi.rs:1016` is an ACPI creator ID (independent namespace), not the retired CRL magic.
- `tools/check-docs-terminology.py:27-45,128-138` and `tools/tests/test_check_docs_terminology.py` intentionally enumerate retired tokens to enforce WP7; `tools/perm-suites/src/fixture.rs` / `README.md` use canonical `R9RBAC\0\0`, `R9US`, `R9MC`, `R9CRED\0\0`, `R9CRL\0\0\0` and `ALL_V1`; accepted.
- `sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs:17,19` comment mentions canonical `R9VAULT` and rejection rationale; `roadssrv/src/types.rs:6`, `r9-roads/src/wire.rs:4`, `factotum/src/vault/identity.rs:2` are rejection-rationale comments; accepted or reworded with comment cleanup.
