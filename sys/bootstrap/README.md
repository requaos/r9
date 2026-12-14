# sys/bootstrap — the carried Plan 9 bootstrap supply

Phase 16 retired the `inputs.harvey` flake input. These files are the
minimal bootstrap supply r9 still carries so the six compilers stage and
`SELF-05` can build a native Plan 9 C program with no external tree.

Provenance: Harvey `c697666ba315f137ca2fd11768f835d04bd9f018`
(`sha256-VhB2RKggOVWGNjiMHC0s6OMK7q3khwskByCyaTFbKwg=`), the last pin
r9's lock named. The bytes are verbatim; only the layout is r9's.

- `arm64/bin/{7a,7c,7l}`, `amd64/bin/{6a,6c,6l}` — the carried compilers,
  staged as `/arm64/bin/h7*` and `/amd64/bin/h6*`.
- `<arch>/include/{u.h,ureg.h}` — the per-architecture ABI headers;
  `ureg-check` pins the Ureg layouts from them.
- `<arch>/lib/libc.a` — the matching runtime archive.
- `sys/include/` — the Plan 9 headers `7c`/`6c` include.
- `build/{aarch64,x86_64}/` — the tier-1 sweep lists and the netaddr
  seam the composed gates read.

`xtask/src/bootstrap.rs` resolves this directory; no environment variable
names it.
