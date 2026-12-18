# Wave 1 (`R1E`): `vwhois` — Plan 9 Identity & Face Viewer (`examples/vwhois/`)

* **Worktree / Branch:** `../wt-pkg-vwhois` / `feat/app-vwhois` (from `main`)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/vwhois/**` (brand-new standalone crate)
* **Parallelism:** Runs 100% in parallel with `R1A`–`R1D`, `R1F`, `docs/storage-root/`, and Venus GL bringup.

## Hard Rules
- Create ONLY files under `sys/src/libstd_r9/examples/vwhois/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- Support BOTH classic Plan 9 `vwhois(1)` plumber dispatch (`vwhois <user@domain|user> ...` plumbing a `seemail` / `showface` message to `faces`/`plumber`) AND a clean interactive/CLI identity lookup mode (resolving `/lib/face/.dict`, `/adm/users`, and mesh `/n/dom/<dom>/users` when present).
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~20k Tokens)
1. `sys/src/libstd_r9/examples/plumb/Cargo.toml` & `src/lib.rs` (exact `r9-plumb` client usage)
2. `sys/src/libstd_r9/examples/r9-plumb/src/mesg.rs` (`PlumbMessage` formatting)
3. `sys/src/libstd_r9/examples/guitools/src/viewers.rs` (`Faces` parser format)

---

## Specification (`vwhois [-p] [-d <face_dir>] <address|user> ...`)
* **Plan 9 `vwhois(1)` Semantics:**
  - Default mode: for each address/user argument, resolve `(user, domain)` (defaulting domain to `#e/site` or local mesh domain) and send a `r9-plumb` message to the `seemail` port (`src=vwhois`, `dst=faces`, `attr=mailtype=new sender=<addr> digest=<blake3>`, `data=<addr>`) so `faces` / `plumber` displays the person's face immediately!
  - `-p` (print / lookup mode, or fallback when `/mnt/plumb/send` is unavailable): resolve face icon path from `/lib/face/.dict` (Plan 9 face dictionary format `<domain>/<user> <path>`) and print `<addr>\t<face_path>\t<principal_info>` cleanly.
  - Pure testable core (`vwhois::parse_address`, `vwhois::FaceDict::lookup`, `vwhois::build_plumb_message`) separated from `/mnt/plumb/send` I/O so all logic is 100% host-tested!

---

## RED-First Tests & Verification
Write host tests covering `user`, `user@domain`, `domain!user` normalization, `.dict` exact + domain-wildcard + `unknown` fallback resolution, `PlumbMessage` wire encoding, and CLI flag handling.
Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/vwhois/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/vwhois/Cargo.toml
cargo xtask std --arch aarch64 --program vwhois
cargo xtask std --arch x86-64 --program vwhois
```
Commit cleanly on `feat/app-vwhois`.
