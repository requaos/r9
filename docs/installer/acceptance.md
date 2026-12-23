# Installer acceptance checklist and negative test matrix

This page records the verification layers for the first-boot installer and
mesh enrollment work, the exact host checks available now, the composed checks
that become runnable as the implementing workstreams land, and the bare-metal
Pi/client evidence that remains **hardware-pending**. Machine-readable copies
of the tables live in:

- [`xtask/fixtures/installer/acceptance-checklist.tsv`](../../xtask/fixtures/installer/acceptance-checklist.tsv)
- [`xtask/fixtures/installer/negative-matrix.tsv`](../../xtask/fixtures/installer/negative-matrix.tsv)

Run the host-side gate and fixture validator from the repository root:

```sh
gates/installer/host-checks.sh
gates/installer/composed-checks.sh
gates/installer/validate-fixtures.sh
```

`host-checks.sh` runs focused host tests; `composed-checks.sh` composes
non-destructive `inst --dry-run` configurations and checks staged Nix safety.
Neither claims a QEMU guest or bare-metal pass.

## 1. Status vocabulary

| Plane | Meaning now |
| :--- | :--- |
| `host` | Deterministic host checks runnable in this branch (`automated`). |
| `composed` | QEMU guest/composed acceptance that requires WS-A/WS-B/WS-C/WS-D/WS-E/WS-G implementations to land (`pending-integration`). |
| `bare-metal` | Raspberry Pi 4B + serial console + macOS/Linux desktop run (`pending-hardware`). **No bare-metal pass is claimed.** |

## 2. Acceptance checklist

IDs match the TSV fixture. Commands/evidence are summarized here; the fixture
carries the full procedure/evidence columns.

### Host checks (automated now)

- **A01** — Installer host safety tests pass:
  `cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml`.
  Evidence: all unit/integration tests pass, including dry-run stages no
  inline secret material and dry-run never invokes `r9-rebuild`.
- **A02** — `inst` is in the standard userland test and shell lists:
  `cargo test -p xtask testuser::tests && cargo check --manifest-path xtask/Cargo.toml`.
  Evidence: `inst` listed in `USER_CORES` and `USER_SHELLS`; preflight finds
  `Cargo.toml`, `src/lib.rs`, `src/main.rs`.
- **A03** — Non-destructive `r9-rebuild` CLI stays green:
  `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --test cli`.
  Evidence: install/switch/rollback CLI tests pass without wiping identity.
- **A04** — Host dry-run composition:
  `gates/installer/composed-checks.sh`. Evidence: standalone and join dry-runs
  produce valid staged Nix deterministically with no secret markers and no
  fake rebuild invocation.
- **A05** — Documentation/fixture contract:
  `gates/installer/validate-fixtures.sh`. Evidence: required docs, scripts,
  checklist and negative-matrix fixture structure valid.

- **A32** — Factory-reset staging and reset primitives:
  `TMPDIR=/tmp cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml --test factory_flow`
  and `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --test factory_reset`.
  Evidence: `r9-rebuild` accepts the stage produced by `inst` and seeds its
  config/packages/staged mesh identity/vault; bad package signatures never
  invoke the destructive command; full NVRAM erase, old-passphrase rejection,
  real partition/Fossil/Venti formatting, power-loss checkpoints and staged
  mesh/live-genesis identity agreement pass.
- **A33** — Mesh and enrolled desktop login:
  `cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml`,
  `cargo test --manifest-path tools/r9term/Cargo.toml -p r9term-desktop -p r9term-proto`
  and `cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml e2e::`.
  Evidence: idempotent create/invite/activate/verify/join, restrictive modes,
  secret redaction, enrolled handshake presents stored cert/static secret,
  pinned and `profile-v2` unchanged; `enrolled_cpusrv.rs` composes a stored
  desktop enrolled profile against the real cpusrv responder, factotum core,
  sealed Phase 2 and shell launch; real cpusrv e2e handshake suite passes.
- **A34** — Networking and remote package negatives:
  `TMPDIR=/tmp cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml --test network --test remote_pkg`.
  Evidence: per-NIC DHCPv4, IPv6 SLAAC/RA, wired+wireless coexistence, route
  precedence, distinct connectivity stages, signed `R9PKG01` verification,
  bad signature/trust/architecture/BLAKE3/source-tree, unreachable source,
  insufficient space, `.part` resume and manifest verification. The gen-0000
  image stages `nettools` as `ipconfig`/`ip/ipconfig`, and the live backend
  lazily binds `#l`/`#I` to `/net` before configuring interfaces.
- **A35** — GUI/TUI/catalog/layout host coverage:
  `TMPDIR=/tmp cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml --test widget --test gui --test tui --test layout_editor`.
  Evidence: shared catalog/reverse index/provenance/cascade warnings, masked
  secrets, real glyph sprites, desktop review/reset, nine steps, mouse/keyboard,
  pure mock-rio layout normalized geometry/multi-resolution/schema validation.
- **Image build evidence** — `nix build --cores 6 --no-link --print-out-paths
  .#packages.aarch64-darwin.rpi4b-installer-full` and the same command for
  `rpi4b-installer-tiny` succeeded:
  `/nix/store/cgd69w9cg9mvvphysiq8j3srpms3479a-r9-image-arm64-desktop-base-0`
  (`installerMode=full`) and
  `/nix/store/768jyjlxqfa06l811xl9hdjmymfvnimm-r9-image-arm64-desktop-base-0`
  (`installerMode=tiny`), both 1 GiB `root.img`, `installerGeneration=gen-0000`,
  `bootstrap=true`, same publisher key. Inspecting the staged roots confirmed
  both carry `gen-0000/sw/arm64/bin/{inst,factotum,meshsetup,r9-rebuild,nettools,ipconfig,ip/ipconfig}`,
  `installer.manifest` `pkg_pubkey=...`, and no `current`, `install-complete`,
  or `gen-0001`. Full carries `pkgs.idx` + 44 `pkgs-store` blobs; tiny carries
  neither (`mode=tiny`, zero store files), so it must fetch the verified
  remote closure after networking succeeds.
- **Composed QEMU partial evidence** — `R9_ACCEL=tcg nix run .#boot-r9-installer`
  stage 1 passed in 98 s: the paqfs install medium booted, `r9-install-root`
  ran `inst --non-interactive --yes` against a blank virtio-blk Fossil disk,
  `r9-rebuild install` produced `gen-0001` digest
  `45796fbf7fdb195d2aa07d4242b775a9335d10409abdef95ee35771c2699832b`,
  `/n/target/cfg/r9/current` was `gen-0001`, and `BOOT1-INSTALL-OK` was
  captured (`target/gates/installer-r9/installer-r9-boot1.log`). Stage 2
  (target boot through `boot-fossil.paq`) was not completed in the final
  session; full-`gen-0000`/tiny guest rows below remain `pending-integration`.

### First-boot routing (`first-boot`)

- **A06** Composed — pristine image boots `gen-0000` automatically; serial
  evidence shows **Factory installer — erases node on apply** and no
  `cpusrv`/remote listener ready line.
- **A07** Composed — configured `gen-0001` boots normally while a newer
  `gen-0002` exists; installer does not start merely because the generation is
  older.
- **A08** Composed — explicitly selecting `gen-0000` enters the wizard; quitting
  before confirmation leaves partitions/NVRAM/current/users unchanged.
- **A09** Composed — torn `/cfg/r9/current` or missing `install-complete`
  marker routes to `gen-0000`; a torn pointer is never treated as installed.

### Destructive factory reset (`factory-reset`)

- **A10** Composed — cancel before apply preserves the old node.
- **A11** Composed — Nix/dependency validation failure before erase preserves
  the old node.
- **A12** Composed — reinstall on a populated node erases the complete 4 MiB
  NVRAM, generations/current, users/passwords, vaults, mesh identities/
  CA/server/user keys/PSKs/CRLs/tickets, Wi-Fi credentials, service state and
  user data. Old passphrase cannot unseal anything; new commit sequence starts
  at 1; fresh `gen-0001` activates.
- **A13** Composed — power loss at every apply stage: pre-erase leaves old
  node intact; post-erase boots `gen-0000` recovery; never a half-promoted
  generation.
- **A14** Composed — activation failure after erase recovers through
  `gen-0000` only; installer never resurrects old authenticated node.
- **A15** Composed — normal non-destructive install/switch/rollback remain
  green and preserve identity/users/data.

### Remote packages and networking (`remote-packages`, `networking`)

- **A16** Composed — full offline installer completes with no network.
- **A17** Composed — tiny installer verifies signed `R9PKG01` index/trust
  root/architecture/BLAKE3/source tree, shows progress and fetches only the
  selected closure plus kernel/initrd assets.
- **A18** Composed — unreachable source, bad signature/trust root, wrong
  architecture, bad BLAKE3/source tree, insufficient disk space and interrupted
  resume all fail pre-erase; old node untouched; no partial generation.
- **A19** Composed — wired+wireless coexistence, deterministic wired route
  precedence, per-NIC DHCPv4 and per-NIC IPv6 SLAAC/RA (explicitly no stateful
  DHCPv6 claim), and distinct link/association vs IP/DHCP vs gateway/DNS vs
  package-source stages.

### GUI, dependency and layout (`gui-layout`)

- **A20** Composed — mock-rio layout editor move/resize/workspace/z-order/
  keyboard/grid/bounds checks; Save emits schema-valid `startupWindows`
  entries resolving at multiple screen sizes without launching real apps.
- **A21** Composed — dependency inheritance and exact cascade warning naming
  affected services; autostart removal with package; review shows changed
  desktop values and Nix with no secrets; `ERASE` typed confirmation on
  `gen-0000` re-entry.

### Mesh enrollment and r9term (`mesh-enrollment`)

- **A22** Composed — `meshsetup` idempotent create/show/invite/verify/activate;
  secrets `0600`, public `0644`; no secrets in logs/status/args; `activate`
  restores runtime projection before `cpusrv` accepts sessions.
- **A23** Composed — enrolled handshake presents saved certificate/static
  secret, reverse `/mnt/term` session works, reconnect after restart without
  rotation, second client invite leaves first client intact, wrong PSK/CA/
  server pub/malformed URI/mismatched secret refused.
- **A24** Composed — existing pinned and `profile-v2` modes unchanged; mixed
  flags still refused; `Login::Enrolled` is additive.

### Bare-metal evidence (hardware-pending)

The following are **hardware-pending**; execute only when the Pi 4B, serial
console and desktop are available, and record host/composed/bare-metal
evidence separately.

- **A25** Flash and boot `gen-0000` (full or tiny), capture serial evidence at
  `115200 8N1` on GPIO 14 TX / GPIO 15 RX / GND:

  ```sh
  nix run .#mk-rpi4-sdcard -- --config raspi4b --installer full \
    --fetch-firmware --flash /dev/diskN
  nix run .#mk-rpi4-sdcard -- --config raspi4b --installer tiny \
    --fetch-firmware --flash /dev/diskN
  ```

  Expected: default `gen-0000`, installer starts, no normal desktop login, no
  remote listener ready line, UART log captured.

- **A26** Complete all nine wizard steps (new hostname/domain/user/password,
  wired or Wi-Fi networking, desktop settings, services, packages, auto-start
  layout), type `ERASE`, apply, reboot, log in as the new user.

  Expected on Pi:

  ```rc
  cat /cfg/r9/current          # gen-0001 or next free configured generation
  r9-rebuild generations
  r9-rebuild status            # stable; selected services running
  ls /cfg/r9                   # install-complete marker present
  ```

  The marker `/cfg/r9/install-complete` is `R9INSTALL01` + passed gen-NNNN +
  generation digest. Expected:
  new password login succeeds, selected `services.desktop` settings and
  auto-start windows appear in saved workspaces at scaled positions/sizes on
  the real desktop.

- **A27** Select `gen-0000` again, type `ERASE`, reinstall with new
  credentials; old users/data/credentials are gone and old passphrase cannot
  unseal anything.

- **A28** Tiny-image remote acquisition on a real network: verified signed
  `R9PKG01` downloads/progress, selected packages/source work after boot, no
  secrets in Nix/log/URL, pull-network failure before apply leaves old node
  intact.

- **A29** `meshsetup` + desktop enrolled login/reconnect/UART scan:

  ```rc
  # Pi
  meshsetup
  meshsetup verify
  ```

  ```sh
  # macOS/Linux desktop
  tools/r9term/target/release/r9term-desktop enroll --name my-mac
  # paste r9enroll://v1/... URI, confirm six-digit SAS matches Pi
  # reboot Pi, then:
  tools/r9term/target/release/r9term-desktop connect --name my-mac
  ```

  Expected: enrollment/remote rio works; profile dirs `0700`, secret files
  `0600`; `/adm/mesh/glenda.r9/{ca.key,dom.psk,server.x25519}` `0600`; no
  private key or PSK in QR/UART/logs/URLs/argv; reconnect after reboot works
  without key reissue; second client and negative refusals observed.

- **A30** Real wired + Wi-Fi networking: both NICs DHCPv4, per-NIC IPv6
  SLAAC/RA/link-local (no stateful DHCPv6 claim), wired default route preferred
  with wireless fallback, stage-specific failure reporting.

- **A31** Real rio desktop honors review settings and saved `startupWindows`
  on target resolution.

## 3. Negative test matrix

IDs match `negative-matrix.tsv`. Each row states the condition, required
behavior, and preserved state/recovery.

| ID | Area | Condition | Required behavior / recovery |
| :--- | :--- | :--- | :--- |
| N01 | first-boot | Pristine image, no valid `install-complete` marker | Default `gen-0000`; installer starts; no configured promotion/listeners. |
| N02 | first-boot | Configured `gen-0001` boots while `gen-0002` exists | Configured boot; no installer launch merely because older. |
| N03 | first-boot | Select `gen-0000`, no confirm | Wizard only; no mutation; old node intact. |
| N04 | first-boot | Torn `/cfg/r9/current` | Marker authoritative; route to `gen-0000`. |
| N05 | factory-reset | Cancel before confirmation | No erase/activation; old node intact. |
| N06 | factory-reset | Nix/schema validation failure | Fail in validate/stage; old node untouched/bootable. |
| N07 | factory-reset | Dependency/source closure failure | Fail before erase; no partial generation. |
| N08 | factory-reset | Power loss pre-erase | Old node intact; staging leftovers harmless. |
| N09 | factory-reset | Power loss post-erase/before activation | Boot `gen-0000`; never half-promoted. |
| N10 | factory-reset | Activation health-check failure | Stay on `gen-0000` recovery; no old-node resurrection. |
| N11 | factory-reset | Old passphrase against reinstalled NVRAM | Fails; complete NVRAM gone; new sequence 1. |
| N12 | factory-reset | Shared domain authority/CRL/peers exist elsewhere | Local erase does not revoke shared state; authority-side reset required. |
| N13 | factory-reset | Expect normal `install`/`switch`/`rollback` to wipe | Non-destructive commands preserve identity/users/data; separate factory-reset path. |
| N14 | remote-packages | Remote source unreachable | Package-source stage fails pre-erase; old node untouched. |
| N15 | remote-packages | Bad signature/unknown trust root | Reject index before trusting entries/download/erase. |
| N16 | remote-packages | Wrong architecture | Reject before download/erase. |
| N17 | remote-packages | Bad BLAKE3 blob / source tree | Reject; never execute/realize unverified content. |
| N18 | remote-packages | Insufficient disk space | Fail staging before erase; no format attempt. |
| N19 | remote-packages | Corrupt resumed partial | Re-verify/discard corrupt partial; no unverified execution. |
| N20 | remote-packages | Credentials in URL/log/Nix/index/argv | Forbidden; reject/redact; no secret persisted/leaked. |
| N21 | networking | Wi-Fi association fails/link down | Stage 1 fails; no IP/DHCP/gateway/DNS success claimed. |
| N22 | networking | Wired link up, DHCPv4 no lease | Stage 2 fails; later stages not reported passed. |
| N23 | networking | Gateway unreachable or DNS fails | Stage 3 fails; remote source blocked; local offline install may continue. |
| N24 | networking | Wired+wireless both default routes | Deterministic wired precedence; wireless fallback on wired removal. |
| N25 | networking | Expect stateful DHCPv6 | No stateful DHCPv6 claim; SLAAC/RA and link-local only. |
| N26 | networking | Wi-Fi credential storage/listing/logging | Sealed factotum/vault tuple; ctl masks `!password?`; never Nix/log/argv. |
| N27 | mesh-enrollment | `meshsetup` repeated on existing state | Idempotent; never overwrite/rotate CA/PSK/server key. |
| N28 | mesh-enrollment | Secret in status/list/invite/log | Forbidden; modes `0600`/`0644`; no secret output. |
| N29 | mesh-enrollment | `meshsetup invite` second client | Adds client only; first client unchanged. |
| N30 | mesh-enrollment | Malformed URI / wrong domain / bad cert chain | Refuse before save/connect. |
| N31 | mesh-enrollment | SAS mismatch/rejection | Abort; no saved profile/connection. |
| N32 | mesh-enrollment | Wrong PSK/CA/server pub/mismatched secret | Handshake refused; no empty-cert fallback. |
| N33 | mesh-enrollment | Missing/stale CRL | Fail closed; restore signed current CRL + `meshsetup activate`; never bypass. |
| N34 | mesh-enrollment | Existing pinned/`profile-v2` invocation | Unchanged behavior; mixed/dump flags still refused. |
| N35 | gui-layout | Layout move/resize out of bounds/min size | Clamp/reject to usable on-screen/schema-valid geometry; no real app launch. |
| N36 | gui-layout | Deselect required program with dependent services | Exact warning names all affected services; cascade; reselect restores explicit choices. |
| N37 | gui-layout | Remove package with auto-start entries | Warn and remove/disable entries; no missing-program launch command. |
| N38 | gui-layout | Secret in preview/generated Nix | Must never appear; secrets only protected memory/vault. |

## 4. Evidence separation and remaining blockers

- **Host evidence** can be reproduced now with `gates/installer/host-checks.sh`
  and `gates/installer/composed-checks.sh`; host dry-run success is not guest
  or hardware success.
- **Composed evidence** requires the implementing workstreams' QEMU/guest
  fixtures: WS-A boot routing/gen-0000 marker, WS-D factory reset and
  power-loss injection, WS-G networking/remote package matrix, WS-B/WS-C
  catalog/GUI/layout, WS-A/WS-B/WS-E mesh enrollment and r9term enrolled handshake,
  and the existing two-stage installer gate as regression. Rows marked
  `pending-integration` must not be reported as passed until those land.
  Host-level composed seams (stage → verify → seed → genesis, package staging
  negatives, meshsetup, layout editor, enrolled handshake, route/connectivity
  models) are exercised by the focused host suites; guest/QEMU rows remain
  pending until run.
- **Bare-metal evidence** (A25–A31) is **hardware-pending**: no Pi 4B or
  macOS/Linux enrolled-client run is recorded in this branch. Exact commands
  and expected serial/console/rc evidence are above; the implemented flags are
  `--installer full|tiny`, `/cfg/r9/install-complete`, `meshsetup` endpoint
  override (`--address`/`--nic`/`--wireless`/`--wired`) and
  `r9term-desktop enroll --name`/`connect --name`.
