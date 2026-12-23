# `gates/installer` — installer host checks and acceptance fixtures

Host-side gates and fixture validation for the Raspberry Pi 4B first-boot
installer and guided mesh provisioning work. These scripts are deterministic
and **host-only**: they do not claim a QEMU guest, network, or bare-metal
Raspberry Pi pass.

Authoritative design and operator docs:

- [`docs/installer/README.md`](../../docs/installer/README.md)
- [`docs/installer/networking-and-remote-packages.md`](../../docs/installer/networking-and-remote-packages.md)
- [`docs/installer/destructive-reset.md`](../../docs/installer/destructive-reset.md)
- [`docs/installer/mesh-enrollment-and-r9term.md`](../../docs/installer/mesh-enrollment-and-r9term.md)
- [`docs/installer/acceptance.md`](../../docs/installer/acceptance.md)

```
gates/installer/
├── README.md
├── validate-fixtures.sh   docs/fixture contract validation (host)
├── host-checks.sh         focused host cargo tests + fixture validation
└── composed-checks.sh     host dry-run composition/secret/determinism checks
```

The two `.tsv` fixtures live under
[`xtask/fixtures/installer/`](../../xtask/fixtures/installer/):

- `acceptance-checklist.tsv` — host (`automated`), composed
  (`pending-integration`), and bare-metal (`pending-hardware`) acceptance rows
  covering first-boot, factory-reset, remote packages, networking, GUI/layout,
  and mesh enrollment/r9term.
- `negative-matrix.tsv` — negative conditions, required behavior, and
  preserved state/recovery.

## Usage

From the repository root:

```sh
gates/installer/validate-fixtures.sh
gates/installer/host-checks.sh
gates/installer/composed-checks.sh
```

All three accept `-h`/`--help` and exit zero on success. `host-checks.sh` runs:

1. `validate-fixtures.sh` — required docs/scripts exist, docs contain the
   documented safety terms, TSV headers/rows are well-formed, every fixture ID
   appears in `docs/installer/acceptance.md`.
2. `cargo check --manifest-path xtask/Cargo.toml`.
3. `cargo test -p xtask testuser::tests` — `inst` is listed in `USER_CORES` and
   `USER_SHELLS`.
4. `cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml` —
   installer unit/integration tests (including the added safety tests).
5. `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --test cli`
   — non-destructive install/switch/rollback regression (skip with
   `R9_SKIP_R9_REBUILD=1`).

On macOS `host-checks.sh` exports `TMPDIR=/tmp` when writable because existing
installer CLI tests place a fake `r9-rebuild` path in `temp_dir()` and the
kernel's safe `argv` ceiling is 96 bytes; long default macOS temp paths would
otherwise make those pre-existing tests fail. `composed-checks.sh` builds the
host `inst` binary through `cargo run --quiet` and runs non-destructive
`--dry-run --non-interactive` standalone and join staging, deterministic
restaging, secret-marker scans, a fake-rebuild non-invocation check, and
negative CLI refusal checks.

## What remains pending

Composed QEMU/guest gates and bare-metal Pi/client evidence require the
implementing branches (WS-A/WS-B/WS-C/WS-D/WS-E/WS-G) and real hardware. Exact
commands and expected evidence are in
[`docs/installer/acceptance.md`](../../docs/installer/acceptance.md); the
fixture rows marked `pending-integration`/`pending-hardware` must not be
reported as passed from host checks alone.
