# Fresh aarch64 node image builds

Built on the session host (`aarch64-darwin`) from the code-equivalent tree at
commit `ec2d4ac6` (later commits in this series touch `gates/minimega`
documentation/credentials helpers only; `gates/` is excluded from the image
source filter). These are host-built image artifacts only: no live minimega
boot was run in this session, so this file is not live boot evidence.

| Node | Flake attr | Store path | `root.img` SHA-256 |
|---|---|---|---|
| `fossil01` | `minimega-image-aarch64-fossil01` | `/nix/store/yj4qm2drzbn1bk6hialpzjldfd7whjkv-r9-image-arm64-bootfs-0` | `f57ad0b2dccc0d4602a5701d2900b433514a62dff93712cc3a993b17d0daf90b` |
| `cpu01` | `minimega-image-aarch64-cpu01` | `/nix/store/f45vl8cqd51aaiarpq85m873wi17hh3q-r9-image-arm64-bootfs-0` | `4372ee7c9fba094c5b5ea3bd5cb47623e6bbf7f9b3ff690a1ee8aca2e7f11a41` |
| `cpu02` | `minimega-image-aarch64-cpu02` | `/nix/store/5x8lrdzdd2mlc36mn78fr77qgqp9rnh0-r9-image-arm64-bootfs-0` | `6c8d1b4689af54fd175899ecfdd28a1a56acea38172ec3f4f0da15487a917815` |
| `cpu03` | `minimega-image-aarch64-cpu03` | `/nix/store/05v6g65qw391zs6zlad76l29dyrw6zyz-r9-image-arm64-bootfs-0` | `bc7dd3aa6b0f2e303c16449bcadbfa7b4c99ec84730cff975ee957848e9c168a` |
| `cpu04` | `minimega-image-aarch64-cpu04` | `/nix/store/ls9mq45v8whdcwic3dc8gzqyqfmm42q2-r9-image-arm64-bootfs-0` | `928cd8288c81407ee765011a6e6da5d9b06d41dd0951fa02015dab1cd1d1b598` |
| `cpu05` | `minimega-image-aarch64-cpu05` | `/nix/store/1k9bfjzwik8a698m2hcl744rniq23bfa-r9-image-arm64-bootfs-0` | `7ec37bf5c424c001cb9a31aa0aec46838eafedbe1120795b7444c186e9d82ffe` |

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
