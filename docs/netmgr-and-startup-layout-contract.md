# Phase 0 contract: netmgr, Wi-Fi kernel/factotum, declarative startup windows

Frozen interfaces for the Wave 1 parallel work.  All wire spellings are exact.
`version=1` desktop.cfg stays backward compatible; existing fixtures remain
byte-identical.

## Contract A — multi-NIC `#l` and Wi-Fi (`devether` / `netif`)

### Interface tree

`#l` exposes up to `MAX_ETHERS = 4` published interfaces, named `ether0`,
`ether1`, …; the root directory lists every published `etherN` in numeric order.
Interface 0 keeps today's `NETQID(conv, tag) = (conv << 5) | tag` paths and all
existing `ether0` behavior.  Suggested extended path:
`IFQID(ifindex, conv, tag) = ((ifindex as u64) << 32) | ((conv as u64) << 5) | tag`
(so `ifindex == 0` is byte-identical to today).  `attach("")` and `attach("N")`
for a published unit `N` still return the `#l` root; an unpublished unit is
`"devether: no such interface"`.  Existing `publish_driver(EtherDriverOps)`
continues to publish wired `ether0`; add indexed publication for wired and
wireless interfaces without changing `EtherDriverOps`'s existing fields or
updating the virt/q35 callers.

Each `etherN/` directory contains:

* `clone` (0666), `addr` (0666), `stats` (0444), `ifstats` (0444) — existing
  behavior, per interface.
* `media` (0444, read-only): exactly `wired\n` or `wireless\n`.
* For `media == wireless` only, also:
  * `wifistatus` (0444, read-only), always exactly these seven LF-terminated
    `key=value` lines in this order:
    ```
    state=disconnected|scanning|associating|connected
    essid=<escaped>
    bssid=<xx:xx:xx:xx:xx:xx lower-case or empty>
    rssi=<signed dBm integer, 0 when unknown>
    channel=<unsigned integer, 0 when unknown>
    security=open|wpa2|wpa3
    link=up|down
    ```
    Disconnected defaults: `essid=`, `bssid=`, `rssi=0`, `channel=0`,
    `security=open`, `link=down`; `link=up` iff connected/associated.
  * `wifiscan` (0444, read-only): one TAB-separated line per AP,
    `<escaped-essid>\t<bssid>\t<rssi_dbm>\t<channel>\t<security>\t<connected:0|1>\n`.
    `security` is `open|wpa2|wpa3`; `connected` is `1` iff this entry is the
    current association.  Deduplicate by `bssid` (keep strongest RSSI), sort by
    descending RSSI then bytewise `essid` then bytewise `bssid`.  Empty result
    is a zero-byte file.
  * `wifictl` (0222, write-only), LF-terminated verbs:
    * `scan` — trigger a scan (status `scanning` while running, then restores
      connected/disconnected; results readable from `wifiscan`).
    * `connect essid=<escaped> security=<open|wpa2|wpa3> [psk=<escaped>]` —
      associate and run the WPA2-PSK 4-way handshake (`ap6256_bt_wpa`); `psk`
      required for `wpa2`/`wpa3` (64-hex or passphrase).  State transitions
      `associating` → `connected`; on failure return an error string and leave
      `disconnected` with `link=down`.  `wpa3` may use the WPA2-PSK transition
      path or return an error if unsupported.
    * `disconnect` — disassociate, clear essid/bssid, `link=down`.
    For wired interfaces `wifistatus`, `wifiscan`, `wifictl` do not exist in
    the directory (walk returns not found).
* Per-interface `stats`, `addr`, link state, and `on_link_change` semantics
  remain; `link` in `wifistatus` reflects the interface's link state.

`<escaped>` for SSID/PSK values in `wifistatus`, `wifiscan` and `wifictl` is
uppercase `%HH` escaping of `%`, every byte `<= 0x20`, and `0x7F`; all other
UTF-8 bytes are literal.  Decoding rejects non-canonical escapes/control bytes.
The helper is shared by kernel and `netmgr` tests from this specification.

Device wiring (`raspi4b`): GENET remains wired `ether0`; BCM43455 SDIO Wi-Fi on
EMMC1 is wireless `ether1` when firmware (`brcmfmac43455-sdio.bin`, `.txt`,
`.clm_blob`) is present on boot media.  Missing firmware logs and degrades to
Ethernet-only, never panics.  `brcmfmac` gains scan-result parsing, status/RSSI
query, disconnect, and connect/handshake hooks.  `NETIF -> INGRESS` lock order,
no allocation in IRQ context, and existing single-NIC tests stay intact.

## Contract B — factotum Wi-Fi credential tuple

Frozen protocol: existing `proto=pass` (no new protocol name) with a fixed
Wi-Fi public-attribute shape:

```
key proto=pass service=wifi essid=<quoted-ssid> user=wifi !password=<quoted-secret>
```

`<quoted-ssid>` and `<quoted-secret>` use Plan 9 `%q` quoting
(`r9_cmdlib::quote`: single quotes, doubled internal quote; unquoted when no
blank/quote/control).  The same quoting is used in ctl writes and RPC start.

* **Store**: `key proto=pass service=wifi essid=<q> user=wifi !password=<q>`
  written to `/mnt/factotum/ctl`.  For `service=wifi`, factotum validates the
  public attributes are exactly one each of `proto=pass`, `service=wifi`,
  `user=wifi`, non-empty `essid`, no unknown/duplicate public attribute, and
  exactly one non-empty private `!password` (no other private attributes);
  reject `\n`, `\r`, `\0` and control bytes `<0x20`/`0x7F` in `essid`/secret.
  Invalid wifi tuples return an error and do not enter the keyring.  Legacy
  `proto=pass` keys without `service=wifi` keep today's behavior.  Writes
  replace an existing key with the same public `proto/service/essid/user`.
* **List / check-saved**: reading `/mnt/factotum/ctl` yields
  `key proto=pass service=wifi essid=<q> user=wifi !password?\n` (public
  attrs, private name masked as `!password?`; never the secret).  Clients parse
  with Plan 9 tokenization (`r9_cmdlib::tokenize`) and split each word on the
  first `=`; a saved SSID is present iff a key line has proto=pass,
  service=wifi, `essid` equal to the SSID, and private `!password?`.
* **Retrieve via RPC** (`/mnt/factotum/rpc`):
  1. write `start proto=pass service=wifi essid=<quoted-ssid> user=wifi`, read
     reply `ok` (missing key yields `error ...` or `needkey ...`).
  2. write `read`, read reply `ok user=<q> <quoted-secret>` in pass.c's format
     (`ok wifi <qsecret>`; parse the two residual words with tokenize).
  Secret values never appear in ctl list output or logs.
* **Forget**: write `delkey proto=pass service=wifi essid=<quoted-ssid>` to
  `/mnt/factotum/ctl` (matches only that key's proto/service/essid; legacy pass
  keys untouched).  It removes the key from the live ring and, if a vault was
  unlocked, re-seals and rewrites the vault without it.
* **Vault persistence**: `unlock vault=<path> !passphrase=<p>` (and `factotum -v`)
  accepts existing mesh key lines **plus** valid Wi-Fi pass key lines; an
  unlocked vault remembers how to re-seal (never plaintext on disk outside the
  vault) and persists add/replace/forget of Wi-Fi keys by rewriting the vault
  through `Env::write_file`.  Re-opening the vault on a restarted factotum
  restores the Wi-Fi keys.  Wi-Fi keys loaded from a vault carry no login
  `user=<login>`/`uid=` tag so session `delkey user=<login>` cleanup does not
  drop saved Wi-Fi credentials.

## Contract C — declarative rio startup windows

### Schema (Nix option and Rust projection)

`services.desktop.startupWindows`: list of attrset entries, default `[]`,
max length 32.  Entry fields:

| field | Nix type | Rust (`r9_desktop_config::StartupWindow`) | validation |
|---|---|---|---|
| `command` | `types.str` | `String` | 1..=256 bytes, no byte `< 0x20` or `0x7F`; may contain spaces (single command line) |
| `x` | `types.either types.int types.str` | `GeometryValue::Px(i64)` / `Text(String)` | see geometry |
| `y` | same | same | see geometry |
| `width` | same | same | see geometry |
| `height` | same | same | see geometry |
| `label` | `types.nullOr types.str`, default `null` | `Option<String>` | when non-null: 1..=64 bytes, no byte `< 0x20` or `0x7F` |
| `workspace` | `types.int`, default `0` | `i64` | 0..=64; 0 = current, 1..=64 = local desk |

`r9_desktop_config` additions (exported):
`pub enum GeometryValue { Px(i64), Text(String) }`,
`pub struct StartupWindow { command: String, x: GeometryValue, y: GeometryValue, width: GeometryValue, height: GeometryValue, label: Option<String>, workspace: i64 }`,
`LaunchMeta` gains `pub startup_windows: Vec<StartupWindow>`, and
`pub fn validate_startup_windows(&[StartupWindow]) -> Result<(), DesktopError>`.
`DesktopSettings` is unchanged.

### Geometry grammar and validation

Strings (regex whole-match, canonical decimal, no leading zeros except `0`):

* `x` text: `^(left|center|right)([+-](0|[1-9][0-9]*))?$` with captured offset
  absolute value ≤ 16384, **or** `^(0|100|[1-9][0-9]?)%$` (0..=100).
* `y` text: `^(top|middle|bottom)([+-](0|[1-9][0-9]*))?$` with offset
  absolute value ≤ 16384, **or** the same 0..=100 percent spellings.
* `width`/`height` text: `^full([+-](0|[1-9][0-9]*))?$` with offset absolute
  value ≤ 16384, **or** `^(100|[1-9][0-9]?)%$` (1..=100).

Integers: `x`/`y` in −16384..=16384; `width`/`height` in 1..=16384.

Validation order (appended after existing row 24 `input.scroll.linesPerStep`;
first failure wins, identical Nix/Rust order).  All use code
`E_DESKTOP_STARTUP_WINDOW` and path relative to `services.desktop`:

25. `startupWindows` — length ≤ 32.
26. For each index `i` in list order, in this exact order:
    * `startupWindows[i].command`
    * `startupWindows[i].x`
    * `startupWindows[i].y`
    * `startupWindows[i].width`
    * `startupWindows[i].height`
    * `startupWindows[i].label` (only if non-null)
    * `startupWindows[i].workspace`

`r9-nixcfg` validates types (`ListOfAttrs`: each entry attrset; required
`command/x/y/width/height`, optional `label/workspace` defaults; unknown entry
keys rejected as schema type errors; type mismatches are `TypeMismatch`).
`validate_startup_windows` is also called by `NodeSpec` validation after
`r9_desktop_config::validate`; first failure order between settings and
startup windows is settings rows 1–24 then startup rows 25+.

### Canonical JSON (`r9-nixcfg` `normalizedSpec` and Nix parity)

`services.desktop.startupWindows` appears in canonical JSON only when
non-empty (empty lists are omitted to keep existing generation digests
unchanged).  When present it is a JSON array in list order of objects with
keys `command`, `x`, `y`, `width`, `height`, `label`, `workspace`; each
geometry field is a JSON number for `Px` or JSON string keeping the raw
spelling for `Text`; `label` is string or `null`; `workspace` is a number.
The Nix `nix/modules/r9-node-options.nix` normalizedSpec desktop block exposes
the same conditional key.  Rust emitter (`r9-nixcfg/src/emit.rs`) emits it when
non-empty and includes it in the desktop-default check.

### Wire (`svc/desktop.cfg`, v1 amendment)

`version` stays `1`.  Encoder emits one line per startup window, in list
order, **after all `autolaunch=` lines and before the sorted scalar keys**:

```
startupWindow=command=<field> x=<geom> y=<geom> width=<geom> height=<geom> label=<field> workspace=<int>
```

All seven `key=value` fields are always present in exactly this order,
separated by single spaces.  `<field>` escaping (`escape_field`) escapes `%`,
every byte `<= 0x20` (including space), and `0x7F` as uppercase `%HH`; other
UTF-8 bytes are literal; `unescape_field` accepts only canonical escapes of
bytes that need escaping and yields valid UTF-8.  Geometry encoding is
canonical base-10 integer for `Px`, otherwise `escape_field(raw text)`.  Label
is `escape_field(label)` or empty for `null`.  Workspace is canonical decimal
(validated 0..=64).  Omitted entirely when `startupWindows` is empty →
all existing fixtures byte-identical.

Decoder: legacy (headerless) rejects `startupWindow` as `UnknownKey`; v1
accepts repeated `startupWindow` lines but each line must have exactly seven
single-space-separated `key=value` fields in the canonical order above (bad
escape / missing / extra / wrong key / bad canonical int → `BadValue` with key
`startupWindow`), appends the window, and runs `validate_startup_windows`
after settings validation (failure → `CodecError::Invalid(DesktopError)`).
Encode re-validates settings then startup windows (`Invalid`) and existing
`TooLarge` limit applies.  `LaunchMeta` wire roundtrip keeps `startup_windows`.

### Rio launch semantics

`rio::desktop::LaunchPlan` gains `startup_windows: Vec<StartupWindow>` copied
from `LaunchMeta`.  When `startup_windows` is **empty**, behavior is exactly
today's: the implicit initial `rc` window (`initial_window_rect()`) plus
`autoLaunch` windows via `default_new_rect()` staggering.  When **non-empty**:
no implicit initial window is created, `autoLaunch` is not launched, and rio
creates exactly one window per entry in list order at its resolved rect:
`command == "rc"` spawns the interactive shell with no input; any other
command spawns the shell window and sends `<command>\n` (same `SpawnShell` +
`SendInput` path as `autoLaunch`).  Window label is `label` when non-null,
otherwise the legacy default.  `workspace` 0 uses the current desk, 1..N
creates on local desk N after workspaces are created.

Resolution against screen rect `S` (width `W`, height `H`, integer arithmetic,
floor division):
* width: `Px(n)`→`n`; `Text("full±k")`→`W + k`; `Text("N%")`→`W*N/100`;
  clamp `w` to `1..=W`.
* height: same with `H`.
* x: `Px(n)`→`S.min.x + n`; `Text("left[±k]")`→`S.min.x + k`;
  `Text("center[±k]")`→`S.min.x + (W - w)/2 + k`;
  `Text("right[±k]")`→`S.max.x - w + k`; `Text("N%")`→`S.min.x + W*N/100`.
* y: `Px(n)`→`S.min.y + n`; `Text("top[±k]")`/`middle`/`bottom` analogous with
  `(H - h)/2` and `S.max.y - h`; percent `S.min.y + H*N/100`.
* Clamp x to `[S.min.x, S.max.x - w]`, y to `[S.min.y, S.max.y - h]`, then
  `wm.clamp_outer` as today.  Negative computed positions clamp to the screen
  edge.  Percent `N` means position of the left/top edge as a percentage of
  the screen dimension.

## Wave 1 ownership (strict, disjoint)

1. `feat/kernel-multinic-wifi`: `port/src/netif.rs`, `port/src/devether.rs`,
   `port/src/devether_tests.rs`, `port/src/devip.rs`, `port/src/devip/**`,
   `port/src/brcmfmac.rs`, `port/src/brcmfmac_tests.rs`,
   `port/src/ap6256_bt_wpa.rs`, `port/src/ap6256_bt_wpa_tests.rs`,
   `aarch64/src/platform/raspi4b/{board.rs,drivers.rs,mod.rs}`.
2. `feat/factotum-wifi-psk`: `sys/src/libstd_r9/examples/factotum/**`.
3. `feat/rio-startup-geometry`: `nix/modules/r9/desktop-apps.nix`,
   `nix/modules/r9-node-options.nix` (desktop normalizedSpec block only),
   `sys/src/lib/r9-desktop-config/**`, `sys/src/lib/r9-nixcfg/**`,
   `sys/src/libstd_r9/examples/r9-rebuild/**`,
   `sys/src/libstd_r9/examples/rio/**`, `gates/nixcfg/parity-fixtures.nix`
   (fixture name list only), new `gates/nixcfg/fixtures/*startup*` files,
   `tools/nixcfg-parity/tests/desktop_content.rs` (desktop parity assertions).
4. `feat/netmgr-app`: `sys/src/libstd_r9/examples/netmgr/**` (new crate only).

No commit message may add AI/Claude attribution.
