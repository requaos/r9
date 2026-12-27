# Minimega host runner

`gates/minimega/runner/` is the host control plane behind the `mm*` Nix apps.
It never uses the private NDJSON/MMCC framing: guest commands, staged files,
and responses go through native minimega `cc` (`vm cc`/`cc exec`/`cc send`/
`cc recv`/`cc process`) over the RON/Go-gob protocol implemented by `r9-cc`.

## Selection and failure rules

`cli.py` normalizes every invocation against
`gates/minimega/schema/runner-cli.schema.json`. Unknown experiments or suites,
empty suites, zero-assertion entries, unsupported architectures, missing
capabilities, non-runnable registry entries, and missing drivers fail closed
with a named blocker in a schema-valid `result.json`. A GREEN result requires
nonempty passing assertions, nonempty passing required legs, C/M evidence,
and no blocker or cleanup failure. Benchmark rows never change a functional
verdict.

## Experiment drivers

Each experiment directory contains `experiment.nix` and `driver.py`. The
runner imports `driver.py` and calls `run(ctx)`. `ctx` is
`gates.minimega.runner.driver.DriverContext`:

- `ctx.assertion(id, ok, detail)`: report every assertion ID declared in the
  registry entry; missing IDs fail the attempt.
- `ctx.leg(name, "pass"|"fail"|"blocked", detail)`: required legs; a driver
  reporting none fails closed.
- `ctx.benchmark(metric, unit, target, measured, approved=False, status=None)`:
  separate benchmark rows; unapproved timing/FPS/throughput targets are not
  functional failures.
- `ctx.cc`: `gates.minimega.runner.cc.CcClient` for native `cc` operations:
  `exec(node, argv, timeout=..., files_send=..., files_recv=...)`,
  `background(node, argv)`, `process_list(node)`, `kill_pid`, `kill_all`,
  `stage_file`, `stage_text`, `recv_file`, `recv_file_bytes`, `wait_ready`.
- `ctx.cc.for_node(node)`: adapter exposing the scenario guest API's
  positional `exec(command)`, `stage_file(rel, bytes)`, `recv_file(path)`
  methods for `gates/minimega/guest/api.py` `GuestSession`.
- `ctx.venue`, `ctx.plan`, `ctx.namespace`, `ctx.evidence`, `ctx.repo`.

Drivers must not create minimega namespaces or clear state themselves; the
lifecycle module owns one `mm-...` namespace and unique per-node disks per
attempt, and always cleans up only those owned resources.

## Evidence

`AttemptEvidence` writes `target/minimega/<experiment>/<run-id>/` with
`experiment.json`, `topology.mm`, `images.json`, `runner.log`,
`cc-responses/`, `serial/`, `pcaps/`, `guest-results/`, `result.json`, and
`summary.md`. Only allowlisted, bounded artifacts are copied; private keys,
secret files, sockets, and writable disks are refused.
