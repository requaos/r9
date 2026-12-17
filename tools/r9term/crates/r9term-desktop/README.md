# r9term-desktop

A native macOS/Linux frontend for the pure-Rust `r9term` drawterm.  It replaces
Harvey's C drawterm with a `winit` window, a safe `wgpu` Metal/Vulkan swapchain,
and the shared `r9term-proto`, `r9term-draw`, and `r9term-vfs` crates.

## Build and test

From the repository root inside the dev shell:

```sh
cargo test  --manifest-path tools/r9term/Cargo.toml
cargo clippy --manifest-path tools/r9term/Cargo.toml --all-targets
cargo build --release --manifest-path tools/r9term/Cargo.toml -p r9term-desktop
```

## Run

From the repository root with Nix:

```sh
nix run .#r9term-aarch64-darwin
nix run .#r9term-x86_64-linux
```

Without arguments the app opens the local demo, including from Finder. Use `--` before connection arguments in `nix run`.

Local smoke test with no server:

```sh
tools/r9term/target/release/r9term-desktop --demo
```

Pinned drawterm session to an r9 CPU server:

```sh
tools/r9term/target/release/r9term-desktop \
  -h cpu.lab.r9 -p 17010 -u glenda -d lab.r9 \
  --psk "$(printf '11%.0s' {1..32})" \
  --server-pub "$(printf '22%.0s' {1..32})"
```

`--psk` and `--server-pub` are 32-byte hex values.  Remote mode uses the same
`Noise_IKpsk2` plain exchange and sealed `/mnt/cpu` clone as the Android client,
then serves the generation-1 reverse `/mnt/term` session from a background
thread.  The local `/dev/draw` interpreter feeds the wgpu blit pipeline.

## Desktop input

| Desktop | Plan 9 |
| :--- | :--- |
| Left click | `B1` |
| Middle click | `B2` |
| Right click | `B3` |
| Option+Left | `B2` |
| Command+Left | `B3` |
| Option+Command+Left | `B2\|B3` |
| Backspace / Forward Delete | `DEL` (`0x7f`) |
| Command+V | paste clipboard into `/dev/cons` and `/dev/kbd` |
| Command+Q | close the window |

The crate is `#![forbid(unsafe_code)]`; all GPU surface creation goes through
`wgpu::Instance::create_surface(Arc<Window>)`.
