# Installer networking and remote packages

This guide covers the networking and package-acquisition contract used by the
first-boot installer and by the tiny network-only image. It explains per-NIC
addressing, wired/wireless coexistence, the separate connectivity stages, local
versus signed remote package sources, the pre-erasure verification guarantees,
and failure behavior.

Authoritative design:
[`RASPI4B-FIRST-BOOT-INSTALLER-PLAN.md`](../../.planning/desktop-milestone/RASPI4B-FIRST-BOOT-INSTALLER-PLAN.md)
(sections 4–5, WS-G); package format:
[`r9pkgs/README.md`](../r9pkgs/README.md); multi-NIC/Wi-Fi interface contract:
[`netmgr-and-startup-layout-contract.md`](../netmgr-and-startup-layout-contract.md).

> **Implementation.** The networking model/live seam is `inst::network`
> (per-NIC DHCPv4/static IPv4, per-NIC IPv6 SLAAC/RA, Wi-Fi via netmgr/factotum
> wire formats, route precedence, staged connectivity checks). Remote package
> staging is `inst::remote_pkg` (signed `R9PKG01` verification, BLAKE3/source
> tree checks, `.part` resume, atomic rename, `.r9-install-stage.lock`, free
> space checks). Staged files are `pkgs.idx`, `pkgs-store/<64hex>` and
> `pkgs.verified`; the trusted key comes from `system.pkgIndexPubkey` or
> `--package-pubkey`, never from the untrusted index alone. The gen-0000 image
> stages `nettools` as `/bin/ipconfig` and `/bin/ip/ipconfig`; `LiveNetwork`
> lazily binds `#l` and `#I` to `/net` (and brings up loopback) when it first
> configures interfaces, so the installer starts no network listeners or
> eager network devices during boot.

## 1. Per-NIC IPv4 and IPv6

The Raspberry Pi 4B profile defines two interfaces:

- `ether0` — wired GENET Ethernet;
- `ether1` — BCM43455 SDIO Wi-Fi (when the BCM43455 firmware blobs are present;
  missing firmware degrades to Ethernet-only without panicking).

The wizard enumerates wired and wireless interfaces with link/address status
using the existing multi-NIC controller (`#l`/`/net/etherN`, `netmgr`
backends) rather than adding a second network stack. Selecting Wi-Fi uses scan,
SSID, security mode (`open|wpa2|wpa3`) and password entry; the credential is
stored through the factotum Wi-Fi tuple contract
(`proto=pass service=wifi essid=... user=wifi !password=...`) after being
entered into protected memory, never in Nix, previews, logs, URLs or argv.

### IPv4: per-NIC DHCPv4

- DHCPv4 is enabled by default on both wired and wireless interfaces.
- Each NIC is configured independently in `networking.interfaces.<iface>`:
  - default `ipv4 = "dhcp"` obtains a lease for that interface;
  - `ipv4 = "none"` leaves that NIC without an IPv4 address;
  - static IPv4 uses `{ address = "a.b.c.d/prefix"; gateway = "a.b.c.d"; }`.
- DHCP client state is scoped per interface; a lease or failure on one NIC does
  not overwrite another NIC's address or default route.
- Optional static address, gateway and DNS fields are available per interface
  / globally (`networking.nameservers`, `networking.ndb.extraLines`).

### IPv6: per-NIC SLAAC/RA — no stateful DHCPv6 claim

IPv6 configuration is **per-NIC SLAAC/RA** (stateless address
autoconfiguration from router advertisements, plus link-local addressing for
MeshBeaconV1 discovery). The default profile keeps IPv6 link-local discovery
enabled on both `ether0` and `ether1`, and `networking.ipv6.slaac` defaults to
`true` globally.

The installer does **not** claim or implement stateful DHCPv6. There is no
DHCPv6 address assignment, DHCPv6 prefix delegation or stateful DHCPv6 server
path in this flow. Do not describe or test IPv6 behavior as DHCPv6; expected
evidence is a SLAAC address derived from an RA and/or link-local address, and
the per-NIC `ipv6LinkLocal`/global SLAAC declarations.

> **Schema note.** The Nix schema exposes `networking.ipv6.slaac` (global
> boolean) and `networking.interfaces.<nic>.ipv6LinkLocal` per NIC; the
> installer network model and live controller carry per-NIC SLAAC/RA state
> (`NicConfig.ipv6_slaac` / `ipv6_ra`) and apply it per interface. This does
> not change the no-stateful-DHCPv6 boundary.

## 2. Wired and wireless coexistence and route precedence

Both interfaces may be up during installation and after boot. The wizard does
not force an either/or choice:

- wired `ether0` and wireless `ether1` can both carry IPv4 DHCP leases and
  per-NIC IPv6 SLAAC/RA addressing simultaneously;
- wireless association is attempted only for a selected SSID/security mode and
  reports its own state (`disconnected`, `scanning`, `associating`,
  `connected`) from `/net/etherN/wifistatus`;
- Wi-Fi credentials remain sealed in factotum/vault state as
  `proto=pass service=wifi ...`; ctl listings mask the private password as
  `!password?`, and logs/RPC replies do not print the secret.

Deterministic route precedence:

- when both wired and wireless have a usable default IPv4 route, the wired
  interface is preferred for the default route; wireless is the fallback;
- where an interface is configured with a static gateway or explicit route
  policy, that policy participates in the deterministic precedence resolution
  rather than whichever DHCP reply arrived last;
- the exact route metric/NDB rendering is finalized with WS-G; acceptance tests
  check that a dual-up wired+wireless setup selects the wired default route and
  that removing the wired route falls back to wireless without stale route
  state.

`meshsetup` (see [mesh-enrollment-and-r9term.md](mesh-enrollment-and-r9term.md))
defaults its CPU endpoint to the Pi's current wireless IPv4 address and port
`17010`, with an override for another NIC/address.

## 3. Connectivity stages are distinct

The wizard and package client report **four separate stages**. A later stage
must never be shown as passing just because an earlier stage passed.

| Stage | What is checked | Failure meaning |
| :--- | :--- | :--- |
| 1. Link / association | Wired link state, or Wi-Fi association state `connected` with `link=up` for the selected SSID/security. | No link or association. No IP/DHCP/gateway/DNS/package result is claimed yet. |
| 2. IP / DHCP | A per-NIC IPv4 address/lease or static address is under the interface, and IPv6 SLAAC/RA/link-local state is visible for that NIC. | No usable address on the selected path; do not proceed to gateway/DNS checks. |
| 3. Gateway / DNS | A default gateway is selected by the deterministic route precedence and is reachable; DNS resolution works through `networking.nameservers`/DHCP-provided resolvers (when using a hostname remote source). | Routing or name resolution failure. A local offline full install may still proceed; a remote package source cannot be checked. |
| 4. Package source | Selected remote source is reachable and the signed index/architecture/blob/source-tree verification succeeds. | Staging failure for a remote/tiny install; old node remains untouched. Not a partial generation. |

Examples of distinct evidence:

- Wi-Fi `state=associating` with `link=down` is a **stage 1** failure even if an
  old lease file exists; the wizard must not claim IP/DHCP success.
- A wired `link=up` interface with no DHCP lease/static address is a **stage 2**
  failure; gateway/DNS/package checks are not run as if they passed.
- A lease/DNS failure on a hostname-based remote source is a **stage 3**
  failure, reported before any package download/signature result.
- An unreachable HTTPS/Venti source or bad signature after network success is
  a **stage 4** staging failure.

The installer may use networking for joining a domain and downloading packages,
but starts no remote CPU/export listeners.

## 4. Package sources

### Local catalog/cache (full installer)

The full installer carries the default package set locally and can install
without any network. Package selection still resolves the service/package/
source-tree closure and validates the generated Nix (`r9-nixcfg`). The local
package/source store is treated as untrusted input to verification: selected
blobs and source trees must be present and match their expected architecture
and BLAKE3 content address before realization. Local mode does not require
connectivity stage 4.

### Remote signed `R9PKG01` index (tiny installer or explicit choice)

The tiny installer carries only the kernel/drivers, minimal GUI/TUI assets,
`inst`, `r9-rebuild`, `meshsetup`, networking support and the remote package
client. The user may select a remote index/source or accept the default. The
package client:

- supports **HTTPS first**, with Venti/content-addressed transport as an
  optional compatible backend;
- downloads only the selected package/source closure, including required
  kernel/initrd assets, not the whole repository;
- verifies the index signature/trust root, package architecture, and every
  blob's BLAKE3 digest and source-tree content address before realization;
- uses an atomic resumable cache with free-space checks and never executes
  unverified content;
- never places credentials in URLs, logs, Nix or the package index;
- treats unreachable, invalid or unverifiable remote state as a staging
  failure, never as permission to continue with a partial generation.

The canonical `R9PKG01` record carries `magic = "R9PKG01"`, architecture
(`amd64` / `arm64`), `created_unix`, sorted entries `(name, version,
venti_score_hex64, layer, bins[], tree_root)` and a 64-byte Ed25519 signature
over the canonical body. `system.pkgIndex` selects the local index path or
`/n/dom/<dom>/pkgs/<arch>.idx`; the wizard selects local vs remote source. The
trust anchor is `system.pkgIndexPubkey` (falling back to the existing
mesh root CA pin for legacy images) or explicit `--package-pubkey`. The
remote client is `inst::remote_pkg` (`PackageSource::local/venti/remote`,
`stage_packages`, `verify_staged_packages`), with HTTPS through the existing
rustls stack and an injectable local/Venti source for tests.

#### Verification requirements

1. **Trust root and signature.** Verify the Ed25519 signature over the
   canonical index body against the configured trust root (the domain/authority
   root CA public key, never a key supplied only by the untrusted index).
   Reject unknown key IDs, malformed signatures, wrong domains or a downgraded
   unsigned index before trusting any entry.
2. **Architecture.** The index architecture must match the target generation
   architecture (`arm64` for `aarch64`, `amd64` for `x86_64`). Reject a wrong
   architecture index before downloading or erasing.
3. **BLAKE3 blobs.** Every selected package blob must match its signed
   64-hex BLAKE3/Venti score. A mismatch, truncated blob or unknown entry is a
   hard failure; unverified bytes are never executed or realized.
4. **Source-tree verification.** Selected source trees and assets are verified
   against their signed `tree_root` content address (and required launch-time
   dependencies such as fonts/wallpapers/initrd entries are included in the
   closure). A bad/missing source tree fails staging.
5. **Closure completeness.** All selected packages, source trees, required
   kernel/initrd assets and dependencies are downloaded and verified before the
   destructive phase. No download, signature, hash, architecture or free-space
   failure may continue to erase.

#### Atomic, resumable cache and free space

- Downloads are content-addressed and staged atomically: write/verify into a
  temporary entry and rename/publish only after complete verification.
- Interrupted transfers may resume from verified partial data; resumed data is
  re-checked against the signed BLAKE3/tree address before use, and corrupt
  partials are discarded rather than trusted.
- Free-space checks cover the full selected closure (packages + source trees +
  kernel/initrd assets + staging/cache overhead) before destructive work
  begins. Insufficient space is a staging failure, not a reason to format and
  hope.
- The cache/index may be retained for future installs, but its contents are
  untrusted until verified for every use; credentials never enter the cache
  metadata or index.

#### Pre-erasure guarantee and failure behavior

All selected packages and source trees must be downloaded and verified **before
the destructive phase begins**. A network, trust, architecture, digest,
source-tree, disk-space or interruption failure before that point:

- leaves the old node, old NVRAM, old users/vaults/data and boot default fully
  intact;
- reports the failed stage/source without printing credentials;
- may leave a resumable cache/partial file for retry, but never a partially
  realized generation or a half-erased node;
- never runs `r9-rebuild factory-reset` or writes the new default generation.

Once the erase begins there is no network dependency: the verified staged
closure and fresh secrets are used for the wipe/format/seed and live genesis
activation. A failure after erase recovers through `gen-0000`
(see [destructive-reset.md](destructive-reset.md)), never by trying to reuse
old state.

## 5. Secrets and logging rules

- Console password, Wi-Fi password, domain PSK, client/server private keys and
  enrollment tickets must never appear in generated Nix, `/cfg/r9` previews,
  serial/UART logs, status files, process arguments, URLs (no
  `https://user:pass@host/...`, token query parameters or credentials embedded
  in a source URL) or the package index/cache metadata.
- Network credentials are entered in masked fields and held in protected
  memory; Wi-Fi credentials are sealed into factotum's vault/projection.
- If a remote source requires authentication at all, that is outside the
  credential-free signed-index contract; do not place credentials in a URL,
  Nix, index or log. The intended tiny-installer path is a public/verified
  signed index over HTTPS or Venti.
- UART/serial capture evidence for acceptance is scanned for secret markers
  (see [acceptance.md](acceptance.md)).

## 6. Verification and negative cases

Host checks and fixtures live in `gates/installer/` and
`xtask/fixtures/installer/`. The negative matrix covers unreachable sources,
bad signature/trust root, wrong architecture, bad BLAKE3/source-tree hash,
partial resume, insufficient disk space, pre-erase failure preserving the old
node, stage separation (link/association vs IP/DHCP vs gateway/DNS vs package
source), dual-NIC route precedence, Wi-Fi secret sealing and the no-stateful-
DHCPv6 boundary.

Hardware/composed evidence remains pending until the WS-B/WS-G implementations
and bare-metal Pi/client environment are available; the exact bare-metal
procedure is recorded in [acceptance.md](acceptance.md). Do not treat this
document or the host dry-run scripts as proof of hardware connectivity.
