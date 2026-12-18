# IS-4 native kernel export binding — approved and integrated

Base `8bb652d77996803de6b1b125d3a66aa5a756cd5f`. [Five-file diff](IS4-EXPORT-kernel.diff), SHA-256 `c10f8f63a3f02cb35f936eaf8e57811a59435f06da9717bad37432b06f5fcd60`. Owner approved 2026-12-17. Applied at `5fe2ee40` on `73f6a23c`; all five blobs match the isolated review checkout. The integrated tree repeated the port suite and both architecture checks below successfully.

`ServerBootstrapDriver::certified` refuses delegation to the legacy gateway. Its final reply requires the protected `FactotumRpcChan::certify_export` hook to install a checked binding for the advertised epoch. The default hook refuses. The adapter must obtain the credential and grant from the **same authenticated exchange**, verify possession, chain and revocation, resolve the effective set under the pinned local directory, and supply a nonblocking `ExportAuthority`. A grant blob on its own is not authority.

`ExportSession::bind_certified` admits only an unused session with matching peer node, token, verified leaf and parent, origin, effective set and signed named `import` membership. A single immutable principal scope owns the session's FID table. It retains both full domain-qualified principals, the issuer-qualified references, node, user, effective digest, epoch and policy sequence. It never translates those IDs into the legacy numeric RBAC path. The transport client number stays local.

The handler checks currency on each sealed packet, including compound and stream paths. Authorization on each ordinary operation, compound member and stream action also requires a matching FID owner and an explicit path decision by the supplied authority. Attach requires the bound user and capability. The legacy pooled transport adoption and reclaim paths are refused for certified sessions. Reconnect by fresh attach until an authenticated transfer design is reviewed. No SID or migration changes are in this patch.

**Native adapter:** the owner approved the [12-file follow-up](IS4-NATIVE-kernel.diff), SHA-256 `b3552d498e4485ae0b9657607b19af8ecb5f7b738e67d3abecf888260e080009`, applied byte-for-byte at `a52a3ab1` after the no_std verifier and guest support at `52bcd051`. The explicit `#m` verbs below are independent of the userspace terminal/export pumps and the default mount mode.

```text
export-v2 PORT PROFILE RPC USER UID EPOCH_FLOOR PUBLICATION RECEIPT WITNESS_PUB
mount-v2 PORT PROFILE RPC USER IP MOUNTPOINT
```

The hostowner starts one serving invocation per connection in a private configured namespace. The client must already be `USER`. Both endpoints require a mounted protected import profile. The server resolves the exact signed local user/UID and named import membership, limits the export to the read-only boot subtree `/usr/USER`, and refuses pooled rebind and reclaim. The serving invocation reopens the independent receipt before each frame and response and on idle TCP read deadlines. An unavailable or changed receipt closes the connection. Restart with a fresh profile and independently retained current publication. The 60 s setup deadline, 300 s inter-frame limit and 1 MiB individual policy/CRL bounds apply here. This is a single-account opt-in transport, not a persistent multi-user export daemon.

The integrated port suite passed 1,237 tests with four ignored. The [guest exercise](IS4-GUEST.md) also tested a 10,356-byte credential across 8 KiB 9P frames and 4 KiB agent RPCs, and a subsequent witnessed update.

Verification: standalone `cargo test --offline --locked -p port --no-fail-fast` passed 1,235, ignored 4. `dev_exec` cross-checks passed on AArch64 `virt` and x86-64 `q35`. The two new cases exercise refusal of an unbound exchange and a sealed wide grant (`uid` and serial 4,294,967,297), mismatched fields, exact user attach, walk, scope refusal, revocation and denied adoption. The diff applies to the baseline and reverse-checks against the tested checkout.
