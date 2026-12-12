# `gates/cc` — the Phase M.1 VirtIO-Console `#P/cc` live gate

`cc-smoke-a64.sh` boots the kernel-only `virtcc` profile with

```text
-device virtio-serial-pci,disable-legacy=on
-chardev socket,id=cc0,path=$SOCK,server=on,wait=off
-device virtserialport,chardev=cc0,name=org.sandia.minimega.cc
```

and asserts the serial proof plus a live host/guest NDJSON exchange:

1. `pci: virtio-console 1af4:1043 at ...` (the modern device the walk binds),
2. `virtio-console: 1af4:1043 features offered ... multiport on`,
3. `virtio-console: live backend published (#P, ...)`,
4. `virtio-port: #P/cc up (port 1)` (the `org.sandia.minimega.cc` alias),
5. two `cc-socket.py` NDJSON pings answered with `PONG aarch64` and the
   request token echoed byte for byte,
6. `cc: boot check PASS`, with no panic / unhandled interrupt / kernel fault,
7. `nix run .#boot-r9-smoke` still green with **no** virtio-serial device.

The kernel probe (`devvirtioport::cc_boot_check`) serves up to eight NDJSON
requests and exits on the driver's `{"id":0,"op":"quit"}` marker; the host
driver reconnects once if the first exchange raced the chardev open (a
known QEMU `virtserialport` connect-before-guest-ready corner).

```sh
nix develop --command gates/cc/cc-smoke-a64.sh
R9_CC_SKIP_SMOKE=1 nix develop --command gates/cc/cc-smoke-a64.sh
```

Env: `R9_ROOT`, `R9_GATE_OUT`, `R9_ACCEL` (`tcg`/`hvf`), `R9_CC_TIMEOUT`,
`R9_CC_TOKEN`, `R9_CC_SKIP_SMOKE=1`. The x86_64 leg (`R9_ARCHS="aarch64 x86_64"`)
needs the grub-mkrescue ISO channel (x86_64-linux host) and is skipped with a
named `GATE-VENUE` line elsewhere.
