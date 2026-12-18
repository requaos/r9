# Wave 1 (`R1F`): `webfs` — Plan 9 `webfs(4)` Synthetic HTTP 9P Filesystem (`examples/webfs/`)

* **Worktree / Branch:** `../wt-pkg-webfs` / `feat/app-webfs` (from `main`)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/webfs/**` (brand-new standalone crate)
* **Parallelism:** Runs 100% in parallel with `R1A`–`R1E`, `docs/storage-root/`, and Venus GL bringup.

## Hard Rules
- Create ONLY files under `sys/src/libstd_r9/examples/webfs/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- Serve the exact Plan 9 `webfs(4)` 9P2000 synthetic tree using `r9-9p` (`postmount`, matching `paqfs`/`fossilsrv`/`plumber`).
- Separate the pure URL parser, HTTP/1.1 client codec, and `r9_9p::Handler` state machine from live `TcpStream` transport so all protocol/redirect/header/chunked-encoding/9P-tree cases are 100% host-tested over loopback!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~25k Tokens)
1. `sys/src/libstd_r9/examples/r9-9p/src/{lib,postmount}.rs`
2. `sys/src/libstd_r9/examples/paqfs/src/main.rs` (`postmount` `-m` / `-s` / `-i` CLI idiom)
3. `sys/src/libstd_r9/examples/migd/src/vfs.rs` (clean `clone`-style `<n>/{ctl,...}` `r9_9p::Handler` pattern)

---

## Specification (`webfs [-i] [-m <mtpt>] [-s <srvname>] [-A <useragent>]`)
* Default mountpoint: `/mnt/web` (standard Plan 9 `webfs(4)`).
* **Exported 9P2000 Tree:**
  ```text
  /mnt/web/
  ├── ctl                    # global settings: `useragent <ua>`, `timeout <ms>`, `flushauth`
  ├── clone                  # open allocates connection <n>; read returns "<n>\n"; write ctl commands
  └── <n>/
      ├── ctl                # `url <url>`, `baseurl <url>`, `request <GET|POST|HEAD>`, `headers <k: v>`, `contenttype <ct>`
      ├── body               # read triggers HTTP fetch (following up to 10 301/302/303/307/308 redirects), streams response body
      ├── postbody           # write buffers POST request body before reading `body`
      ├── parsed/
      │   ├── url            # canonical resolved URL
      │   ├── scheme         # http / https
      │   ├── host           # hostname
      │   ├── port           # port string
      │   ├── path           # path component
      │   ├── query          # query component
      │   └── fragment       # fragment component
      └── <header_name>      # response headers exposed as lowercase synthetic files (e.g., `contenttype`, `location`, `status`)
  ```
* **HTTP/1.1 Transport:**
  - Pure-Rust HTTP/1.1 client over `std::net::TcpStream`: `GET`/`HEAD`/`POST`, `Content-Length`, `Transfer-Encoding: chunked`, relative + absolute redirect resolution, strict header/URL bounds (reject CRLF injection in URLs and headers!), configurable timeout.
  - Clean named error (`webfs: tls not configured` or pure-Rust TLS hook if available without breaking `#![forbid(unsafe_code)]`) for `https://` when TLS certs/transport aren't configured.

---

## RED-First Tests & Verification
Write host tests in `sys/src/libstd_r9/examples/webfs/tests/`:
1. URL parser & relative `baseurl` resolution (`http://host:8080/a/b?q=1#f`, CRLF rejection).
2. Loopback HTTP/1.1 server tests driven **through the real `r9_9p::Handler`** (`open clone` -> `write url` -> `read parsed/host` -> `read body` -> `read contenttype`):
   - `GET` with `Content-Length`
   - `GET` with `Transfer-Encoding: chunked`
   - `302 Found` redirect chain + redirect-loop cap (`> 10` fails closed)
   - `POST` via `postbody`
3. Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/webfs/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/webfs/Cargo.toml
cargo xtask std --arch aarch64 --program webfs
cargo xtask std --arch x86-64 --program webfs
```
Commit cleanly on `feat/app-webfs`.
