# IS-4 host enrollment clients

Base `b26ce009` · [wire §6](IDENTITY-WIRE.md#6-enrollment-and-offline-storage) · [shared codec](IS4-ENROLLMENT.md). The v2 commands are explicit. A refusal ends that attempt. Existing `invite` and default `enroll` retain their previous behavior.

## Offline round trip

Build `domctl` with `--features invite-v2` and build `enroll` normally, using the individual manifests under `sys/src/libstd_r9/examples/`. The producer feature keeps the new dependencies out of existing `domctl` library consumers.

```text
domctl invite-v2 offline TRUST CRL USER_CRED GATEWAY_CRED DIAL OUT [--uri-only]
enroll stage-v2 TRUST CRL PENDING_PUB_HEX SCAN_FILE BUNDLE NEW_DIR
```

1. Both sides need their **own trusted state**. `TRUST` is a local, independently provisioned text record (≤512 bytes, seven whitespace-separated fields in this order):

   ```text
   domain issuer_id kid ed25519_pub epoch_floor published_unix crl_blake3
   ```

   Use a DNS-style domain, 32 lowercase hex issuer digits, nonzero decimal root KID, 64 lowercase hex root public key digits, a decimal u16 configured epoch floor, original CRL publication time in Unix seconds and 64 lowercase hex digits of unkeyed BLAKE3-256 over the **exact** last accepted `R9CRL002` file. Supply that binary file as `CRL`. The trusted publisher must durably retain history, enforce monotonic sequence/epoch/floor and update the record only after accepting the list. These tools restore a snapshot; never generate the record from transferred inputs or restamp a cached list. The record pins the entire list, including sequence and floor. Signature verification and IS-2 freshness still apply.

2. Supply previously signed, binary `R9CRED02` chains for a named user and node-only gateway. `DIAL` is `tcp!host!port` with a DNS-style host or dotted IPv4 and nonzero numeric port. `domctl` checks both chains, uses the signed CRL epoch, emits a new `R9ENROL2` file at `OUT` (TTL zero, no PSK field), renders one verification QR on stdout for a light background and prints the six-digit SAS on stderr. `--uri-only` substitutes one URI line for the terminal symbol. Transfer **only the file** over the file channel. Obtain the QR independently from the trusted display.

3. On the receiving host, use the public X25519 half from the local protected pending key as `PENDING_PUB_HEX` (64 lowercase hex digits). `SCAN_FILE` is the exact decoded v2 URI with at most one final LF; `BUNDLE` is the transferred file. Enter the six digits from the trusted display on stdin, including leading zeroes. Blank input or EOF cancels. The consumer preflights the 96-byte header, requires exact EOF and checks the QR commitment before parsing the retained buffer. After comparison it verifies the full pin, both chains, pending key and current snapshot against the shared codec. Each retry reads and checks a new selection.

4. `NEW_DIR` must not exist and must have a trusted parent. On success it contains two public binary companions, each named by the 64 lowercase hex digits of unkeyed BLAKE3-256 over that exact credential slice, plus `ready` created last. The `staged` stdout line reports `domain`, decimal `uid`, leaf `issuer` and decimal `serial`, verification `epoch`, `user` and `gateway` digests, and `dial`. Treat interrupted output without a successful result and marker as incomplete; retry with a fresh directory. No vault reference or active identity is switched. `ready` is a staging indicator, not authentication; the protected importer must verify the companion and current trust again before publication.

## Other consumers

The small [`r9-enroll-v2`](../../sys/src/libstd_r9/examples/enroll/v2/src/lib.rs) path dependency only requires `crypto` and `r9term-proto`. A host or r9term caller can pass a decoded scan and a file-picker `Read` to `OfflineFile::read`, then drop it on cancellation. Pass a current `Snapshot::read` result, pending public key and independent digits to `with_verified`. Its callback receives the scan and `VerifiedEnrollment` borrowing the original bytes. Use `credential_bytes()` directly or `stage(verified, new_dir)`. The CLI stages only the two public credentials, never a wrapped tail. Private provisioning, proof, live installation, Android scan filtering (currently v1 only) and UI wiring remain separate.

`domctl invite-v2 ticket TRUST CRL GATEWAY_CRED DIAL ENDPOINT` takes exactly 32 raw nonzero-as-a-whole token bytes via stdin from the invitation issuer. `ENDPOINT` uses the same TCP syntax. This renders **one sensitive QR** with the gateway binding and token; it neither creates a file nor registers or claims a ticket. Keep the display on the trusted channel. Offline intake rejects tickets.

## Host evidence

- `cargo test --offline --locked` with the `domctl` manifest and `--features invite-v2`: 35 passed. With the `enroll` manifest and `--workspace`: 8 existing + [4 integration tests](../../sys/src/libstd_r9/examples/enroll/tests/offline_v2.rs) passed. Both passed `cargo clippy --offline --locked` with the same selections and `--all-targets --no-deps -- -D warnings`.
- Synthetic tests decode both terminal renders via `rqrr`, feed the scan to the `enroll` binary, replace the selected file while the SAS prompt is open, compare staged bytes and digests, and reject a retry against the replacement. Coverage includes UID `9007199254740993`, maximum serial, cancellation, existing destination, pin/key mismatches, missing/stale/substituted CRLs, revoked gateway, v1 and wrong-mode scans, altered/trailing/truncated files and oversize preflight. The test identity remains intact.
- `cargo tree --offline --locked -p domctl --depth 1` resolved against both `tools/r9term` and `tools/perm-suites`. Evidence is host-only with synthetic inputs.
