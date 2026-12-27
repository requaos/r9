# `r9-cc`

Pure-Rust out-of-band guest responder for r9.  It serves two framings over
one console port (default `/dev/virtio-ports/cc`):

- **Native minimega `cc`** — guest-initiated `RON` handshake followed by
  Go-gob encoded `ron.Message` traffic, pinned to minimega commit
  `3284a63ba8f1486c46a88be06f8abb3fc7d15d53` (`internal/ron` and
  `cmd/miniccc`).
- **Private harnesses** — binary `MMCC` (`0x4D`) and single-line NDJSON
  (`0x7B`) framing used by standalone QEMU/xtask gates.

## CLI

```
r9-cc [--protocol auto|native|private] [--port <path>] [--stage-root <dir>]
```

- `--protocol auto` (default): waits up to 450 ms for host-sent private bytes
  (`{` or `M`, after optional whitespace).  Those select the private
  `MMCC`/NDJSON loop.  If the host is silent (native minimega virtual
  serial) or sends non-private bytes, `r9-cc` initiates the native RON
  handshake (`"RON"` out, exact `"RON"` in) and handles gob messages.  A
  failed/invalid native handshake closes and retries after the reconnect
  delay.
- `--protocol native`: immediately starts the native RON handshake; does not
  wait for the host to speak first.
- `--protocol private`: immediately serves `MMCC`/NDJSON (existing private
  behavior; no detection window).

Environment:

- `R9_CC_UUID` — optional configured client UUID (trimmed, lower-cased).
  When unset/empty, the native handshake carries an empty `Client.UUID`;
  minimega serial binding adopts the VM UUID and the agent adopts it from
  the server's `MESSAGE_CLIENT` ack.
- `HOSTNAME` — fallback hostname when `/dev/sysname` is unavailable.
- `PATH` — program lookup for native commands; `<stage_root>/files/<name>`
  is the fallback search path.

Staged files live under `<stage_root>/files` (default `/tmp/miniccc`).

## Native protocol behavior

- **Handshake**: guest writes `RON`, requires `RON` back, sends the first
  gob message as `MESSAGE_CLIENT` with `Message.Version = "v1"`, full
  `Client` metadata (`Arch` normalized to `aarch64`/`x86_64`, `OS = "plan9"`,
  hostname, version `r9-cc-0.1.0`, IPs/MACs, capabilities, processes, tags)
  and **no responses**.  The first server message must be a
  `MESSAGE_CLIENT` ack with a v1 version; UUID adoption happens there.
- **Messages**: handles `MESSAGE_COMMAND`, `MESSAGE_FILE`,
  `MESSAGE_CLIENT`, `MESSAGE_HEARTBEAT`; unknown/newer message types and
  unsupported pipe/tunnel/UFS messages are ignored safely.
- **Heartbeat**: a periodic (default 5 s) and prompt (woken when responses
  or tags are queued) `MESSAGE_CLIENT` state heartbeat carries running
  processes, queued responses and tags.  Responses and tags are cleared
  only after a successful send; failed sends remain queued for the next
  heartbeat/reconnect.
- **Commands**: processed in ascending command ID order.  Kill-only
  commands (`PID`/`KillAll` with no command/FilesSend/FilesRecv/ConnTest)
  run immediately even while a foreground command is running.
  `Command.Command` is an argv vector executed directly (no shell), with
  program lookup through `PATH` then `<stage_root>/files`.  Stdout/stderr
  are captured up to 4 MiB each (then a truncation note is appended).
  Background commands return immediately (`exit 0`, empty output,
  `RecordExitCode = false`) and stay tracked for heartbeats and kill/killall.
  `Command.Timeout` (nanoseconds) kills the process and reports exit `-1`
  with a timeout note.  `ConnTest` supports `tcp`/`udp` endpoints in
  `tcp://host:port` or `tcp!host:port` form.  `Once`/`Serial` and resent
  command copies across reconnects are deduplicated/retained best-effort
  like miniccc.
- **Files**: `FilesSend` requests files from the server with
  `File{Name, Size, Hash}` (SHA-256), accepts `Unchanged`, or receives
  chunks into `<stage_root>/files/<relative>` with traversal/absolute-name
  rejection, parent directory creation, offset writes, temp+rename and
  permissions.  `FilesRecv` sends files in 102400-byte chunks (`ID =
  command.ID`, name relative to `/`, permissions, offsets, EOF), sends an
  empty file as one present empty chunk with `EOF = true`, expands simple
  globs (`*`, `?`, `[...]`), and sends failures via
  `Message{Type: MESSAGE_FILE, File{ID, Name}, Error}` while failing the
  response (`exit -1`, stderr, `RecordExitCode = true`).
- **Reconnect**: connection loss resets per-connection session state and
  closes the port; persistent process table, responses, tags, adopted UUID,
  queued commands and Once/resent state survive across reconnects.  The
  caller reopens the port and the agent re-handshakes.
- **Limits**: gob messages are capped at 16 MiB; slice/map/string/byte
  lengths are checked against their enclosing message; remote type
  descriptors may use arbitrary Go type IDs (validated against definitions,
  with duplicate/unknown/unsupported/trailing/truncated input failing
  closed).  The decoder never panics on untrusted bytes.

## Library modules

- `r9_cc::ron` — RON data model (`Message`, `Command`, `Client`, `Filter`,
  `ConnTest`, `Process`, `Response`, `File`) and constants.
- `r9_cc::ron_gob` — `GobEncoder`/`GobDecoder`, `exchange_ron_magic`,
  `write_ron_magic`, `read_ron_magic`, `GobError`, `TYPE_DEFINITIONS`.
- `r9_cc::native` — `NativeAgent`, `NativeConfig`, `NativeExecutor`,
  `NativeChild`, `ExecPlan`, `ProcessExecutor`, `resolve_program`.
- `r9_cc` — existing private `CcDaemon` and codecs (`proto`, `fs_stage`,
  `runner`) preserved with unchanged behavior.

## Tests and vectors

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9-cc/Cargo.toml
```

Vectors under `tests/vectors/` were generated with Go `encoding/gob` from
the pinned minimega `internal/ron` package; see `tests/vectors/README.md`
for provenance and the generator source.
