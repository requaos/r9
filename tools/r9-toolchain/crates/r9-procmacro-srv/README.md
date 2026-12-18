# r9-procmacro-srv

Out-of-process proc-macro bridge for r9's static ELF64 toolchain.

A macro server is an ordinary static program that reads and writes
length-prefixed frames over stdin/stdout (`#|` pipes). The compiler-side
`Client` spawns it with `std::process::Command` and sends expansion
requests; no shared object is loaded (`dlopen`/`.so`) and the crate has no
dependencies and forbids unsafe code.

## Wire format

Each frame is a 4-byte big-endian payload length followed by the payload.
Payloads are capped at `MAX_FRAME_LEN` (1 MiB); declared lengths are checked
before allocating, and oversized or truncated frames are errors. Inside a
payload, fields are a 1-byte message tag and length-prefixed (`u32` big
endian) UTF-8 strings.

Requests: `VersionCheck`, `ListMacros`, `ExpandDerive`, `ExpandAttr`,
`ExpandFnLike`, `Shutdown`.

Responses: `Version`, `MacroList`, `Expanded`, `Error` (with an
`ErrorCode`), `ShutdownAck`.

## Layout

- `src/codec.rs` — framing and checked length-prefixed primitives
- `src/protocol.rs` — message records and encode/decode
- `src/server.rs` — `MacroServer` trait and `serve` loop
- `src/client.rs` — `Connection<R, W>` and process-spawning `Client`
- `src/demo.rs`, `src/bin/demo_macro.rs` — demo derive/attribute/fn-like
  macro server binary (`demo-macro`)
- `tests/` — codec, in-memory duplex loopback, and subprocess pipe tests

## Verification

```sh
cargo test --manifest-path tools/r9-toolchain/crates/r9-procmacro-srv/Cargo.toml
```

`cargo xtask std` builds programs from `sys/src/libstd_r9/examples/`, so this
standalone crate is not wired into it here; the library and demo binary use
only `std` APIs available in `libstd_r9` (`Read`/`Write`, `Command` pipes,
`ExitStatus` and standard formatting).
