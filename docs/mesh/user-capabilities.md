# User capabilities, groups, and service admission

> **Status:** Current implementation notes for a future user-management UI.
> **Verified against:** the canonical mesh/export/rexec paths and their host/QEMU tests.
> **Scope:** Local-domain principals, built-in group labels, effective groups, and service/file permissions. Federated providers additionally require explicit origin-to-serving projections.

A user account is not merely a name and a set of checkboxes. The administrator must distinguish:

1. **Identity:** domain, origin UID, mapped serving UID, credential serial, key bindings, and validity epochs.
2. **Credential grants:** the full-width group set signed into the credential.
3. **Policy projection:** the groups the signed RBAC policy allows that principal to use.
4. **Provider ceiling:** the maximum groups the provider permits.
5. **Operation permissions:** RBAC scope/role masks and the backend filesystem's own mode/ownership checks.
6. **Revocation state:** the current signed CRL for both the credential reference and the serving UID.

Showing only the requested groups would be misleading. The UI should show the **effective serving groups** and the operation sets they actually enable.

## Built-in group labels

The numeric IDs are full-width `u64` values, not bits in a mask. These are the labels currently understood by `meshsetup`:

| Group | Current ID | Capability and intended use | If missing |
|---|---:|---|---|
| `cpu_access` | 0 | Admission to CPU and `rexec` command execution. This is a privileged capability: it can run commands as the mapped account on the serving machine. | CPU/`rexec` admission is refused before `newns` or command spawn. `import` is not a substitute. |
| `compute` | 1 | Default `services.cpu.requiredGroups` label for compute-worker/process-migration configurations. It is also treated as privileged during subordinate-enrollment attenuation. Its exact effect is configuration-dependent; it is not a universal alias for `cpu_access`. | The compute worker or migration policy that requires it refuses admission. Read the deployed service policy before claiming a user-visible effect. |
| `import` | 4 | Admission to certified file-tree import, including the clients accepted by a persistent `#m` export listener. It authorizes establishment of the file session, not unrestricted file access. | Certified accept fails before the client mounts anything. RBAC roles alone do not override this service-admission refusal. |

Custom groups have no intrinsic meaning. For example, telemetry's test-only group `3` contributes to its `auditor` role only because the signed policy defines that claim. A user-management app must display the policy definition, not invent a meaning from the number.

Current `meshsetup` defaults are not least-privilege templates: its initial user receives `cpu_access` and `compute` in addition to explicitly requested groups, and an invitation with no explicit group set inherits the initial user's groups. `import` is not in the built-in initial-user default, but it is inherited by later invitations if the initial user was given it. A management app should require an explicit reviewed group set for new accounts rather than hide this inheritance.

## Effective groups are an intersection

For a local provider (`provider_slot == 0`), the effective set is:

```text
effective = credential_granted_groups
            ∩ principal.projected_groups
            ∩ provider.group_ceiling
```

All three must contain a required group. For a federated principal, an explicit origin-to-serving projection must also match; origin groups are not copied implicitly.

For local principals, `domctl` derives `projected_groups` from active role groups and claim groups, then unions any `principalOverrides.<slot>:<uid>.projectedGroups`. The provider ceiling only filters that result; it does not add a service group to every principal. Service groups such as `import` therefore need an explicit principal projection when the assigned roles do not already carry them.

Consequences for the administrator:

- Editing a group name in a user interface is not enough.
- Adding a member name to a `users` row does not itself grant that group. The signed directory supplies verified names and labels; the credential still carries the actual grant.
- The principal must have a policy record and a mapped UID. An unknown principal or disabled/mismatched provider fails closed.
- Reissuing a credential without updating its policy projection can leave the new group ineffective.
- Widening the policy or provider ceiling without reissuing the credential can likewise leave the grant ineffective.

The UI should therefore present `requested`, `credential-granted`, `policy-projected`, `provider-ceiling`, and `effective` sets separately, with a reason for every dropped group.

Production Nix configuration exposes the local controls as `mesh.rbac.groupCeiling` and `mesh.rbac.groupClaims`, and preserves them through normalized-spec generation and regeneration. An explicit nonempty ceiling is used verbatim; an empty ceiling is derived by `domctl` from role groups and claim groups. Federated provider ceilings remain separate under `mesh.rbac.federation`.

## File-session admission is separate from file permission

`import` gets a caller through certified service admission. It does not grant any particular operation below it. Typical file requirements are:

| Operation | Required policy capability |
|---|---|
| Traverse directories | `WALK` on the traversed scopes |
| Read file contents | `READ` |
| Inspect metadata with `Tstat` | `STAT` |
| Open for execution | `EXEC` |
| Read an executable during kernel page-in | `EXEC` **and** `READ` on the same file scope |
| Create/remove/rename/write | `CREATE`, `REMOVE`, `WSTAT`, `WRITE` as applicable; lease rules may also apply |
| Read or mutate a leased object | The corresponding `LEASE_READ` or `LEASE_WRITE` capability in addition to the operation |

An execute-only policy intentionally refuses reads. Remote ELF execution needs both `EXEC` and `READ`, but that combination should be granted only on the intended executable scopes, not automatically on the whole export.

The backend still enforces its own directory/file type, mode, ownership, and privilege rules. RBAC does not turn a non-executable file into an executable one, bypass filesystem ownership, or make a read-only backend writable.

## Service profiles and account mapping must agree

A protected client and server must use the same profile name and compatible service request. The certified identity also binds:

- the origin principal and mapped serving UID;
- the resolved directory user name;
- the configured export/service account and UID;
- leaf and parent certificate references;
- the authenticated peer node and capability token;
- the exact effective-group frame.

A profile mismatch, wrong UID/user mapping, changed group set, or stale publication is a refusal, not an invitation to fall back to another identity. The UI should never silently substitute `none`, a node credential, or another local account.

Node names, transport NodeIds, user names, UIDs, and certificate serials are different identifiers. A node or client label may differ from the login name without becoming a separate user principal; the UI should make any such aliasing explicit.

## Practical account recipes

These are starting points, not automatic policy grants:

- **Remote-command operator:** `cpu_access`, the intended serving UID, and only the command/environment access required. Do not add `import` unless the same principal also needs file-tree access.
- **Read-only file consumer:** `import`, plus scoped `WALK`, `READ`, and `STAT`. No `cpu_access` is needed.
- **Remote-ELF consumer:** `import`, plus scoped `WALK`, `EXEC`, and `READ`; `STAT` only if metadata inspection is also intended.
- **Telemetry viewer:** `import` for the certified session, plus `WALK`, `READ`, and `STAT` on the telemetry scope. `DELEGATE` belongs only to principals intended to perform delegation. A viewer role must not imply access to unrelated files.
- **Compute/migration worker:** the groups named by that service's `requiredGroups` and migration policy, commonly `compute` in current configurations. Do not infer file-import or remote-command access from this label.

When a capability is absent, the UI should say whether failure occurs at **service admission**, **RBAC scope evaluation**, **backend mode checking**, or **revocation**. That distinction makes least-privilege repair possible without repeatedly adding unrelated groups.

## Changes, revocation, and existing sessions

Directory sequence, policy sequence, and CRL sequence are separate generations. Administrators should not treat a group edit and a revocation as the same operation.

- A credential/policy/group change must produce matching signed artifacts and preserve the intended identity binding.
- A successor policy may not silently widen an existing session's permissions or rebind its identity.
- Leaf/parent certificate revocation and serving-UID revocation are distinct checks.
- Existing certified sessions recheck current credential, CRL, policy, and effective-group bindings; a bad caller must not terminate unrelated listeners or users.

The app should show the affected sessions and whether a change applies to new connections, existing connections, or both. It should never report success merely because new artifacts were written locally.

## Implementation references

- Built-in labels and parsing: `sys/src/libstd_r9/examples/meshsetup/src/state.rs`.
- Effective-group calculation: `sys/src/lib/r9-rbac/src/lib.rs` (`effective_groups` and `resolve_user_groups`).
- CPU/import service labels: `sys/src/libstd_r9/examples/cpusrv/src/admission.rs`.
- Certified export identity and import admission: `port/src/exportfs/certified.rs` and `port/src/mesh/certified.rs`.
- Operation permission mapping and exec page-in regression: `port/src/exportfs.rs` and `port/tests/certified_export_parity.rs` (`tstat_requires_stat_exec_open_requires_exec_only`).
- Example telemetry role/scope definitions: `gates/mesh/rbac-telemetry.nix`.
- Directory, credential, and CRL identity model: `docs/mesh/domains-and-domctl.md`.
