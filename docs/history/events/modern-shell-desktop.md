# Modern shell and desktop: true color, interactive rc, and native Starship

> **Status:** Complete historical feature event; desktop integration evidence is shared with the convergence event and is not a claim of full upstream Starship compatibility.
> **Planning and execution:** 2026-12-19; integration evidence through 2026-12-21.
> **Milestone boundary:** true-color and Nerd Font terminal, interactive rc shell, native `starship.toml` engine, and package/Nix/rebuild integration complete.
> **Verified against:** `8a654f24` and the requirements ledger.

## Driving plan and event boundary

The modern-shell program added 24-bit color and Nerd Font rendering to rio and vt, a capability-gated raw rc editor, persistent history and autosuggestions, a native `starship.toml` engine, and matching package/Nix/rebuild support. Cooked serial and expect gates were an explicit compatibility boundary: raw mode activates only on capable interactive terminals.

## Execution and actual outcome

- Added 24-bit and 256-color SGR to `guitools::vt`, TTF/OTF loading and PUA fallback through `fontdue`, and styled SGR/raw-CSI rendering in rio (`9c200965`, `ce797811`, `c9e2f6ff`, `fbd62563`).
- Added `fn prompt`, `$r9_cmd_ms`, ANSI-aware width calculation, lexer highlighting, Tab completion with inline menu, and raw-mode line editing guarded by `/dev/consctl` (`3d23f339`, `384ef240`, `fac738ad`, `848d1811`).
- Added persistent `$history`, ghost-text autosuggestions, Right-Arrow/Ctrl-E acceptance, prefix navigation, and Ctrl-R search.
- Implemented native `r9-starship`: standard `starship.toml`, presets/palettes/styles, core and `r9_mesh`/`r9_generation` modules, one-shot CLI, and `/srv/starship` warm daemon with live TOML hot reload (`82d7c44e`, `0228efef`, `407525b1`, `2bff5123`).
- Registered `r9-starship` and `r9-nerd-fonts` in `r9pkgs`, added `programs.rc` and `programs.starship` schemas, and materialized deterministic `svc/rc.cfg`, `svc/starship.toml`, `svc/starship.rc`, and an optional supervisor unit (`6d23e74d`, `25190c76`, `bc7bf883`, `f06d8e2f`).
- The parity, license, retire-check, xtask, and smoke gates passed. The later desktop convergence supplied live font and session integration evidence without conflating it with the initial host gate.

The design supports manual user TOML and Nix-generated TOML with live reload. It does not establish that every upstream Starship module, prompt rule, or third-party customization is implemented; compatibility is bounded by the native engine's actual module and format coverage.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Editor/highlight/completion/history state machines, TOML/style/format tests, Nix parity, deterministic generation and license checks | Host tests do not prove every upstream Starship behavior. |
| QEMU aarch64 | Smoke and later desktop integration with real Nerd Font assets and session continuity | The initial closeout did not by itself prove every interactive scenario on every desktop. |
| QEMU x86_64 | Cross-build and later desktop evidence | No separate modern-shell acceptance matrix on x86_64 is claimed here. |
| Minimega | None | No interactive minimega terminal experiment. |
| Physical | None | No physical terminal/display validation. |
| Integration | `8a654f24` closes the modern-shell work | Later convergence commits are integration evidence, not new requirements. |

Cooked behavior remained intact: raw mode is capability-gated, and serial/expect gates were not rewritten to depend on true color, raw input, or Nerd Fonts. This is why the modern editor can coexist with older smoke gates.

## Deferrals and superseding decisions

- Full upstream Starship behavior and upstream `starship` binary substitution remain future compatibility work, although the configuration format is intended to permit it without changing rc or Nix output.
- Store-delivered fonts were initially missing until source-tree publication and realization landed in the [desktop convergence work](../../r9-desktop-convergence-plan.md); the modern-shell work alone did not make fonts appear in guests.
- The older Plan 9 rc grammar remains the base language. Modern completion, history, highlighting, and prompt behavior are extensions, not a new shell.

## Current documentation

- [rc language specification](../../userland/rc.md)
- [Rio appearance and window ornamentation](../../desktop/rio-appearance.md)
- [Desktop applications and r9term](../../desktop/applications-and-terminal.md)
- [r9-nixcfg modules](../../configuration/nixcfg.md)
- [Packages, installation, and recovery](../../configuration/packages-and-installation.md)

## Original records

- [Modern rc and Starship plan](../../r9-modern-rc-and-starship-plan.md)
- [Modern-shell completion commit `8a654f24`](https://github.com/requaos/r9/commit/8a654f248cc8450c6e0086b24e5d9d02e61604ff)
- [Current requirements ledger](../../../.planning/REQUIREMENTS.md)
- [Desktop convergence evidence](../../r9-desktop-convergence-plan.md)
