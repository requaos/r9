# Glaringly False Comments for Wave 4 Cleanup (Tier 4C)

1. `sys/src/lib/r9-draw/src/input.rs:79`: Comment claimed `i32/u32 fields always fit 11 characters` in `expect(...)`, but `i32::MIN` formatted is 11 chars (`-2147483648`), while `field.len() - 1` is 11 chars, which barely fits and would overflow if formatting was not tightly bounded.
2. `tools/r9term/crates/r9term-proto/src/compound.rs:37`: Implied compound op count was validated by packet size, but `count` could be set up to 65535 while buffer was only 9 bytes, causing unverified preallocation before parsing loop.
3. `tools/r9term/crates/r9term-draw/src/devdraw_srv.rs:337`: Image allocation only checked `rect.is_empty()` and assumed valid pixel buffer dimensions, whereas large dimensions (e.g. >16384 or overflowing i32 multiplication) would wrap or overflow buffer sizes.
