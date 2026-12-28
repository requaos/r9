# Packages and installation

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** The r9pkgs catalog, signed package store, generation realization, full/tiny installer images, provisioning, recovery, and destructive-reset boundaries. Command-level generation and supervisor details are in [`r9-rebuild`](r9-rebuild.md).

r9 packages are selected by declarative role, published into a BLAKE3 content-addressed store, and resolved independently for each generation. The installer uses the same catalog and signed index, but adds a strict pre-erasure staging boundary: the complete selected closure must verify before any destructive write is allowed.

## r9pkgs catalog and package layers

The canonical catalog is mirrored between [`nix/pkgs/r9pkgs.nix`](../../nix/pkgs/r9pkgs.nix) and [`sys/src/lib/r9-nixcfg/src/pkgs.rs`](../../sys/src/lib/r9-nixcfg/src/pkgs.rs). A package record names its binary crate (when any), allowed layers, binary destinations, and optional sysroot files. Contributor records separately describe services, programs, mesh roles, auto-start applications, their required packages/source trees, architecture or hardware constraints, and unit binary requirements.

Three Nix options select the generation's package closure:

| Layer | Option | Purpose |
| --- | --- | --- |
| `initrd` | `boot.initrd.packages` | Boot-time binaries selected by the `local`, `net`, or `install` initrd profile, plus role-required additions. |
| `system` | `environment.systemPackages` | Binaries realized under the generation's `sw/<objtype>/` tree. The base tool suites are extended automatically by enabled roles, toolchains, and user packages. |
| `source` | `environment.sourceTrees` | Canonical source/asset archives such as r9 source, manuals, fonts, and wallpapers. Enabled desktop/font/Starship roles add their required trees. |

Package lists are normalized and deduplicated during resolution. Unknown names, packages outside their allowed layer, missing boot requirements, and contributor/unit mismatches are rejected. Architecture names map as follows:

| Node architecture | Package index / `objtype` architecture |
| --- | --- |
| `x86_64` | `amd64` |
| `aarch64` | `arm64` |
| `riscv64` | `riscv64` |

The evaluator also exposes catalog names through the `pkgs` module argument, but it does not build derivations. Publication and realization are separate steps.

## `R9PKG01`: signed package index

`R9PKG01` is a canonical text index with one architecture, a creation timestamp, sorted unique package entries, and one Ed25519 signature:

```text
R9PKG01
arch=<amd64|arm64|riscv64>
created_unix=<seconds>
pkg	<name>	<version>	<64-hex-score>	<layer>	<comma-separated-bins>	<tree-root>
...
sig=<128-hex-Ed25519-signature>
```

The signature is domain-separated with `r9pkgs R9PKG01 package index` and covers the BLAKE3 digest of the canonical body. Package names are unique and sorted; binary lists are sorted and deduplicated. Layers are exactly `initrd`, `system`, or `source`.

A score is a 32-byte BLAKE3 content address rendered as 64 hexadecimal characters. Source packages use a canonical `R9TREE01` archive whose `tree_root` equals its own score and which declares no binaries. Tree entries have canonical path ordering, safe relative paths, octal modes, and exact file lengths.

The trust anchor is not learned from the untrusted index:

- ordinary generation resolution uses `system.pkgIndexPubkey`, then `mesh.authority.rootCaPub`, then `mesh.join.rootCaPub`;
- installer staging accepts an explicit `--package-pubkey`, the configuration key, or the key recorded in the installer manifest;
- factory reset accepts `--pkg-pubkey`, then the configuration key, then the authority/join root CA pin.

Implementation: [`r9-pkgstore/src/lib.rs`](../../sys/src/lib/r9-pkgstore/src/lib.rs).

## Venti content-addressed storage and publication

`cargo xtask pkg-publish` builds or reuses package ELFs, constructs source archives, hashes each blob, writes each blob under its score, and signs the resulting index:

```sh
cargo xtask pkg-publish \
  --arch aarch64 \
  --out /path/to/pkgs.idx \
  --venti-dir /path/to/pkgs-store \
  --signing-seed <64-hex-ed25519-seed>
```

`--elf-dir` reuses prebuilt `<crate>.elf` files, `--only` limits the catalog selection, and `--override <name>=<version>:<blob-path>` replaces an entry before signing. `SOURCE_DATE_EPOCH` supplies a reproducible `created_unix`; otherwise the current time is used. Keep publisher seeds outside generated Nix, logs, package metadata, and URLs.

The store can be exposed through `/cfg/r9/pkgs-store`, `/cfg/r9/store`, or the mounted `/n/venti` namespace. Generation resolution reads `system.pkgIndex`, or falls back to `/cfg/r9/pkgs.idx` when that file exists. If no index is available, the current compiler can still produce a generation without a package payload; it does not silently invent one.

Publisher implementation: [`xtask/src/pkgstore.rs`](../../xtask/src/pkgstore.rs).

## Generation realization

For a signed index, `r9-rebuild` verifies the index and resolves the three package lists. It then writes:

- `pkgs.lock`: sorted unique `(name, version, score)` tuples;
- `pkg-manifest.txt`: the resolved layer/package manifest;
- `gc-roots.scores`: the generation's content-address retention set;
- `initrd.digest` and, when that digest changes, `initrd.paq`;
- binaries under `sw/<objtype>/...` and source trees at their guest mount roots.

One destination may be repeated only when every claim has the same content score. Different scores claiming one binary path fail closed. Missing blobs fail realization. On r9, realization first attempts a Fossil clone transaction through `/adm/ctl`; otherwise it writes the package bytes. Source archives are parsed and realized with their recorded modes, and namespace bindings are generated for their guest roots.

There are two verification boundaries worth distinguishing:

1. **Installer pre-erasure staging** verifies the index signature, architecture, complete resolved closure, every selected blob's BLAKE3 digest, every source archive, and the final `pkgs.verified` manifest before erasure.
2. **Ordinary generation realization** verifies the signed index, requires selected blobs to exist, and verifies source-tree scores. The current ordinary path does not independently re-hash every system binary blob before copying/cloning it. Use the installer's verified staging path when whole-closure pre-write verification is required.

`--allow-stub-blobs` exists only for host tests and permits textual placeholders. It is not a supported system installation mode.

Implementation: [`generation.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/generation.rs) and [`remote_pkg.rs`](../../sys/src/libstd_r9/examples/inst/src/remote_pkg.rs).

## Full and tiny installer images

`r9Image` accepts `installerMode = "none" | "full" | "tiny"`. The default is `full` for bootstrap images and `none` otherwise. Full or tiny mode stages a dedicated `gen-0000` recovery/installer generation; a bootstrap image does not ship a configured `gen-0001`.

Both modes carry the minimal wizard runtime: `inst`, `r9-rebuild`, `meshsetup`, factotum, networking support, rio and minimal shell utilities, fonts/assets, and an installer manifest with architecture, mode, and package public key. The installer namespace starts no normal authenticated desktop session and no remote CPU/export listeners. `gen-0000` remains available in the boot menu as **Factory installer — erases node on apply**.

| Mode | Package contents and network requirement |
| --- | --- |
| `full` | Ships the local signed index and default package store. Can provision offline; local blobs are still treated as untrusted input and verified during staging. |
| `tiny` | Uses a local store to validate at image-build time, then removes the shipped index and blobs. After networking, downloads only the selected closure from a signed remote source. A network or verification failure prevents apply. |

The Raspberry Pi examples are `rpi4b-installer-full` and `rpi4b-installer-tiny` in [`flake.nix`](../../flake.nix); image behavior is implemented in [`nix/launch/image.nix`](../../nix/launch/image.nix).

## Provisioning with `inst`

`inst` has one wizard core with a graphical frontend, automatic console TUI fallback, and a non-interactive mode. It synthesizes and validates Nix but delegates system mutation to `r9-rebuild`.

The nine steps are:

1. welcome and reset warning;
2. node identity and domain topology;
3. first user and networking;
4. desktop appearance;
5. services;
6. packages and source trees;
7. auto-start applications and layout;
8. storage and generation review;
9. destructive confirmation and commit.

Package selection keeps explicit choices separate from inherited requirements. Enabling a contributor adds its required closure; removing a required package warns about and can deselect dependent services. Apply checks four layers: contributor closure, `r9-nixcfg` evaluation, signed-index resolution, and compiled unit binary requirements.

The CLI surface is:

```text
inst [--tui|--gui|--non-interactive] [--dry-run] [--stage-dir <dir>]
     [--root <dir>] [--disk-device <device>] [--fossil-root <device>]
     [--sysname <name>] [--domain <domain>] [--topology 1a|1b|2]
     [--disk <index>|--diskless] [--arch <x86_64|aarch64|riscv64>]
     [--r9-rebuild <path>] [--yes]
     [--factory-reset --confirm-reset ERASE]
     [--package-source-dir <dir>|--package-index-url <url>]
     [--package-pubkey <64hex>] [--join-material-dir <dir>]
     [--join-bundle <path>] [--password-file <path>]
     [--user <name>] [--uid <n>] [--mesh-endpoint <ipv4>]
```

`--dry-run` writes staged `hardware.nix` and `configuration.nix` and does not invoke `r9-rebuild` or the destructive package/reset apply path. `inst --yes` authorizes the ordinary additive `r9-rebuild install` path; it is not factory-reset authorization.

Implementation: [`inst/src/lib.rs`](../../sys/src/libstd_r9/examples/inst/src/lib.rs), [`wizard.rs`](../../sys/src/libstd_r9/examples/inst/src/wizard.rs), and [`catalog.rs`](../../sys/src/libstd_r9/examples/inst/src/catalog.rs).

## Remote staging before erasure

The remote package client supports a local directory, an explicit content-addressed Venti directory backend, and HTTP/HTTPS sources. HTTPS is the remote production path; plain HTTP is accepted for local mock/test servers. TLS roots and the package index's Ed25519 trust root are separate. URLs containing userinfo credentials are rejected before a request and are not echoed.

For either local or remote input, staging:

1. acquires `.r9-install-stage.lock` and removes any stale `pkgs.verified` commit marker;
2. verifies the signed index and target architecture, then resolves only the selected closure;
3. checks free space and downloads missing blobs into `.part` files, resuming interrupted transfers where possible;
4. verifies each completed blob and source archive, syncs it, and atomically renames it into `pkgs-store/<score>`;
5. writes the exact verified `pkgs.idx`, writes `pkgs.verified` last, and independently re-verifies the complete stage.

The commit manifest records the package architecture, BLAKE3 of the exact index bytes, trusted public key, and sorted package records. A network, trust, architecture, digest, source-tree, free-space, or interruption failure prevents the destructive command. Partial download data may remain for retry, but it is never treated as a verified generation.

After package verification, provisioning stages fresh create/join mesh identity material, seals network secrets, rechecks that secrets are absent from Nix, and refuses an unsafe same-card repartition before invoking `r9-rebuild factory-reset`.

## Additive changes versus destructive reset

These operations must not be treated as interchangeable:

| Operation | Data and identity boundary |
| --- | --- |
| `r9-rebuild build` | Adds a staged generation; does not change `current` or running units. |
| `r9-rebuild install --yes` | Adds and promotes a generation without wiping existing users or data. Live-root genesis can create or seal identity material when requested by the topology/enrollment rules. |
| `r9-rebuild switch` / `rollback` | Changes the selected generation and reconciles units. Preserves users, data, and identity. |
| `r9-rebuild test` / `confirm` | Tries a generation under a watchdog and promotes only on confirmation. |
| `inst` factory apply / `r9-rebuild factory-reset` | **Destroys the existing local installation** after complete staging and explicit confirmation. No keep-data or adopt-existing-node mode exists. |

Merely entering `gen-0000` changes nothing. Interactive factory apply requires the destructive checkbox and, on re-entry, the typed phrase `ERASE`. Non-interactive `inst` requires `--factory-reset --confirm-reset ERASE`. The underlying command separately requires `r9-rebuild factory-reset --yes`; its `--confirm-reset` alias is a flag and takes no phrase.

## Erasure, preservation, and recovery

Factory reset first marks the reset pending and removes the install-complete marker. It then zeros and verifies the complete 4 MiB NVRAM region, including primary/operator A/B records and trailing ciphertext. With `--disk`, it also wipes, repartitions, and formats the selected disk. Root wiping removes configured generations, `current`, old credentials, users, service state, and user data.

Preservation is limited to installer/recovery assets and safe launch support: `gen-0000`, `n/9fat`, boot and architecture directories, timezone data, installer state, launch-base scripts, and namespace support. The new root receives only verified configuration/packages and newly staged mesh/user material, with **no `current` and no install-complete marker**.

The next live-root bootstrap installs `gen-0001` and performs requested fresh genesis. Installation into a mounted non-`/` root skips genesis, and `ram-ephemeral` has no vault to seal. `boot-activate` unseals as required and promotes only after current/desired, watchdog, manifest, and active-unit health checks pass. Failure leaves `gen-0000` as the recovery path; the erased node is not recoverable through ordinary rollback.

Boot routing uses a three-line marker bound to the configured generation's digest:

```text
R9INSTALL01
gen-0001
<64-lowercase-hex-BLAKE3-digest>
```

With the installer present, a missing or invalid marker routes to `gen-0000`. A valid marker routes to its configured generation even if `current` is missing, torn, or mismatched; a matching marker/current pair is the normal configured boot. Explicitly selecting `gen-0000` always enters the installer.

Finally, local reset is not authority-side revocation. It cannot revoke certificates, CRLs, tickets, or identities held by other nodes, and it does not delete shared `/n/dom/<domain>` state. Joining again requires newly issued enrollment material. Nor is this provisioning boundary, by itself, a claim of physical media sanitization; hardware-backed secure erase and authority-side compromise response are separate operational concerns.

Implementation: [`factory.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/factory.rs), [`installer_route.rs`](../../sys/src/libstd_r9/examples/inst/src/installer_route.rs), and the [factory-reset command flow](r9-rebuild.md#factory-reset-and-recovery).

## Verification boundary

The package codec, source archive, remote staging, wizard model, routing, generation realization, and reset state machines have host-side tests and injectable seams. This page does not claim a new QEMU, minimega, or physical-board installation pass. Existing acceptance evidence and its hardware-pending limits are tracked separately in [`docs/installer/acceptance.md`](../installer/acceptance.md).
