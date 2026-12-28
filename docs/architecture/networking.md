# Networking and synchronized audio

> **Status:** Current implementation with documented protocol divergences and host/QEMU evidence boundaries.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** `devip` (`#I`), multi-NIC `devether` (`#l`), `netmgr`, kernel `#A`, and `audiomux`. Physical Wi-Fi, multi-DAC acoustic synchronization, and full minimega networking evidence are not claimed.

## Architecture

Applications use Plan 9 synthetic files rather than a POSIX socket API. `devether` publishes Ethernet interfaces, `devip` binds those media to an event-driven smoltcp stack, and `netmgr` automates association, credentials, and DHCP. Audio follows the same namespace model: `#A` supplies PCM/DMA telemetry and `audiomux` mixes and synchronizes endpoints.

```mermaid
flowchart LR
    APP[rc, netmgr, servers, audiomux] --> NS[Per-process namespace]
    NS --> L[#l ether0...ether3]
    NS --> I[#I /net]
    NS --> A[#A /dev/audio*]
    L --> DRV[Wired / wireless driver cores]
    I --> SM[smoltcp 0.14 event-driven bridge]
    DRV --> SM
    SM --> TCP[TCP / UDP / ICMP / ICMPv6 / ipifc]
    A --> DMA[AudioDmaBackend / VirtIO-Sound]
    A --> MUX[audiomux mixer + lead planner + PI resampler]
    MUX --> REM[Mounted local or remote audio namespaces]
```

**Direction:** device frames move upward through `#l` and the smoltcp bridge into file conversations; file operations and timer/RX wakeups drive work downward. Audio samples move from clients through the mixer to sinks, while telemetry moves back into the synchronization controller.

## `devip`: `/net` over smoltcp

The current stack attaches only specification `0` (or the empty specification). Other stack specifications fail with `bad specification`. It supports IPv4 and IPv6, with IPv4 addresses represented in 16-byte v4-mapped form.

Protocol directories are `tcp`, `udp`, `icmp`, `icmpv6`, and `ipifc`. `gre`, `esp`, `rudp`, `igmp`, `ipmux`, and the `pkt`/`netdev` mediums are absent rather than stubs. `/net/bootp` is also absent.

### File surface

| Location | Current semantics |
|---|---|
| `/net/arp` | 90-byte entries with `flush`, `add`, and `del`. It is a devip-owned snoop-fed view, not a writable steering interface into smoltcp's private neighbor cache. |
| `/net/iproute` | Route listing and `flush`, `tag`, `add`, `remove`, `route`; longest mask wins. |
| `/net/ipselftab` | Read-only local-address table. |
| `/net/ndb` | Bounded free-form network database text. |
| `/net/log` | Blocking netlog reads with `set`, `clear`, and `only` controls. |
| `<proto>/clone` | Allocate a conversation and return its ctl channel. Exhaustion reports `Enodev`. |
| `<proto>/<n>/ctl` | Generic `connect`, `announce`, `bind`, `ttl`, `tos`, `ignoreadvice`, multicast, and protocol-specific verbs. |
| `<proto>/<n>/data` | TCP byte stream; UDP/ICMP datagram semantics. A short datagram read discards the remainder. |
| `<proto>/<n>/err` | Conversation error queue. |
| `<proto>/<n>/listen` | Accept an incoming call after `announce`. |
| `<proto>/<n>/{local,remote,status,stats}` | Endpoint and protocol telemetry. |

TCP adds `close`, `hangup`, `hangupxmit`, `keepalive`, `checksum`, and `tcporthogdefense`. The last two are accepted and recorded with a netlog note because smoltcp has no equivalent switch; they are not silent checksum or defense implementations. UDP `headers` uses the 52-byte metadata prefix. ICMP and ICMPv6 data retain their full IP-header shapes through bridge synthesis/parsing.

### Event and wakeup model

`devip` does not require a polling kernel process. It drives smoltcp from three sources:

1. RX interrupt wakeups after Ethernet ingress;
2. a one-shot deadline derived from `poll_at`, serviced by the existing timer tick;
3. local file operations that mutate socket state.

Loopback TX feeds RX synchronously and is drained in a bounded loop. Socket wakers are re-registered after every wake, and wake-after-drop work is deferred until the stack cell is released. The RawWaker vtable is a named unsafe-code exception in `devip_waker`; the rest of `devip` remains under its module unsafe-code ban.

The TCP accept pool preserves the donor's 128 incoming-call capacity even though smoltcp has no listen backlog. Each announced conversation owns a pool of listening sockets; `listen` pops the oldest connected member and the pool refills.

### Recorded divergences

These are intentional compatibility boundaries, not features to infer from filenames:

- Static `arp add` changes the `/net/arp` view but does not steer smoltcp resolution.
- smoltcp owns NDISC; RS/RA packets do not surface through the `icmpv6` conversation as they did in the donor.
- UDP `err`-file ICMP advice exists in the bridge but is not a completed gate scenario.
- Some donor TCP timer/window-scale status fields are zero-mapped because smoltcp does not expose them; state and queue sizes remain real.
- `checksum` and `tcporthogdefense` are recorded no-ops as described above.

The complete contract and error vocabulary are in [`docs/devip-contract.md`](../devip-contract.md); implementation is under [`port/src/devip`](../../port/src/devip).

## Multi-NIC, Wi-Fi, and `netmgr`

`#l` publishes up to four interfaces, `ether0` through `ether3`. Every interface has `clone`, `addr`, `stats`, `ifstats`, and read-only `media` (`wired` or `wireless`). Wireless interfaces additionally expose:

- `wifistatus`: seven ordered `key=value` lines for state, ESSID, BSSID, RSSI, channel, security, and link;
- `wifiscan`: tab-separated AP records, deduplicated by BSSID and sorted by descending RSSI then ESSID/BSSID;
- `wifictl`: write-only `scan`, `connect ...`, and `disconnect` verbs.

SSID and secret escaping is canonical uppercase `%HH` for `%`, control/space bytes, and `0x7f`. Wired interfaces do not expose the wireless files. Driver publication and scan/connect behavior are in [`port/src/devether.rs`](../../port/src/devether.rs) and [`drivers/src/net`](../../drivers/src/net).

### Credentials

Wi-Fi credentials reuse `proto=pass` rather than introducing a new factotum protocol:

```text
key proto=pass service=wifi essid=<quoted-ssid> user=wifi !password=<quoted-secret>
```

The ctl listing masks the private value as `!password?`. Retrieval uses the factotum RPC `start` then `read`; secrets are not printed in listings or control requests. Saved credentials can persist through the sealed vault, and `delkey` removes only the matching Wi-Fi tuple.

### `netmgr` operation

`netmgr` has three modes:

```text
netmgr [-w width] [-h height]       # live rio GUI
netmgr --once [--demo]             # one text snapshot
netmgr --auto [--demo]             # serialized background controller
```

The controller waits for association before starting DHCP, tracks DHCP separately from Wi-Fi association, and starts exactly one IP-configuration generation per new association/link generation. Its sticky policy prefers the current known SSID rather than roaming merely because another known AP is stronger. Backoff, manual override, forget, reconnect, and failure states are explicit.

Automation writes `/tmp/netmgr.auto.status`; manual clients write `/tmp/netmgr.auto.ctl`. Commands carry sequence IDs and escaped values but never secrets. The GUI forwards mutations to an active controller; without one, it is the sole manual mutation owner.

## Audio: `#A` and `audiomux`

`#A` exposes `/dev/audio`, `/dev/audioctl`, and `/dev/audiostat`. PCM writes enter a frame-aligned ring owned by the portable core; an `AudioDmaBackend` consumes windows and reports progress. The current VirtIO-Sound backend configures a PCM stream and feeds this ring. Capture is optional and defaults to no samples.

The 64-byte `R9AUSTAT` version-1 record is encoded field by field, not with a packed native struct:

| Field | Meaning |
|---|---|
| sample rate, channels, bit depth | Current PCM format |
| buffered frames / ring capacity | Unplayed DMA queue and its bound |
| hardware timestamp | Last reported DMA boundary in nanoseconds |
| underruns / overruns | Starvation and overflow counters |
| drift in ppb | Measured oscillator skew |

Text status begins after the binary record in `audiomux`; the kernel also supplies the specified text form.

### Synchronization algorithm

`audiomux` computes each endpoint's total latency as half the measured RTT plus protocol allowance, queued DMA time, and declared hardware delay. It chooses the slowest endpoint plus a 30 ms default safety horizon and primes faster endpoints with silence. A PI controller with feed-forward drift correction drives a Hermite fractional resampler. Errors above 25 ms trigger realignment with a micro-fade rather than unbounded resampling.

```mermaid
sequenceDiagram
    autonumber
    participant C as PCM clients
    participant M as Mixer / SyncSession
    participant S as Endpoint sinks
    participant T as /dev/audiostat telemetry

    C->>M: Classic writes or extended Tstream chunks
    M->>M: Bound per-stream credit by free ring bytes
    M->>S: Lead silence, then mixed PCM at common horizon
    S-->>T: DMA level, timestamps, underruns, drift
    T-->>M: Phase error and oscillator skew
    M->>M: PI correction + Hermite resampling
    alt Phase error exceeds 25 ms
        M->>S: Realign and micro-fade
    else Normal operation
        M->>S: Fractionally resampled stream
    end
```

`audiomux serve` currently supports classic 9P2000 and the userland extended-local `Tstream` semantics. Streams open read/write, carry byte offsets and unpadded counts, enforce whole PCM frames, support `STREAM_CREDIT` and `STREAM_FIN`, and reject expired zero deadlines. Credit is bounded by each stream's free ring bytes. This is host protocol evidence, not proof of authenticated network AEAD transport or physical multi-speaker phase lock.

Commands:

```text
audiomux serve [speed=48000] [channels=2] [bits=16] [sink=name:rtt_ms:drift_ppb[:hw_ms]]...
audiomux sim   [seconds=60] [tick_ms=10] [sink=...]...
audiomux stat  path=/dev/audiostat
audiomux play  <node-dir>... < input.raw
```

The sinks supplied by `sink=` are deterministic simulations. `play` fans raw PCM to mounted node directories; it does not itself perform discovery or authenticate remote endpoints.

## Evidence status

| Area | Implementation | Host evidence | QEMU / physical boundary | Remaining work |
|---|---|---|---|---|
| `devip` | IPv4/IPv6 TCP/UDP/ICMP/ICMPv6/ipifc, event-driven smoltcp | Protocol/file-surface and packet tests | Existing network boots exercise subsets; no universal donor parity claim | UDP advice, full negative matrix, physical NIC venues |
| Multi-NIC / Wi-Fi | Four `#l` slots, wireless status/scan/ctl, WPA2 and factotum tuples | Driver, parser, credential, and controller tests | Physical association/roaming not claimed | Named board/firmware association and DHCP evidence |
| `netmgr` | GUI, `--once`, `--auto`, sticky policy, DHCP lifecycle | **Current run:** 79 tests | No physical Wi-Fi result | Live GUI and network failure injection |
| `#A` / VirtIO-Sound | PCM ring, telemetry, live backend | Included in **834 passing `drivers` tests** | [`gates/audio`](../../gates/audio/README.md) defines aarch64 smoke; x86_64 needs its venue | Record current gate transcripts and physical DAC behavior |
| `audiomux` | Mixer, lead planner, PI resampler, classic + extended-local streams | **Current run:** 41 tests including credit/backpressure | No authenticated multi-node or acoustic evidence | Live AEAD endpoint wiring and multi-DAC measurements |

For this documentation pass, `cargo test --manifest-path sys/src/libstd_r9/examples/netmgr/Cargo.toml`, `cargo test --manifest-path sys/src/libstd_r9/examples/audiomux/Cargo.toml`, and `cargo test -p drivers --lib` all passed. They are host results only.

## Related material

- [`devip` contract](../devip-contract.md) — exact file semantics and known divergences.
- [`netmgr` and startup contract](../netmgr-and-startup-layout-contract.md) — multi-NIC, Wi-Fi credentials, and declarative startup.
- [Network audio specification](../r9-network-audio.md) — design rationale; the implementation notes above define current status.
- [Hardware and composable drivers](hardware.md) — wired/wireless platform support and physical-evidence limits.
