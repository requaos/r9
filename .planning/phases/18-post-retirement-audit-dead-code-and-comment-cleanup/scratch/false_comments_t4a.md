# False Comments Flagged by W2-T4A (for Wave 4)

- `sys/src/libstd_r9/overlay/files/std/src/sys/alloc/r9.rs:182-187`: describes `ARENA_LEN = 0xffff_f000` as `"a whole gibibyte less one page"`, whereas `0xffff_f000` is **4 GiB** less one page.
- `sys/src/libstd_r9/overlay/files/std/src/sys/net/connection/r9.rs:121, 130-131`: claims `"A conversation number is below 16 (devip/conv.rs: NCONV)"`, whereas `port/src/devip/conv.rs:74` defines `NCONV = 64`.
- `sys/src/libstd_r9/overlay/files/std/src/sys/net/hostname/r9.rs:3-5`: claims `"r9's console device has no such file [#c/sysname]"`, whereas `port/src/devcons.rs` implements `#c/sysname`.
- `sys/src/libstd_r9/overlay/files/std/src/os/r9/mod.rs:281-283` and `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs:1069-1071`: claim a 9P mount `"leaves by None alone"`, whereas `cunmount` supports unmounting by posted service path (verified by `srvtest/src/main.rs:89-91`).
