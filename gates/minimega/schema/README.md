# Minimega Harness Schemas

These JSON Schema draft 2020-12 documents are the source of truth for the
versioned harness contracts. Every schema declares its version in both `$id`
and `version`, and every produced document repeats that version in its
`schemaVersion` field.

| Contract | Version | File |
|---|---|---|
| Attempt result | `minimega.result.v1` | [`result.schema.json`](result.schema.json) |
| Normalized runner invocation | `minimega.runner-cli.v1` | [`runner-cli.schema.json`](runner-cli.schema.json) |
| Rendered topology plan | `minimega.rendered-plan.v1` | [`rendered-plan.schema.json`](rendered-plan.schema.json) |
| Registry structure | `minimega.registry.v1` | [`registry.schema.json`](registry.schema.json) |

Companion documentation: [`runner-cli.md`](runner-cli.md).

## Versioning rules

1. Breaking changes require a new version string and a new schema file/identifier;
   existing versioned contracts are not silently mutated.
2. `result.schema.json` separates functional verdicts from benchmark measurements.
   There is no `skipped` or `not-run` functional/required-leg status, and a GREEN
   result requires C or M evidence, `functional.passed = true`, all required legs
   passed, and no blocker.
3. `rendered-plan.schema.json` requires per-run namespaces (`{runId}`), per-node
   unique writable disks (`{runId}` and `{node}`), native `cc` backchannels, and
   `globalClearAllowed = false`; global `clear all` and `clear vm config` command
   payloads are rejected.
4. `runner-cli.schema.json` requires mutually exclusive selectors, a nonempty
   selector, attempts in `1..2`, and attempts exactly `2` for `-2x` wrappers.
5. Host tests under `gates/minimega/tests/registry/` validate these documents and
   representative valid/invalid fixtures offline with a stdlib-only validator.
