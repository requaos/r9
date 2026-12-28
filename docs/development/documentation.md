# Documentation guide

> **Status:** Current documentation contract.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.

This wiki is the canonical guide to r9's current architecture, operation, protocols, and development history. The original plans and execution records remain valuable evidence, but they are not interchangeable with current documentation.

## Evidence model

Use separate labels for implementation and evidence. Never infer that a feature is complete merely because a plan contains code or a checkbox is selected.

| Label | Meaning |
|---|---|
| **Current implementation** | Behavior visible in the current source tree. |
| **Frozen contract** | An explicit wire, configuration, or data-format contract that current code implements or must preserve. |
| **Host evidence** | Unit, integration, golden, mock, packet, or in-memory tests. |
| **QEMU evidence** | A named booted-guest scenario and architecture. |
| **Physical evidence** | A named board, device, backend, and run. |
| **Planning only** | An approved or proposed design without implementation. |
| **Historical** | Chronology or rationale that is no longer current behavior. |

When relevant, use an evidence matrix with separate columns for implementation, host, QEMU aarch64, QEMU x86_64, minimega, physical, and remaining work. Performance targets are not measurements. Standalone QEMU evidence is not minimega evidence, and neither is physical evidence.

## Source precedence

1. Current code and explicit frozen contracts for behavior and bytes.
2. Current verification ledgers for evidence.
3. Current operator guides for supported workflows.
4. Normative specifications for intended semantics.
5. Design documents for rationale and unimplemented targets.
6. Roadmaps, state files, and milestone archives for chronology rather than automatic current-status claims.

For historical events, prefer event-specific execution summaries and verification ledgers, then requirements, roadmap entries, and finally broad project/state summaries. Preserve dated superseding decisions; never silently rewrite history to match the present.

## Page header

Current topic pages should begin with a compact status block:

```text
> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** <commit or date>.
> **Scope:** Anything deliberately excluded from this page.
```

Use `Planning only`, `Partial`, `Historical`, or `Generated` where appropriate. Include source and implementation links near the material they support.

## Writing rules

- Write for readers who want to understand or operate r9, not for agents executing a plan.
- Separate current behavior, design rationale, and future work.
- Use exact structure sizes, bit positions, command names, and paths only after checking current code or a frozen contract.
- Keep legacy and versioned identity formats in explicitly named profiles.
- Do not present private r9-cc NDJSON/MMCC framing as native minimega RON/gob compatibility.
- Do not copy generated option tables into hand-written pages.
- Prefer runnable examples in `docs/examples/` for long configurations or scripts.
- Use repository-relative Markdown links and lowercase kebab-case names for new files.
- Preserve existing assets in `docs/img/`.

## Mermaid

Use Mermaid for architecture, topology, state, and sequence diagrams. Every diagram needs surrounding prose explaining its nodes, direction, and evidence status. Sequence diagrams for unexecuted experiments must be labeled **proposed flow**. Keep benchmarks and functional oracles distinct.

The timeline may use clickable flowchart nodes, but it must also provide an accessible linked table. Validate all Mermaid blocks before publication.

## Historical event pages

Each event page should identify:

- planning and implementation date ranges;
- milestone and event boundary;
- driving plan and related decisions;
- actual implementation and deviations;
- commits or integration location when recorded;
- host, QEMU, physical, and venue-pending evidence;
- deferred items and later superseding decisions;
- links to current topic pages and original records.

Phase numbers are identifiers, not chronology. Use landing dates and Git topology for ordering and represent concurrent tracks as concurrent.

## Supersession lifecycle

1. Extract durable current material into a topic page.
2. Synthesize implementation history into event pages.
3. Link old entry points to the canonical material only after extraction is complete.
4. Leave active plans and raw evidence intact.
5. Never rewrite old measurements, branch status, or hardware-pending claims to make them appear current.

## Validation

Before publishing changes:

- check internal Markdown links and image/example targets;
- ensure every canonical page is reachable from `docs/README.md`;
- parse Mermaid diagrams and smoke-test timeline links;
- run generated-option freshness tests when schema or option documentation changes;
- execute rc and command examples where practical;
- review status claims against the current commit and active work not yet merged.
