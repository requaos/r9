# Login step 5: mesh-native desktop and console login

Branch `feat/login-steps-2-4`, on top of steps 2-4 (LOGIN-STEPS-2-4.md).
The branch is rebased onto `feat/declarative-desktop` 1ad674d5.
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
- fbcons (5; the two hostowner-rename tests are described under the kernel
  change below): the accepted login sets the hostowner and the passphrase is
  quoted and never echoed; the Harvey-like refusal messages leave the
  hostowner alone; a stale CRL warning appears on an accepted login.
- factotum's 53 tests and fbcons's all pass.
- clippy shows nothing new in the touched code.
- `cargo xtask check` rc=0; `cargo test -p xtask` green; `cargo xtask
  test-user` rc=0.
- `audit_licenses.py` PASS (503/503).
- `cargo xtask std` builds factotum and fbcons for aarch64 and x86-64.

## Owner decisions (2026-12-16, after step 5)

- Enrollment (step 6) always stores the domain PSK in the user's vault, so
  the console loopback and mesh dials have it.
- cpusrv moves onto the AuthInfo/`attr` design: `role=server need=user`
  and the session name from `authinfo`.  The extended `done` grant on the
  cpu branch (`SERVER_DONE_LEN` 107) is dropped.  That migration is not on
  this branch; the base's grant is left in place until it lands.
- The hostowner kernel change is completed for review (next section).

## Kernel change: the hostowner rename (for review, not committed)

`.planning/desktop-milestone/LOGIN-STEP5-kernel.diff` is the complete change,
against `feat/declarative-desktop` 1ad674d5 (which includes H20.5's real
`/proc/<pid>/status` user).  It follows Harvey `hostownerwrite` (port/auth.c)
and `renameuser` (port/proc.c):

- `port/src/devcons.rs`: the `#c/hostowner` write is still refused unless
  the writer is the hostowner (`iseve`), and still applies Harvey's length
  bound.  It then:
  1. records the old eve;
  2. stores the new one;
  3. calls the arch `renameuser` hook (`set_rename_user_hook`, registered
     once, like `PID_HOOK`);
  4. sets the writer's user (`kstrdup(&up->user, buf)`).

  So the writer stays eve under its new name.  Harvey has no
  `srvrenameuser`, so `/srv` owners are left alone.
- `aarch64/src/proc.rs`, `x86_64/src/proc.rs`: `rename_user(old, new)`
  walks `PROC_TABLE` under its lock and renames every proc whose user is
  exactly `old`.  `main.rs` on both arches registers it next to the user
  hooks.  H20.5's `/proc` status reads `p.user`, so `ps` shows the new name
  with no further change.
- Tests:
  - `port::devcons` `hostowner_write_stores_for_eve_and_renames_its_procs`
    replaces the old pin that recorded the missing rename.  It checks that
    the old owner's procs are renamed, others and near-miss names are left
    alone, the writer is renamed and stays eve, and a non-hostowner writer
    is refused with nothing renamed.
  - `rename_user_tests` on both arches walk the real `PROC_TABLE` with
    mock procs.
  - fbcons `the_session_runs_as_the_renamed_hostowner` and
    `only_the_hostowner_may_rename_the_session` model the kernel rule and
    pin termrc's order: factotum, then fbcons, then
    ``user=`{cat '#c/hostowner'}``, then rio.

Diff stat: aarch64/src/main.rs +1, aarch64/src/proc.rs +63,
port/src/devcons.rs +84/-19, x86_64/src/main.rs +1, x86_64/src/proc.rs +63
(5 files, +212/-19).

Verification with the diff applied:

- `cargo xtask test`: rc=0, no failures.  The three new kernel tests pass:
  devcons, plus the aarch64 and x86_64 `rename_user` tests.
- `cargo xtask clippy` for default, `--arch aarch64 --config virtshell`,
  `--arch aarch64 --config virtdesktop` and `--arch x86-64 --config q35cpu`:
  rc=0 each, with no warning in the changed code.  A `type_complexity` hit
  on the hook static was fixed with the `RenameUserHook` alias.

The tree was then reverted, and `git apply --check` of the diff against the
reverted tree is clean.  port/src and the arch trees are not committed.

### Final, approved version: `LOGIN-STEP5-kernel-final.diff`

The owner approved the rename on 2026-12-16 with one change: no allocation
under PROC_TABLE's lock.  The final diff supersedes `LOGIN-STEP5-kernel.diff`
and is made against **integ/wave3 at 5717ed9b**.  That commit has the newer
MAEAD and debug=proc arch changes, and the earlier diff applied to it cleanly.

`rename_user` keeps `Proc.user` a `Vec<u8>`, because changing its type is
invasive, and runs in rounds:

1. Count the procs whose user is `old`, under the lock.
2. Drop the lock.  Allocate that many copies of `new`, plus a pre-sized
   vector for the names they displace.
3. Retake the lock.  Re-check every proc and swap a copy into each one whose
   user is still `old`.
4. Drop the lock, then free the displaced names and any unused copies.

How the race between the count and the swap is handled:

- **A counted proc exited or changed user** (for example by `capuse`): the
  re-check skips it, and its copy is freed after the lock drops.
- **A new proc appeared with the old name** (an rfork copy of an old-owned
  proc): the round can run out of copies.  It stops, frees what it
  displaced, and the loop counts again.
- `rename_user` returns only after a locked pass that renamed every proc
  still holding the old name.  So once it returns, no proc keeps the old
  name.  The lock is never held across an allocation or a free.  Pushes into
  the displaced-names vector stay within its reserved capacity.

Both arches carry the same code.  `rename_user_with` takes a seam that runs
while the lock is dropped, and the new race test uses it:
`rename_user_rechecks_procs_that_change_between_passes`.  In it, one counted
proc changes user, one exits, and three old-owned procs appear.  The test
checks that the run takes more than one round, that the changed proc is left
alone, that the new procs are renamed, and that no proc keeps the old name.

Diff stat against 5717ed9b:

| File | Change |
|---|---|
| aarch64/src/main.rs | +1 |
| aarch64/src/proc.rs | +164 |
| port/src/devcons.rs | +84/-19 |
| x86_64/src/main.rs | +1 |
| x86_64/src/proc.rs | +164 |
| **Total** | 5 files, +414/-19 |

Verification at 5717ed9b with the diff applied:

- `cargo xtask test`: rc=0, 3426 tests passed, no failures.  The new tests
  pass: devcons `hostowner_write_stores_for_eve_and_renames_its_procs`, and
  on each arch `rename_user_renames_exactly_the_old_owners_procs` and
  `rename_user_rechecks_procs_that_change_between_passes`.
- `cargo xtask clippy`: rc=0 for default, aarch64 virtshell, aarch64
  virtdesktop and x86-64 q35cpu, with no warnings in the new code.

The tree was reverted, and `git apply --check` at 5717ed9b is clean.

## Not done

- newns from `/lib/namespace` in termrc (termrc's explicit binds remain the
  desktop namespace).
- A live CRL refresh, epoch source and session supervisors (step 9).
- `auth/enroll` to create real vaults (step 6).
- Staging `auth/login` in a CPU image.
- PSK on the console loopback: the console factotum's server picks its first
  `mesh_peer` PSK.  By the owner decision above, step 6 puts the domain PSK
  in every vault.
- The cpusrv move to AuthInfo/`attr` (owner decision above).
