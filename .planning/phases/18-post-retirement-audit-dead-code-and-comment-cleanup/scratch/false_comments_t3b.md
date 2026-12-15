# False Comments Flagged by W2-T3B (for Wave 4)

- `venti/src/compress.rs:196`: `/// An arena: the index of one 64 KiB data super-block.` — `ArenaId` indexes a full arena (`2^arena_shift` super-blocks), not a single 64 KiB super-block.
- `venti/src/format.rs:1`: `//! ... a 4 KiB header, 64 KiB of zero padding` — contradicts line 22 (`4 KiB of header and 60 KiB of zero padding` totaling 64 KiB `HEADER_REGION`).
- `sys/src/libstd_r9/examples/roadssrv/src/main.rs:3`: `//! The daemon loop and 9P tree are the next slice;` — stale; the 9P tree is already implemented in `src/vfs.rs`.
- `sys/src/libstd_r9/examples/upas/src/rfc5322.rs:39`: `/// The address, or the display name when it has no '@'.` on `Address::display` — false; returns `&self.address` unconditionally.
- `sys/src/libstd_r9/examples/upas-tools/src/imap.rs:750,795`: `SearchCriteria.uids` is parsed in `parse_search`, but `search_matches` ignores `criteria.uids` (`_by_uid: bool`).
