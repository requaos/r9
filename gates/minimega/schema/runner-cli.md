# Minimega Runner CLI Contract

**Schema version:** `minimega.runner-cli.v1`
**Machine contract:** [`runner-cli.schema.json`](runner-cli.schema.json)

`runner-cli.schema.json` is the normalized invocation object consumed by the Nix
app layer and the host runner. CLI front ends (`mm`, `mm-list`, `mm-doctor`,
`mm-plan`, `mm-<experiment>`, `mm-<experiment>-2x`, `mm-suite-<suite>`, and
`mm-suite-<suite>-2x`) normalize flags and positional arguments into this object
before execution.

## Field mapping

| Field | Required | Meaning |
|---|---|---|
| `schemaVersion` | yes | Always `"minimega.runner-cli.v1"`. |
| `command` | yes | `run`, `plan`, `doctor`, `list`, or `suite`. |
| `selector` | yes | Nonempty canonical selector token: dotted experiment ID, suite name, or `all`. |
| `experimentId` | conditional | Dotted experiment ID from `registry.nix`; mutually exclusive with `suiteId`. |
| `suiteId` | conditional | Suite name from `suites.nix`; mutually exclusive with `experimentId`. |
| `arch` | yes | Targeted native venue architecture: `aarch64` or `x86_64`. |
| `attempts` | yes | `1` for a normal app, `2` for a `-2x` app. Values outside `1..2` are invalid. |
| `dryRun` | yes | Render and validate without launching VMs. |
| `plan` | yes | Emit/return the rendered plan instead of live results. |
| `twoX` | no | Set `true` by `-2x` wrappers; then `attempts` must be exactly `2`. Set `false` by normal wrappers; then `attempts` must be exactly `1`. |
| `venue` | no | Optional venue override: `kind` (`auto`, `lima`, `ssh`, `local`), `target`, `minimega`, `workroot`. |
| `runDir` | no | Owned attempt evidence directory; must be fresh per attempt. |
| `outputFormat` | yes | `json` or `tsv`. |

## Command rules

- `run` requires `experimentId` and forbids `suiteId`.
- `suite` requires `suiteId` and forbids `experimentId`.
- `plan` requires exactly one of `experimentId` or `suiteId`.
- `list` and `doctor` select no experiment or suite; `selector` is still required
  and nonempty (use `all` for the full catalog).
- Selectors are mutually exclusive via `oneOf`; empty selection is rejected.
- A `-2x` invocation must carry `attempts = 2`, `twoX = true`, and a fresh
  namespace/run directory for each attempt.

## CLI examples

| Realized CLI | Normalized selection |
|---|---|
| `mm run perm.pair-share --arch aarch64` | `command=run`, `selector="perm.pair-share"`, `experimentId="perm.pair-share"`, `attempts=1`, `twoX=false` |
| `mm-perm-pair-share-2x --arch aarch64` | `command=run`, `selector="perm.pair-share"`, `experimentId="perm.pair-share"`, `attempts=2`, `twoX=true` |
| `mm suite migration --arch x86_64` | `command=suite`, `selector="migration"`, `suiteId="migration"`, `attempts=1` |
| `mm-suite-migration-2x --arch x86_64` | `command=suite`, `selector="migration"`, `suiteId="migration"`, `attempts=2`, `twoX=true` |
| `mm plan perm.pair-share --arch aarch64` | `command=plan`, `selector="perm.pair-share"`, `experimentId="perm.pair-share"`, `dryRun=true`, `plan=true` |
| `mm-doctor --arch aarch64` | `command=doctor`, `selector="all"`, `arch="aarch64"` |
| `mm-list` | `command=list`, `selector="all"`, `outputFormat="tsv"` |

Unsupported architecture, unknown experiment/suite IDs, attempts other than the
wrapper's required count, or a selection yielding no experiment fails before any
minimega namespace is created.
