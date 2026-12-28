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

Protected-profile session to an r9 CPU server:

```sh
tools/r9term/target/release/r9term-desktop \
  -h cpu.lab.r9 -p 17010 -u glenda -d lab.r9 \
  --profile work --factotum-rpc /mnt/agent/rpc
```

Remote mode uses the canonical enrolled profile or protected Factotum profile
path.  Legacy pinned empty-certificate compatibility is removed.  The local
`/dev/draw` interpreter feeds the wgpu blit pipeline.

## Guided offline enrollment

Enroll a desktop client from a canonical `R9ENROL\0` enrollment file and its
`r9enroll://` verification QR:

```sh
r9term-desktop enroll --name my-mac
```

The client generates its own X25519 static secret locally and prints only its
public key.  Give that key to `meshsetup` on the Pi, then supply the offline
`R9ENROL\0` file and its verification QR URI (or a QR file) and confirm the
six-digit SAS.  Use `--bundle <path>`, `--qr-file <path>` and `--sas <six
digits>` for non-interactive scripts; camera input is not required.  After
saving, the default flow connects with the enrolled identity.  `--no-connect`
stops after saving (useful for provisioning and tests).

Reconnect later without rotating the client key:

```sh
r9term-desktop connect --name my-mac
# or: r9term-desktop --enrolled-profile my-mac
```

Profiles live under the platform config directory (`$XDG_CONFIG_HOME/r9term-desktop`
on Linux, `~/Library/Application Support/r9term-desktop` on macOS), overridable
with `R9TERM_CONFIG_DIR`:

```text
<config>/profiles/<name>/client.key     # 0600, client X25519 static secret only
<config>/profiles/<name>/enrollment     # 0600, canonical profile text fields
<config>/profiles/<name>/<digest>       # 0600, exact R9CRED\0\0 credential companion
```

Directories are `0700`; files are written atomically and kept `0600`.  The
`enrollment` file contains the canonical `domain`, `user`, `endpoint`,
`root_kid`, `root_issuer`, `root_ed25519_pub`, `observed_epoch`, `user_cred`,
`gateway_cred`, `psk` and `server_pub` fields and carries no legacy version or
certificate fields.  Old profiles are rejected without migration.  The client private key is never
placed in the QR/URI, logged, or passed on the command line.  `Debug` output
and errors redact the client secret and PSK.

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
