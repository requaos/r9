# Minimega Plan Evaluation and `.mm` Rendering (M1.5)

Files in this directory:

- [`eval.nix`](eval.nix) — evaluates a `minimega.rendered-plan.v1` JSON plan
  for one registered experiment/architecture by reusing
  `nix/launch/plan.nix` and `nix/launch/image.nix` (`r9Image`).
- [`render.py`](render.py) — stdlib Python renderer that turns a plan JSON +
  run context into the final deterministic minimega `.mm` topology.
- [`tests/`](tests/) — stdlib tests for the renderer and Nix plan evaluator.

Topology data lives in [`../topologies/`](../topologies/):
`mesh-13.nix` (canonical 13 nodes, VLANs storage 110 / mesh 120 / display 130),
`mesh-12.nix` (mesh-13 minus `term02`), `relay-4.nix` (`cpu01`..`cpu04` on
point-to-point links 121/122/123 forming an A-B-C-D chain).

## 1. Plan evaluation (`eval.nix`)

Signature:

```nix
{ lib, flake, hostSystem, experimentId, arch
, runIdTemplate ? "{runId}"
, namespaceTemplate ? "mm-{runId}"
, topology ? null
}:
<plan attrset matching gates/minimega/schema/rendered-plan.schema.json>
```

Example (run from the repository root; the flake argument is the normal
`builtins.getFlake` result):

```sh
nix eval --impure --json --expr '
let
  flake = builtins.getFlake "path:/Users/neilskinner/code/r9-wt-minimega-cc";
  lib = flake.inputs.nixpkgs.lib;
in
import /Users/neilskinner/code/r9-wt-minimega-cc/gates/minimega/mm/eval.nix {
  inherit lib flake;
  hostSystem = "aarch64-darwin";   # host supply system; x86_64 live uses x86_64-linux
  experimentId = "disc.relay-flood";
  arch = "aarch64";
}'
```

The evaluator:

- loads `registry.nix` and `suites.nix` relative to `eval.nix`, selects the
  registered experiment by ID, validates architecture and `requiredNodes`
  (nonempty subset of canonical nodes and the selected topology);
- chooses topology from the registry entry (`single`, `mesh-13`, `relay-4`)
  or an explicit `topology` override (`mesh-12` filters a 13-node requirement
  down to the compatibility 12-node profile; invalid subsets fail closed);
- evaluates every required node through `nix/launch/plan.nix` as a single node
  module file (`gates/minimega/images/nodes/<node>.nix`) with venue overrides
  `network = "none"`, per-node `smp`/`memory` from the topology, and a
  plan-legal accelerator (`kvm` on `x86_64-linux`, `hvf` on
  `aarch64-darwin`, otherwise `tcg`). Node modules select `virtmm`/`q35mm`
  and `virt`/`bios` from `config.system.arch`, so `plan.nix` returns the
  correct kernel, initrd, boot string, argv-derived memory/vCPU values, and
  `r9Image` root image;
- computes `node.image` as `<r9Image outPath>/root.img`; the effective
  `r9Image` arguments are the same defaults the integration node packages
  use: `{ configuration = nodes/<node>.nix; arch = arch; kernelProfile =
  "virtmm" | "q35mm"; bootstrap = false; baseManifest = null; sizeMiB = 1024;
  budgetMiB = 128; indexMiB = 8; extraConfigs = {}; extraFiles = {}; }`.
  Default `baseManifest = null` picks `bootfs` on arm64 and `chain` on amd64;
- emits `renderPath = "topology.mm"`, `namespaceTemplate` (default
  `mm-{runId}`), topology profiles from the registry, sorted unique
  capabilities with `capabilitiesProfile.name = "native-<arch>"`,
  `teardown = { namespaceScopedOnly = true; globalClearAllowed = false;
  cleanupCommands = [ "clear namespace {namespace}" ]; }`, and `images` from
  the experiment's registry imageRoles carrying the target kernel/initrd;
- emits one unique writable root disk per node:
  `pathTemplate = "disks/{runId}/<node>/root.img"`, `sizeMiB = 1024`,
  `role = "root"`. The literal canonical node name (rather than `{node}`) is
  deliberate: the schema allows both, while the registry contract's
  `plan_semantic_errors` requires distinct `pathTemplate` strings across
  nodes. `render.py` still accepts and expands `{node}` templates;
- never emits `commands` or `mmPayloads` (the renderer produces the `.mm`),
  and never emits global clear commands.

Required integration flake supplies (evaluated lazily, nothing is built for a
dry-run plan):

| Attribute | Used for |
|---|---|
| `flake.r9Image.${hostSystem}` | node root images (profile base) |
| `flake.packages.${hostSystem}.kernel-virt-minimega` | aarch64 kernel (`kernel-virt.elf`, plus DTBs under `aarch64/lib/`) |
| `flake.packages.${hostSystem}.kernel-x64-minimega` | x86_64 kernel (`kernel-x64.elf`) |
| `flake.packages.${hostSystem}.initrd-fossil-a64` | aarch64 `boot-fossil.paq` |
| `flake.packages.${hostSystem}.initrd-fossil-x64` | x86_64 `boot-fossil.paq` |
| `flake.packages.x86_64-linux.iso-builder` | x86_64 ISO artifact builder path |

If an attribute is missing the evaluator throws naming the missing flake
attribute. `qemu` paths in the plan supply are placeholders
(`/usr/bin/qemu-system-<arch>`); the live venue resolves the actual binary and
the runner passes it to `render.py --qemu-system`.

## 2. Renderer CLI (`render.py`)

```sh
python3 gates/minimega/mm/render.py \
  --plan plan.json \
  --out topology.mm \
  --run-id <id> \
  --namespace <owned-namespace> \
  --venue-root <absolute-venue-run-dir> \
  --qemu-system <path> \
  [--dtb-dir <abs dir>] \
  [--serial-dir <abs dir>]
```

The renderer validates the plan and context, then writes a deterministic
`.mm`. It does not require the venue root or materialized artifacts to exist
(dry-run/plan apps work with arbitrary absolute venue roots); it only writes
`--out` (creating its parent directories). Every command line is explicitly
namespace-scoped (`namespace <ns> <command>`), so the script never changes or
touches another minimega namespace. It never emits `clear all`,
`clear namespace all`, `clear vm config`, or any `clear` command.

### Deterministic materialization contract (runner)

The runner materializes the per-run artifacts under `--venue-root` at exactly
these paths before loading the `.mm`, and `render.py` references exactly these
paths in the generated commands:

| Arch | Artifact | Path |
|---|---|---|
| aarch64 | kernel ELF | `<venue-root>/nodes/<node>/kernel.elf` |
| aarch64 | patched DTB | `<venue-root>/nodes/<node>/virt-patched.dtb` |
| aarch64 | initrd | `<venue-root>/nodes/<node>/boot-fossil.paq` |
| x86_64 | ISO | `<venue-root>/nodes/<node>/boot.iso` |
| both | root disk | `<venue-root>/` + expanded `node.disks[].pathTemplate` (`{runId}` → run id, `{node}` → node name; literal node names in evaluated plans) |
| both | serial capture | `<venue-root>/serial/<node>.log` (or `<serial-dir>/<node>.log`) |

Materialization steps (same semantics as `nix/launch/r9-vm.sh`):

1. Create `<venue-root>/nodes/<node>/`, `<venue-root>/serial/`, and each
   unique disk parent directory.
2. **aarch64** per node:
   - copy/hardlink `plan.nodes[].kernel` → `nodes/<node>/kernel.elf`;
   - copy/hardlink `plan.nodes[].initrd` → `nodes/<node>/boot-fossil.paq`;
   - source DTB is `<dirname(node.kernel)>/aarch64/lib/virt-gicv3.dtb` (or
     the runner's DTB source directory when `--dtb-dir` is supplied); copy it
     writable to `nodes/<node>/virt-patched.dtb` and patch with `fdtput`
     (`dtc`):
     - `linux,initrd-start` = `0x48000000` (two 32-bit cells `0x0 0x48000000`);
     - `linux,initrd-end` = `0x48000000 + size(boot-fossil.paq)` (hi/lo);
     - `bootargs` = `plan.nodes[].bootString` (the LaunchPlan string, e.g.
       `bootargs=fossil!#S/sdF0/data fossilbudget=64 init=/rc/bin/r9-bootstrap
       -t r9_config=/cfg/r9/configuration.nix`).
3. **x86_64** per node: compose the BIOS ISO with the flake's ISO builder
   into a temp dir, then copy `boot.iso` to `nodes/<node>/boot.iso`:
   `r9-iso-builder <node.kernel> <outdir> --append=<node.bootString>
   <node.initrd> bootfs.paq` (stages the initrd as `/boot/bootfs.paq`; no
   `--efi`; the kernel/initrd are inside the ISO, not QEMU `-kernel` args).
4. **Root disk**: for the disk with `role = "root"`, copy/reflink
   `plan.nodes[].image` (the `r9Image` `root.img`) to the expanded disk path
   and make it writable; non-root disks with only `sizeMiB` are sparse raw
   files of that size. Every disk path must be unique across the plan; never
   share a writable disk or reuse the store image path directly.
5. Run `render.py` and load the resulting `.mm` into a fresh owned namespace.
   The `-serial file:<serial>` path is written by QEMU; the runner owns
   teardown with `clear namespace <namespace>` (never global clears).

The renderer rejects unsafe/malformed plans before writing anything: path
traversal (`..`), absolute/escaping disk paths, missing `{runId}` or node
identity, duplicate node names, duplicate expanded disk paths or duplicate
disk templates within a node, shared writable disks, non-native backchannels,
global-clear commands/flags, invalid VLAN IDs, mixed/missing networks on
multi-node plans, bad names/namespaces/run IDs, and malformed CLI context.

### Generated `.mm` command layout

For each node, with every line prefixed by `namespace <namespace>`:

- `vm config qemu <qemu-system>`, `machine virt` (aarch64) or
  `q35` (x86_64), `cpu host`, `vga none`, `memory <MiB>`, `vcpus <N>`,
  `snapshot false`, `backchannel true`;
- `vm config disks <disk>,virtio,writeback ...` (the plural command; the
  list is replaced per node);
- `vm config net <bridge>,<vlan>,virtio-net-pci-non-transitional ...` when
  networks are nonempty. The modern non-transitional driver is mandatory:
  r9's virtio-net driver rejects the transitional device ID. `r9-vm`/minimega
  default `e1000` is not bound by r9;
- aarch64: `vm config kernel <kernel.elf>` and
  `vm config qemu-append -enable-kvm -serial file:<serial> -dtb
  <virt-patched.dtb> -device loader,file=<boot-fossil.paq>,addr=0x48000000`;
- x86_64: `vm config cdrom <boot.iso>` and `vm config qemu-append -enable-kvm
  -serial file:<serial>`; no `kernel`, `initrd`, or `append` is ever emitted
  for x86_64;
- `vm launch kvm <node>` for every node, then explicit `vm start <node>`
  commands (no `vm start all`).

Because `clear vm config` is forbidden, every field used is rewritten per
node; multi-node plans cannot mix empty and non-empty networks (the renderer
rejects that).

### QEMU overrides for the r9 kernels

Minimega's generic KVM argv places NICs and its backchannel behind a
`pci-bridge` with bus id `pci.1`, uses transitional `virtio-serial-pci`, and
on aarch64 adds an empty `-drive media=cdrom` (which QEMU 8.2 rejects). r9's
aarch64 PCI walk only scans bus 0 and both kernels reject transitional virtio
IDs. The renderer therefore emits `vm config qemu-override` pairs once per
namespace (they are replaced/accumulated before any launch):

- both arches: `virtio-serial-pci,id=virtio-serial` →
  `virtio-serial-pci,disable-legacy=on,id=virtio-serial` (modern 1af4:1043);
- aarch64 only: `-M virt` → `-M virt,gic-version=3` (minimega validates
  `vm config machine` against `qemu -M help`, so the config sets `virt` and
  the final QEMU argv gets the GICv3 machine via override),
  `,bus=pci.1,addr=` → `,addr=` (NIC/backchannel move to root
  bus slots starting at 0x1), `pci-bridge,id=pci.1,chassis_nr=1` →
  `...,addr=0x1f` (park the unused bridge at slot 31), `qemu-xhci,id=xhci` →
  `...,addr=0x1d`, `bus=usb-bus.0` → `bus=xhci.0`, and `-drive media=cdrom` →
  `-drive media=cdrom,if=none`.

x86_64 q35 keeps minimega's pci-bridge layout because r9's q35 walker recurses
through PCI bridges; only the virtio-serial modern override is needed there.
These overrides were validated against QEMU 8.2.2 on the live aarch64 Lima
venue (`pci-bridge` at slot 1; root bus devices: NIC 1af4:1041, serial
1af4:1043, root disk 1af4:1001 accepted by r9); x86_64 q35 was validated for
QEMU argv acceptance/layout locally with QEMU 11.1.2 and awaits its native
`x86_64-linux` live venue.

## 3. Tests

Offline stdlib tests:

```sh
python3 gates/minimega/mm/tests/test_render.py -v
python3 gates/minimega/mm/tests/test_plans.py -v
MM_TEST_ALL=1 python3 gates/minimega/mm/tests/test_plans.py -v   # all 68 IDs x both arches
```

- `test_render.py` uses plan fixtures under `tests/fixtures/` (validated
  against the M1.1 rendered-plan schema) to cover control/single aarch64,
  relay-4 aarch64, relay-4 x86_64, custom serial dir, quoting, determinism,
  unique disks/serial paths, native backchannel, boot DSL, and all malformed/
  global-clear/duplicate-disk rejection cases.
- `test_plans.py` evaluates the real `plan.nix` + `r9Image` pipeline with a
  synthetic flake package overlay (placeholder store paths for the
  integration-owned kernel/initrd/iso-builder attrs; nothing is built) and
  validates every sampled plan against `rendered-plan.schema.json` plus the
  registry semantic checks. `MM_TEST_ALL=1` runs all 68 experiments on
  aarch64 and x86_64; this was run successfully during M1.5/M1.6 development.
