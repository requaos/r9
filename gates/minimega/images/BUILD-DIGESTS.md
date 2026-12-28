# Fresh aarch64 node image builds

Built on the session host (`aarch64-darwin`) from the code-equivalent tree at
system commit `f8539575` (later commits in this series touch `gates/minimega`
and documentation only; `gates/` is excluded from the image source filter).
These are host-built image artifacts; live boot and experiment evidence is
recorded separately in `docs/minimega-experiments/VERIFICATION.md`.

| Node | Flake attr | Store path | `root.img` SHA-256 |
|---|---|---|---|
| `fossil01` | `minimega-image-aarch64-fossil01` | `/nix/store/bbpjh0wz0vakk7gyx9f7s8szxxifqwfn-r9-image-arm64-bootfs-0` | `ac1cb66f2924757a28a00bc67161e68f266e0c788fec7d7321653a2de1521fe9` |
| `cpu01` | `minimega-image-aarch64-cpu01` | `/nix/store/9n1cg0d0w4gk48i02llk9c776zcy07f0-r9-image-arm64-bootfs-0` | `bdbdced66f23970ea550947fe09077e93136802a74512e88e66a56c66fc342ce` |
| `cpu02` | `minimega-image-aarch64-cpu02` | `/nix/store/0ij084hx73r8hw6wm8j1q5m0fli3cipc-r9-image-arm64-bootfs-0` | `5bbe89c0e97ce32cb551ab52edf16076f999bb9ffab45d66d39d741db411a550` |
| `cpu03` | `minimega-image-aarch64-cpu03` | `/nix/store/5h2yi3j0c2wgvhfsf3q4nph7abc0ap2k-r9-image-arm64-bootfs-0` | `102c8026d311f7684b426eb34b2b070333b7234da60c101b686d6fdd742739fa` |
| `cpu04` | `minimega-image-aarch64-cpu04` | `/nix/store/vsl65gf8gqcv6ijrf7jnwqrnk4rv0c9j-r9-image-arm64-bootfs-0` | `adda934dfe027b79c154f04f87631554885112ef8ca914e784d2581180e74fa5` |
| `cpu05` | `minimega-image-aarch64-cpu05` | `/nix/store/ga4r8nghm3ckxm4r6j5b6xflnxjcdmwv-r9-image-arm64-bootfs-0` | `1082b4ee5bd468c1e4d18c36a0d4f83f0ca53729d2442c10c6615beec56ff971` |

Kernel and initrd used by the live aarch64 runs:

| Artifact | Store path | SHA-256 |
|---|---|---|
| kernel (`minimega-minimega`) | `/nix/store/n7fki3w903bkd7vpsfdyf3nlkqh71yax-r9-kernel-virt-minimega-minimega` (`kernel-virt.elf`) | `14de00390281f61fae546ce5bbe9a0c993ecbf8592afcdb789ac35cbced13524` |
| initrd (`initrd-fossil-a64-minimega`) | `/nix/store/kqdqldaxv4ghbw4zf9hs6d2nh1kg1rvq-r9-initrd-fossil-a64-minimega` (`boot-fossil.paq`) | `908e5169d6c4fb5c27de9d5b5e7e0d698bf374a84581ddc60dbceb11ddc317e0` |

Verification performed on the built artifacts:

- `meta.json` closure includes `auxtools` on every listed image (and
  `fossilsrv`, `upas`, `upas-tools`, `ventisrv`, `chat-rs` on `fossil01`;
  the compute role packages on `cpu01`..`cpu05`).
- Extracted stage tarballs for each image contain:
  - `/cfg/r9/configuration.user.nix` with the declared `sysname` and
    `networking.interfaces` addresses;
  - `generations/gen-0001/hooks/boot.preActivationCommands` with
    `/bin/echo -n <node> > /dev/sysname`;
  - `generations/gen-0001/hooks/system.activationScripts/r9-network` with the
    generated single-quoted `ipconfig`/raw-`ipifc` commands for each address
    in declared order (e.g. `cpu01` relay address before pair-share address).

Build command (aarch64 only; run from the worktree):

```sh
nix build --no-link --print-out-paths --max-jobs 6 \
  .#minimega-image-aarch64-fossil01 \
  .#minimega-image-aarch64-cpu01 \
  .#minimega-image-aarch64-cpu02 \
  .#minimega-image-aarch64-cpu03 \
  .#minimega-image-aarch64-cpu04 \
  .#minimega-image-aarch64-cpu05
```

Remaining image work:

- `cpu06`, `da01`, `venti01`, `venti02`, `venti03`, `term01`, `term02`
  aarch64 images were not rebuilt in this session; their existing store
  outputs predate the sysname/auxtools/network commits and must be rebuilt
  before use in live runs.
- `x86_64` node images were not built or live-tested on this aarch64 host
  (`venue_missing:x86_64-native`); host configuration tests evaluate the
  shared modules for both architectures.
