# Minimega Common Fixtures

**Version:** `minimega.fixtures.common.v1`
**Guest assertion API:** [`../../guest/README.md`](../../guest/README.md) (`minimega.guest-api.v1`)

Frozen common persona, group, certificate-metadata, image-role, topology,
policy-source, and discovery-relay fixture interfaces shared by the M2
vertical slices (`perm.pair-share` and `disc.relay-flood`) and later scenario
drivers. All loaders verify `manifest.json` SHA-256 hashes before reading data
and fail closed on mismatch.

## Layout

```text
gates/minimega/fixtures/common/
  manifest.json                       # frozen SHA-256/size manifest
  api.py                              # stdlib-only loaders and validators
  README.md
  data/
    personas.json                     # personas, UIDs, groups masks, node mapping
    groups.json                       # 64-bit group registry + retired variants
    certs.json                        # authority/leaf metadata shape (no signing)
    image_roles.json                  # registry imageRoles mirror + requirements
    topologies.json                   # mesh-13/12, single, relay-4 metadata
    policies/
      pair_share.nix                  # canonical lab RBAC Nix source
      team_explicit_deny.nix          # explicit-deny team policy Nix source
      discovery_relay.json            # relay flood/hop/duplicate/ACL settings
  examples/
    pair_share_guest.rc               # guest marker skeleton (fails unimplemented probes)
    relay_flood_guest.rc              # guest marker skeleton (fails unimplemented probes)
```

`manifest.json` hashes every file under `data/` and `examples/`. A modified
file (`manifest-hash-mismatch`), missing file (`manifest-missing-file`), extra
unlisted file under those directories (`manifest-unlisted-file`), wrong size
(`manifest-size-mismatch`), or invalid manifest (`invalid-manifest`) raises
`FixtureError` with a named `code`.

## Host API (`gates/minimega/fixtures/common/api.py`)

Stdlib-only. Import from the repository root with `gates/minimega` on
`sys.path`:

```python
from fixtures.common import api as fixtures
```

Constants: `FIXTURES_COMMON_VERSION = "minimega.fixtures.common.v1"`,
`REQUIRED_GROUPS`, `REQUIRED_PERSONAS`, `PERSONA_NODES`,
`REQUIRED_IMAGE_CAPABILITIES`, `REQUIRED_IMAGE_ROLES`, `POLICY_FILES`,
`CANONICAL_RELAY_CHAIN`.

Manifest functions:

- `load_manifest(root=None) -> dict` — parse/validate `manifest.json` structure.
- `verify_manifest(root=None) -> dict` — verify SHA-256/size of every listed
  file and reject unlisted files under `data/` and `examples/`.

Loaders (each calls `verify_manifest` first):

- `load_personas(root=None) -> dict`
- `load_groups(root=None) -> dict`
- `load_certs(root=None) -> dict`
- `load_image_roles(root=None) -> dict`
- `load_topologies(root=None) -> dict`
- `load_discovery_relay(root=None) -> dict`
- `load_policy_source(name, root=None) -> str` — `name` is `pair_share`
  (aliases `pair-share`, `pair_ab`) or `team_explicit_deny`
  (alias `team-explicit-deny`).
- `load_policy_fixture(name, root=None) -> dict` — loads and validates;
  returns `{name, path, source, summary}`.

Validators (raise `FixtureError(code, message)`):

- `validate_groups(data) -> dict` — canonical masks/bits, `pair_ab = 0x0004`,
  `pair_lm = 0x0040`, dynamic allocation metadata, retired variants absent.
- `validate_personas(personas, groups, certs) -> dict` — locked UIDs, domains,
  group masks, node mapping, certificate metadata consistency.
- `validate_image_roles(data, registry=None) -> dict` — every role requires
  `dev_vport`, `r9-cc`, `writable-/tmp`, `ccAgent:always`, `ccAgent` service,
  writable `/tmp`, and `services.ccAgent.enable = "always"`. If `registry` is
  supplied (full parsed `registry.nix` JSON or its `imageRoles` object), all
  role names/fields must match exactly.
- `validate_topologies(data, *, canonical_nodes=None, compatibility12=None)`
  — canonical lists, mesh-13/mesh-12 consistency, relay-4 A-B-C-D chain.
- `validate_policy_source(source, *, name="pair_share") -> dict` — structural
  semantics of the lab RBAC Nix source (no compile/sign).
- `validate_discovery_relay(relay) -> dict` — relay settings consistency.
- `validate_policy_fixtures(root=None) -> dict` — all policies + discovery relay.
- `validate_all(root=None) -> dict` — manifest + all fixture validations +
  cross-consistency (node role map covers canonical nodes, persona nodes are
  canonical).
- `cross_check_registry(registry_json, root=None) -> dict` — compares fixture
  topology/image-role metadata with `nix eval --json --file
  gates/minimega/registry.nix` output; fails `registry-mismatch`.

Error codes: `invalid-manifest`, `manifest-missing-file`,
`manifest-unlisted-file`, `manifest-hash-mismatch`, `manifest-size-mismatch`,
`invalid-fixture-json`, `invalid-fixture-path`, `groups-invalid`,
`personas-invalid`, `certs-invalid`, `image-roles-invalid`, `topology-invalid`,
`policy-invalid`, `relay-fixture-invalid`, `registry-mismatch`.

## Canonical personas, groups, and node mapping

Sources: `docs/r9-mesh-permissions-and-test-plan.md` persona table and
`tools/perm-suites/src/fixture.rs` (`DomainAuthority::lab`).

| Persona | UID | Domain | Cert group mask | Groups | Primary node | Extra node |
|---|---:|---|---|---|---|---|
| `glenda` | 1000 | `lab.r9` | `0xffffffffffffffff` | all bits (root authority) | `da01` | — |
| `larry` | 1001 | `lab.r9` | `0x0005` | `dev`, `pair_ab` | `cpu01` | `term01` |
| `curly` | 1002 | `lab.r9` | `0x0005` | `dev`, `pair_ab` | `cpu02` | — |
| `moe` | 1003 | `lab.r9` | `0x0003` | `dev`, `stooges` | `cpu03` | `term02` |
| `bob` | 1004 | `lab.r9` | `0x0008` | `audit` | `cpu04` | — |
| `eve` | 1005 | `lab.r9` | `0x0000` | none | `cpu05` | — |
| `dan` | 1006 | `lab.r9` | `0x002f` | `dev`, `stooges`, `pair_ab`, `audit`, `secops` (`AUTHORITY`) | `da01` | `cpu01` |
| `alice` | 2001 | `partner.r9` | `0x0010` | `archive` (provider slot 1, claims `0x10`) | `cpu06` | — |

Lab leaf certificate metadata serials from `DomainAuthority::lab`:
`larry=101`, `curly=102`, `moe=103`, `bob=104`, `eve=105`, `dan=106`;
`glenda` is root with `kid=1`, `serial=null`; `alice` partner serial `2101`.
`unregisteredLocalUid = 9999`; anonymous UID `0xffffffff`. `certs.json` is
metadata only: **M1 does not compile or sign certificates or policies**;
scenario drivers host-sign via `domctl` at run time.

Group bit registry (`data/groups.json`):

| Group | Bit | Mask |
|---|---:|---|
| `dev` | 0 | `0x0001` |
| `stooges` | 1 | `0x0002` |
| `pair_ab` | 2 | `0x0004` |
| `audit` | 3 | `0x0008` |
| `archive` | 4 | `0x0010` |
| `secops` | 5 | `0x0020` |
| `pair_lm` (dynamic) | 6 | `0x0040` |

Locked decisions enforced by validator/tests:

- `pair_ab` is `0x0004` and remains stable; pair_ab grants Curly read/stat/
  lease_read, never write/append/create/remove/wstat/lease_write.
- Dynamic `pair_lm` is corrected to `0x0040` (old `0x0004` collision is
  explicitly recorded as `retiredVariants` with `present: false`); replacement
  serials Larry 201 / Moe 203, revoking old serials.
- The older symmetric Curly-write team variant is absent
  (`symmetric-curly-team-write`, `present: false`); only the explicit principal
  deny semantics in `pair_share.nix`/`team_explicit_deny.nix` are executable.
- Policy membership vs certificate bits: `stooges` policy membership includes
  Larry, Curly, and Moe, while certificate masks remain per `fixture.rs`
  (`larry=0x05`, `curly=0x05`, `moe=0x03`).

## Policy fixture semantics

`data/policies/pair_share.nix` and `team_explicit_deny.nix` are the canonical
lab RBAC Nix sources (exact semantics from `tools/perm-suites/src/fixture.rs`
`LAB_POLICY` with `larry_in_stooges = true`):

- `groups64 = { dev = 0; stooges = 1; pair_ab = 2; audit = 3; }`.
- `owner_larry`: owner read/write on `/usr/larry`, `/usr/larry/shared_ab`,
  `/usr/larry/private`.
- `pair_ab`: read-only (`walk`, `read`, `stat`, `lease_read`) on
  `/usr/larry/shared_ab`; no write family.
- `owner_moe`: owner read/write on `/usr/moe` and `/usr/moe/collab`.
- `stooges`: inherited grant on `/usr/moe/collab` including write/append/
  create/stat/lease_read/lease_write.
- `principalOverrides."local:1002"` denies Curly
  `write|append|create|remove|wstat` on `/usr/moe/collab`, overriding inherited
  stooges write; `principalOverrides."local:1003"` denies Moe `walk` on
  `/usr/larry/shared_ab`.
- `guest_public` (Eve `local:1005`): `guardrailDeny walk` on `/usr` and
  `/usr/larry/shared_ab`; reads `/pub` only. Anonymous enabled with `permCeiling
  walk|read|stat` and the same guardrail denies. No unauthorized metadata leak:
  unauthorized `Twalk` must yield `Eperm` with zero directory metadata.
- `rbac_admin` on `/adm/ctl` (`walk|read|write|stat`), member `local:1001`.
- Memberships: `pair_ab = local:1001, local:1002`; `stooges = local:1001,
  local:1002, local:1003`; `guest_public = local:1005`.

`data/policies/discovery_relay.json` freezes `disc.relay-flood` settings:
relay-4 chain `A=cpu01 -> B=cpu02 -> C=cpu03 -> D=cpu04`; emitter A with
`hop_limit = 3` (decrement 1 per relay, drop at zero, D does not forward);
MeshBeaconV1 208-byte wire / 144-byte TBS; multicast `239.9.9.9!9999` TTL 2;
duplicate suppression window 60 s keyed on `(node_id, nonce)` with duplicate
drop at C; loop prevention and per-emitter rate limiting; group ACL requires
`pair_ab` mask `0x0004` else `Eperm`.

## Image role requirements

`data/image_roles.json` mirrors `registry.nix` `imageRoles` names
(`minimega-control`, `minimega-da`, `minimega-fossil`, `minimega-venti`,
`minimega-cpu`, `minimega-gpu`, `minimega-term`). Every role requires:

- capabilities `dev_vport`, `r9-cc`, `writable-/tmp`, `ccAgent:always`;
- writable `/tmp`;
- service `ccAgent` enabled always (`services.ccAgent.enable = "always"`).

`nodeRoleMap` maps the 13 canonical nodes to default roles (`da01` →
`minimega-da`, `fossil01` → `minimega-fossil`, `venti01..03` →
`minimega-venti`, `cpu01..06` → `minimega-cpu`, `term01..02` →
`minimega-term`); `minimega-gpu` remains available for GPU/Venus venues.

## Topologies

`data/topologies.json` carries the same canonical 13-node superset and 12-node
compatibility profile as `registry.nix` (`canonicalNodes` /
`compatibility12Profile`, without divergent hardcoded ordering) plus `single`
(`cpu01`), `mesh-13`, `mesh-12` (omits `term02`), and `relay-4` (A-B-C-D =
`cpu01..cpu04`, linear edges). Tests lock the canonical lists offline and
optionally cross-check live `nix eval` output via
`MINIMEGA_CHECK_NIX=1` and `cross_check_registry`.

## Guest examples

`examples/pair_share_guest.rc` and `examples/relay_flood_guest.rc` are
skeletons using `minimega.guest-api.v1` (`../../guest/lib.rc`). They document
persona/group/topology expectations and define `probe_*` hooks that return
`/bin/false` until the M2.2/M2.3 drivers replace them with real probes; running
them as-is produces named `probe-unimplemented` FAIL assertions, never
unsupported PASS claims. Stage the library at
`/tmp/miniccc/files/lib/minimega-guest-api.rc` and the example under
`/tmp/miniccc/files/scripts/` before executing `/bin/rc <script>` via native
`cc exec`.

## Tests

Run from the repository root:

```sh
python3 gates/minimega/tests/guest/test_guest_api.py
python3 gates/minimega/tests/guest/test_fixtures.py
```

Both are stdlib-only and offline. The fixtures test embeds the canonical
registry node/role expectations so it passes without Nix; set
`MINIMEGA_CHECK_NIX=1` to also run `nix eval --json --file
gates/minimega/registry.nix` and compare through `cross_check_registry`.
