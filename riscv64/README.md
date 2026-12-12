build setup

```
rustup target add riscv64gc-unknown-none-elf
```

build:

```
cargo xtask build --arch riscv64
```

run:

```
cargo xtask qemu --arch riscv64
```

boot smoke (RV-02): builds `lib/config_virt.toml`, boots under OpenSBI on
QEMU virt, requires the SMP and rfork self-check markers, and relies on the
kernel's SBI SRST shutdown for a deterministic zero exit:

```
nix develop --command gates/riscv64/boot-smoke.sh
```

host unit tests (rfork flag parsing and the `port::smp` hook state; the
crate's `default-target` is the bare-metal triple, so name the host triple):

```
cargo test -p riscv64 --bins --target aarch64-apple-darwin   # on an arm64 mac
cargo test -p riscv64 --bins --target x86_64-apple-darwin    # or its x86_64 twin
```
