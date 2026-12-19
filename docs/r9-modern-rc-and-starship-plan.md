# Modern `rc` Shell, True-Color / Nerd Font Terminal & Native `starship.toml` Prompt Engine

**Status:** Design specification & milestone plan (Option B — native `starship.toml`-compatible prompt binary/daemon + full `r9-nixcfg` / `r9pkgs` integration).
**Depends on:** Declarative desktop customization ([`docs/r9-declarative-desktop-plan.md`](r9-declarative-desktop-plan.md)), `r9pkgs` catalog ([`docs/r9pkgs/README.md`](r9pkgs/README.md)), `r9-nixcfg` / `r9-rebuild` parity (`tools/nixcfg-parity`), and `libstd_r9`.
**Target architectures:** `aarch64-unknown-r9` and `x86_64-unknown-r9` (plus host unit tests & host/guest Nix parity on `aarch64-darwin` and `x86_64-linux`).

**Core Design Decisions:**
1. **`starship.toml` is the canonical prompt contract.** Our native `#![forbid(unsafe_code)]` prompt binary (`r9-starship`, aliased at `/bin/starship`) reads a standard `starship.toml` file (user-authored or Nix-generated) and speaks Starship's CLI (`starship prompt ...`, `starship init rc`, `starship print-config`, `starship timings`) plus an optional Plan 9 `/srv/starship` warm daemon mode (`< 1 ms` per prompt). A user can hand-edit `starship.toml` directly **or** generate it declaratively from `programs.starship.settings` in `/cfg/r9/configuration.nix` — and can later swap in upstream `starship` with zero config changes.
2. **Cooked gates stay 100% untouched; raw-mode `rc` is capability-gated.** `rc` toggles `/dev/consctl` `rawon` / `rawoff` only when running interactively on a capable terminal (`rio`, `vt`, `r9term` advertising `COLORTERM=truecolor` or configured via `programs.rc`), leaving headless serial consoles and all existing QEMU `expect` gates byte-for-byte unchanged.
3. **Zero new syscalls, zero `unsafe`, zero copyleft.** Every new crate and extension stays `#![forbid(unsafe_code)]` and passes `tools/r9-toolchain/scripts/audit_licenses.py` (`0` copyleft / `MPL-2.0`) and `tools/retire-check --strict` (`5/5 PASS`).

| Milestone Exit | Required Evidence |
| :--- | :--- |
| **M1 · True-Color & Nerd Fonts (`rio` + `vt`)** | `guitools::vt` and `rio` render 24-bit SGR (`38;2;R;G;B` / `48;2;R;G;B`), 256-color, and TTF Nerd Font Mono + PUA fallback glyphs via `ShellFont`; `services.desktop.shell.font.source = "ttf"` passes `nixcfg-parity`. |
| **M2 · Interactive `rc` Line Editor** | Raw-mode `rc` performs live lexer-driven syntax highlighting, Tab completion (builtins, `fn`, `$path`, `/env`, filesystem + command specs), `$history` + completion ghost-text autosuggestions, `fn prompt` + `$r9_cmd_ms`, and ANSI-width cursor math — with serial smoke gates untouched. |
| **M3 · Native `r9-starship` (`starship.toml`)** | `r9-starship` parses standard `starship.toml` (presets, palettes, 24-bit hex styles, Nerd Font icons, core + r9 modules), runs both one-shot CLI and `/srv/starship` daemon, and integrates with `rc` via `starship init rc`. |
| **M4 · `r9pkgs` + `r9-nixcfg` + `r9-rebuild` Integration** | `r9-starship` and `r9-nerd-fonts` registered in `r9pkgs` (1:1 Nix/Rust parity), `programs.rc` and `programs.starship` materialized into `svc/rc.cfg`, `svc/starship.toml`, `svc/starship.rc` + optional supervisor unit, verified by `nixcfg-parity`, `test-user`, and a live `aarch64` desktop/QEMU gate. |

---

## 1. Current Tree Baseline (Ground Truth)

| Component | Current State in Tree | Gap Closed by This Plan |
| :--- | :--- | :--- |
| `examples/rio/src/shellfont.rs`, `lib/r9-desktop-config/` | Fixed-cell `ShellFont` with LRU 8-bit `MaskCache` (`HashMap<char, Arc<GlyphMask>>`); `FontSource` supports `Builtin` and `Plan9` (`.font` bitmap subfonts). | Add `FontSource::Ttf`, `fallbackPaths`, and pure-Rust TTF/OTF rasterization (`fontdue`) for full Unicode + Nerd Font Mono PUA icons. |
| `examples/rio/src/{desktop.rs,windev.rs,shell_edit.rs}` | 32-bit `Rgba` compositor; `/dev/consctl` `rawon`/`rawoff` already wired (`windev.rs:1127`); shell rows are plain unstyled `String`s painted with a single theme `fg`. | Add styled spans + SGR/CSI interpreter for shell rows (24-bit true color, bold/dim/italic/underline, inline redraw for `rawon`), keeping Plan 9 mouse chording on transcript/selection. |
| `examples/guitools/src/vt.rs` | Uses `vte::Parser` over a `Cell` grid, but `Cell.fg` / `Cell.bg` are `u8` (16-color indexed only). | Upgrade `Cell` to `TermColor::{Default, Indexed(u8), Rgb(u8, u8, u8)}` with SGR `38;5;N`, `48;5;N`, `38;2;R;G;B`, `48;2;R;G;B`, italic & dim. |
| `examples/rc/src/{startup.rs,lex.rs,parse.rs,builtins.rs}` | Clean `#![forbid(unsafe_code)]` lexer/parser/interpreter; `startup::interactive` reads `$prompt` once before loop and reads `fd 0` cooked byte-by-byte until `\n`. | Add `fn prompt` + `$r9_cmd_ms` duration tracking, optional raw-mode `LineEditor` module (`rc/src/line_edit.rs`), lexer highlighter, Tab completer, `$history` store & autosuggest engine. |
| `nix/pkgs/r9pkgs.nix` & `lib/r9-nixcfg/src/pkgs.rs` | Canonical 1:1 package catalog (`r9-git` → `/bin/git`, `r9-fonts` source tree), verified by `tools/nixcfg-parity`. | Add `"r9-starship"` (`system` package, bins `/<objtype>/bin/r9-starship` & `/bin/starship`) and `"r9-nerd-fonts"` (`source` bundle), plus role auto-wiring. |
| `nix/modules/r9/programs-users.nix`, `lib/r9-nixcfg/src/schema/programs_users.rs` | Declares `programs.git` and `programs.toolchain`; validated & projected to canonical JSON with 1:1 parity. | Add `programs.rc` and `programs.starship` (full `starship.toml` schema + raw TOML escape hatch). |
| `examples/r9-rebuild/src/generation.rs` | Compiles `NodeSpec` into `gen-NNNN/svc/*.cfg` and supervisor units (`MAX_SAFE_ARGV_LEN <= 96`). | Emit `svc/rc.cfg`, `svc/starship.toml`, `svc/starship.rc`, and optional `starship` daemon supervisor unit; wire `env.seed` (`COLORTERM`, `STARSHIP_CONFIG`). |

---

## 2. `r9pkgs` Catalog Additions (1:1 Nix & Rust Parity)

Update **both** `nix/pkgs/r9pkgs.nix` and `sys/src/lib/r9-nixcfg/src/pkgs.rs` (enforced by `tools/nixcfg-parity::check_pkg_catalog_parity()`):

| Package Name | Layer(s) | `binary_crate` | Installed Paths (`bins` / payload) | Auto-Wired When |
| :--- | :--- | :--- | :--- | :--- |
| **`r9-starship`** | `[ "system" ]` | `"r9-starship"` | `[ "/<objtype>/bin/r9-starship", "/bin/starship" ]` | `programs.starship.enable == true` |
| **`r9-nerd-fonts`** | `[ "source" ]` | `null` | Asset tree staged to `/lib/font/ttf/`: bundled OFL-1.1 monospace Nerd Font (e.g. `JetBrainsMonoNerdFontMono-Regular.ttf` + `Bold.ttf`) and `SymbolsNerdFontMono-Regular.ttf` | `services.desktop.enable && (services.desktop.shell.font.source == "ttf" \|\| programs.starship.enable)` |

*Staging & manifest notes:*
- Add `r9-starship` to `xtask/src/pkgstore.rs` (`cargo xtask pkg-publish`), `xtask/src/testuser.rs` (`USER_CORES` + `USER_SHELLS`), and desktop image manifests (`xtask/manifests/arm64/desktop.toml`, `xtask/manifests/amd64/cpu.toml` where desktop packages are staged).
- Record any bundled OFL-1.1 Nerd Font `.ttf` files and new crates (`fontdue`, `toml` / `basic-toml` if used) in `THIRD_PARTY_LICENSES.md` and confirm `audit_licenses.py` passes with `0` copyleft/MPL-2.0.

---

## 3. Declarative Nix Option Schema (`r9-nixcfg` + `nix/modules/r9/`)

All options below must be declared identically in:
1. `nix/modules/r9/{programs-users.nix,desktop.nix}` (host NixOS module)
2. `sys/src/lib/r9-nixcfg/src/schema/{programs_users.rs,mod.rs}` (guest evaluator + typed projection + canonical JSON)
3. `nix/modules/r9-node-options.nix` (`system.build.normalizedSpec` & role auto-wiring)
4. `sys/src/lib/r9-nixcfg/src/emit.rs` (`emit_configuration_nix`)

### 3.1 Extensions to `services.desktop.shell` (`r9-desktop-config` + `r9-nixcfg`)

| Path (`services.desktop.shell.*`) | Type / Accepted Values | Default | Invariant Code |
| :--- | :--- | :--- | :--- |
| `font.source` | `str`: `"builtin"`, `"plan9"`, **`"ttf"`** | `"builtin"` | `[E_DESKTOP_FONT_SOURCE]` |
| `font.path` | `?str`: `.font` for `"plan9"`, `.ttf`/`.otf` for `"ttf"`, `null` for `"builtin"` | `null` | `[E_DESKTOP_PATH]` |
| `font.fallbackPaths` | `[str]`: ordered list of guest `.ttf`/`.otf` fallback paths (e.g. Symbols Nerd Font Mono), max 8 | `[ ]` | `[E_DESKTOP_PATH]` |
| `trueColor` | `bool`: enable 24-bit SGR rendering in `rio` shell windows & export `COLORTERM=truecolor` | `true` | — |

### 3.2 New `programs.rc` Option Tree

| Path (`programs.rc.*`) | Type / Accepted Values | Default | Invariant Code |
| :--- | :--- | :--- | :--- |
| `enable` | `bool`: emit declarative `svc/rc.cfg` for interactive `rc` | `true` | — |
| `lineEditor` | `str`: `"auto"`, `"raw"`, `"cooked"` (`"auto"` activates raw editor only on capable terminals, keeping serial/expect gates cooked) | `"auto"` | `[E_RC_LINE_EDITOR]` |
| `trueColor` | `bool`: emit 24-bit RGB SGR codes from `rc`'s highlighter & autosuggester | `true` | — |
| `syntaxHighlight.enable` | `bool` | `true` | — |
| `syntaxHighlight.colors.<role>` | Declared `?str` hex `#RRGGBB` overrides for: `commandValid`, `commandInvalid`, `keyword`, `variable`, `string`, `operator`, `redirect`, `comment`, `error`, `suggestion`, `menuSelectedBg`, `menuSelectedFg` | all `null` (inherits desktop theme/defaults) | `[E_RC_COLOR]` |
| `completions.enable` | `bool` | `true` | — |
| `completions.menu` | `bool`: show inline interactive completion menu on repeated Tab | `true` | — |
| `completions.dirs` | `[str]`: completion spec directories | `[ "/lib/rc/completions" ]` | `[E_RC_PATH]` |
| `autosuggest.enable` | `bool` | `true` | — |
| `autosuggest.sources` | `[str]`: non-empty subset of `"history"`, `"completion"` in priority order | `[ "history" "completion" ]` | `[E_RC_SUGGEST_SOURCE]` |
| `history.enable` | `bool` | `true` | — |
| `history.path` | `?str`: `null` resolves to `$home/lib/rc_history` | `null` | `[E_RC_PATH]` |
| `history.maxEntries` | `int`: `100..=1000000` | `10000` | `[E_RC_HISTORY_LIMIT]` |
| `history.ignoreDuplicates` | `bool` | `true` | — |
| `history.ignoreSpace` | `bool`: skip commands starting with whitespace | `true` | — |

### 3.3 New `programs.starship` Option Tree (`starship.toml` Generator)

Designed so **every standard `starship.toml` customization** can be expressed cleanly in Nix without requiring floats or arbitrary Nix functions in `r9-nixcfg`, while still letting users write or override `starship.toml` by hand!

| Path (`programs.starship.*`) | Type / Accepted Values | Default | Invariant Code |
| :--- | :--- | :--- | :--- |
| `enable` | `bool`: auto-wires `r9-starship` into `systemPackages`, generates `svc/starship.toml` & `svc/starship.rc` | `false` | — |
| `mode` | `str`: `"daemon"` (`/srv/starship` warm service, `< 1 ms`) or `"oneshot"` (`starship prompt` per prompt) | `"daemon"` | `[E_STARSHIP_MODE]` |
| `preset` | `?str`: `null`, `"nerd-font-symbols"`, `"pastel-powerline"`, `"tokyo-night"`, `"gruvbox-rainbow"`, `"plain-text-symbols"`, `"pure-preset"`, `"plan9-r9"` | `null` | `[E_STARSHIP_PRESET]` |
| `configPath` | `?str`: override path exported as `STARSHIP_CONFIG` (`null` → `/cfg/r9/current/svc/starship.toml`; if set to e.g. `"/usr/glenda/lib/starship.toml"`, `r9-starship` reads the user's hand-edited file directly) | `null` | `[E_STARSHIP_PATH]` |
| `extraToml` | `?str`: optional raw TOML appended/merged after generated `settings` for arbitrary custom or upstream-only sections | `null` | `[E_STARSHIP_TOML]` |
| `settings.format` | `?str`: top-level Starship prompt format string (e.g. `"$username$hostname$directory$git_branch$git_status$rust$r9_mesh$cmd_duration$line_break$character"`) | `null` (uses preset/default) | — |
| `settings.rightFormat` | `?str`: optional right-aligned prompt (`right_format` in `starship.toml`) | `null` | — |
| `settings.addNewline` | `bool` (`add_newline`) | `true` | — |
| `settings.commandTimeoutMs` | `int`: `50..=30000` (`command_timeout`) | `500` | `[E_STARSHIP_TIMEOUT]` |
| `settings.palette` | `?str`: active palette name in `settings.palettes` | `null` | `[E_STARSHIP_PALETTE]` |
| `settings.palettes` | `attrsOf (attrsOf str)`: named 24-bit hex palettes (`[palettes.<name>]`, e.g. `blue = "#7aa2f7"`) | `{ }` | `[E_STARSHIP_COLOR]` |
| `settings.modules.<name>` | Declared typed submodules serialized directly as `[<name>]` TOML tables (below) | Starship defaults | `[E_STARSHIP_MODULE]` |
| `settings.envVar.<name>` | `attrsOf attrs`: serialized as `[env_var.<name>]` (`variable`, `symbol`, `style`, `format`, `disabled`) | `{ }` | `[E_STARSHIP_MODULE]` |
| `settings.custom.<name>` | `attrsOf attrs`: serialized as `[custom.<name>]` (`command`, `when`, `symbol`, `style`, `format`, `disabled`) | `{ }` | `[E_STARSHIP_MODULE]` |

**Built-in `settings.modules.*` tables (1:1 `starship.toml` key mapping via snake_case emission):**
- `character`: `disabled`, `format`, `successSymbol` (`success_symbol`), `errorSymbol` (`error_symbol`)
- `directory`: `disabled`, `format`, `style`, `truncationLength` (`truncation_length`), `truncationSymbol`, `truncateToRepo`, `readOnly`, `readOnlyStyle`, `homeSymbol`, `substitutions` (`attrsOf str`)
- `gitBranch` (`[git_branch]`): `disabled`, `format`, `symbol`, `style`, `truncationLength`, `onlyAttached`
- `gitStatus` (`[git_status]`): `disabled`, `format`, `style`, `conflicted`, `ahead`, `behind`, `diverged`, `untracked`, `stashed`, `modified`, `staged`, `renamed`, `deleted`
- `username`: `disabled`, `showAlways`, `format`, `styleUser`, `styleRoot`
- `hostname`: `disabled`, `sshOnly`, `format`, `style`, `trimAt`
- `cmdDuration` (`[cmd_duration]`): `disabled`, `minTime` (`min_time`, ms), `format`, `style`, `showMilliseconds`
- `status`: `disabled`, `format`, `symbol`, `style`, `mapSymbol`
- `time`: `disabled`, `format`, `style`, `timeFormat`, `use12hr`
- `jobs`: `disabled`, `format`, `symbol`, `style`, `threshold`
- `rust`: `disabled`, `format`, `symbol`, `style`, `detectExtensions`, `detectFiles`
- `nixShell` (`[nix_shell]`): `disabled`, `format`, `symbol`, `style`, `impureMsg`, `pureMsg`
- `memoryUsage` (`[memory_usage]`): `disabled`, `threshold`, `format`, `symbol`, `style` (reads `#c/swap`!)
- **`r9Mesh` (`[r9_mesh]`)** *(Plan r9 native bonus module)*: `disabled`, `format`, `symbol`, `style` (reads local domain / `/n/dom` / mesh health)
- **`r9Generation` (`[r9_generation]`)** *(Plan r9 native bonus module)*: `disabled`, `format`, `symbol`, `style` (reads `/cfg/r9/current`)

#### Example `/cfg/r9/configuration.nix` Fragment
```nix
services.desktop = {
  enable = true;
  theme.preset = "dark";
  shell = {
    trueColor = true;
    font = {
      source = "ttf";
      path = "/lib/font/ttf/JetBrainsMonoNerdFontMono-Regular.ttf";
      fallbackPaths = [ "/lib/font/ttf/SymbolsNerdFontMono-Regular.ttf" ];
      size = 16;
      antialias = true;
    };
  };
};

programs.rc = {
  enable = true;
  lineEditor = "auto";
  trueColor = true;
  syntaxHighlight.enable = true;
  completions = { enable = true; menu = true; };
  autosuggest = { enable = true; sources = [ "history" "completion" ]; };
  history = { enable = true; maxEntries = 20000; };
};

programs.starship = {
  enable = true;
  mode = "daemon";
  preset = "tokyo-night";
  settings = {
    addNewline = true;
    commandTimeoutMs = 400;
    palettes.r9dark = {
      teal = "#65c5bb";
      coral = "#ff796c";
      slate = "#8297ab";
    };
    palette = "r9dark";
    modules = {
      directory = { truncationLength = 4; style = "bold fg:teal"; };
      gitBranch = { symbol = " "; style = "bold fg:#bb9af7"; };
      character = {
        successSymbol = "[❯](bold fg:teal) ";
        errorSymbol = "[❯](bold fg:coral) ";
      };
      cmdDuration = { minTime = 1500; style = "fg:slate"; };
    };
  };
};
```

#### Config Resolution Precedence (Manual TOML vs. Nix-Generated TOML)
At runtime, `r9-starship` resolves its `starship.toml` in strict order:
1. Explicit CLI flag `--config <path>`
2. `$STARSHIP_CONFIG` environment variable (set by `env.seed` when `programs.starship.configPath != null`, or set manually by the user in `/env/STARSHIP_CONFIG`!)
3. User-local file `$home/lib/starship.toml` (or `$home/.config/starship.toml`) — **if present, overrides system default so any user can customize their own TOML manually without rebuilding!**
4. System Nix-generated file `/cfg/r9/current/svc/starship.toml`
5. Built-in default preset (`nerd-font-symbols` if `COLORTERM=truecolor`, plain ASCII otherwise).

`r9-starship` also checks file `qid.vers` / `mtime` on every prompt in daemon mode, so editing `$home/lib/starship.toml` or running `r9-rebuild switch` takes effect **immediately on the very next prompt** without restarting shells!

---

## 4. Component Architectures

### 4.1 24-Bit True Color & Nerd Fonts (`rio` + `guitools::vt`)
1. **`guitools/src/vt.rs`:**
   - Replace `Cell.{fg, bg}: u8` with `TermColor::{Default, Indexed(u8), Rgb(u8, u8, u8)}` + `dim: bool`, `italic: bool`.
   - Extend `Terminal::sgr(&mut self, params: &[u16])` (handling both semicolon `;` and colon `:` subparameters via `vte::Params`) to parse `38;5;N`, `48;5;N`, `38;2;R;G;B`, `48;2;R;G;B`, `2` (dim), `3` (italic), `22`/`23`/`24`/`27` resets, `90..=97`, `100..=107`.
   - Update `Terminal::render` to resolve `TermColor::Rgb(r, g, b)` directly to `Rgba::new(r, g, b)`.
2. **`rio/src/shellfont.rs` & `lib/r9-desktop-config/`:**
   - Add `FontSource::Ttf` + `fallback_paths: Vec<String>` to `FontSpec`.
   - Integrate **`fontdue`** (`#![forbid(unsafe_code)]`, MIT/Apache-2.0/Zlib) to load primary `.ttf`/`.otf` and fallback faces once in `ShellFont::from_spec`.
   - On glyph lookup for `ch: char`: probe primary face (`font.lookup_glyph_index(ch) != 0`), then walk fallback faces in order (e.g. `SymbolsNerdFontMono`), then fall back to builtin 5×7 / replacement box.
   - Rasterize into the existing 8-bit coverage `GlyphMask` aligned to `CellMetrics.{width, height, ascent}` (clamped to cell bounds so PUA icons never corrupt adjacent cells), cached in the existing `MaskCache`.
3. **`rio/src/desktop.rs` (Shell Pane SGR & Raw-Mode Editing):**
   - Replace plain `String` transcript rows with `StyledRow { text: String, spans: Vec<StyleSpan> }` (fast path: 1 span when no ESC bytes exist, zero extra overhead for plain output!).
   - Parse SGR (`\x1b[...m`) on incoming console output (so Starship prompts, colored `ls`/`git`/`rustc` output, and `rc` highlights render in full 24-bit color natively inside `rio` windows!).
   - Support the minimal single-line CSI subset when `win.cons_raw == true`: `\r`, `\x1b[K` (erase to EOL), `\x1b[J` (erase below — for completion menus), `\x1b[nC` / `\x1b[nD` / `\x1b[nG` (cursor left/right/column), `\x1b[nA` / `\x1b[nB` (multi-line prompt/menu redraw), `\x1b[?25l`/`h` (cursor visibility), while keeping Plan 9 mouse chording active on scrollback and `B1` selection!
   - Propagate `TERM=r9-rio` and `COLORTERM=truecolor` to spawned `/bin/rc -i` children when `shell.trueColor == true`.

### 4.2 Interactive `rc` Line Editor (`examples/rc/src/`)
Keep `rc`'s language core (`lex.rs`, `parse.rs`, `interp.rs`) completely clean and add isolated, host-testable modules (`#![forbid(unsafe_code)]`):
- **`rc/src/prompt.rs`:**
  - `fn prompt` hook in `startup::interactive`: before every primary prompt (when `!continuing`), if shell function `prompt` exists, invoke it with `$r9_cmd_ms` and `$status` preserved, then re-read `$prompt`!
  - ANSI-aware visible width calculator (`visible_width_last_line(prompt_bytes)`) handling CSI `\x1b[...m`, OSC `\x1b]...\x07`/`\x1b\\`, UTF-8 multi-byte runes, and wide/combining characters.
- **`rc/src/highlight.rs`:**
  - Feeds the live edit buffer into `rc::lex::Lexer` (byte-span mode) to produce `Vec<HighlightSpan>`.
  - Resolves command-position words against `builtins::is_builtin`, `/env/fn#*` functions, and a TTL-cached `$path` directory index (`valid` vs. `invalid`).
  - Renders styled spans using theme-configured 24-bit RGB SGR (or ANSI-16 fallback when `!trueColor`).
- **`rc/src/complete.rs`:**
  - Context classifier from the lexer token stream at cursor byte offset:
    1. **Command position:** builtins + `fn`s + `$path` executables + `./`/`/` paths.
    2. **Variable position (`$`):** `/env` variable names.
    3. **Argument position:** command-specific completion specs (`/lib/rc/completions/<cmd>.rc` or built-in declarative tables for `r9-rebuild`, `domctl`, `git`, `mount`, `bind`, `starship`, `ls`) + filesystem path completion using `r9_cmdlib::quote_rc_bytes` with trailing `/` on `DMDIR`.
  - Common-prefix insertion on first Tab; inline navigable candidate grid below prompt on second Tab (Tab/Shift-Tab/arrows cycle, Enter accepts, Esc cancels).
- **`rc/src/history.rs`:**
  - Append-only history log (`$home/lib/rc_history` or `rc.cfg` override), bounded by `maxEntries`, deduplicated MRU lookup, prefix-filtered Up/Down, and Ctrl-R incremental search.
- **`rc/src/line_edit.rs`:**
  - Pure state machine decoupled from I/O (`trait TermIo`: read key, write bytes, terminal cols) so **100% of editing, highlighting, completions, autosuggestions, and ANSI redraws are unit-tested on the host**!
  - On `r9`, opens `/dev/consctl` (`rawon` before edit, `rawoff` before executing the parsed line and on `Drop`/interrupt), decodes UTF-8 runes + arrow/Home/End/Delete/Ctrl-R/Tab/Shift-Tab/Alt-Right escape sequences, renders ghost-text autosuggestions (`history` → `completion` fallback) in dim RGB gray after the cursor, and falls back transparently to existing cooked `startup::interactive` whenever `lineEditor == "cooked"` or `/dev/consctl` / capable `TERM` is absent.

### 4.3 Native `r9-starship` Binary & Daemon (`examples/r9-starship/`)
Standalone `#![forbid(unsafe_code)]` crate (`sys/src/libstd_r9/examples/r9-starship/`):
- **Modules:**
  - `toml_config.rs`: parses standard `starship.toml` (using permissive pure-Rust `toml` / `serde` or minimal zero-unsafe TOML parser — verify `audit_licenses.py`!), resolves `preset` defaults → `settings` → `palettes` → module overrides.
  - `style.rs`: full Starship style grammar (`bold`, `italic`, `underline`, `dimmed`, `inverted`, `strikethrough`, `fg:#RRGGBB`, `bg:#RRGGBB`, `fg:<palette_key>`, named ANSI colors, 256-color indices, `none`) → 24-bit SGR emitter.
  - `format.rs`: parses Starship format strings (`$module`, `[text](style)`, `(optional $var group)`, escaped `\$`/`\[`/`\(`, `$line_break`, `$fill`).
  - `modules/*.rs`: fast, zero-`unsafe`, Plan 9-native implementations of:
    - `character`, `directory` (with `truncation_length`, `substitutions`, repo-root truncation, read-only badge),
    - `git_branch` & `git_status` (fast direct `.git/HEAD` + index/worktree reader or `r9-git` status — **zero `mmap`**, no `libgit2`!),
    - `username` (`/dev/user` / `$user`), `hostname` (`/dev/sysname` / `$sysname`),
    - `cmd_duration`, `status`, `time`, `jobs`, `rust` (`Cargo.toml` / `*.rs` detector), `nix_shell` (`$IN_NIX_SHELL`), `memory_usage` (`#c/swap`), `env_var.*`, `custom.*` (with `command_timeout` guard), plus Plan 9 native `r9_mesh` and `r9_generation`.
  - `daemon.rs`: optional persistent Plan 9 9P service (`r9-starship --daemon -c <toml>`) posting `/srv/starship` via `r9-9p` (`ctl` + `prompt` synthetic file): client writes `status=0\tduration=12\tcwd=/usr/glenda\tcols=120\n` and reads back the rendered ANSI prompt in `< 1 ms` with automatic `starship.toml` hot-reload on mtime/qid change!
  - `main.rs`: CLI surface (`prompt`, `init rc`, `print-config`, `explain`, `timings`, `preset`, `--daemon`).

### 4.4 `r9-rebuild` Materialization (`examples/r9-rebuild/src/generation.rs`)
When compiling a generation (`compile_units`):
1. Always emit `svc/rc.cfg` when `programs.rc.enable == true` (deterministic key-value file read by `rc` via `/cfg/r9/current/svc/rc.cfg` or `$RC_CONFIG`).
2. When `programs.starship.enable == true`:
   - Deterministically serialize `programs.starship.settings` (+ `preset` header + optional `extraToml`) into **`svc/starship.toml`** (sorted TOML keys/tables so repeated builds are byte-identical and generation hashes are stable!).
   - Emit **`svc/starship.rc`** containing the `fn prompt` glue (using `/srv/starship` in `"daemon"` mode with automatic fallback to `/bin/starship prompt` in `"oneshot"` mode).
   - If `programs.starship.mode == "daemon"`, emit a `UnitSpec` (`id = "starship"`, `bin = "/bin/starship"`, `args = [ "--daemon", "-c", "<svc_dir>/starship.toml" ]`, strictly `<= 96` bytes!).
   - Export `STARSHIP_CONFIG` in `svc/env.seed` when `configPath` is explicitly set (or default to `/cfg/r9/current/svc/starship.toml` unless user-local `$home/lib/starship.toml` exists).

---

## 5. Phased Execution Plan & `RED → GREEN` Verification Matrix

| Wave | Branch / Exclusive Ownership | Deliverables | Verification Gates |
| :--- | :--- | :--- | :--- |
| **W1 · True-Color & TTF Nerd Fonts** | `feat/rc-term-truecolor-fonts`<br>`examples/guitools/src/vt.rs`, `lib/r9-desktop-config/**`, `examples/rio/src/{shellfont,desktop,console_layout,theme}.rs` | 24-bit `TermColor` + SGR in `vt.rs`; `FontSource::Ttf` + `fallbackPaths` + `fontdue` rasterizer in `rio/src/shellfont.rs`; SGR styled rows & single-line CSI in `rio/src/desktop.rs`; `COLORTERM=truecolor`. | Host tests: `guitools` SGR 24-bit/256-color pixel tests, `r9-desktop-config` TTF schema tests, `rio` `ShellFont` TTF + PUA fallback + SGR span pixel tests; `audit_licenses.py` PASS. |
| **W2 · `rc` Interactive Editor, Highlighting, Completions & History** | `feat/rc-interactive`<br>`examples/rc/src/{startup,prompt,highlight,complete,history,line_edit,main,lib}.rs` | `fn prompt` + `$r9_cmd_ms`; raw-mode `LineEditor` (`rawon`/`rawoff` gated by `lineEditor = "auto"`); `rc::lex`-driven syntax highlighter; Tab completer + inline menu; `$history` + ghost-text autosuggestions; Ctrl-R search; ANSI prompt width math. | Host tests (`cargo xtask test-user`): 50+ deterministic `TermIo` tests for highlighting, quoting completions, autosuggest acceptance, ANSI prompt width, and cooked fallback; live `boot-r9-smoke` PASS (zero regression on serial gates). |
| **W3 · Native `r9-starship` (`starship.toml`)** | `feat/r9-starship`<br>`examples/r9-starship/**`, `xtask/src/testuser.rs` | Standalone `#![forbid(unsafe_code)]` `r9-starship` crate: standard `starship.toml` parser, presets, palettes, 24-bit style compiler, format expander, core + `r9_mesh`/`r9_generation` modules, CLI (`prompt`/`init rc`/`print-config`/`timings`), and `/srv/starship` 9P daemon with hot reload. | Host tests (`cargo xtask test-user`): TOML round-trip, style/palette SGR golden vectors, format conditionals, git/dir/duration/r9 module tests, daemon hot-reload test; `cargo xtask std --arch {aarch64,x86-64} --program r9-starship` builds cleanly. |
| **W4 · `r9pkgs` + `r9-nixcfg` + `r9-rebuild` Parity & Live Desktop Gate** | `feat/rc-starship-nixcfg`<br>`nix/pkgs/r9pkgs.nix`, `nix/modules/r9/{programs-users.nix,desktop.nix}`, `nix/modules/r9-node-options.nix`, `lib/r9-nixcfg/**`, `tools/nixcfg-parity/**`, `examples/r9-rebuild/**`, `xtask/src/pkgstore.rs`, `xtask/manifests/**` | Register `r9-starship` & `r9-nerd-fonts` in `r9pkgs` (1:1 Nix/Rust); add `programs.rc`, `programs.starship`, `services.desktop.shell.{trueColor,font.source="ttf",font.fallbackPaths}`; emit deterministic `svc/rc.cfg`, `svc/starship.toml`, `svc/starship.rc`, and `starship` daemon unit; update `docs/r9-nix-options-reference.md`. | `tools/nixcfg-parity` 100% PASS (positive + `[E_*]` negative fixtures + catalog parity); `r9-rebuild` host tests + byte-identical `starship.toml` snapshot tests; `retire-check --strict` 5/5 PASS; `audit_licenses.py` PASS; live `aarch64` desktop/QEMU verification (`2x GREEN`: Nix-generated `starship.toml` renders Nerd Font 24-bit prompt, user `$home/lib/starship.toml` override hot-reloads on next prompt, Tab completion + highlighting + autosuggest work interactively). |

---

## 6. Guardrails & Open Decisions to Confirm Before Wave 1

1. **Bundled Nerd Font Choice (for `r9-nerd-fonts`):** Recommend **`JetBrainsMonoNerdFontMono-Regular.ttf`** (~2.1 MiB) + **`SymbolsNerdFontMono-Regular.ttf`** (~2.4 MiB, fallback for any other primary TTF), both **SIL OFL-1.1** (or lighter **`IosevkaTermNerdFontMono`** if minimizing ISO size).
2. **TOML Parser Dependency in `r9-starship`:** Use `toml` / `basic-toml` (MIT/Apache-2.0) — verify with `audit_licenses.py` before adding to `Cargo.toml` — and keep `r9-rebuild`'s `starship.toml` emitter dependency-free (direct deterministic serializer so `r9-rebuild` stays lean).
3. **`rawon` + Plan 9 Mouse Chording Interaction in `rio`:** When `rc` holds `/dev/consctl` `rawon`, scrollback and `B1` mouse selection/snarf stay handled by `rio`, while `B1+B3` (paste) injects pasted text into `rc`'s raw input stream (wrapped in bracketed-paste `\x1b[200~...\x1b[201~` so pasted multi-line scripts don't prematurely trigger autosuggestions or partial execution).
4. **Upstream Starship Forward Compatibility:** Because `rc` calls `/bin/starship prompt` and `r9-nixcfg` emits a 100% standard `starship.toml`, if you later cross-compile upstream `starship` once native self-hosting (`SELF-01/02`) matures, swapping the `/bin/starship` binary requires **zero** changes to `rc`, `rio`, `r9-nixcfg`, or user `starship.toml` files.
