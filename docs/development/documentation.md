# Documentation guide

> **Status:** Current documentation contract.
> **Verified against:** 2026-12-28 canonical mesh and RBAC cutover source and documentation checks.

This wiki is the canonical guide to r9's current architecture, operation, protocols, and development history. The original plans and execution records remain valuable evidence, but they are not interchangeable with current documentation.

## One canonical implementation

The wiki describes one canonical pre-beta implementation of r9. Current pages must not present retired or interim encodings as supported profiles, alternate generations, compatibility modes, dual decoders, or migration paths. When an implementation changes, update the topic page to the final names, exact bytes, limits, commands, and failure behavior instead of documenting a comparison matrix, opt-in feature, or profile selector.

Keep independent protocol namespaces distinct rather than treating them as versions of one general mesh protocol: discovery beacon, identity certificate/credential/CRL, authorization policy, membership and effective-group views, CPU clone reply, Roads activation notification, migration principal restoration, and telemetry. Use precise size language: a fixed-size certificate may be carried inside a variable-size credential.

## Evidence model

Use separate labels for implementation and evidence. Never infer that a feature is complete merely because a plan contains code or a checkbox is selected.

| Label | Meaning |
|---|---|
| **Current implementation** | Behavior visible in the current source tree. |
| **Frozen contract** | An explicit wire, configuration, or data-format contract that current code implements or must preserve. |
| **Host evidence** | Unit, integration, golden, mock, packet, or in-memory tests run on the host. |
| **Composed evidence** | A named host-composed flow or image/manifest composition check; it does not prove a booted guest or board. |
| **QEMU evidence** | A named booted-guest scenario and architecture/accelerator. |
| **Minimega evidence** | A named native minimega scenario on a rendered cluster; never inferred from standalone QEMU. |
| **Physical evidence** | A named board, device, backend, and run. |
| **Planning only** | An approved or proposed design without implementation. |
| **Historical** | Chronology or rationale that is no longer current behavior. |

When relevant, use an evidence matrix with separate columns for implementation, host, composed, QEMU aarch64, QEMU x86_64, minimega, physical, and remaining work. Performance targets are not measurements. Standalone QEMU evidence is not minimega evidence, and neither is physical evidence. Current evidence claims must come from tests or gates run against the canonical implementation; do not transfer host, composed, QEMU, minimega, or physical results from retired formats or earlier implementations. Mark a venue as pending when its required leg has not been rerun.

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

Use `Planning only`, `Partial`, `Historical`, or `Generated` where appropriate. Include source and implementation links near the material they support. Update a page's `Verified against` value only after verifying its claims against the new source revision and newly run checks.

## Writing rules

- Write for readers who want to understand or operate r9, not for agents executing a plan.
- Separate current behavior, design rationale, and future work.
- Use exact structure sizes, bit positions, domain labels, signature coverage, offsets, command names, and paths only after checking current code, a frozen contract, and regenerated vectors or tests.
- Check exact bytes and evidence claims against current code and newly run tests. Historical measurements stay attributed to their dated records and are not current evidence.
- Name current types, commands, options, magics, and labels directly. Do not use generation-based profile naming in current prose or invent successor profile names for current behavior.
- Explain every point directly in reader-facing prose before adding a supporting planning or history link. Link labels must be descriptive; a numeric planning path may remain in the destination. Do not use phase, track, plan, or requirement shorthand as a substitute for technical content or evidence. State what is current, what changed, and what remains pending in plain language.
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
- host, composed, QEMU, minimega, physical, and venue-pending evidence;
- deferred items and later superseding decisions;
- links to current topic pages and original records.

Planning labels are identifiers, not chronology. Use landing dates and Git topology for ordering and represent concurrent tracks as concurrent.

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
- run the terminology checker and its tests;
- parse Mermaid diagrams and smoke-test timeline links;
- run generated-option freshness tests when schema or option documentation changes;
- execute rc and command examples where practical;
- review status claims against the current commit and active work not yet merged;
- render the wiki locally into a temporary directory when changing publication links or structure.

### Documentation terminology checker

`tools/check-docs-terminology.py` scans canonical documentation for explicit retired mesh/RBAC identifiers and high-confidence planning shorthand in prose and link labels. It covers the canonical documentation directories plus `docs/README.md`, `HowItWorks.md`, and `ds/IDSET64.md`, excluding the generated Nix option reference. Its allowlist keeps legitimate names such as Plan 9, `Noise_IKpsk2`, algorithm phases, Mermaid `stateDiagram-v2`, and Argon2 `V0x13` from producing false positives. The patterns are intentionally narrow rather than a blanket word ban, so writers must still follow the canonical-naming and explanation rules above.

- `python3 tools/check-docs-terminology.py` checks all canonical pages; pass explicit file paths to check a subset.
- `python3 tools/check-docs-terminology.py --self-test` runs built-in representative cases.
- `python3 tools/tests/test_check_docs_terminology.py` runs the checker unit tests.

A historical page that must quote a retired identifier places an explanatory allow marker on that line, such as `<!-- terminology-allow: historical record -->`. Current-topic pages must not use allow markers to carry retired names.

```sh
python3 tools/check-docs-links.py
python3 tools/check-docs-terminology.py
python3 tools/check-docs-terminology.py --self-test
python3 tools/tests/test_check_docs_terminology.py
python3 tools/check-mermaid.py
```

Local wiki rendering uses the same publisher as CI:

```sh
python3 tools/publish-wiki.py \
  --destination <temporary-wiki-directory> \
  --repository <owner>/<repo> \
  --sha "$(git rev-parse HEAD)"
```

## GitHub Wiki publication

The repository's `docs/` tree is canonical. The GitHub **Wiki** tab is a one-way rendered mirror, not a second editing surface. `.github/workflows/publish-wiki.yml` publishes on every `main` push that changes `docs/` or the publisher, and on manual dispatch.

`tools/publish-wiki.py` performs the publication transform:

- `docs/README.md` becomes `Home.md`.
- Other canonical pages receive collision-free path-derived names.
- `_Sidebar.md` and `_Footer.md` are regenerated.
- Wiki-internal links become extensionless page links with anchors preserved.
- Links to source code, historical plans, and other repository files become commit-pinned GitHub `blob` or `tree` URLs.
- Images under `docs/img/` are copied into the wiki and referenced through its raw-content URL.
- Historical planning documents are linked as evidence rather than published as current wiki pages.

The workflow validates links, terminology, and all Mermaid diagrams before cloning `r9.wiki.git`, renders the wiki, and pushes only when the rendered content changed. It uses the built-in `GITHUB_TOKEN` with `contents: write`; no separate PAT is required for this repository's wiki. Publication is serialized and uses ordinary commits, not force pushes.

**Operational requirements and boundaries:**

1. Initialize the wiki once through the GitHub web UI before the first workflow run. GitHub does not provision the `.wiki.git` remote until the first page exists.
2. Treat the wiki as read-only. Each publication replaces the rendered mirror, so manual Wiki-tab edits are overwritten on the next run. Make changes in `docs/` instead.
3. GitHub Wiki supports Mermaid, but timeline click behavior and page links should be smoke-tested after the first publication.
4. The source documentation checks, including the terminology checker, run before publication; a broken link, retired term, or broken diagram blocks the update.
5. Active work in other branches is published only after it reaches `main`, which keeps unmerged minimega and hardware work distinct from current documentation.
