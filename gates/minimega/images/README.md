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

Each `nodes/<node>.nix` is a small Nix module (`{ config, ... }:`) returning
the node configuration. `boot.kernelProfile` selects `virtmm` for aarch64 and
`q35mm` for x86_64 from `config.system.arch`; `boot.loader.firmware` selects
`virt`/`bios` the same way. That lets `nix/launch/plan.nix` evaluate the same
module for either target without a second image ecosystem (the plan evaluator
cannot inject node options into `plan.nix`, only venue fields; `r9Image` also
forces `boot.kernelProfile` via `lib.mkForce`).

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
- `networking = { sysname = "<node>"; domain = "lab.r9"; }`,
  `mesh.join.enable = true` with the placeholder 64-zero `rootCaPub` (the
  `r9Image` wrapper injects the real publisher key at build time);
- minimal services disabled as in `gates/nix/mesh-a64-node.nix`:
  `services.crlsync.enable = false`, `mesh.discover.enable = false`,
  `services.cpu.migration.enable = false`, `programs.git.enable = false`,
  `services.webfs.enable = false`;
- `environment.variables.PATH = "/bin"`.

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

### Caveat: duplicate r9-cc startup

The launch-base `termrc`/`cpurc` current behavior starts `/bin/r9-cc` when
`/dev/virtio-ports/cc` exists, while `services.ccAgent.enable = "always"`
generates a `r9-cc` daemon unit; both can race for the same port. The node
modules keep `ccAgent.enable = "always"` as required for M1.6. Deduplicating
the launch-base auto-start / generated unit is left to the launch-base owner
and must be verified in the live native-`cc` gate.
