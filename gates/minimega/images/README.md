# Minimega Node Images (M1.6)

This directory owns the canonical 13-node image configuration modules under
[`nodes/`](nodes/) and the two minimega kernel profiles:

- repository `aarch64/lib/config_virtmm.toml` — base `config_virtcpu.toml` dev
  set with `dev = ["exec", "bootchain", "cap", "ether", "ip", "sd", "vport"]`.
- repository `x86_64/lib/config_q35mm.toml` — q35 boot-chain dev set with
  `dev = ["exec", "bootchain", "ether", "ip", "sd", "cap", "vport"]` (no
  GPU/audio keys).

`vport` compiles `dev_vport` (`#P` virtio-console multiport), which native
`r9-cc` needs at `/dev/virtio-ports/cc`; `sd` provides `#S` for the Fossil root
at `#S/sdF0/data`; `ether`/`ip` provide the mesh NIC stack; `cap` provides the
capability device. Existing kernel profiles are untouched.

## Node module contract

Each `nodes/<node>.nix` is a small Nix module (`{ arch, ... }:`) returning
the node configuration. `boot.kernelProfile` selects `virtmm` for aarch64 and
`q35mm` for x86_64 from the module `arch` argument; `boot.loader.firmware`
selects `virt`/`bios` the same way. That lets `nix/launch/plan.nix` evaluate
the same module for either target without a second image ecosystem (the plan
evaluator cannot inject node options into `plan.nix`, only venue fields;
`r9Image` also forces `boot.kernelProfile` via `lib.mkForce`).

Every node deliberately declares:

- `services.ccAgent.enable = "always"` (generates the `/bin/r9-cc` unit) and
  lists `r9-cc` in `environment.systemPackages`;
- a kernel profile with `dev_vport` (`virtmm`/`q35mm`);
- writable `/tmp`: the root is a writable Fossil root built by `r9Image`
  (`stage/tmp` exists in the image stage) and the launch-base
  `/lib/namespace` mounts the boot-posted `#s/tmp` ramfs at `/tmp`; the
  modules deliberately keep `boot.postBootCommands = [ ]` and start no heavy
  services (scenarios start servers via native `cc` or config hooks);
- `boot.root = { method = "fossil"; device = "#S/sdF0/data"; budgetMiB = 64; }`,
  `boot.initrd.packages = [ "boot" ]`, `boot.nvram.partition =
  "ram-ephemeral"`, `system.stateVersion = "2026.12"`,
  `system.pkgIndex = "/cfg/r9/pkgs.idx"`;
- `networking = { sysname = "<node>"; domain = "lab.r9"; }`, a pre-activation
  `/bin/echo -n <node> > /dev/sysname` write, `mesh.join.enable = true` with
  the placeholder 64-zero `rootCaPub` (the `r9Image` wrapper injects the real
  publisher key at build time);
- declarative `networking.interfaces` on `fossil01` and `cpu01`..`cpu05`
  compiled into the `r9-network` activation hook:
  - pair-share VLAN 120: `fossil01` ether1 `10.120.0.10/24` (ether0 storage
    `ipv4 = "none"`), `cpu01` `10.120.0.11/24`, `cpu02` `10.120.0.12/24`,
    `cpu03` `10.120.0.13/24`, `cpu05` `10.120.0.15/24`;
  - relay-4: `cpu01` ether0 `10.121.0.1/24`; `cpu02` ether0
    `10.121.0.2/24` and ether1 `10.122.0.2/24`; `cpu03` ether0
    `10.122.0.3/24` and ether1 `10.123.0.3/24`; `cpu04` ether0
    `10.123.0.4/24`.
  Shared `ether0` interfaces list the relay address first (space-separated
  CIDRs configure multiple addresses on one bound `ipifc` conversation in
  order) so discovery/beacon primary-address selection uses the relay
  endpoint when the node runs relay-4. No L2 shortcuts or probe-local `/net`
  binds are used.
- minimal services disabled as in `gates/nix/mesh-a64-node.nix`:
  `services.crlsync.enable = false`, `mesh.discover.enable = false`,
  `services.cpu.migration.enable = false`, `programs.git.enable = false`,
  `services.webfs.enable = false`;
- `environment.variables.PATH = "/bin"` and a pre-activation union bind that
  exposes `#P` at `/dev/virtio-ports` (`/bin/mkdir -p /tmp/vpdir/virtio-ports`,
  `/bin/bind '#P' /tmp/vpdir/virtio-ports`, `/bin/bind -a /tmp/vpdir /dev`).
  This runs before units start, avoids the launch-base `termrc` fallback, and
  leaves a single supervisor-owned `/bin/r9-cc` unit (`d84fbcec`).

`/tmp` is therefore writable without adding a post-boot hook. The image
builder stages `stage/tmp` and validates the whole catalog closure at build
time.

## Registry imageRoles → node modules

Registry `imageRoles` are role descriptions; the runner builds one image per
canonical node (`minimega-image-<arch>-<node>`), and roles map to nodes:

| Registry imageRole | Node module(s) | Node role | Catalog packages added to the core set |
|---|---|---|---|
| `minimega-control` | `cpu01` (single topology) | control | core set (single gate reuses the cpu01 image) |
| `minimega-da` | `da01` | da | `enrollsrv`, `r9-rebuild`, `roadssrv` |
| `minimega-fossil` | `fossil01` | fossil | `fossilsrv`, `ventisrv`, `upas`, `upas-tools`, `chat-rs` |
| `minimega-venti` | `venti01`, `venti02`, `venti03` | venti | `ventisrv` |
| `minimega-cpu` | `cpu01`..`cpu06` | cpu | `cpusrv`, `exportfs`, `migd`, `migctl`, `r9-infer`, `r9sl`, `rio` |
| `minimega-gpu` | `cpu01`, `cpu02` (GPU/inference experiments) | cpu | `r9-infer`, `rio` included in every cpu node |
| `minimega-term` | `term01`, `term02` | term | `rio`, `acme`, `chat-rs`, `r9sl`, `upas`, `upas-tools` |

Core set on every node: `archivetools`, `beacon`, `bind`, `boot`, `cat`,
`coreutils`, `devtools`, `discover`, `echo`, `enroll`, `factotum`, `init`,
`ipconfig`, `ls`, `meshsetup`, `mount`, `nettools`, `paqfs`, `ramfs`, `r9-cc`,
`rc`, `wc`.

All registry capabilities for every imageRole are satisfied by every node
module: `dev_vport` (kernel profile), `r9-cc` (package + `ccAgent` unit),
`writable-/tmp` (writable Fossil root + ramfs), `ccAgent:always`
(`services.ccAgent.enable = "always"`).

Catalog-name mapping notes (all names exist in `nix/pkgs/r9pkgs.nix` and have
buildable example crates under `sys/src/libstd_r9/examples/`):

- registry descriptions mention `fossil`, `venti`, `nixcfg`, `mail-store`,
  `shell-tools`, `rbac-cli`: the catalog names used here are `fossilsrv`,
  `ventisrv`, `r9-rebuild`, `upas`/`upas-tools`, the core shell set, and
  `domctl`.
- `r9-gpui` is a library linked into `rio`/`acme`, not a standalone catalog
  binary or example crate; it is not in `environment.systemPackages`.
- `fossilsrv` and `ventisrv` are catalog packages (initrd+system layers), so
  `fossil01`/Venti nodes include them in `environment.systemPackages`.
- No `nix/pkgs/**` catalog edit was required.

## Image build contract

Integration adds these flake packages (expected names, referenced by the plan
evaluator too):

- `kernel-virt-minimega`: `arch = "aarch64"`, `config = "virtmm"`,
  `pname = "r9-kernel-virt-minimega"`, `elfName = "kernel-virt.elf"`,
  `installVirtDtbs = true`.
- `kernel-x64-minimega`: `arch = "x86-64"`, `config = "q35mm"`,
  `pname = "r9-kernel-x64-minimega"`, `elfName = "kernel-x64.elf"`.
- `minimega-image-<arch>-<node>` for each canonical node, built as:

```nix
flake.r9Image.${hostSystem} {
  configuration = ./gates/minimega/images/nodes/${node}.nix;
  arch = arch;                     # "aarch64" | "x86_64"
  kernelProfile =
    if arch == "aarch64" then "virtmm" else "q35mm";
}
```

The effective defaults are the same ones `nix/launch/plan.nix` passes when it
calls `r9Image`: `bootstrap = false`, `baseManifest = null` (selects `bootfs`
for arm64 and `chain` for amd64), `sizeMiB = 1024`, `budgetMiB = 128`,
`indexMiB = 8`, `extraConfigs = {}`, `extraFiles = {}`. The plan evaluator in
`gates/minimega/mm/eval.nix` calls the same `r9Image` function with the same
configuration path/arch/kernelProfile, so the evaluated `node.image`
(`<out>/root.img`) store path matches the built package output.

The initrd supply is the existing flake packages `initrd-fossil-a64` and
`initrd-fossil-x64` (`boot-fossil.paq`).

## Live image evidence and known limitations (M2.1/M2.2/M2.3)

The aarch64 kernel, initrd, and node images (`cpu01`..`cpu05`, `fossil01`) were
built and booted through pinned minimega on the `lima:minimega-arm64` venue at
tested commit `df6263a6`. `control.native-cc` is C-GREEN twice on aarch64 with
one supervisor-owned `/bin/r9-cc` and the pre-activation `#P` union bind; see
`docs/minimega-experiments/VERIFICATION.md` for exact evidence paths.

Known gaps/limitations at this phase:
- x86_64-native images were not live-tested because this host is aarch64 and
  has no x86_64 venue (`venue_missing:x86_64-native`); host configuration
  evaluation covers both architectures.
- The previous `df6263a6` images predate the sysname pre-activation write,
  auxtools inclusion, and network activation. Fresh aarch64 images for
  `fossil01` and `cpu01`..`cpu05` built from this tree are recorded in
  [`BUILD-DIGESTS.md`](BUILD-DIGESTS.md); the other seven aarch64 role images
  and all x86_64 images still need rebuilding before use. Live boot
  acceptance for the new network/credential contract has not been run yet.
- Per-run credentials and boot checks are provided by
  `gates/minimega/credentials/` (`generate_bundle`, `provision_bundle_node`,
  `run_boot_acceptance`); drivers must stage them through native `cc` and
  must not record private feeds in evidence. The scenario drivers still need
  to adopt this interface; until then the M2.2/M2.3 probes continue to fail
  closed on their named missing prerequisites with no PASS claim.
- `control.native-cc` final evidence is commit `df6263a6`; docs updates after it
  do not change code or image inputs.
