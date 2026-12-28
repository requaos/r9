# Minimega per-run credentials and boot checks

Host-side generator and native-cc guest helpers for fresh per-run mesh
credentials and boot acceptance. Nothing here is baked into node images; the
driver stages public/private material through native minimega `cc` files after
the guest's factotum is running and `/tmp` is writable.

## Files

- `api.py` — `generate_bundle()` (uses host `domctl init-ca/gen-node/
  issue-cert`), `CredentialBundle`, `provision_keys()`,
  `provision_bundle_node()`, `expected_boot_profile()`, and
  `run_boot_acceptance()`.
- `generate.py` — CLI generator: prints the redacted public summary JSON;
  `--private-out DIR` writes the private bundle (0700 directory, 0600 feeds,
  CA key, `dom.psk`, CRL, public certs) and refuses evidence paths.
- `guest/provision-keys.rc` — staged guest script that installs staged key
  lines into `/mnt/factotum/ctl`, removes the feed file, and refuses/checks
  plaintext private fields. It never prints key values.
- `guest/accept-boot.rc` — staged boot acceptance oracle emitting
  `BOOTCHECK1 PASS|FAIL <check> <detail>` lines and `BOOTCHECK1 SUMMARY`.
- `tests/test_credentials.py` — host tests for fixture metadata, certificate
  inspection via `domctl inspect`, fresh per-run material, redaction,
  provisioning staging/cleanup, and boot-profile parsing.

## Host API for drivers

Add `gates/minimega` to `sys.path` (the snapshot scenario drivers already add
both the repo root and `gates/minimega`) and import:

```python
from credentials import api as creds

# Once per attempt (fresh CA, PSK, node keys, persona keys, relay keys).
bundle = creds.generate_bundle(domctl=os.environ.get("R9_DOMCTL"))

# Pair-share (perm.pair-share): nodes fossil01, cpu01, cpu02, cpu03, cpu05.
for node in ("fossil01", "cpu01", "cpu02", "cpu03", "cpu05"):
    creds.provision_bundle_node(ctx.cc, bundle, "pair-share", node)
    checked = creds.run_boot_acceptance(
        ctx.cc, node, "pair-share", forbidden_values=bundle.secret_values()
    )
    assert checked.passed, checked.summary

# Relay flood (disc.relay-flood): nodes cpu01, cpu02, cpu03, cpu04.
for node in ("cpu01", "cpu02", "cpu03", "cpu04"):
    creds.provision_bundle_node(ctx.cc, bundle, "relay-flood", node)
    checked = creds.run_boot_acceptance(
        ctx.cc, node, "relay-flood", forbidden_values=bundle.secret_values()
    )
    assert checked.passed, checked.summary
```

`experiment` accepts either the registry ID (`perm.pair-share`,
`disc.relay-flood`) or the short form (`pair-share`, `relay-flood`).

Lower-level helpers:

- `bundle.feed_for_node(experiment, node) -> str` returns the private ctl feed
  (for `provision_keys(ctx.cc, node, feed)`).
- `bundle.identity_for_node(experiment, node) -> Identity` exposes public
  identity metadata (`serial`, `uid`, `groups`, `flags`, `static_pub_hex`,
  `node_id_hex`, `sign_pub_hex`, `cert_hex`); the private seed is only via
  `identity.seed_hex` and is excluded from `repr` and all public JSON.
- `bundle.public_summary()` and `bundle.redacted_feed(name)` are safe for
  evidence; private `!priv`/`!sign`/`!psk` values are replaced with `?`.
- `bundle.ca_seed_hex`, `bundle.psk_hex` are private; `bundle.ca_pub_hex`,
  `bundle.ca_line`, `bundle.revoked_crl` are public/mesh material.
- `bundle.forbidden_values` equivalent is `bundle.secret_values()` (CA seed,
  PSK, and every identity seed) for leak checks.

`provision_keys()` requires a `CcClient`-shaped object
(`stage_text(node, content, rel, mode=...)`, `exec(node, argv,
timeout=...)`, optionally `.venue` for host staging cleanup) or a
`BoundNodeCc`/`GuestSession`-shaped object (`stage_file(rel, bytes)`,
`exec(command, timeout=...)`). `DriverContext` is unwrapped via `ctx.cc`.

## Credential bundle contract

Fresh on every `generate_bundle()` call: `lab.r9` CA (`kid=1`, `epoch=1`,
empty `revoked.roar`), domain PSK, and a private key per identity. No two
identities share a private key; persona certificates use the exact fixture
UID/groups/serial/flags from `tools/perm-suites/src/fixture.rs` and
`gates/minimega/fixtures/common`.

| Identity | Kind | Node | serial | uid | groups | flags | factotum role |
|---|---|---|---:|---:|---|---|---|
| `fossil01` | fossil node | fossil01 | 110 | 0 | `0x0` | `NODE` | server |
| `larry` | persona | cpu01 | 101 | 1001 | `0x5` | `NODE,USER` | client |
| `curly` | persona | cpu02 | 102 | 1002 | `0x5` | `NODE,USER` | client |
| `moe` | persona | cpu03 | 103 | 1003 | `0x3` | `NODE,USER` | client |
| `bob` | persona | cpu04 | 104 | 1004 | `0x8` | `NODE,USER` | client |
| `eve` | persona | cpu05 | 105 | 1005 | `0x0` | `NODE,USER` | client |
| `relay-a` | relay server | cpu01 | 111 | 0 | `0x0` | `NODE` | server |
| `relay-b` | relay client | cpu02 | 112 | 0 | `0x0` | `NODE` | client |
| `relay-c` | relay client | cpu03 | 113 | 0 | `0x0` | `NODE` | client |
| `relay-d` | relay client | cpu04 | 114 | 0 | `0x0` | `NODE` | client |

Node feeds (`key proto=...` lines):

- `fossil01` (3): `mesh_ca`; domain `mesh_peer dom=lab.r9 !psk=...` (no
  `node=`); certified `mesh_id role=server !priv=... cert=...`.
- `larry`/`curly`/`moe`/`bob`/`eve` (4): `mesh_ca`; domain `mesh_peer !psk`;
  authenticated fossil peer `mesh_peer dom=lab.r9 node=<fossil-node>
  rs=<fossil-static-pub> sign=<fossil-sign-pub> cert=<fossil-cert> !psk=...`;
  own certified `mesh_id role=client !priv=... cert=...`.
- `relay-a` (3): `mesh_ca`; domain `mesh_peer !psk` (responder PSK);
  certified `mesh_id role=server !priv=... cert=...`. Pass
  `bundle.identity("relay-a").serial` (111) to `beacon -s`.
- `relay-b`/`relay-c`/`relay-d` (3): `mesh_ca`; relay A peer `mesh_peer
  dom=lab.r9 node=<relay-A-node> rs=<relay-A-static-pub>
  sign=<relay-A-sign-pub> cert=<relay-A-cert> !psk=...`; own certified
  `mesh_id role=client !priv=... cert=...`.

## Native-cc provisioning flow

`provision_keys()` stages:
- `/tmp/miniccc/files/credentials/provision-keys.rc` (0755, no secrets)
- `/tmp/miniccc/files/credentials/<node>/feed` (0600, private key lines)

then executes `/bin/rc /tmp/miniccc/files/credentials/provision-keys.rc
/tmp/miniccc/files/credentials/<node>/feed <line-count>`. The guest script
installs each line to `/mnt/factotum/ctl` with `echo ... >`, deletes the feed
file on every exit path, checks the line count and masked private fields, and
prints only `provision-keys: ok lines=N` or a redacted failure. The host
helper best-effort removes the namespace staging copy
`<files_root>/<namespace>/credentials/<node>` in a `finally` block. Private
feeds are never written to attempt evidence.

## Boot acceptance

`guest/accept-boot.rc` takes
`<node> <profile> <nics> <mesh_id_role> <peer_mode> <peer_count>
<iface=address ...>` and checks:

- exact `/dev/sysname` == node;
- required `/net/ipifc`, `/net/ipifc/clone`, `/net/ipselftab`,
  `/net/udp/clone`, `/net/ether0`, and `/net/ether1` when `nics=2`;
- exact non-loopback IPv4 set in `/net/ipselftab` equals the expected
  addresses, each address appears in the matching `/net/ipifc/*/status`
  device entry (per-interface address/egress map for relay listeners);
- exactly one certified `mesh_id` with `dom=lab.r9`, expected role, 304-hex
  `cert=`, masked `!priv?`; expected `mesh_peer` count and domain-PSK /
  fossil-peer / relay-A-specific-peer shapes (`node=` 32 hex, `rs=` 64 hex,
  `sign=` 64 hex, `cert=` 304 hex, `!psk?`);
- no plaintext `!priv=`, `!psk=`, or `!sign=` in `/mnt/factotum/ctl`.

`run_boot_acceptance()` stages/runs the script and parses `BOOTCHECK1`
records into `BootCheckResult` (`passed`, `checks`, `summary`). It does not
retain stdout in evidence; callers should log only `summary`/check names.

## Network map enforced by the node images

The static addresses are in `gates/minimega/images/nodes/*.nix` and generated
by the `r9-network` activation hook. Space-separated CIDRs on `ipv4.address`
are supported by r9-rebuild and configure multiple addresses on one interface
in declaration order.

| Experiment | Node | NICs / addresses |
|---|---|---|
| pair-share (VLAN 120) | fossil01 | ether1 `10.120.0.10/24` (ether0 storage `ipv4="none"`) |
| pair-share | cpu01 | ether0 `10.121.0.1/24` then `10.120.0.11/24` |
| pair-share | cpu02 | ether0 `10.121.0.2/24` then `10.120.0.12/24` |
| pair-share | cpu03 | ether0 `10.122.0.3/24` then `10.120.0.13/24` |
| pair-share | cpu05 | ether0 `10.120.0.15/24` |
| relay-flood | cpu01 (A) | ether0 `10.121.0.1/24`, `10.120.0.11/24` |
| relay-flood | cpu02 (B) | ether0 `10.121.0.2/24`, `10.120.0.12/24`; ether1 `10.122.0.2/24` |
| relay-flood | cpu03 (C) | ether0 `10.122.0.3/24`, `10.120.0.13/24`; ether1 `10.123.0.3/24` |
| relay-flood | cpu04 (D) | ether0 `10.123.0.4/24` |

`fossil01` is the 9P endpoint `10.120.0.10:564` for the pair-share slice.
The relay address is added before the pair-share address on shared `ether0`
interfaces so beacon/discovery endpoint selection sees the relay address
first.
