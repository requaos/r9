# Destructive factory reset warning

> **Irreversible destructive operation.** Applying the first-boot installer
> from `gen-0000` — including re-entering `gen-0000` on an already configured
> node — is a **factory reset**. It erases the node's identity, credentials,
> configuration, service state and user data. There is no “keep user data”,
> “upgrade in place” or “adopt this node” option. Back up anything you need
> outside the node first.

Authoritative design:
[`RASPI4B-FIRST-BOOT-INSTALLER-PLAN.md`](../../.planning/desktop-milestone/RASPI4B-FIRST-BOOT-INSTALLER-PLAN.md)
(sections 2, 4–6, 10); see also
[`README.md`](README.md) for the boot/wizard flow and
[`acceptance.md`](acceptance.md) for verification evidence.

## 1. What factory reset erases

Applying the wizard destroys, at minimum:

- **Complete NVRAM region:** the entire 4 MiB NVRAM partition, including the
  primary and operator A/B records, both `R9NVRAM1`/`R9NVOPR1` slots, headers,
  trailing ciphertext and sequence state. Zeroing/discarding is not merely
  clearing one slot header. Old passphrases cannot unseal anything afterwards,
  and new vault commits start at sequence 1.
- **Generations and boot state:** configured `gen-0001+` generations,
  `/cfg/r9/current` pointers, previous `plan9.ini` generation stanzas/default
  selection, and supervisor desired/previous generation state. The boot menu is
  rebuilt with only the preserved `gen-0000` recovery entry plus the new
  generation after activation.
- **Users and passwords:** console users/passwords (including the first user),
  UID/home/vault-backed login material, and any stored authentication state.
- **Vaults and private keys:** user/factotum vaults, old CA private keys,
  server (`NODE`) private keys, user private keys, domain PSKs, mesh
  certificates/identities and any hardware/operator seal material.
- **Domain and enrollment state:** mesh identities, CA/server keys, PSKs,
  signed CRLs, invitation tickets/offline bundles, peer/client certificate
  projections and enrollment metadata.
- **Wi-Fi credentials:** saved Wi-Fi SSIDs/passwords and their sealed factotum
  vault entries.
- **Service state and runtime artifacts:** old service configs/supervisor
  state, temporary/staging files, runtime namespace/factotum projections, logs
  or other mutable state that is part of the node's installation.
- **User data:** home directories and user files on the node, plus prior
  mutable filesystem contents. Existing partition-table entries are rewritten
  with the real Plan 9 partition layout, and Fossil/Venti targets are formatted
  and seeded for the new install. A logical format alone is not presented as
  secure erasure; where non-recovery is required, persistent regions are
  wiped/discarded rather than merely logically formatted.

Only hardware inventory and safe defaults are carried into the new install.
No old `configuration.nix` is imported as an authenticated configuration, and
old identity/credential fields are not prefilled as though ownership had been
proven. All new secrets are generated locally (or supplied for an explicit new
domain join) during the new install.

## 2. What is preserved

- **`gen-0000` recovery environment** and the separate installer boot assets:
  kernel, drivers, minimal namespace/factotum support, `inst`, `r9-rebuild`,
  `meshsetup` and the programs/assets the wizard needs. The boot menu always
  retains `gen-0000`, labelled **Factory installer — erases node on apply**.
- **Hardware inventory and defaults** (CPU/architecture, disks, NICs, RAM,
  device capabilities), which are not secrets.
- The ability to boot the installer and re-run provisioning after a failure.

Selecting or merely entering `gen-0000` changes nothing. Destructive work
begins only after the final apply confirmation, which requires a checkbox and
a typed phrase such as `ERASE` on `gen-0000` re-entry. Quitting/cancelling
before that point preserves the existing node.

## 3. Three apply phases and failure behavior

| Phase | What happens | Failure/power-loss result |
| :--- | :--- | :--- |
| 1. Validate and stage | Build/evaluate Nix; validate dependency closure; download and verify all selected packages/source trees; generate new secrets in protected memory in a new empty stage directory; stage config/credentials without old authenticated state. | **Old node untouched.** Old boot default, generations, NVRAM, users, vaults and data remain intact. A network/signature/hash/space/Nix failure never proceeds to erase. |
| 2. Wipe, partition, format, seed uninstalled root | Stop old services and close old authenticated namespaces/factotum sessions; zero/discard complete NVRAM; remove old generations/current/keys/PSKs/vaults/Wi-Fi/CRLs/tickets/user data/service state; write real partition table and format Fossil/Venti targets; preserve installer boot assets/gen-0000; seed minimal target root with new config but **no `current`** and no old credentials. | Power loss here leaves no usable old authenticated node; `gen-0000` remains the recovery environment and the next boot defaults to it because no valid `install-complete` marker/configured default exists. Never present a half-promoted generation. |
| 3. Reboot into live genesis and activate | Boot target through `r9-bootstrap` with fresh NVRAM and no stale generation override; live-root `r9-rebuild install` creates `gen-0001` and runs fresh genesis; `boot-activate` unseals the new vault and activates the configured generation; set the new default only after health checks pass; reboot. | If activation fails after erase, **`gen-0000` is the only supported recovery path**. The installer does not attempt to resurrect the old authenticated node. Boot recovery remains on `gen-0000`. |

Additional guarantees:

- **No half-installed promotion:** the configured generation is not made the
  boot default until activation health checks pass; a failed or interrupted
  activation leaves `gen-0000` as the recovery route.
- **Mounted target root is not the fresh credential path:** `r9-rebuild
  install --root <mounted-target>` deliberately skips genesis. Factory reset
  relies on the live-root path with `current` absent so fresh genesis creates
  `gen-0001`, then `boot-activate` unseals the new vault.
- **Pre-erase failures are harmless to the old node:** cancellation, schema/
  dependency validation failure, package download/verification failure,
  out-of-space failure or power loss before phase 2 leaves the old node
  bootable and authenticated exactly as before.
- **Post-erase failure is recoverable but data-destructive:** the old node's
  data/credentials are gone by design; only `gen-0000` recovery/reinstallation
  is promised, not recovery of the erased node.

Power-loss acceptance must cover every apply stage and prove the invariant:
**either the old node remains intact (pre-erase) or the system boots
`gen-0000` recovery (post-erase), never a half-promoted configured
generation.**

## 4. Local erasure does not revoke shared domain state

Erasing this node's NVRAM/keys is local. It **cannot revoke old certificates
or delete shared domain state on another node**:

- the domain authority's CA/CRL/users/peers and any shared `/n/dom/<domain>`
  projections, tickets or enrolled client identities remain wherever they are
  stored;
- other nodes and previously enrolled `r9term` clients may still hold old
  certs/PSKs; local reinstall does not invalidate them;
- if old credentials may have been compromised, perform an explicit
  authority-side revocation/reset (signed CRL update and, where applicable,
  key rotation) on the authority, not merely a local reinstall;
- a genuinely fresh standalone identity uses a **new domain** or an explicit
  authority-side reset/revocation;
- joining an existing domain after reinstall always requires newly issued
  enrollment material — it is not a credential-independent reinstall.

The first console username/password and the mesh domain PSK are different
credentials and remain distinct during creation and storage; reinstall creates
new credentials rather than silently reusing the hardware platform seed as an
unlock secret.

## 5. Not an adoption or upgrade flow

Factory reset is deliberately separate from normal non-destructive
operations:

| Command/flow | Destructive? | Use it for |
| :--- | :--- | :--- |
| `r9-rebuild install --config <path> --yes` | No | Normal additive generation install; preserves identity/users/data. |
| `r9-rebuild switch --config <path> --apply` | No | Apply configuration changes through the supervisor; unchanged units keep PIDs. |
| `r9-rebuild rollback --to gen-NNNN --apply` | No | Return to a prior generation; preserves data/users. |
| `inst` wizard apply from `gen-0000` / `gen-0000` re-entry | **Yes — complete factory reset** | Re-provision a node from scratch with fresh credentials. |

The installer maps its explicit destructive GUI/TUI confirmation to the
separate factory-reset authorization instead of relying on the additive
`--yes` flag. The primitive is:

```text
r9-rebuild factory-reset --stage-dir <dir> [--config <path>] [--root <root>]
  [--disk <device>] [--nvram <device>] [--pkg-pubkey <64hex>]
  --yes|--confirm-reset [--no-reboot|--reboot]
```

Before any destructive write it verifies the evaluated config, the signed
`R9PKG01` index, target architecture, `pkgs.verified` manifest, every selected
BLAKE3 blob and every source tree arch, plus unit compilation. It then zeros
the complete 4 MiB NVRAM region, wipes/formats the disk and seeds the new root
with `cfg/r9/installer/factory-reset.state` (`phase=seeded`), new
config/hardware/index/blobs and any staged `adm/mesh` + first-user vault, with
no `current` or `install-complete`. Live genesis uses the staged mesh identity
so the new CA/PSK/server identity agree across `/adm/mesh`, NVRAM and the
generation; `boot-activate` promotes only after health checks pass. Do not
treat normal `r9-rebuild install` as a wipe; normal `install`, `switch` and
`rollback` behavior and tests remain unchanged.

## 6. Pre-apply checklist

Before confirming apply:

1. Back up user data, configuration, certificates or tickets you need elsewhere.
2. Confirm the target disk and partition layout; all selected targets will be
   rewritten/formatted.
3. Confirm the generated Nix preview contains no password, PSK, private key,
   Wi-Fi secret or remote-source credential.
4. Confirm the domain choice: creating a new standalone identity may require a
   new domain name if old shared credentials must be considered invalid; joining
   requires fresh enrollment material.
5. Confirm the `gen-0000` installer environment and boot assets are healthy so
   activation-failure recovery remains available.
6. Confirm shared domain impact: local erase does not revoke other nodes or old
   enrolled clients.

## 7. Recovery commands after a failure (hardware-pending)

Bare-metal recovery evidence is recorded in [acceptance.md](acceptance.md).
If an apply or activation fails after erase, boot `gen-0000` from the boot menu
and re-run the wizard; do not attempt to restore old NVRAM/keys from backups
over a fresh install. Useful inspection commands on the Pi:

```rc
cat /cfg/r9/current
# configured generation if activation succeeded; absent/old in pre-activation recovery

r9-rebuild generations
r9-rebuild status
ls /cfg/r9
# confirm the validated install-complete marker is absent/present as expected
```

The validated marker is `/cfg/r9/install-complete`:

```text
R9INSTALL01
gen-0001
<64 lowercase hex BLAKE3 digest of that generation>
```

A missing, torn, gen-0000 or digest-unbound marker routes to `gen-0000`. No
bare-metal pass is claimed by this document.
