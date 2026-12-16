# Login step 5: mesh-native desktop and console login

Branch `feat/login-steps-2-4`, on top of steps 2-4 (LOGIN-STEPS-2-4.md).
Host-tested only.  No QEMU or `nix run .#boot-*` gate was run.

These owner decisions apply: Q1 (an interactive login needs a directory
entry), Q3 (on a terminal the hostowner is the user; on a CPU server it is
the machine) and Q5 (with a stale CRL, local login is allowed and mesh dials
and serving are refused).

## What changed

### factotum: login-mode unlock

`ctl unlock vault=<path> user=<name> !passphrase=<p>` is the login form of
the step 4 verb (`vault::unlock(.., Some(user))`).  Before anything loads,
it requires all of the following:

- every step 4 check passes;
- some `mesh_id` is a user certificate (`USER`, uid not 0 or `ANON_UID`).
  Otherwise: `unlock: <user>: not a user certificate`;
- the signed directory (the ring's `mesh_users` key) gives that uid exactly
  the typed name.  Otherwise: `uid N has no directory entry` or `uid N is
  another name in the directory`;
- the certificate is not revoked.  A revoked one fails with
  `cert refused: RevokedSerial(..)`.

**Q5:** in login mode a CRL that cannot be read does not refuse the login.
The loaded `mesh_id` is tagged `crl=stale`.  noise_ik still fails closed
without the CRL (`CRL read failed`), so mesh dials and serving stay refused
until the CRL is back.  Every loaded user key is tagged `user=<name>`.
"Stale" here means unreadable or unverifiable.  An old-but-valid CRL can
only be detected once the Q4 epoch is published in the CRL header (step 9).

### factotum::login (the client half, shared by fbcons and auth/login)

- `FactotumIo` (ctl write/read, rpc conversations) and `FileFactotum`
  (the `<mtpt>/factotum/{ctl,rpc}` files).
- `load_public_keys(io, text)` loads `/adm/mesh/login.keys` and refuses any
  line with a `!` field.
- `unlock(io, user, passphrase) -> LoginOk { user, crl_stale }`.
  `LoginError` gives Harvey-like messages:
  - `login incorrect` (bad name, no vault and wrong passphrase all read the
    same);
  - `<u>: not in the domain user directory`;
  - `<u>: not a user certificate`;
  - `<u>: certificate revoked`.
- `terminal_login(io, host, user, pass)` unlocks, then writes
  `#c/hostowner` (`TerminalHost`), and only after every check has passed.
- `console_login(user_io, host_io, user, pass) -> ConsoleLogin { cap }`:
  1. Unlock into the per-user factotum.
  2. Read the console factotum's certified `mesh_id role=server` to get its
     node and `rs`, and add that as a `mesh_peer` in the user factotum.
  3. Run a loopback `noise_ik`: the user factotum as client, the console
     factotum as `role=server need=user`.
  4. The console factotum's `authinfo` then yields the `hostowner@user`
     cap, registered in `#¤/caphash`.

### auth/login (factotum invoked as `login`; Harvey `login.c` shape)

`login username` does the following:

1. Takes `rfork(RFNAMEG|RFENVG)` and reads `Passphrase:` raw.
2. Starts `factotum -s factotum.<user>.<pid>` and mounts its `/srv` post on
   `/n`.  A spawned child gets a copy of the name space, so login mounts the
   post itself.
3. Loads `/adm/mesh/login.keys` into it and runs `console_login` against
   `/mnt` (the machine factotum).
4. Writes the cap to `#¤/capuse`.
5. Remounts the user factotum on `/mnt` (Harvey `mountfactotum`).
6. Sets `service=con`, `user` and `home`, changes to `$home`, and runs
   `auxtools newns /bin/rc -li`.

The hostowner is never touched (Q3, CPU server).  It is not yet staged in
any image, because no CPU image has a mesh console yet.

### fbcons

fbcons drops the plaintext `/adm/desktop.auth` check entirely; there is no
fallback.  It loads `/adm/mesh/login.keys` into the boot factotum (or fails
closed), then prompts `user:` and `passphrase:`.  `fbcons::attempt` runs
`terminal_login` with `ConsHost` (`#c/hostowner`).  A refusal shows the
message plus `; try again` and prompts again.  An accepted login with a
stale CRL shows the Q5 warning.  The passphrase is zeroed after each
attempt.

### Images, fixtures and the evidence harness

- `/adm/desktop.auth` and `xtask/fixtures/desktop/desktop.auth` are removed.
- desktop.toml (and the regenerated desktop-evidence.toml) stage:
  - `/adm/mesh/{login.keys, users, users.sig, revoked.roar}`;
  - `/usr/glenda/lib/mesh.vault` (0600).
  These come from `xtask/fixtures/desktop/mesh/`, generated reproducibly by
  factotum's `login::tests::desktop_fixtures`:
  - regenerate with `cargo test --lib regenerate_desktop_login_fixtures -- --ignored`;
  - `the_committed_desktop_fixtures_are_current_and_glenda_logs_in` pins
    them and logs in.
  It is a **test-only** domain: the CA seed is derived from a public label,
  the user is `glenda` (uid 1000) and the passphrase is `glenda`.  This is
  the same posture as the old `glenda:glenda` file.  Replace it with
  `auth/enroll` (step 6) before an untrusted network.  The vault's Argon2id
  cost is 8 MiB, t = 1, chosen for TCG; new vaults default to 19 MiB, t = 2.
- termrc (and the regenerated evidence termrc):
  1. starts `factotum -s factotum -m /mnt` **before** the fbcons loop;
  2. after login, sets `user` from `#c/hostowner`, and `home` and `path`
     from it;
  3. no longer starts factotum a second time.
- `nix/gates/desktop-evidence.sh`:
  - `R9_EVIDENCE_PASSWORD` becomes `R9_EVIDENCE_PASSPHRASE` (default `glenda`);
  - the `passphrase` state types it and then waits up to 180 s for the
    Argon2id unlock.
- `nix/gates/desktop-evidence-qmp.py`: the second prompt's cursor is at
  x = 162 (`passphrase: `).
- `gen.py --check` is clean.

## Tests (host)

- factotum `login::tests` (7, plus 1 ignored generator), over two
  in-process factotums with a fake vault store, fake CRL and directory
  files, and a fake `#c/hostowner`:
  - `terminal_login_unlocks_then_sets_the_hostowner`;
  - `wrong_passphrase_or_no_vault_is_login_incorrect_and_sets_nothing`;
  - `unlisted_user_node_cert_and_revoked_cert_are_refused` (unlisted uid,
    the wrong name for a uid, a node cert, a revoked serial);
  - `a_stale_crl_warns_but_allows_local_login_and_mesh_service_stays_refused`;
  - `public_key_loading_refuses_secrets`;
  - `console_login_mints_a_hostowner_to_user_capability`;
  - `the_committed_desktop_fixtures_are_current_and_glenda_logs_in`.
- fbcons (3): the accepted login sets the hostowner and the passphrase is
  quoted and never echoed; the Harvey-like refusal messages leave the
  hostowner alone; a stale CRL warning appears on an accepted login.
- factotum's 53 tests and fbcons's all pass.
- clippy shows nothing new in the touched code.
- `cargo xtask check` rc=0; `cargo test -p xtask` green; `cargo xtask
  test-user` rc=0.
- `audit_licenses.py` PASS (503/503).
- `cargo xtask std` builds factotum and fbcons for aarch64 and x86-64.

## Kernel needs

`.planning/desktop-milestone/LOGIN-STEP5-kernel.diff` is a proposal and has
**not** been applied.  r9's `#c/hostowner` write stores the new eve but does
not do the donor's `renameuser(eve, buf)` or `kstrdup(&up->user, buf)`.
After fbcons sets the hostowner to a user other than `glenda`, no running
process (factotum included) is eve any more.  factotum then cannot register
a `#¤/caphash`, and rio still runs as glenda.  Logging in as `glenda` (the
image default, and what the evidence harness types) is unaffected.  The
diff adds an arch `renameuser` hook (in the same pattern as `PID_HOOK`) and
sets the writer's user.  The arch proc-table walk is still to be written.

## Not done

- newns from `/lib/namespace` in termrc (termrc's explicit binds remain the
  desktop namespace).
- A live CRL refresh, epoch source and session supervisors (step 9).
- `auth/enroll` to create real vaults (step 6).
- Staging `auth/login` in a CPU image.
- PSK on the console loopback: the console factotum's server picks its first
  `mesh_peer` PSK.  The loopback works when the console carries no domain
  PSK, or when the user's vault holds the same one.
- cpusrv's 111-byte `done` and client-asserted `uname` (LOGIN-STEPS-2-4 §3).
