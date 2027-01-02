{
  description = "r9 dev environment — pinned rust toolchain, qemu, cargo xtask";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.rust-overlay.url = "github:oxalica/rust-overlay";
  inputs.rust-overlay.inputs.nixpkgs.follows = "nixpkgs";
  # Phase 16 retired the Harvey flake input: the carried Plan 9 bootstrap
  # supply lives in sys/bootstrap/ and no gate reads an external tree.
  outputs = { self, nixpkgs, rust-overlay }:
    let
      # Intel-Mac tuple deliberately omitted — out of project scope (REQUIREMENTS.md)
      systems = [ "aarch64-darwin" "aarch64-linux" "x86_64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      pkgsFor = system: import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      # rust-toolchain.toml is the single source of truth for channel,
      # components and targets (D-09) — never restate pins here; r9's
      # "bump rust" commits must not require dual-pin edits.
      toolchainFor = system:
        (pkgsFor system).rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
      r9FleetLib = import ./nix/lib/eval-r9-fleet.nix { lib = nixpkgs.lib; };
      # Minimega harness kernel/initrd inputs exclude harness/evidence/docs so
      # runner and scenario edits never invalidate the expensive native builds.
      minimegaBuildSource = builtins.path {
        path = ./.;
        name = "r9-minimega-build-source";
        filter = path: _type:
          let
            rootStr = toString ./.;
            rel = nixpkgs.lib.removePrefix (rootStr + "/") (toString path);
            parts = nixpkgs.lib.splitString "/" rel;
            base = builtins.head parts;
          in
            toString path == rootStr
            || (base != "gates" && base != "docs" && base != ".planning"
              && base != ".github" && base != ".claude"
              && rel != "flake.nix" && rel != "flake.lock"
              && !(builtins.any (part: part == "target" || part == ".git") parts));
      };
      # `-Z build-std=core,alloc` resolves the rust sysroot graph from
      # the toolchain's rust-src component; that graph has its own
      # crates.io members (rustc-literal-escaper et al., pinned by
      # rust-src's library Cargo.lock), so the vendored set must cover
      # BOTH lockfiles or the sandboxed sysroot build dies offline
      # (the two sets are disjoint crate-name dirs — symlinkJoin merges).
      # The name is load-bearing: importCargoLock's outputs ship a
      # .cargo/config.toml whose vendored-sources directory is the
      # RELATIVE "cargo-vendor-dir", and cargoSetupHook prefers that
      # shipped config — the joined output must keep the name so the
      # hook's copy lands where the config points.
      cargoDepsFor = system:
        let
          pkgs = pkgsFor system;
          toolchain = toolchainFor system;
        in
        pkgs.symlinkJoin {
          name = "cargo-vendor-dir";
          paths = [
            (pkgs.rustPlatform.importCargoLock { lockFile = ./Cargo.lock; })
            (pkgs.rustPlatform.importCargoLock {
              lockFile = "${toolchain}/lib/rustlib/src/rust/library/Cargo.lock";
            })
            (pkgs.rustPlatform.importCargoLock { lockFile = ./tools/r9-mkpaqfs/Cargo.lock; })
          ];
        };
      mkKernelFor = { pkgs, toolchain, cargoDeps, version }:
        { arch
        , config
        , release ? false
        , kernelFeatures ? [ ]
        , extraName ? ""
        , pname ? null
        , elfName ? null
        , installVirtDtbs ? false
        , src ? ./.
        , versionOverride ? null
        }:
        let
          isAarch64 = arch == "aarch64";
          isRiscv64 = arch == "riscv64";
          xtaskArch = if isAarch64 then "aarch64" else if isRiscv64 then "riscv64" else "x86-64";
          targetTriple =
            if isAarch64 then "aarch64-unknown-none-elf"
            else if isRiscv64 then "riscv64gc-unknown-none-elf"
            else "x86_64-unknown-none-elf";
          product = if isAarch64 then "aarch64" else if isRiscv64 then "riscv64" else "x86_64";
          profile = if release then "release" else "debug";
          featureCsv = nixpkgs.lib.concatStringsSep "," kernelFeatures;
          featureHash = builtins.substring 0 12 (builtins.hashString "sha256" featureCsv);
          basePname =
            if pname != null
            then pname
            else "r9-kernel-${xtaskArch}-${config}${nixpkgs.lib.optionalString release "-release"}";
          drvPname = basePname
            + nixpkgs.lib.optionalString (extraName != "") "-${extraName}"
            + nixpkgs.lib.optionalString (kernelFeatures != [ ]) "-${featureHash}";
          buildCmd = nixpkgs.lib.concatStringsSep " " (
            [ "cargo xtask build --arch ${xtaskArch} --config ${config}" ]
            ++ nixpkgs.lib.optional release "--release"
            ++ nixpkgs.lib.optional (kernelFeatures != [ ]) "--features ${featureCsv}"
          );
          outElf =
            if elfName != null
            then elfName
            else if isAarch64 then "kernel-aarch64.elf"
            else if isRiscv64 then "kernel-riscv64.elf"
            else "kernel-x64.elf";
        in
        pkgs.stdenv.mkDerivation {
          pname = drvPname;
          version = if versionOverride != null then versionOverride else version;
          inherit src;
          nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ];
          inherit cargoDeps;
          buildPhase = ''
            runHook preBuild
            ${objcopyExport toolchain}
            ${buildCmd}
            runHook postBuild
          '';
          installPhase = ''
            runHook preInstall
            mkdir -p "$out"
            ${nixpkgs.lib.optionalString installVirtDtbs ''
            mkdir -p "$out/aarch64/lib"
            ''}
            cp target/${targetTriple}/${profile}/${product} "$out/${outElf}"
            ${nixpkgs.lib.optionalString installVirtDtbs ''
            cp aarch64/lib/virt-gicv2.dtb "$out/aarch64/lib/virt-gicv2.dtb"
            cp aarch64/lib/virt-gicv3.dtb "$out/aarch64/lib/virt-gicv3.dtb"
            ''}
            runHook postInstall
          '';
        };
      r9NodeKernelFor = { mkKernel, nodeModule }:
        let
          node = r9FleetLib.evalR9Node {
            module = nodeModule;
            arch = "x86_64";
          };
          spec = node.spec;
          arch = if spec.arch == "aarch64" then "aarch64" else "x86-64";
        in
        mkKernel {
          inherit arch;
          config = spec.boot.kernelProfile;
          kernelFeatures = spec.hardware.kernelFeatures;
          extraName = "node-${spec.sysname}";
        };
      # 01-18 (D-07/D-09/HARN-08): the moved gate-app wrapper, copied
      # from Harvey bd7a698's flake (L26-39): a writeShellApplication
      # carries its runtimeInputs on PATH (the app runs bare, no
      # devshell) and prepends the plan9port bin LAST per BUILD_ON_UNIX.
      mkScriptApp = pkgs: name: file: extraHeader: runtimeInputs:
        pkgs.writeShellApplication {
          inherit name runtimeInputs;
          text = ''
            set -euo pipefail
            export PLAN9="${pkgs.plan9port}/plan9"
            # plan9 bin LAST per BUILD_ON_UNIX — plan9port ships a 9p
            # `mount` which must not shadow util-linux mount in the
            # namespace build.
            export PATH="$PATH:$PLAN9/bin"
            ${extraHeader}
            ${builtins.readFile file}
          '';
        };
      # llvm-tools lands in the toolchain's rustlib dir; xtask's objcopy()
      # already honors $OBJCOPY first (xtask/src/main.rs:246-271).
      # NB: nixpkgs' bintools wrapper (present even under mkShellNoCC —
      # stdenv keeps ar/strip for fixup) unconditionally exports
      # OBJCOPY=objcopy, a bare-name placeholder, BEFORE the shellHook runs.
      # Treat only absolute-path values as genuine user overrides.
      objcopyHook = toolchain: ''
        case "''${OBJCOPY:-}" in
          /*) : ;;  # user override (absolute path) — keep
          *) export OBJCOPY="$(ls ${toolchain}/lib/rustlib/*/bin/llvm-objcopy 2>/dev/null | head -1)" ;;
        esac
      '';
      # Same default for apps. Pure-bash glob loop: writeShellApplication's
      # checkPhase runs shellcheck, which rejects `ls … | head -1` (SC2012).
      objcopyExport = toolchain: ''
        _r9_objcopy=""
        for _r9_c in ${toolchain}/lib/rustlib/*/bin/llvm-objcopy; do
          if [ -e "$_r9_c" ]; then _r9_objcopy="$_r9_c"; break; fi
        done
        export OBJCOPY="''${OBJCOPY:-$_r9_objcopy}"
      '';
      # The Venus oracle, built from virglrenderer 1.3.0's own decoder and
      # reply-encoder sources (gates/gpu/venus-oracle).
      venusOracleFor = pkgs: pkgs.stdenv.mkDerivation {
        pname = "r9-venus-oracle";
        version = "1.3.0";
        src = ./gates/gpu/venus-oracle;
        dontConfigure = true;
        buildPhase = ''
          runHook preBuild
          bash ./build.sh ${pkgs.virglrenderer.src} oracle
          runHook postBuild
        '';
        installPhase = ''
          runHook preInstall
          install -Dm755 oracle $out/bin/venus-oracle
          runHook postInstall
        '';
      };
      # 14-07 (D-05): the parameterized ISO builder — ONE implementation
      # of the whole reproducibility machinery, shared UN-FORKED by r9's
      # own packages.boot-iso FOD (kernel-only, its wired hash riding the
      # same bytes) and by Harvey's compose app (kernel + Harvey-baked
      # bootfs module, driven at runtime through the exported
      # packages.iso-builder script).  Two consumers, one source of
      # truth: the FOD and the flake-lib derivation BOTH invoke the same
      # r9-iso-builder script below — no duplicated wrapper logic.
      isoBuilderFor = pkgs:
        let
          # The committed loader-config TEMPLATE as a store file — the
          # same source xtask's build_x86_64_iso emits from (14-05 D-03):
          # kernel-only emission drops the @R9-MODULE* lines and stays
          # byte-identical to Phase 13's staged config; module-bearing
          # emission expands the placeholder to one module2 line per
          # staged module (the xtask emit_grub_cfg convention).
          grubCfg = pkgs.writeText "r9-grub.cfg" (builtins.readFile ./x86_64/lib/grub.cfg);
          # The argv-driven builder:
          #   r9-iso-builder KERNEL-ELF OUTDIR [--append=CMDLINE] [MODULE-PATH MODULE-NAME ...]
          # stages the pinned-date xorriso pipeline (grub-mkrescue) and
          # writes OUTDIR/boot.iso.  --append=CMDLINE substitutes for
          # the template's @R9-APPEND@ token on the multiboot2 line
          # (19-01, CPU-02: the mb2 tag-1 kernel cmdline the kernel
          # parses into the ROOT env seed's bootconf pairs; absent =
          # the token strips and the emission stays byte-identical to
          # the no-append shape — the wired FOD hash rides on those
          # bytes).  Modules stage VERBATIM at
          # /boot/<MODULE-NAME> — a bootfs.paq is a paqfs archive, never
          # stripped (the kernel stage is strip-ALL, not the xtask dev
          # copy's strip-debug: rustc's per-invocation-random
          # .llvm.<u64> symbols make any symtab-carrying stage break ISO
          # byte-identity — the measured 13-06 result; the dev copy keeps
          # symbols for debugging, the distributable/composed ISO cannot.
          # The xtask dev ISO also runs grub-mkrescue without the
          # pinned-date xorriso wrapper — its per-invocation copy is
          # evidence-fresh, never hashed.  Those two deltas are the ONLY
          # intentional differences from the xtask staging; the template,
          # the strip direction, and the module staging match it).
          # SCALE-AUDIT M13: GRUB for the EFI leg, with one patch.
          # grub-mkrescue alone cannot boot by EFI: its -e lets the EFI
          # image REPLACE the BIOS entry (measured with 2.14: OVMF then
          # finds nothing to load), so the builder stages the image
          # itself and the pinned xorriso wrapper adds it as the
          # alternate entry.  And GRUB 2.14 marks each module's text
          # read-only through the firmware's memory attribute protocol,
          # then writes into it: the relocator patches its own code
          # template before booting a Multiboot 2 kernel.  On OVMF
          # 202608 that is a page fault before the kernel starts
          # (measured 2026-11-29: the page tables of the halted guest show
          # the relocator's text page read-only and executable).  The
          # patch leaves the pages as the firmware mapped them.  BIOS
          # boots never run the EFI build, and the BIOS ISO is unchanged.
          grubEfiR9 = pkgs.grub2_efi.overrideAttrs (old: {
            patches = (old.patches or [ ]) ++ [ ./nix/grub2-efi-leave-module-pages-alone.patch ];
          });
          iso-builder = pkgs.writeShellApplication {
            name = "r9-iso-builder";
            # gawk: the module-bearing emission's awk program (kernel-only
            # builds never reach it, but Harvey's compose always stages
            # the bootfs module — the script must run standalone for BOTH
            # consumers).
            runtimeInputs = [ pkgs.grub2 grubEfiR9 pkgs.mtools pkgs.xorriso pkgs.binutils pkgs.gnused pkgs.coreutils pkgs.gawk ];
            text = ''
              # r9-iso-builder — the D-05 parameterized ISO builder (the
              # 13-06 boot-iso FOD body factored out verbatim, argv-driven).
              # One implementation behind three doors: r9's kernel-only
              # FOD, r9.lib.bootIso derivations, and Harvey's compose app.
              usage() {
                echo "usage: r9-iso-builder KERNEL-ELF OUTDIR [--append=CMDLINE] [MODULE-PATH MODULE-NAME ...]" >&2
                echo "  KERNEL-ELF  the r9 x86_64 kernel ELF (strip-ALL staged at /boot/kernel)" >&2
                echo "  OUTDIR      receives boot.iso" >&2
                echo "  --append=CMDLINE  substitute CMDLINE for the template's @R9-APPEND@" >&2
                echo "               token on the multiboot2 line (the mb2 tag-1 kernel cmdline;" >&2
                echo "               absent = token stripped, the no-append emission stays" >&2
                echo "               byte-identical)" >&2
                echo "  --efi       add the El Torito EFI boot entry (a GRUB built for x86_64-efi on a" >&2
                echo "              FAT image, staged at /boot/efi.img) beside the BIOS one, so the" >&2
                echo "              ISO boots by EFI too (SCALE-AUDIT M13); the BIOS image is unchanged" >&2
                echo "  MODULE pairs  stage each module verbatim at /boot/<NAME> and emit" >&2
                echo "               its grub.cfg module2 line (zero modules = kernel-only" >&2
                echo "               ISO, the Phase-13-identical loader config)" >&2
                exit 2
              }
              err() { echo "r9-iso-builder: $*" >&2; exit 1; }

              [ "$#" -ge 2 ] || usage
              KERNEL=$1; OUTDIR=$2; shift 2
              [ -f "$KERNEL" ] || err "kernel $KERNEL not found"
              modpaths=(); modnames=()
              append=""
              efi=0
              while [ "$#" -gt 0 ]; do
                case "$1" in
                  --efi)
                    efi=1
                    shift ;;
                  --append=*)
                    append="''${1#--append=}"
                    [ -n "$append" ] || err "--append= requires a non-empty cmdline"
                    shift ;;
                  *)
                    [ "$#" -ge 2 ] || usage
                    [ -f "$1" ] || err "module $1 not found"
                    modpaths+=("$1"); modnames+=("$2"); shift 2 ;;
                esac
              done
              # Compose-time append validation (19-01, the seam's teeth):
              # the kernel rejects an overlong bootconf LOUDLY at first
              # boot — the builder refuses EARLIER, never staging an ISO
              # the boot would refuse.  Non-printable bytes would corrupt
              # the loader line or the NUL-terminated tag string.
              _alen=$(printf '%s' "$append" | wc -c | tr -d ' ')
              [ "$_alen" -le 256 ] \
                || err "--append= is $_alen bytes; the kernel cmdline cap is 256 (mb2 MAX_CMDLINE)"
              if [ -n "$append" ] && [ -z "$(printf '%s' "$append" | tr -d '[:space:]')" ]; then
                err "--append= carries no bootconf content (whitespace only)"
              fi
              case "$append" in
                *[![:print:]]*) err "--append= carries non-printable bytes" ;;
              esac
              mkdir -p "$OUTDIR"

              # Reproducibility pins (13-06, measured on grub 2.14 +
              # xorriso 1.5.8.pl02): grub-mkrescue injects a CURRENT-TIME
              # --modification-date into its xorriso argv and has no
              # SOURCE_DATE_EPOCH support, and the staged/grub file mtimes
              # ride through into Rock Ridge TF records — the wrapper
              # below pins the modification date, overrides every file
              # date (--set_all_file_dates) and pins the volume id.
              export SOURCE_DATE_EPOCH="''${SOURCE_DATE_EPOCH:-1735689600}"
              export R9_ISO_DATE="''${R9_ISO_DATE:-2025010100000000}"
              export R9_ISO_VOLID="''${R9_ISO_VOLID:-R9BOOT}"

              WORK=$(mktemp -d "''${TMPDIR:-/tmp}/r9-iso-builder.XXXXXX")
              trap 'chmod -R u+w "$WORK" 2>/dev/null || true; rm -rf "$WORK"' EXIT

              xorrisoPinned="$WORK/xorriso-pinned"
              cat > "$xorrisoPinned" <<'WRAP'
#!/bin/sh
a1=$1; shift
a2=$1; shift
n=$#
i=0
# The EFI image is the ALTERNATE El Torito entry: without
# -eltorito-alt-boot, xorriso's mkisofs emulation lets -e replace the
# BIOS entry (and the new entry defaults to floppy emulation, which a
# 4 MiB image fails: measured 2026-11-29).
pending=0
while [ "$i" -lt "$n" ]; do
  x=$1
  shift
  case "$x" in
    --modification-date=*) x="--modification-date=$R9_ISO_DATE" ;;
  esac
  if [ "$pending" = 1 ]; then
    set -- "$@" "$x" -no-emul-boot
    pending=0
  elif [ "$x" = "-e" ]; then
    set -- "$@" -eltorito-alt-boot "$x"
    pending=1
  else
    set -- "$@" "$x"
  fi
  i=$((i+1))
done
exec xorriso "$a1" "$a2" \
  "--modification-date=$R9_ISO_DATE" \
  "--set_all_file_dates" "$R9_ISO_DATE" \
  "-volid" "$R9_ISO_VOLID" \
  "$@"
WRAP
              chmod +x "$xorrisoPinned"

              # The grub module tree rides the ISO verbatim, and nixpkgs'
              # modinfo.sh carries a store-path bash shebang — a
              # fixed-output derivation must not reference store paths,
              # so graft from a copy with the shebang scrubbed.
              moddir="$WORK/grub-i386-pc"
              cp -r "${pkgs.grub2}/lib/grub/i386-pc" "$moddir"
              chmod -R u+w "$moddir"
              sed -i "s|^#![^ ]*bin/bash|#!/bin/sh|" "$moddir/modinfo.sh"

              stage="$WORK/stage"
              mkdir -p "$stage/boot/grub"

              # The staged kernel is a FULLY stripped copy — strip-all,
              # not the xtask dev-copy's strip-debug: rustc emits
              # per-invocation-random `.llvm.<u64>` suffixes on ~200
              # anonymous-namespace symbols (measured: two fresh sandbox
              # builds from identical source produce kernels differing
              # ONLY there), so any symtab-carrying stage breaks ISO
              # byte-identity.  GRUB's mb2 loader reads only PT_LOAD
              # segments (all intact under strip-all; the mb2 header
              # rides .text.boot).  The sed then zeroes the store-hash
              # runs inside build-std's panic-location strings
              # (/nix/store/<hash>-rust-default/... rides the kernel's
              # .rodata): a fixed-output derivation must not reference
              # store paths, and nix's scanner keys on the hash — the
              # length-preserving zero-zap keeps the strings readable
              # while breaking both the full-path and the hash match.
              objcopy --strip-all "$KERNEL" "$stage/boot/kernel"
              sed -E "s|/nix/store/[a-z0-9]{32}-|/nix/store/00000000000000000000000000000000-|g" -i "$stage/boot/kernel"

              # D-03 module staging: each module lands VERBATIM at
              # /boot/<NAME> (never stripped — paqfs archives), BEFORE
              # the loader config is emitted, so the emitted module2
              # lines never reference an absent file (GRUB fails a
              # menuentry whose module is missing).
              for i in "''${!modpaths[@]}"; do
                cp "''${modpaths[$i]}" "$stage/boot/''${modnames[$i]}"
              done

              # The loader config, emitted from the committed template
              # (14-05 D-03; 19-01 adds the append token).  Kernel-only
              # AND append-less: the same sed rule the 13-06 FOD ran,
              # extended only to drop the @R9-APPEND-DOC@ documentation
              # lines and strip the @R9-APPEND@ token — the staged bytes
              # stay byte-identical to Phase 13's 13-line config (the
              # awk emitter was cmp-proven against this sed output on
              # the committed template during 14-07's re-proof).
              # Module-bearing and/or appended: the awk emitter — the
              # placeholder line expands IN PLACE to one module2 line
              # per staged module (indentation kept, payload re-keyed to
              # the staged name), the append token substitutes through
              # index/substr with the replacement in ENVIRON (raw bytes:
              # no escape reprocessing, no regex & semantics), and every
              # @R9-MODULE-DOC@/@R9-APPEND-DOC@ documentation line drops
              # (the xtask emit_grub_cfg convention).
              if [ "''${#modnames[@]}" -eq 0 ] && [ -z "$append" ]; then
                sed -e '/^# @R9-MODULE-DOC@/d' -e '/^[[:space:]]*# @R9-MODULE@ /d' \
                    -e '/^# @R9-APPEND-DOC@/d' -e 's/@R9-APPEND@//' \
                  "${grubCfg}" > "$stage/boot/grub/grub.cfg"
              else
                if [ -n "$append" ]; then
                  export R9_APPEND_SUBST=" $append"
                else
                  export R9_APPEND_SUBST=""
                fi
                {
                  if [ "''${#modnames[@]}" -gt 0 ]; then
                    printf '%s\n' "''${modnames[@]}"
                  fi
                } | awk '
                  NR == FNR { names[++n] = $1; next }
                  /^[[:space:]]*# @R9-MODULE@ / {
                    match($0, /^[[:space:]]*/); indent = substr($0, 1, RLENGTH)
                    for (i = 1; i <= n; i++) print indent "module2 /boot/" names[i]
                    next
                  }
                  /^# @R9-MODULE-DOC@/ { next }
                  /^# @R9-APPEND-DOC@/ { next }
                  {
                    line = $0
                    tok = "@R9-APPEND@"
                    i = index(line, tok)
                    if (i > 0)
                      line = substr(line, 1, i-1) ENVIRON["R9_APPEND_SUBST"] substr(line, i+length(tok))
                    print line
                  }
                ' - "${grubCfg}" > "$stage/boot/grub/grub.cfg"
              fi

              # The EFI image (--efi): a FAT filesystem holding
              # EFI/boot/bootx64.efi, the name every EFI firmware loads from
              # removable media, with GRUB built for x86_64-efi and an
              # embedded early config that finds the ISO's own
              # /boot/grub/grub.cfg (the image itself carries only the
              # program).  Staged inside the ISO, where -e names it.
              efi_args=()
              efi_note=""
              if [ "$efi" = 1 ]; then
                mkdir -p "$WORK/efi-tree/EFI/boot"
                cat > "$WORK/efi-early.cfg" <<'EARLY'
search --set=root --file /boot/grub/grub.cfg
set prefix=($root)/boot/grub
EARLY
                "${grubEfiR9}/bin/grub-mkimage" -O x86_64-efi -o "$WORK/efi-tree/EFI/boot/bootx64.efi" \
                  -d "${grubEfiR9}/lib/grub/x86_64-efi" -p /boot/grub -c "$WORK/efi-early.cfg" \
                  part_gpt part_msdos iso9660 fat search search_fs_file configfile normal echo ls sleep test boot serial terminal terminfo multiboot2
                truncate -s 4M "$WORK/efi.img"
                mformat -i "$WORK/efi.img" ::
                mmd -i "$WORK/efi.img" ::/EFI ::/EFI/boot
                mcopy -i "$WORK/efi.img" "$WORK/efi-tree/EFI/boot/bootx64.efi" ::/EFI/boot/
                mtype -i "$WORK/efi.img" ::/EFI/BOOT/BOOTX64.EFI > /dev/null \
                  || err "the EFI image does not hold EFI/boot/bootx64.efi"
                cp "$WORK/efi.img" "$stage/boot/efi.img"
                efi_args=(-e boot/efi.img)
                efi_note=" +efi"
              fi

              grub-mkrescue -d "$moddir" "''${efi_args[@]}" -o "$WORK/boot.iso" "$stage" --xorriso "$xorrisoPinned"
              cp "$WORK/boot.iso" "$OUTDIR/boot.iso"
              echo "r9-iso-builder: $OUTDIR/boot.iso $(sha256sum "$OUTDIR/boot.iso" | cut -d" " -f1) (modules: ''${modnames[*]:-none}''${append:+ append=$append}''${efi_note}"
            '';
          };
        in
        {
          inherit iso-builder;
          # The derivation former — pure-eval consumers (r9.lib.bootIso)
          # and r9's own packages.boot-iso both call this with the SAME
          # script; outputHash is injectable so the FOD wiring and the
          # hash-free byte-identity proof builds share one path (the
          # 13-06 discipline: wire a hash only after two independent
          # derivations agree).
          bootIso = { kernel-elf, modules ? [ ], outputHash ? null }:
            let
              moduleArgs = nixpkgs.lib.concatMapStringsSep " "
                (m: nixpkgs.lib.escapeShellArg m.path + " " + nixpkgs.lib.escapeShellArg m.name)
                modules;
            in
            pkgs.stdenv.mkDerivation ({
              pname = "r9-boot-iso";
              version = self.shortRev or "wip";
              # no src: every input rides the iso-builder script's
              # closure (the kernel via the kernel-elf argument's string
              # context, the template and the toolchain via the script)
              dontUnpack = true;
              buildPhase = ''
                runHook preBuild
                ${iso-builder}/bin/r9-iso-builder ${nixpkgs.lib.escapeShellArg kernel-elf} "$NIX_BUILD_TOP/iso" ${moduleArgs}
                runHook postBuild
              '';
              installPhase = ''
                runHook preInstall
                mkdir -p "$out"
                cp "$NIX_BUILD_TOP/iso/boot.iso" "$out/boot.iso"
                runHook postInstall
              '';
            } // nixpkgs.lib.optionalAttrs (outputHash != null) {
              outputHashAlgo = "sha256";
              outputHashMode = "recursive";
              inherit outputHash;
            });
        };
    in
    {
      # D-05's pure-eval surface: r9.lib.bootIso { system, kernel-elf,
      # modules, outputHash } → the ISO derivation built by the same
      # r9-iso-builder script r9's own boot-iso FOD uses.  (lib values
      # are functions, so `nix eval .#lib --json` cannot serialize them
      # — eval the function itself: nix eval .#lib.bootIso --apply
      # 'f: builtins.functionArgs f'.)
      lib = {
        bootIso = { system, kernel-elf, modules ? [ ], outputHash ? null }:
          (isoBuilderFor (pkgsFor system)).bootIso { inherit kernel-elf modules outputHash; };
        r9KernelForNode = { system, nodeModule }:
          self.r9KernelForNode.${system} nodeModule;
      };

      r9KernelForNode = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          toolchain = toolchainFor system;
          cargoDeps = cargoDepsFor system;
          mkKernel = mkKernelFor {
            inherit pkgs toolchain cargoDeps;
            version = self.shortRev or "wip";
          };
        in
        nodeModule: r9NodeKernelFor { inherit mkKernel nodeModule; });

      r9Image = forAllSystems (system:
        import ./nix/launch/image.nix {
          inherit system;
          lib = nixpkgs.lib;
          pkgs = pkgsFor system;
          toolchain = toolchainFor system;
          root = ./.;
        });

      # D-11 (05-10): the ONLY artifact Harvey's flake input consumes — a
      # derivation that builds the shell-capable aarch64 kernel ELF
      # (`cargo xtask build --arch aarch64 --config virtshell`, debug profile:
      # the gate default the apps and boot-test harness use) and installs it
      # plus the committed aarch64/lib/virt-gicv2.dtb.  The toolchain comes
      # from rust-toolchain.toml via toolchainFor (D-09's single-source rule —
      # never a restated pin); cargo deps are vendored from the committed
      # Cargo.lock via importCargoLock so the sandboxed build never touches
      # the network (T-05-19).  Harvey bakes its own initrd and launches qemu
      # itself — it consumes these as store paths, never by running xtask.
      packages = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          toolchain = toolchainFor system;
          cargoDeps = cargoDepsFor system;
          mkKernel = mkKernelFor {
            inherit pkgs toolchain cargoDeps;
            version = self.shortRev or "wip";
          };
          # X64-05 (13-06): the x86_64 sibling of kernel-virt, built the
          # same way (same cargoDeps symlinkJoin, same toolchain/
          # cargoSetupHook inputs) — the Phase-14 compose contract:
          # r9.packages.<system>.kernel-x64.  14-07 re-keyed the build
          # config to q35shell: the compose consumes this kernel to boot
          # Harvey's bootfs chain (exec + bootchain devs required — the
          # plain q35 profile carries no user mode), and the shipped
          # artifact is the gated artifact (q35shell is the 14-06
          # full-chain gate, green twice consecutively).
          # 17-02 re-keyed it to q35churnshell — q35shell VERBATIM plus
          # the churn dev key — so the composed venue's kernel carries
          # the per-exit churngate heap marker (the composed churn
          # gate's memory-side probe, same cfg gate as the r9-side
          # tier): the boot chain, every device, and every existing
          # composed gate's semantics are unchanged (the churn DRIVER
          # never runs under dev_bootchain); q35shell.toml itself stays
          # byte-stable (Pitfall 7).
          kernel-x64 = mkKernel {
            arch = "x86-64";
            config = "q35churnshell";
            pname = "r9-kernel-x64";
            elfName = "kernel-x64.elf";
          };
          kernel-orangepi-rv2 = mkKernel {
            arch = "riscv64";
            config = "orangepi_rv2";
            pname = "r9-kernel-orangepi-rv2";
            elfName = "kernel-riscv64.elf";
          };
          # 2026-11-30: the RELEASE-profile kernel — kernel-x64's build
          # with `--release`, the same store-path contract
          # (kernel-x64.elf).  Until this every kernel the flake built,
          # every gate booted and CI ran was the debug profile: nothing
          # had ever built or booted a release kernel, which compiles
          # out the rank checker, the watchdog and every sweep
          # assertion (they are `debug_assertions`) — the codebase map's
          # concerns pass found it (.planning/codebase/CONCERNS.md).  The
          # app `boot-r9-smoke-x64-release` boots it through the composed
          # smoke gate, and CI runs that on every push.
          kernel-x64-release = mkKernel {
            arch = "x86-64";
            config = "q35churnshell";
            release = true;
            pname = "r9-kernel-x64-release";
            elfName = "kernel-x64.elf";
          };
          # 2026-12-19 (plan 14-02's T5): the RELEASE-profile q35 desktop
          # kernel — kernel-x64-release's build shape with --config
          # q35desktop (aarch64's config_virtdesktop.toml twin: the
          # shell's dev set plus "gpu" and "audio").  The same store-path
          # contract as kernel-x64-release: the one ELF.
          kernel-q35-desktop-release = mkKernel {
            arch = "x86-64";
            config = "q35desktop";
            release = true;
            pname = "r9-kernel-q35-desktop-release";
            elfName = "kernel-q35-desktop.elf";
          };
          # 16-01 (D-05): the exported netdev emitter — a HOST-STD bin
          # wrapping the ONE shared builder (xtask's
          # config::netdev_args) with the committed config_q35shell.toml
          # embedded at build time.  Harvey's flake consumes
          # packages.<system>.netdev-args at the 16-04 pin advance
          # (boot-r9-x64.sh substitutes this bin's stdout for its
          # hardcoded -netdev/-device lines).  Mirrors kernel-x64's
          # skeleton (cargoSetupHook + the same cargoDeps symlinkJoin)
          # minus the objcopy/sysroot machinery — plain cargo builds
          # this host bin; reshaping the export later re-touches both
          # lockfiles and both call sites (the CONTEXT D-05 costly
          # rating).
          netdev-args = pkgs.stdenv.mkDerivation {
            pname = "r9-netdev-args";
            version = self.shortRev or "wip";
            src = ./.;
            nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ];
            inherit cargoDeps;
            buildPhase = ''
              runHook preBuild
              cargo build --release --bin r9-netdev-args
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              mkdir -p "$out/bin"
              cp target/release/r9-netdev-args "$out/bin/r9-netdev-args"
              runHook postInstall
            '';
          };
          builder = isoBuilderFor pkgs;
          # 01-14 (D-16, T-01-48): the host p9sk1 domain generator r9's
          # assembler runs at bake time (R9_AUTHDOMAIN_GEN).  Tool only —
          # no domain is ever generated inside the derivation.  Phase 16
          # vendored its sources under nix/authdomain-gen/.
          r9AuthdomainGen = import ./nix/authdomain-gen.nix {
            inherit pkgs;
          };
          # The host mkpaqfs is the built-in pure-Rust tools/r9-mkpaqfs
          # (the image engine's own default), built on every system.
          r9Mkpaqfs = import ./nix/r9-mkpaqfs.nix {
            inherit pkgs toolchain cargoDeps;
            src = ./.;
            version = self.shortRev or "wip";
          };
          r9termCargoDeps = pkgs.rustPlatform.importCargoLock {
            lockFile = ./tools/r9term/Cargo.lock;
          };
          r9termLinuxLibs = [
            pkgs.wayland
            pkgs.libxkbcommon
            pkgs.libGL
            pkgs.vulkan-loader
            pkgs.libx11
            pkgs.libxcursor
            pkgs.libxi
            pkgs.libxrandr
          ];
          r9term = pkgs.stdenv.mkDerivation {
            pname = "r9term";
            version = self.shortRev or "wip";
            src = ./.;
            nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ]
              ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
                pkgs.pkg-config
                pkgs.patchelf
              ];
            buildInputs = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux r9termLinuxLibs;
            cargoRoot = "tools/r9term";
            cargoDeps = r9termCargoDeps;
            buildPhase = ''
              runHook preBuild
              cargo build --release --locked --manifest-path tools/r9term/Cargo.toml \
                -p r9term-desktop
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              mkdir -p "$out/bin"
              install -m755 tools/r9term/target/release/r9term-desktop "$out/bin/r9term-desktop"
              ln -s r9term-desktop "$out/bin/r9term"
              runHook postInstall
            '';
            postFixup = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
              patchelf --add-rpath "${pkgs.lib.makeLibraryPath r9termLinuxLibs}" \
                "$out/bin/r9term-desktop"
            '';
            meta = {
              description = "Native macOS/Linux r9term drawterm client";
              license = pkgs.lib.licenses.mit;
              mainProgram = "r9term";
            };
          };
          # LB-4 Step 7: installer medium paqfs initrd (boot.initrd.profile = "install"
          # plus minimal base OS to format a blank Fossil root and run `inst` ->
          # `r9-rebuild install --yes`).
          installSource = builtins.path {
            path = ./.;
            name = "r9-install-source";
            filter = path: _type:
              if toString path == toString ./. then true
              else
                let
                  rel = nixpkgs.lib.removePrefix ((toString ./.) + "/") (toString path);
                  parts = nixpkgs.lib.splitString "/" rel;
                  base = nixpkgs.lib.head parts;
                in !(base == "nix" || base == "gates" || base == "docs"
                  || base == ".planning" || base == ".github" || base == ".claude"
                  || rel == "flake.nix" || rel == "flake.lock"
                  || builtins.any (c: c == "target" || c == ".git") parts);
          };
          installLockHasSources = lf:
            let lock = builtins.fromTOML (builtins.readFile lf); in
            builtins.any (p: p ? source) (lock.package or [ ]);
          installVendorLocks = builtins.filter
            (lf: builtins.pathExists lf && installLockHasSources lf)
            ([
              ./Cargo.lock
              "${toolchain}/lib/rustlib/src/rust/library/Cargo.lock"
            ] ++ map (c: ./sys/src/libstd_r9/examples + "/${c}/Cargo.lock") [
              "bind" "boot" "cat" "coreutils" "echo" "factotum" "fossilsrv"
              "init" "inst" "ls" "mount" "paqfs" "r9-rebuild" "ramfs" "rc"
              "ventisrv"
            ]);
          installVendorDirs = map
            (lockFile: pkgs.rustPlatform.importCargoLock { inherit lockFile; })
            installVendorLocks;
          installVendor = pkgs.runCommand "cargo-vendor-install" { } ''
            set -euo pipefail
            mkdir -p "$out"
            for d in ${nixpkgs.lib.concatMapStringsSep " " (d: nixpkgs.lib.escapeShellArg "${d}") installVendorDirs}; do
              for c in "$d"/*; do
                [ -e "$c" ] || continue
                b=$(basename "$c")
                [ "$b" = "Cargo.lock" ] && continue
                if [ ! -e "$out/$b" ]; then
                  ln -s "$c" "$out/$b"
                fi
              done
            done
          '';
          mkInstallInitrd = { suffix, xtaskArch, archDir }: pkgs.stdenv.mkDerivation {
            pname = "r9-initrd-install-${suffix}";
            version = self.shortRev or "wip";
            src = installSource;
            nativeBuildInputs = [ toolchain ];
            dontFixup = true;
            buildPhase = ''
              runHook preBuild
              set -euo pipefail
              export CARGO_NET_OFFLINE=true
              mkdir -p .cargo
              cat > .cargo/config.toml <<EOF
              [source.crates-io]
              replace-with = "vendored-sources"

              [source.vendored-sources]
              directory = "${installVendor}"
              EOF
              _r9_objcopy=""
              for _r9_c in ${toolchain}/lib/rustlib/*/bin/llvm-objcopy; do
                if [ -e "$_r9_c" ]; then _r9_objcopy="$_r9_c"; break; fi
              done
              export OBJCOPY="$_r9_objcopy"
              cargo build --release --locked --package xtask --bin xtask
              "$PWD/target/release/xtask" image --arch ${xtaskArch} --image install \
                --mkpaqfs ${r9Mkpaqfs}/bin/mkpaqfs
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              mkdir -p "$out"
              cp target/images/${archDir}/install.paq "$out/install.paq"
              runHook postInstall
            '';
          };
        in
        {
          kernel-virt = mkKernel {
            arch = "aarch64";
            config = "virtshell";
            pname = "r9-kernel-virt";
            elfName = "kernel-virt.elf";
            installVirtDtbs = true;
          };
          # 2026-11-30: the RELEASE-profile kernel-virt — the same build
          # with `--release` and the same store-path contract (kernel-virt's
          # comment above, and kernel-x64-release's for why a release
          # kernel needs building and booting at all).  The app
          # `boot-r9-smoke-release` boots it; CI runs that on every push.
          kernel-virt-release = mkKernel {
            arch = "aarch64";
            config = "virtshell";
            release = true;
            pname = "r9-kernel-virt-release";
            elfName = "kernel-virt.elf";
            installVirtDtbs = true;
          };
          # 2026-12-13: the RELEASE-profile desktop kernel — the
          # kernel-virt-release build shape with --config virtdesktop
          # (virtshell's dev set plus "gpu" and "audio").  The same
          # store-path contract (kernel-virt.elf + both DTBs at their
          # repo-relative paths), so boot-r9-desktop consumes it through
          # the R9_KERNEL_PKG seam while the smoke/net gates keep
          # kernel-virt.
          kernel-virt-desktop-release = mkKernel {
            arch = "aarch64";
            config = "virtdesktop";
            release = true;
            pname = "r9-kernel-virt-desktop-release";
            elfName = "kernel-virt.elf";
            installVirtDtbs = true;
          };
          # The desktop kernel's debug build: the T8 HVF live gfx05 proof's
          # shape, the same store-path contract as the release desktop kernel.
          kernel-virt-desktop-debug = mkKernel {
            arch = "aarch64";
            config = "virtdesktop";
            pname = "r9-kernel-virt-desktop-debug";
            elfName = "kernel-virt.elf";
            installVirtDtbs = true;
          };
          # 20-15 (ARM-09, the owner's separate-profile decision at 20-12):
          # the devcap-carrying arm64 kernel — kernel-virt's derivation with
          # --config virtcpu (virtshell's dev set plus "cap").  The SAME
          # store-path contract (kernel-virt.elf + both DTBs at their
          # repo-relative paths), so Harvey's launchers consume it through
          # the existing R9_KERNEL_PKG seam (boot-r9-cpu, 20-16) while
          # kernel-virt keeps serving the smoke/net-smoke/tier1 gates.
          kernel-virt-cpu = mkKernel {
            arch = "aarch64";
            config = "virtcpu";
            pname = "r9-kernel-virt-cpu";
            elfName = "kernel-virt.elf";
            installVirtDtbs = true;
          };
          # Minimega experiment harness kernels: the base dev sets plus
          # dev_vport (#P) for the native minimega cc backchannel.
          kernel-virt-minimega = mkKernel {
            arch = "aarch64";
            config = "virtmm";
            pname = "r9-kernel-virt-minimega";
            elfName = "kernel-virt.elf";
            installVirtDtbs = true;
            src = minimegaBuildSource;
            versionOverride = "minimega";
          };
          kernel-x64-minimega = mkKernel {
            arch = "x86-64";
            config = "q35mm";
            pname = "r9-kernel-x64-minimega";
            elfName = "kernel-x64.elf";
            src = minimegaBuildSource;
            versionOverride = "minimega";
          };
          # LB-4 Step 7: installer medium paqfs initrds.
          initrd-install-x64 = mkInstallInitrd {
            suffix = "x64";
            xtaskArch = "x86-64";
            archDir = "x86_64";
          };
          initrd-install-a64 = mkInstallInitrd {
            suffix = "a64";
            xtaskArch = "aarch64";
            archDir = "aarch64";
          };
          initrd-install-rv64 = pkgs.stdenv.mkDerivation {
            pname = "r9-initrd-install-rv64";
            version = self.shortRev or "wip";
            src = installSource;
            nativeBuildInputs = [ toolchain ];
            dontFixup = true;
            buildPhase = ''
              runHook preBuild
              set -euo pipefail
              export CARGO_NET_OFFLINE=true
              mkdir -p .cargo
              cat > .cargo/config.toml <<EOF
              [source.crates-io]
              replace-with = "vendored-sources"

              [source.vendored-sources]
              directory = "${installVendor}"
              EOF
              _r9_objcopy=""
              for _r9_c in ${toolchain}/lib/rustlib/*/bin/llvm-objcopy; do
                if [ -e "$_r9_c" ]; then _r9_objcopy="$_r9_c"; break; fi
              done
              export OBJCOPY="$_r9_objcopy"
              cargo build --release --locked --package xtask --bin xtask
              "$PWD/target/release/xtask" image --arch riscv64 --image install \
                --mkpaqfs ${r9Mkpaqfs}/bin/mkpaqfs
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              mkdir -p "$out"
              cp target/images/riscv64/install.paq "$out/install.paq"
              runHook postInstall
            '';
          };
          # LB-3 (2026-12-19): the launch base's initrd as a store object —
          # the three-file boot-fossil (boot, fossilsrv, paqfs: no init, no
          # rc; the OS comes from the Fossil root), which the switch and
          # Fossil-root gates compose by hand from a checkout today.  r9-vm
          # boots it from here: the launcher's supply carries no checkout
          # and no cargo.  The kernels' own derivation shape.
          initrd-fossil-x64 = pkgs.stdenv.mkDerivation {
            pname = "r9-initrd-fossil-x64";
            version = "minimega";
            src = minimegaBuildSource;
            nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ];
            inherit cargoDeps;
            buildPhase = ''
              runHook preBuild
              # The strip is llvm-objcopy's, forced: the bintools wrapper
              # exports a bare-name OBJCOPY=objcopy that objcopyExport keeps
              # (it honours any value already set), and binutils' objcopy
              # cannot read the arm64 ELF.
              _r9_objcopy=""
              for _r9_c in ${toolchain}/lib/rustlib/*/bin/llvm-objcopy; do
                if [ -e "$_r9_c" ]; then _r9_objcopy="$_r9_c"; break; fi
              done
              export OBJCOPY="$_r9_objcopy"
              for prog in boot fossilsrv paqfs; do
                cargo xtask std --arch x86-64 --program $prog
              done
              cargo xtask image --arch x86-64 --image boot-fossil
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              mkdir -p "$out"
              cp target/images/x86_64/boot-fossil.paq "$out/boot-fossil.paq"
              runHook postInstall
            '';
          };
          # Its aarch64 twin: the same three programs for arm64.
          initrd-fossil-a64 = pkgs.stdenv.mkDerivation {
            pname = "r9-initrd-fossil-a64";
            version = "minimega";
            src = minimegaBuildSource;
            nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ];
            inherit cargoDeps;
            buildPhase = ''
              runHook preBuild
              # The strip is llvm-objcopy's, forced: the bintools wrapper
              # exports a bare-name OBJCOPY=objcopy that objcopyExport keeps
              # (it honours any value already set), and binutils' objcopy
              # cannot read the arm64 ELF.
              _r9_objcopy=""
              for _r9_c in ${toolchain}/lib/rustlib/*/bin/llvm-objcopy; do
                if [ -e "$_r9_c" ]; then _r9_objcopy="$_r9_c"; break; fi
              done
              export OBJCOPY="$_r9_objcopy"
              for prog in boot fossilsrv paqfs; do
                cargo xtask std --arch aarch64 --program $prog
              done
              cargo xtask image --arch aarch64 --image boot-fossil
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              mkdir -p "$out"
              cp target/images/aarch64/boot-fossil.paq "$out/boot-fossil.paq"
              runHook postInstall
            '';
          };
        }
        # The x86_64 deliverables: the kernel package and the netdev
        # emitter on every linux host (the rustc target spec is
        # cross-platform; the emitter is host-std); the BIOS ISO
        # machinery only where grub2 ships the i386-pc modules it embeds
        # — the q35 channel's loaders and gates are x86_64-native
        # (X64-05).  14-07 (D-05): iso-builder (the argv-driven script
        # Harvey's compose app consumes) exports beside boot-iso (the
        # kernel-only FOD, re-expressed through the same builder).
        # 16-01 (D-05): netdev-args exports beside kernel-x64 — its own
        # gate is this same isLinux optionalAttrs (r9's own package
        # surface; the frozen-list anti-pattern applies to Harvey's
        # consumer side, not here).
        # 14-02's T5: the q35 desktop kernel exports beside them.
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          inherit kernel-x64 kernel-x64-release kernel-q35-desktop-release netdev-args;
        }
        // {
          # The host mkpaqfs and authdomain-gen on all three systems
          # (01-14's R9_AUTHDOMAIN_GEN; the archive builder is built in).
          inherit kernel-orangepi-rv2;
          r9-mkpaqfs = r9Mkpaqfs;
          mali-csffw = import ./nix/firmware/mali-csffw.nix { inherit pkgs; };
          orangepi-rv2-dtb =
            (import ./nix/firmware/orangepi-rv2.nix {
              inherit pkgs;
              lib = nixpkgs.lib;
              root = ./.;
            }).rv2Dtb;
          orangepi-rv2-firmware =
            (import ./nix/firmware/orangepi-rv2.nix {
              pkgs = pkgsFor "aarch64-linux";
              lib = nixpkgs.lib;
              root = ./.;
            }).all;
          r9-authdomain-gen = r9AuthdomainGen;
          # Host installer for the board-only SmolLM3 Q8_0 GGUF.  The package
          # carries only the installer and JSON manifest, never the model.
          r9-install-smollm3 = pkgs.writeShellScriptBin "r9-install-smollm3" ''
            export R9_MODEL_MANIFEST="''${R9_MODEL_MANIFEST:-${./nix/models/smollm3-q8_0.manifest.json}}"
            export PATH="''${PATH:-/usr/bin:/bin}:${pkgs.lib.makeBinPath [ pkgs.bash pkgs.coreutils pkgs.curl pkgs.gnused ]}"
            exec ${pkgs.bash}/bin/bash "${./nix/models/install-smollm3.sh}" "$@"
          '';
          domctl = import ./nix/r9-domctl.nix {
            inherit pkgs toolchain;
            lib = nixpkgs.lib;
            root = ./.;
          };
          meshsetup = import ./nix/r9-domctl.nix {
            inherit pkgs toolchain;
            lib = nixpkgs.lib;
            root = ./.;
            program = "meshsetup";
          };
          r9term = r9term;
          "r9term-${system}" = r9term;
          venus-oracle = venusOracleFor pkgs;
          # Raspberry Pi 4B first-boot installer images: the full offline
          # package set and the tiny network-only image (gen-0000 Factory
          # installer, no configured generation).  Bundle root.img as the
          # SD card's Fossil root with mk-rpi4-sdcard --installer <mode>.
          rpi4b-installer-full = self.r9Image.${system} {
            configuration = ./nix/profiles/raspi4b.nix;
            arch = "aarch64";
            kernelProfile = "raspi4bshell";
            bootstrap = true;
            installerMode = "full";
            baseManifest = "desktop-base";
          };
          rpi4b-installer-tiny = self.r9Image.${system} {
            configuration = ./nix/profiles/raspi4b.nix;
            arch = "aarch64";
            kernelProfile = "raspi4bshell";
            bootstrap = true;
            installerMode = "tiny";
            baseManifest = "desktop-base";
          };
        }
        // nixpkgs.lib.optionalAttrs (system == "x86_64-linux") {
          inherit (builder) iso-builder;
          boot-iso = builder.bootIso {
            kernel-elf = "${kernel-x64}/kernel-x64.elf";
            # Pure derivation (Phase 5 CORR-02, D-05): no fixed-output
            # outputHash — Nix computes the output identity strictly
            # from the pinned workspace inputs (kernel-x64, iso-builder,
            # grub.cfg).  Green CI on the commit is now the per-commit
            # x86_64 kernel byte-change check; the historical FOD hash
            # re-derivation log (13-06 through plan 04-15) lives in git
            # history.
          };
        }
        // {
          # LB-3 (2026-12-19): r9-vm, the launcher (nix/launch/vm.nix).  Its
          # supply is the flake's own, by name: the kernels by
          # boot.kernelProfile's name (an xtask kernel config name; the
          # profiles' defaults, q35 and virt, name the gates' kernels), the
          # boot-fossil initrds, and the ISO builder and OVMF where the host
          # carries them.  The launcher takes the flake in the working
          # directory at run time and builds what a plan names, so none of
          # those packages is in its own closure.
          r9-vm = import ./nix/launch/vm.nix {
            inherit pkgs;
            lib = nixpkgs.lib;
            # Interpolated, not toString: the context makes the flake's
            # own trees inputs of the launcher, so they stay in the store
            # while it does (a toString'd source was gone by the first
            # run: nothing referenced it).
            nixDir = "${./nix}";
            nixpkgsSource = "${nixpkgs}";
            hostSystem = system;
          };
        }
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin (
          let
            rpi4Sdcard = import ./nix/rpi4-sdcard.nix {
              inherit pkgs toolchain objcopyExport;
              lib = nixpkgs.lib;
              scriptsDir = ./scripts;
            };
          in
          {
            # macOS QEMU 11.1.2 with native `-display cocoa,gl=es`, ANGLE (Metal),
            # virglrenderer 1.3.0 (VirGL + Venus), and MoltenVK.
            qemu-virgl = import ./nix/qemu-virgl.nix {
              inherit pkgs;
              inherit (pkgs) lib;
            };
            inherit (rpi4Sdcard) mk-rpi4-sdcard-darwin;
            mk-rpi4-sdcard = rpi4Sdcard.mk-rpi4-sdcard-darwin;
          }
        )
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux (
          let
            rpi4Sdcard = import ./nix/rpi4-sdcard.nix {
              inherit pkgs toolchain objcopyExport;
              lib = nixpkgs.lib;
              scriptsDir = ./scripts;
            };
          in
          {
            inherit (rpi4Sdcard) mk-rpi4-sdcard-linux;
            mk-rpi4-sdcard = rpi4Sdcard.mk-rpi4-sdcard-linux;
          }
        )
        // (
          let
            minimegaNodes = [
              "da01" "fossil01" "venti01" "venti02" "venti03"
              "cpu01" "cpu02" "cpu03" "cpu04" "cpu05" "cpu06"
              "term01" "term02"
            ];
            minimegaImage = arch: node: self.r9Image.${system} {
              configuration = ./gates/minimega/images/nodes/${node}.nix;
              inherit arch;
              kernelProfile = if arch == "aarch64" then "virtmm" else "q35mm";
            };
          in
          nixpkgs.lib.listToAttrs (
            map (node: {
              name = "minimega-image-aarch64-${node}";
              value = minimegaImage "aarch64" node;
            }) minimegaNodes
            ++ map (node: {
              name = "minimega-image-x86_64-${node}";
              value = minimegaImage "x86_64" node;
            }) minimegaNodes
          )
        ));

      checks = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          toolchain = toolchainFor system;
          oracle = venusOracleFor pkgs;
        in
        {
          minimega-registry = pkgs.runCommand "r9-minimega-registry-check" { } ''
            export MINIMEGA_REGISTRY_JSON=${pkgs.writeText "minimega-registry-check.json" (builtins.toJSON (import ./gates/minimega/registry.nix))}
            export MINIMEGA_SUITES_JSON=${pkgs.writeText "minimega-suites-check.json" (builtins.toJSON (import ./gates/minimega/suites.nix))}
            export MINIMEGA_RETIRED_JSON=${pkgs.writeText "minimega-retired-check.json" (builtins.toJSON (import ./gates/minimega/retired.nix))}
            export MINIMEGA_APPS_JSON=${pkgs.writeText "minimega-apps-check.json" (builtins.toJSON (builtins.attrNames (import ./gates/minimega/apps.nix {
              inherit self system;
              pkgs = pkgsFor system;
              lib = nixpkgs.lib;
            })))}
            ${pkgs.python3}/bin/python3 ${./gates/minimega/tests/checks/check_registry.py}
            touch $out
          '';
          minimega-host = pkgs.runCommand "r9-minimega-host-check" {
            nativeBuildInputs = [ pkgs.python3 pkgs.bash pkgs.coreutils ];
          } ''
            mkdir -p work/gates
            cp -r ${./gates/minimega} work/gates/minimega
            chmod -R u+w work
            cd work
            export R9_MM_REPO=$PWD
            python3 gates/minimega/tests/runner/test_runner_m1.py
            python3 gates/minimega/tests/guest/test_guest_api.py
            python3 gates/minimega/tests/guest/test_fixtures.py
            touch $out
          '';
          minimega-protocol = pkgs.stdenv.mkDerivation {
            pname = "r9-cc-protocol-tests";
            version = "0";
            src = ./sys/src/libstd_r9/examples/r9-cc;
            nativeBuildInputs = [ toolchain ];
            dontConfigure = true;
            buildPhase = ''
              runHook preBuild
              export HOME="$TMPDIR"
              export CARGO_HOME="$TMPDIR/cargo-home"
              cargo test --offline
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              touch "$out"
              runHook postInstall
            '';
          };
          # T7: the host's own Venus decoders and reply encoders exercise
          # r9-venus's whole stream and GFX-05's batches (19 and 4 tests).
          venus-oracle = pkgs.stdenv.mkDerivation {
            pname = "r9-venus-oracle-check";
            version = self.shortRev or "wip";
            dontUnpack = true;
            nativeBuildInputs = [ toolchain pkgs.bash pkgs.coreutils pkgs.gnugrep ];
            buildPhase = ''
              runHook preBuild
              set -euo pipefail
              export HOME="$TMPDIR"
              export CARGO_HOME="$TMPDIR/cargo-home"
              export CARGO_NET_OFFLINE=true
              export R9_VENUS_ORACLE="${oracle}/bin/venus-oracle"
              mkdir -p work/sys/src/lib work/sys/src/libstd_r9/examples work/tools/r9term/crates
              cp -r ${./sys/src/lib/r9-venus} work/sys/src/lib/r9-venus
              cp -r ${./sys/src/lib/r9-draw} work/sys/src/lib/r9-draw
              cp -r ${./sys/src/libstd_r9/examples/gfx05} work/sys/src/libstd_r9/examples/gfx05
              cp -r ${./tools/r9term/crates/r9term-draw} work/tools/r9term/crates/r9term-draw
              chmod -R u+w work
              cd work
              cargo test --offline --manifest-path sys/src/lib/r9-venus/Cargo.toml -- --nocapture > ../r9-venus.log 2>&1 || { cat ../r9-venus.log; exit 1; }
              cat ../r9-venus.log
              grep -q 'test result: ok. 19 passed' ../r9-venus.log
              grep -q 'protocol_tests::the_host_takes_every_command_and_its_replies_read_back ... ok' ../r9-venus.log
              ! grep -q 'the Venus oracle is not built' ../r9-venus.log
              cargo test --offline --manifest-path sys/src/libstd_r9/examples/gfx05/Cargo.toml -- --nocapture > ../gfx05.log 2>&1 || { cat ../gfx05.log; exit 1; }
              cat ../gfx05.log
              grep -q 'test result: ok. 4 passed' ../gfx05.log
              grep -q 'the_host_takes_every_batch_of_the_run ... ok' ../gfx05.log
              ! grep -q 'the Venus oracle is not built' ../gfx05.log
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              touch $out
              runHook postInstall
            '';
          };
        });

      devShells = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          toolchain = toolchainFor system;
          # D-13 (RESEARCH C3, Pitfall 2): a second derivation for
          # `cargo xtask miri` only.  The extension list repeats
          # rust-toolchain.toml's four components plus `miri`, which the
          # "never restate pins" rule above would otherwise forbid: adding
          # `miri` to rust-toolchain.toml moves the toolchain store path that
          # is embedded over a thousand times in each kernel, so the pinned
          # kernel toolchain must not change.  The kernel package derivations
          # keep `toolchainFor`; this binding is never added to `packages`
          # (both toolchains provide `cargo` and `rustc`).
          toolchainMiri = toolchain.override {
            extensions = [ "rustfmt" "rust-src" "clippy" "llvm-tools" "miri" ];
          };
          # mkpaqfs and authdomain-gen are small host tools; every image
          # assembly/bake needs them.  Both build on macOS too.
          r9Mkpaqfs = self.packages.${system}.r9-mkpaqfs;
          r9AuthdomainGen = self.packages.${system}.r9-authdomain-gen;
        in
        {
          release-iso = pkgs.mkShellNoCC {
            packages = [ toolchain pkgs.dtc pkgs.xorriso pkgs.mtools pkgs.llvmPackages.clang-unwrapped ];
            shellHook = objcopyHook toolchain;
          };
          default = pkgs.mkShellNoCC {
            # grub2 + xorriso (13-01): grub-mkrescue for the x86_64 mb2
            # boot channel — permanently in the devshell so `nix develop`
            # builds the q35 ISO without a wrapping `nix shell`.  Linux-only
            # since 20-04: grub2 has no darwin hostPlatform.
            # 01-18: the X11 gate venue (expect + Xvfb + xdotool).  drawterm
            # left with the mesh-only rescope (2026-12-16); tools/r9term is
            # r9's own terminal.
            packages = [ toolchain pkgs.qemu pkgs.dtc pkgs.gh ]
              ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
                pkgs.grub2
                pkgs.xorriso
                pkgs.expect
                pkgs.xorgserver
                pkgs.xdotool
                pkgs.procps
                pkgs.iproute2
              ];
            shellHook = ''
              ${objcopyHook toolchain}
              # D-13: Miri's own toolchain (RESEARCH C3).  The eager form;
              # a value the user already set wins.
              if [ -z "''${R9_MIRI_TOOLCHAIN:-}" ]; then
                export R9_MIRI_TOOLCHAIN="${toolchainMiri}"
              fi
              # D-13: append the Miri toolchain's bin so `cargo miri` finds
              # `cargo-miri` even when cargo is invoked by absolute path (the
              # step itself prepends it).  Appending never shadows the pinned
              # toolchain's cargo or rustc.
              export PATH="$PATH:$R9_MIRI_TOOLCHAIN/bin"
              ${pkgs.lib.optionalString (r9AuthdomainGen != null) ''
              if [ -z "''${R9_AUTHDOMAIN_GEN:-}" ]; then
                export R9_AUTHDOMAIN_GEN="${r9AuthdomainGen}/bin/authdomain-gen"
              fi
              ''}
              # The banner goes to stderr: `nix develop -c '<cmd>'` must not
              # mingle hook output with the command's stdout (the plan's
              # lazy-path check compares that stdout with `nix eval`).
              echo "r9 devshell: $(rustc --version)" >&2
              echo "$(qemu-system-aarch64 --version | head -1)" >&2
              echo "apps: nix run .#build | nix run .#boot-virt | nix run .#default" >&2
            '';
          };
        });

      apps = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          toolchain = toolchainFor system;
          # LB-3: a gate app is one line — r9-vm runs its configuration.
          mkVmApp = name: config: {
            type = "app";
            program = "${pkgs.writeShellApplication {
              inherit name;
              text = ''
                exec ${self.packages.${system}.r9-vm}/bin/r9-vm ${self.outPath}/gates/nix/${config} "$@"
              '';
            }}/bin/${name}";
          };
          # LB-4 Step 1: the x86_64 smoke is TWO r9-vm boots — the chain
          # leg (terminal service, the chain manifest on a Fossil root)
          # then the cpu leg (cpu service, the cpu manifest, the D-04
          # hostfwd pair on 17010) — and prints the retired driver's
          # composite pass line verbatim when both pass.  The R9_* venue
          # overrides reach both legs, so the CI shapes keep working.
          # `kernel` is set as venue.kernelPackage for the release-profile
          # variant (null: the node profile's own kernel).  iproute2 and
          # procps ride the PATH for the cpu tail's hostfwd observation
          # (the retired app carried the same two for its sweep).
          mkSmokeX64App = name: gateOut: kernel:
            pkgs.writeShellApplication {
              inherit name;
              runtimeInputs = [ pkgs.iproute2 pkgs.procps ];
              text = ''
                export R9_GATE_OUT="''${R9_GATE_OUT:-${gateOut}}"
                R9_VM="${self.packages.${system}.r9-vm}/bin/r9-vm"
                GATES="${self.outPath}/gates/nix"
                LEG=chain
                rc=0
                ARGS=()
                ${if kernel == null then "" else ''ARGS=(--set "venue.kernelPackage=${kernel}")''}
                "$R9_VM" "''${ARGS[@]}" "$GATES/smoke-x64-chain.nix" "$@" || rc=1
                if [ "$rc" -eq 0 ]; then
                  LEG=cpu
                  "$R9_VM" "''${ARGS[@]}" "$GATES/smoke-x64-cpu.nix" "$@" || rc=1
                fi
                if [ "$rc" -ne 0 ]; then
                  echo "smoke-r9-x64: FAILED at stage: ''$LEG-leg (the r9-vm leg exited nonzero; captures under ''$R9_GATE_OUT)" >&2
                  exit 1
                fi
                echo "smoke-r9-x64: ALL STAGES PASS — chain leg: boot, echo (typed + answered), empty-line safety, ls (bare and -l), clitest's nine bind and seven mount checks, /ps/cat sweep, cat missing-file message and status, #c/sysname unset, written and read back, DEL safety, rc's -c and rcmain legs, restart, pid-warning-absent, sysname-boot-line-absent, nic-bind; cpu-chain leg: §15 boot with the bootconf append, the cpu hostfwd observed host-side (17010), the cpurc ladder in order (ETHER-OK, FACTOTUM-OK, CPUSRV-LISTEN, DONE), the post-cpurc prompt, zero FAIL, zero panic, zero desktop font-line markers" >&2
              '';
            };
          # The moved aarch64 gate apps' runtime inputs (01-21): qemu,
          # dtc (fdtput), expect and git as Harvey's had, plus the Rust
          # toolchain for `cargo xtask image` and the text tools the
          # tier-1 marker computation uses.  No lima.
          bootR9RuntimeInputs = [
            toolchain
            pkgs.bash
            pkgs.coreutils
            pkgs.gawk
            pkgs.gnugrep
            pkgs.gnused
            pkgs.findutils
            pkgs.qemu
            pkgs.dtc
            pkgs.git
            pkgs.expect
            # cmp: the storage gate compares each disk with the host's
            # model, byte for byte (plan 13-01) — from the flake's own
            # supply, never the runner's.
            pkgs.diffutils
          ];
          # The moved x86_64 composed gate apps' runtime inputs (01-23):
          # qemu and expect as Harvey's had, procps for the EXIT trap's
          # survivor sweep and iproute2 for the smoke gate's hostfwd
          # observation, plus the Rust toolchain for `cargo xtask image`
          # and the text tools the computed tier/services marker sets
          # use.  No dtc (nothing in the x64 pipeline touches a DTB);
          # git stays as Harvey's had it (inert — the store tree has no
          # .git).
          bootR9X64RuntimeInputs = [
            toolchain
            pkgs.bash
            pkgs.coreutils
            pkgs.gawk
            pkgs.gnugrep
            pkgs.gnused
            pkgs.findutils
            pkgs.qemu
            pkgs.expect
            pkgs.procps
            pkgs.iproute2
            pkgs.git
            # cmp: the storage gates compare each disk with the host's
            # model, byte for byte (plan 13-01) — from the flake's own
            # supply, never the runner's.
            pkgs.diffutils
          ];
          # 01-24 (D-07/D-09/HARN-08): the moved net gates' two host
          # helpers, built from r9's own committed sources.
          # netDoctorPkg is 16-03's READ-ONLY host-state doctor
          # (diagnose + print, never fix; one implementation consumed
          # two ways — its own app and R9_NET_DOCTOR in the soak/stress
          # headers) and takes no r9 attrs, so its app gate below is its
          # own optionalAttrs.  hostEchoX64Pkg is 16-05's committed
          # host-cc echo peer — a stdenv build of nix/gates/host-echo.c
          # (no fetched binaries, T-01-79), run as the soak/stress
          # gate's own child via HOST_ECHO_X64, never a daemon.
          netDoctorPkg = mkScriptApp pkgs "r9-net-doctor" ./nix/gates/net-doctor.sh ""
            [ pkgs.bash pkgs.qemu pkgs.iproute2 pkgs.iptables pkgs.procps
              pkgs.coreutils pkgs.gnugrep pkgs.gnused ];
          hostEchoX64Pkg = pkgs.stdenv.mkDerivation {
            pname = "host-echo";
            version = "16.05";
            dontUnpack = true;
            buildPhase = ''
              cc -O2 -Wall -o host-echo ${./nix/gates/host-echo.c}
            '';
            installPhase = ''
              install -Dm755 host-echo $out/bin/host-echo
            '';
          };
          # writeShellApplication embeds runtimeInputs on PATH, so the app
          # runs bare (no devshell) per D-08's zero-host-setup intent.
          r9-build = pkgs.writeShellApplication {
            name = "r9-build";
            runtimeInputs = [ toolchain pkgs.qemu ];
            text = ''
              ${objcopyExport toolchain}
              exec cargo xtask build --arch aarch64 "$@"
            '';
          };
          # D-11 acceptance harness: boot virt on a serial socket and assert
          # banner -> >=3 ticks -> typed-char echo (SC#3/SC#4), writing the
          # captured log to target/boot-test-virt.log.
          r9-boot-virt = pkgs.writeShellApplication {
            name = "r9-boot-virt";
            runtimeInputs = [ toolchain pkgs.qemu ];
            text = ''
              ${objcopyExport toolchain}
              exec cargo xtask boot-test --arch aarch64 --config virt "$@"
            '';
          };
          # O5.1: a Rio living-window ornaments QEMU gate app wraps the
          # headless two-boot r9-vm venue (enabled four-window lifecycle, then
          # the ornaments-disabled classic control) and runs the fail-closed
          # host verifier over both captures and their QMP screendumps.
          mkOrnamentApp = arch: name: config: series:
            pkgs.writeShellApplication {
              inherit name;
              runtimeInputs = [ pkgs.coreutils pkgs.python3 ];
              text = ''
                if [ -z "''${R9_ACCEL:-}" ]; then
                  case "$(uname -s)-$(uname -m)" in
                    Darwin-arm64) export R9_ACCEL=hvf ;;
                    Linux-x86_64)
                      if [ -w /dev/kvm ]; then export R9_ACCEL=kvm; fi
                      ;;
                  esac
                fi
                if [ -z "''${R9_GATE_OUT:-}" ]; then
                  R9_GATE_OUT="$PWD/target/gates/${series}"
                fi
                export R9_GATE_OUT
                ORN_GATE_ROOT="''${ORN_GATE_ROOT:-$PWD}"
                export ORN_GATE_ROOT
                config_path="${self.outPath}/gates/nix/${config}"
                verify_path="${self.outPath}/gates/ornament/ornament_verify.py"
                if [ ! -e "$config_path" ]; then
                  config_path="$ORN_GATE_ROOT/gates/nix/${config}"
                fi
                if [ ! -e "$verify_path" ]; then
                  verify_path="$ORN_GATE_ROOT/gates/ornament/ornament_verify.py"
                fi
                set +e
                "${self.packages.${system}.r9-vm}/bin/r9-vm" "$config_path" "$@"
                vm_rc=$?
                set -e
                if [ "$vm_rc" -ne 0 ]; then
                  echo "ORN-QEMU-GATE FAIL ${arch}: r9-vm exited $vm_rc (captures under $R9_GATE_OUT)" >&2
                  exit "$vm_rc"
                fi
                python3 -I "$verify_path" \
                  --arch ${arch} \
                  --out-dir "$R9_GATE_OUT" \
                  --boot1 "$R9_GATE_OUT/${series}-boot1.log" \
                  --boot2 "$R9_GATE_OUT/${series}-boot2.log"
              '';
            };
        in
        ({
          build = { type = "app"; program = "${r9-build}/bin/r9-build"; };
          boot-virt = { type = "app"; program = "${r9-boot-virt}/bin/r9-boot-virt"; };
          default = { type = "app"; program = "${r9-build}/bin/r9-build"; };
          r9term = {
            type = "app";
            program = "${self.packages.${system}.r9term}/bin/r9term";
          };
          "r9term-${system}" = {
            type = "app";
            program = "${self.packages.${system}.r9term}/bin/r9term";
          };
          mk-rpi4-sdcard = {
            type = "app";
            program = "${self.packages.${system}.mk-rpi4-sdcard}/bin/${self.packages.${system}.mk-rpi4-sdcard.name}";
          };
          r9-install-smollm3 = {
            type = "app";
            program = "${self.packages.${system}.r9-install-smollm3}/bin/r9-install-smollm3";
          };
          # Named host gate for mesh telemetry/RBAC/probe/route-scoring/
          # scoped-inference host tests and native meshviz/discover/r9-infer
          # builds; symmetric across the flake's systems.
          mesh-telemetry-host = {
            type = "app";
            program = "${mkScriptApp pkgs "mesh-telemetry-host" ./nix/gates/mesh-telemetry-host.sh ''
              export R9_ROOT="''${R9_ROOT:-$PWD}"
              export R9_GATE_OUT="''${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-telemetry-host}"
            '' [
              toolchain
              pkgs.bash
              pkgs.coreutils
              pkgs.git
              pkgs.stdenv.cc
            ]}/bin/mesh-telemetry-host";
          };
        }
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
          mk-rpi4-sdcard-darwin = {
            type = "app";
            program = "${self.packages.${system}.mk-rpi4-sdcard-darwin}/bin/mk-rpi4-sdcard-darwin";
          };
        }
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          mk-rpi4-sdcard-linux = {
            type = "app";
            program = "${self.packages.${system}.mk-rpi4-sdcard-linux}/bin/mk-rpi4-sdcard-linux";
          };
        }
        # 01-21 (D-07/D-09/HARN-08): the moved aarch64 boot, smoke and
        # tier-1 gate apps, on all three systems.  Each header exports
        # r9's own supply: the kernel-virt package, the read-only arm64
        # tree, the host mkpaqfs, and the Rust toolchain on PATH (in the
        # runtimeInputs).  No hasAttr gating — these are r9's own
        # attributes; no lima.
        // {
          # LB-4 Step 2: the aarch64 boot gate on the launch base.
          boot-r9 = mkVmApp "boot-r9" "boot-r9-a64.nix";
          # LB-4 Step 2: the aarch64 composed smoke on the launch base.
          boot-r9-smoke = mkVmApp "boot-r9-smoke" "smoke-a64.nix";
          # LB-4 Step 2: the release-profile composed smoke on the launch base.
          boot-r9-smoke-release = mkVmApp "boot-r9-smoke-release" "smoke-release-a64.nix";
          # LB-4 Step 2: the aarch64 tier-1 sweep gate on the launch base.
          boot-r9-tier1 = mkVmApp "boot-r9-tier1" "tier1-a64.nix";
          # 01-30 (D-07/D-09/HARN-08): the last two moved aarch64 gate
          # apps, in the 01-21 shape.  boot-r9-net-smoke runs the
          # composed net smoke on the virtshell kernel; boot-r9-cpu runs
          # the cpu fixture gate on the devcap-carrying virtcpu kernel
          # (the same store-path contract: kernel-virt.elf + both DTBs).
          # No hasAttr gating — both packages are r9's own attributes;
          # no lima.
          # LB-4 Step 2: the aarch64 composed net smoke on the launch base.
          boot-r9-net-smoke = mkVmApp "boot-r9-net-smoke" "net-smoke-a64.nix";
          boot-r9-cpu = mkVmApp "boot-r9-cpu" "cpu-a64.nix";
          # 05-21 (SMP-08/SMP-09/MEM-15/D-24/D-27): the packaged aarch64
          # two-CPU stress and small-memory pressure gates (drivers and
          # wrappers authored by Plan 05-27).  Same supply contract as the
          # smoke/tier1 apps (kernel-virt, the read-only arm64 tree, the
          # host mkpaqfs); the wrappers patch `aeadloop=1` (stress) and
          # `palloc_max_frames` + a shrunken /memory (pressure) onto the
          # throwaway DTB and both spawn QEMU with `-smp 2`.
          # LB-4 Step 2: the aarch64 two-CPU stress gate on the launch base.
          boot-r9-smp-stress = mkVmApp "boot-r9-smp-stress" "smp-stress-a64.nix";
          boot-r9-mem-pressure = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mem-pressure" ./nix/gates/mem-pressure-r9.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mem-pressure";
          };
          # Phase 17 (plan 17-02, MEM-20..23): aarch64 4 KiB zram swap gate.
          boot-r9-swap = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-swap" ./nix/gates/swap-r9.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-swap";
          };
          # Phase 17 (MEM-25): the aarch64 authenticated Tier-2 swap gate
          # — one 128 MiB raw virtio-blk disk attached through #c/swap,
          # then `swapstress tier2` over the ChaCha20 + Keyed BLAKE3 tier.
          boot-r9-swap-tier2 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-swap-tier2" ./nix/gates/swap-tier2.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-swap-tier2";
          };
          # LB-4 Step 4 (STOR-14): the aarch64 virtio-blk persistence gate on the
          # launch base — Fossil root at slot 3 (#S/sdF0), transitional data disk
          # at slot 4 (#S/sdF1) and modern-only data disk at slot 5 (#S/sdF2).
          boot-r9-sd = mkVmApp "boot-r9-sd" "sd-a64.nix";
          # STOR-13 / STOR-10: live two-boot Fossil root gate — the minimal
          # boot-fossil initrd over a packed Fossil image plus its R9VIDX01
          # disk index (dual-disk arenas + isect), QEMU killed outright
          # between boots, under HVF or TCG as the host allows.
          boot-r9-fossil-root = mkVmApp "boot-r9-fossil-root" "fossil-root-a64.nix";
          # LB-1 (D-12, D-13, D-15): the launch base's own gate — the same
          # Fossil root booted through /rc/bin/r9-bootstrap, activated by
          # r9-rebuild boot-activate and switched, tested, confirmed and
          # rolled back through the resident supervisor, in three boots.
          boot-r9-r9pkgs-switch = mkVmApp "boot-r9-r9pkgs-switch" "r9pkgs-switch-a64.nix";
          # LB-4 Step 7: two-stage installer medium gate — boot 1 boots the
          # paqfs install medium (boot.initrd.profile = "install"), formats a
          # blank Fossil disk and runs `inst` -> `r9-rebuild install --yes`;
          # boot 2 reboots onto the newly installed Fossil root via boot-fossil.
          boot-r9-installer = mkVmApp "boot-r9-installer" "installer-a64.nix";
          # LB-2: the launch base's first-boot path — scenario 1B install,
          # sealed r9nvram unsealing, live webfs-role switch and rollback.
          boot-r9-bootstrap = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-bootstrap" ./nix/gates/boot-r9-bootstrap.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-bootstrap";
          };
          # Plan 09-14 (STD-01/STD-04/STD-07): the aarch64 std gate — a
          # program written with ordinary std runs on r9, and the std's
          # examples each come to their own PASS line.  The bootfs image
          # carries them; assembling it builds the rust members, so the
          # app needs the toolchain rust-src rides in.
          # LB-4 Step 2: the aarch64 std gate on the launch base.
          boot-r9-std-a64 = mkVmApp "boot-r9-std-a64" "std-a64.nix";
          # Plan 09-14 (STD-01/STD-04/STD-07): the aarch64 suite gate — the
          # std's own test suite and upstream's own tests of the std, each
          # held to what is pinned for it, on the suite image (bootfs's
          # entries and upstream's tests under /t).  Assembling the image
          # builds the rust members (cargo xtask image), so the app needs
          # the toolchain rust-src rides in.
          boot-r9-std-suite-a64 = mkVmApp "boot-r9-std-suite-a64" "std-suite-a64.nix";
          # Plan 06-08 (DIST-15): the unprivileged two-guest mesh gate.
          boot-r9-mesh-two-vm-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-two-vm-a64" ./nix/gates/mesh-two-vm-a64.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-two-vm-a64";
          };
          # Plan 06-08 (DIST-15 Part B): the certified factotum/Noise gate
          # over QEMU's stream netdev — a point-to-point Unix-socket L2
          # link with no daemon, no root and no host bridge.  This is the
          # CI venue (and the local fallback when socket_vmnet is absent).
          boot-r9-mesh-two-vm-stream-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-two-vm-stream-a64" ./nix/gates/mesh-two-vm-l2-a64.sh ''
              export R9_MESH_VENUE=stream
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-two-vm-stream-a64";
          };
          # Revoked-client CRL refusal over the same canonical paqfs driver as
          # the positive stream gate.
          boot-r9-mesh-two-vm-stream-crl-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-two-vm-stream-crl-a64" ./nix/gates/mesh-two-vm-l2-a64.sh ''
              export R9_MESH_VENUE=stream
              export R9_MESH_EXPECT=refused
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-two-vm-stream-crl-a64";
          };
          # The live in-band re-key leg: B's send threshold is lowered to 8,
          # the mount/exec crosses it, and the gate asserts both ends' new
          # generation while the session keeps serving.
          boot-r9-mesh-two-vm-stream-rekey-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-two-vm-stream-rekey-a64" ./nix/gates/mesh-two-vm-l2-a64.sh ''
              export R9_MESH_VENUE=stream
              export R9_MESH_REKEY_AFTER=8
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-two-vm-stream-rekey-a64";
          };
          # Plan 06-23 (DIST-21): certified BulkPage multipath L2 live gate.
          boot-r9-mesh-multipath-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-multipath-a64" ./nix/gates/mesh-multipath-a64.sh ''
              export R9_MESH_VENUE=stream
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-multipath-a64";
          };
          # Plan 06-19 (DIST-17/DIST-20): four-VM domstate service/client gate.
          boot-r9-domstate-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-domstate-a64" ./nix/gates/domstate-a64.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
            '' (bootR9RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-domstate-a64";
          };
          # Plan 06-25 (DIST-20): three-replica certified LIVE_SWAP venue.
          boot-r9-certified-live-swap-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-certified-live-swap-a64" ./nix/gates/certified-live-swap-a64.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
            '' (bootR9RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-certified-live-swap-a64";
          };
          # Plan 06-20 (DIST-17/DIST-19): six-guest two-serving-node quota gate.
          boot-r9-domstate-quota-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-domstate-quota-a64" ./nix/gates/domstate-quota-a64.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
            '' (bootR9RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-domstate-quota-a64";
          };
          # Plan 06-24 (DIST-17..DIST-21): integrated multi-node venue driver.
          boot-r9-domstate-multinode-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-domstate-multinode-a64" ./nix/gates/domstate-multinode-a64.sh ''
              export R9_ROOT="$PWD"
            '' (bootR9RuntimeInputs ++ [ pkgs.vde2 pkgs.python3 ])}/bin/boot-r9-domstate-multinode-a64";
          };
          # Plan 06-17 (DIST-17/DIST-18): forced QEMU power-cut durability gate.
          boot-r9-durability-powerfail-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-durability-powerfail-a64" ./nix/gates/durability-powerfail-a64.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-durability-powerfail-a64";
          };
          # The concurrent-exporter check: B and C mount A at the same
          # time over the same vde_switch, so the announcer stays open and
          # each accepted connection gets its own worker.
          boot-r9-mesh-three-vm-vde-star-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-three-vm-vde-star-a64" ./nix/gates/mesh-two-vm-l2-a64.sh ''
              export R9_MESH_VENUE=vde
              export R9_MESH_GUESTS=3
              export R9_MESH_STAR=1
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' (bootR9RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-mesh-three-vm-vde-star-a64";
          };
          # The 3-host switch check: A exports, B and C each mount and run
          # the remote ELF over an unprivileged vde_switch.  Covers the
          # second L2 venue alongside QEMU stream.
          boot-r9-mesh-three-vm-vde-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-three-vm-vde-a64" ./nix/gates/mesh-two-vm-l2-a64.sh ''
              export R9_MESH_VENUE=vde
              export R9_MESH_GUESTS=3
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' (bootR9RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-mesh-three-vm-vde-a64";
          };
          # Plan 06-13 (DIST-09/10/11): the two-guest discovery, staged
          # lifecycle and roaming gate over the QEMU stream L2 link.
          boot-r9-mesh-discovery-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-discovery-a64" ./nix/gates/mesh-discovery-a64.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-discovery-a64";
          };
          # M6.1: symmetric aarch64 two-guest mesh telemetry/RBAC gate with the
          # production meshviz live probe factory over the sealed wire.
          boot-r9-mesh-telemetry-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-telemetry-a64" ./nix/gates/mesh-telemetry-a64.sh ''
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-telemetry-a64";
          };
          # Positive certified export of a real Fossil DEV_MNT root.
          boot-r9-mesh-fossil-export-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-fossil-export-a64" ./nix/gates/mesh-fossil-export-a64.sh ''
              export R9_VM="${self.packages.${system}.r9-vm}/bin/r9-vm"
            '' bootR9RuntimeInputs}/bin/boot-r9-mesh-fossil-export-a64";
          };
          # S-C: the desktop launcher alias for both architectures — r9-vm over
          # desktop-a64.nix on aarch64 and desktop-x64.nix on x86_64-linux.
          boot-r9-desktop = mkVmApp "boot-r9-desktop" (
            if system == "x86_64-linux" then "desktop-x64.nix" else "desktop-a64.nix"
          );
          boot-r9-desktop-a64 = mkVmApp "boot-r9-desktop-a64" "desktop-a64.nix";
          # O5.1: aarch64 Rio living-window ornaments QEMU gate (four labeled
          # windows, all four by-label themes, move/resize/hide, classic control).
          boot-r9-ornaments-a64 = {
            type = "app";
            program = "${mkOrnamentApp "aarch64" "boot-r9-ornaments-a64" "ornaments-a64.nix" "rio-living-window-ornaments-a64"}/bin/boot-r9-ornaments-a64";
          };
          # LB-3: the launcher, on every host a configuration boots on.
          # nix run .#r9-vm -- <configuration.nix> (packages.<system>.r9-vm).
          r9-vm = {
            type = "app";
            program = "${self.packages.${system}.r9-vm}/bin/r9-vm";
          };
          # T7: the aarch64 GFX-05 gate through the launcher — Venus on
          # qemu-virgl's Cocoa/Metal display, read back and drawn.
          gfx05-a64 = mkVmApp "gfx05-a64" "gfx05-a64.nix";
        }
        // nixpkgs.lib.optionalAttrs (system == "aarch64-darwin") {
          boot-r9-mesh-two-vm-vmnet-a64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-two-vm-vmnet-a64" ./nix/gates/mesh-two-vm-l2-a64.sh ''
              export R9_MESH_VENUE=vmnet
              export R9_KERNEL_PKG="${self.packages.${system}.kernel-virt}"
              export R9_SOCKET_VMNET_CLIENT="${pkgs.socket-vmnet}/bin/socket_vmnet_client"
            '' (bootR9RuntimeInputs ++ [ pkgs.socket-vmnet ])}/bin/boot-r9-mesh-two-vm-vmnet-a64";
          };
        }
        # Mesh-only (2026-12-16): the drawterm gate (p9any/p9sk1 over
        # `cpu -R') is retired.  Its replacement is the cpusrv noise_ik
        # session gate, which exits 77 with GATE-SKIP until cpusrv's
        # `cpu -h' client (Phases 2-3) is in the tree.
        // nixpkgs.lib.optionalAttrs (system == "x86_64-linux") {
          boot-r9-cpu-session-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-cpu-session-x64" ./nix/gates/cpu-session-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-cpu-session-x64";
          };
          # Canonical export/rexec two-guest fixture gate on Fossil roots
          # (x86_64 QEMU stream venue, through the launch base): the cpu
          # manifest's tree no longer fits the kernel's boot-module stash as
          # an ISO module.  Fresh fixture material is staged per run; no
          # legacy CPU-session script is reused.
          boot-r9-canonical-export-rexec-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-canonical-export-rexec-x64" ./nix/gates/canonical-export-rexec-x64.sh ''
              export R9_VM="${self.packages.${system}.r9-vm}/bin/r9-vm"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-canonical-export-rexec-x64";
          };
        }
        # 01-23 (D-07/D-09/HARN-08): the moved x86_64 composed gate apps
        # — smoke (the chain leg + the cpu-chain leg), tier-1, churn and
        # services.  Each header exports r9's own supply: the kernel-x64
        # package, r9's iso-builder and (where Harvey's did) the netdev
        # emitter, the read-only amd64 tree, the host mkpaqfs and
        # authdomain generator (the image bake).  The runtimeInputs add
        # the Rust toolchain for `cargo xtask image` and the host tools
        # the drivers use.  x86_64-linux only: the BIOS ISO machinery
        # (iso-builder) is the q35 channel's venue (X64-05).
        // nixpkgs.lib.optionalAttrs (system == "x86_64-linux") {
          # LB-4 Step 1: the composed smoke moved onto r9-vm — the chain
          # leg (terminal service, the chain manifest on a Fossil root)
          # then the cpu leg (cpu service, the cpu manifest, the D-04
          # hostfwd pair on 17010); the retired script and its driver are
          # gone.  The app name and the composite pass line are unchanged.
          boot-r9-smoke-x64 = {
            type = "app";
            program = "${mkSmokeX64App "boot-r9-smoke-x64" "target/gates/smoke-r9-x64" null}/bin/boot-r9-smoke-x64";
          };
          # Plan 06-08 (DIST-15): the unprivileged two-guest mesh gate.
          boot-r9-mesh-two-vm-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-two-vm-x64" ./nix/gates/mesh-two-vm-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-mesh-two-vm-x64";
          };
          # Plan 06-23 (DIST-21): certified BulkPage multipath L2 live gate.
          boot-r9-mesh-multipath-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-multipath-x64" ./nix/gates/mesh-multipath-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-mesh-multipath-x64";
          };
          # Plan 06-19 (DIST-17/DIST-20): four-VM domstate service/client gate.
          boot-r9-domstate-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-domstate-x64" ./nix/gates/domstate-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
            '' (bootR9X64RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-domstate-x64";
          };
          # Plan 06-25 (DIST-20): three-replica certified LIVE_SWAP venue.
          boot-r9-certified-live-swap-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-certified-live-swap-x64" ./nix/gates/certified-live-swap-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
            '' (bootR9X64RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-certified-live-swap-x64";
          };
          # Plan 06-20 (DIST-17/DIST-19): six-guest two-serving-node quota gate.
          boot-r9-domstate-quota-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-domstate-quota-x64" ./nix/gates/domstate-quota-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
              export R9_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
            '' (bootR9X64RuntimeInputs ++ [ pkgs.vde2 ])}/bin/boot-r9-domstate-quota-x64";
          };
          # Plan 06-24 (DIST-17..DIST-21): integrated multi-node venue driver.
          boot-r9-domstate-multinode-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-domstate-multinode-x64" ./nix/gates/domstate-multinode-x64.sh ''
              export R9_ROOT="$PWD"
            '' (bootR9X64RuntimeInputs ++ [ pkgs.vde2 pkgs.python3 ])}/bin/boot-r9-domstate-multinode-x64";
          };
          # Plan 06-17 (DIST-17/DIST-18): forced QEMU power-cut durability gate.
          boot-r9-durability-powerfail-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-durability-powerfail-x64" ./nix/gates/durability-powerfail-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-durability-powerfail-x64";
          };
          # Plan 06-13 (DIST-09/10/11): the two-guest discovery, staged
          # lifecycle and roaming gate on the q35 ISO, with the meshscale
          # boot token baked into the ISO cmdline.
          boot-r9-mesh-discovery-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-discovery-x64" ./nix/gates/mesh-discovery-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-mesh-discovery-x64";
          };
          # M6.1: symmetric x86_64 two-guest mesh telemetry/RBAC gate with the
          # production meshviz live probe factory over the sealed wire.
          boot-r9-mesh-telemetry-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mesh-telemetry-x64" ./nix/gates/mesh-telemetry-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-mesh-telemetry-x64";
          };
          # Plan 06-07 (DIST-07, D-04): the legacy 9P interop gate — the
          # services image on hostfwd 564, the in-guest RFNOLEGACY probe,
          # and a host plan9port `9p` mount of the guest's exportfs.
          boot-r9-legacy-9p-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-legacy-9p-x64" ./nix/gates/legacy-9p-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' (bootR9X64RuntimeInputs ++ [ pkgs.plan9port ])}/bin/boot-r9-legacy-9p-x64";
          };
          # 2026-11-30: the x64 composed smoke on the RELEASE-profile
          # kernel (kernel-x64-release) — the same two r9-vm legs with
          # venue.kernelPackage naming the release package; its own
          # output dir, as the aarch64 one's.
          boot-r9-smoke-x64-release = {
            type = "app";
            program = "${mkSmokeX64App "boot-r9-smoke-x64-release" "target/gates/smoke-r9-x64-release" self.packages.${system}.kernel-x64-release}/bin/boot-r9-smoke-x64-release";
          };
          boot-r9-tier1-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-tier1-x64" ./nix/gates/tier1-r9-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
              export R9_AUTHDOMAIN_GEN="${self.packages.${system}.r9-authdomain-gen}/bin/authdomain-gen"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-tier1-x64";
          };
          # LB-4 Step 3: the x86_64 churn gate on the launch base.
          boot-r9-churn-x64 = mkVmApp "boot-r9-churn-x64" "churn-r9-x64.nix";
          boot-r9-services-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-services-x64" ./nix/gates/services-r9-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
              export R9_AUTHDOMAIN_GEN="${self.packages.${system}.r9-authdomain-gen}/bin/authdomain-gen"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-services-x64";
          };
          # 05-21 (SMP-08/SMP-09/MEM-15/D-24/D-27): the packaged x86_64
          # two-CPU stress and small-memory pressure gates (Plan 05-27).
          # Same supply contract as boot-r9-smoke-x64 minus the netdev
          # emitter/authdomain generator (these gates do not touch the
          # network or the auth bake); the wrappers compose the chain ISO
          # with `--append="aeadloop=1"` (stress) or `palloc_max_frames`
          # (pressure) and both spawn QEMU with `-smp 2` on `-cdrom`.
          # LB-4 Step 3: the x86_64 two-CPU stress gate on the launch base.
          boot-r9-smp-stress-x64 = mkVmApp "boot-r9-smp-stress-x64" "smp-stress-r9-x64.nix";
          boot-r9-mem-pressure-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-mem-pressure-x64" ./nix/gates/mem-pressure-r9-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-mem-pressure-x64";
          };
          # Phase 17 (plan 17-02, MEM-20..23): x86_64 4 KiB zram swap gate.
          boot-r9-swap-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-swap-x64" ./nix/gates/swap-r9-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-swap-x64";
          };
          # Phase 17 (MEM-25): the x86_64 authenticated Tier-2 swap gate
          # — one 128 MiB raw virtio-blk disk attached through #c/swap,
          # then `swapstress tier2` over the ChaCha20 + Keyed BLAKE3 tier.
          boot-r9-swap-tier2-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-swap-tier2-x64" ./nix/gates/swap-tier2-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-swap-tier2-x64";
          };
          # LB-4 Step 4 (STOR-14): the x86_64 virtio-blk persistence gate on the
          # launch base — Fossil root at slot 3 (#S/sdF0), transitional data disk
          # at slot 4 (#S/sdF1) and modern-only data disk at slot 5 (#S/sdF2).
          boot-r9-sd-x64 = mkVmApp "boot-r9-sd-x64" "sd-x64.nix";
          # STOR-13 / STOR-10: live two-boot x86_64 Fossil root gate (BIOS)
          # over the dual-disk Fossil image + R9VIDX01 index.
          boot-r9-fossil-root-x64 = mkVmApp "boot-r9-fossil-root-x64" "fossil-root-x64.nix";
          # The same gate under OVMF UEFI (the ISO carries the EFI entry).
          boot-r9-fossil-root-uefi-x64 = mkVmApp "boot-r9-fossil-root-uefi-x64" "fossil-root-uefi-x64.nix";
          # LB-1: the launch base's gate on x86_64 — the aarch64
          # boot-r9-r9pkgs-switch's twin, over the boot-fossil ISO.
          boot-r9-r9pkgs-switch-x64 = mkVmApp "boot-r9-r9pkgs-switch-x64" "r9pkgs-switch-x64.nix";
          # The desktop a person sits at (plan 14-02, on the launch base):
          # the desktop-x64 gate's configuration and KVM venue — the full
          # program set, the GL/Venus device in a GTK GL window — with
          # gfx05 in the set and NO test: the tail leaves the seat to the
          # window until it closes.  The image's generation is realized at
          # build, so a launch boots in seconds.  No CI job (D-32).
          # O5.1: x86_64 Rio living-window ornaments QEMU gate (symmetric with
          # boot-r9-ornaments-a64).
          boot-r9-ornaments-x64 = {
            type = "app";
            program = "${mkOrnamentApp "x86_64" "boot-r9-ornaments-x64" "ornaments-x64.nix" "rio-living-window-ornaments-x64"}/bin/boot-r9-ornaments-x64";
          };
          boot-r9-desktop-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-desktop-x64";
              runtimeInputs = [ pkgs.coreutils pkgs.jq ];
              text = ''
                R9_VM="${self.packages.${system}.r9-vm}/bin/r9-vm"
                CONFIG="${self.outPath}/gates/nix/desktop-x64-release.nix"
                disk="''${R9_DESKTOP_DISK:-}"
                if [ -z "$disk" ]; then
                  exec "$R9_VM" "$CONFIG" "$@"
                fi
                # The image this tree builds: the plan without venue.rootImage
                # (--print builds nothing).
                tmp=$(mktemp -d)
                trap 'rm -rf "$tmp"' EXIT
                "$R9_VM" --print --run-dir "$tmp/run" "$CONFIG" >/dev/null
                image=$(jq -r '.rootImage // empty' "$tmp/run/plan.json")
                stamp="$disk.stamp"
                if [ -e "$disk" ] && [ -e "$stamp" ] && [ -n "$image" ]; then
                  was=$(cat "$stamp")
                  if [ "$was" != "$image" ]; then
                    echo "boot-r9-desktop-x64: the image has moved on since $disk was made" >&2
                    echo "boot-r9-desktop-x64:   it was $was; this tree's is $image" >&2
                    echo "boot-r9-desktop-x64: the kept root still boots its own generation — upgrade it with the launch base's switch" >&2
                  fi
                fi
                set +e
                "$R9_VM" --set "venue.rootImage=$disk" --set venue.rootInPlace=true "$CONFIG" "$@"
                rc=$?
                set -e
                if [ "$rc" -eq 0 ] && [ -e "$disk" ] && [ ! -e "$stamp" ] && [ -n "$image" ]; then
                  printf '%s\n' "$image" > "$stamp"
                fi
                exit "$rc"
              '';
            }}/bin/boot-r9-desktop-x64";
          };
          # LB-4 Step 7: x86_64 twin of boot-r9-installer.
          boot-r9-installer-x64 = mkVmApp "boot-r9-installer-x64" "installer-x64.nix";
          # LB-2: the x86_64 twin of boot-r9-bootstrap, over the ISO.
          boot-r9-bootstrap-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-bootstrap-x64" ./nix/gates/boot-r9-bootstrap-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-bootstrap-x64";
          };
          # LB-4 Step 4: high-frames and BAR4-above-4-GiB venue over sd-x64-node.nix
          # (8G guest, palloc_high_first=1, blkbar=0x300000000, all 3 disks above 4 GiB).
          boot-r9-sd-high-frames-x64 = mkVmApp "boot-r9-sd-high-frames-x64" "sd-high-frames-x64.nix";
          # LB-4 Step 4 (STOR-09/11/12): the manual 300 TiB Venti/Fossil scale
          # gate on the launch base — Fossil root at slot 3 (#S/sdF0), 300 TiB
          # sparse Venti store at slot 4 (#S/sdF1), sized against LB-3 Task 6
          # measurements (512M RAM, 600 s boot timeout).  MANUAL ONLY (D-35):
          # no CI job runs it; R9_VENTI_IMG names a pre-made 300 TiB raw image,
          # and R9_VENTI_CHECK_CAPTURE runs the capture pins over a file.
          boot-r9-venti-scale-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-venti-scale-x64";
              runtimeInputs = [ pkgs.coreutils pkgs.gnugrep pkgs.jq ];
              text = ''
                err() { echo "error: $*" >&2; exit 1; }
                check_capture() {
                  local log=$1
                  [ -f "$log" ] || err "capture $log missing"
                  if grep -q 'ventitest: FAIL' "$log"; then
                    err "$log carries a ventitest: FAIL line"
                  fi
                  local passes
                  passes=$(grep -cE 'ventitest: PASS (mount|scale|names|dirs)' "$log" || true)
                  [ "$passes" -eq 4 ] || err "$log has $passes of the four ventitest: PASS lines"
                  local leg
                  for leg in mount scale names dirs; do
                    grep -q "ventitest: PASS $leg" "$log" || err "$log is missing ventitest: PASS $leg"
                    grep -qE "ventitest: elapsed $leg [0-9]+" "$log" || err "$log is missing the elapsed $leg line"
                  done
                  grep -Fq 'ventitest: device #S/sdF1/data: 329853488332800 bytes' "$log" ||
                    err "$log does not show the guest's 300 TiB device (#S/sdF1/data)"
                  grep -qE 'ventitest: venti: index [0-9]+: heads [0-9]+ \(' "$log" ||
                    err "$log is missing the mount report's venti: index line"
                  grep -Fq 'ventitest: gc: presence 2097152 per arena' "$log" ||
                    err "$log is missing the mount report's gc: presence line"
                  grep -Fq 'ventitest: read 16842768 chunks back (524288 written bytes and 1103807119360 zero bytes compared) ok' "$log" ||
                    err "$log does not carry the full 1 TiB read-back (16,842,768 chunks, 524,288 written and 1,103,807,119,360 zero bytes)"
                  grep -Fq 'GATE-PASS venti-scale' "$log" ||
                    err "$log is missing GATE-PASS venti-scale"
                  echo "== capture ok: four legs, the 300 TiB device (#S/sdF1/data), the mount report and the full 1 TiB read-back"
                }
                if [ -n "''${R9_VENTI_CHECK_CAPTURE:-}" ]; then
                  check_capture "$R9_VENTI_CHECK_CAPTURE"
                  echo "GATE-PASS venti-scale (capture check)"
                  exit 0
                fi
                ARGS=()
                if [ -n "''${R9_VENTI_IMG:-}" ]; then
                  [ -f "$R9_VENTI_IMG" ] || err "R9_VENTI_IMG=$R9_VENTI_IMG is not a file"
                  IMG_SIZE=$(stat -c %s "$R9_VENTI_IMG")
                  [ "$IMG_SIZE" = "329853488332800" ] ||
                    err "$R9_VENTI_IMG is $IMG_SIZE bytes; the gate needs exactly 329,853,488,332,800 (300 TiB)"
                  DISK_JSON=$(jq -cn --arg img "$R9_VENTI_IMG" '[{"image":$img,"device":"virtio-blk-pci","inPlace":true}]')
                  ARGS+=(--set "venue.disks=$DISK_JSON")
                fi
                exec ${self.packages.${system}.r9-vm}/bin/r9-vm "''${ARGS[@]}" ${self.outPath}/gates/nix/venti-scale-x64.nix "$@"
              '';
            }}/bin/boot-r9-venti-scale-x64";
          };
          # Phase 9 (STD-01, STD-K05): the std gate — a program written with
          # ordinary std runs on r9.  The chain image carries it as an
          # r9-built member (the owner's D-07 of 2026-11-29); assembling
          # the image builds it (cargo xtask std: the overlay, build-std,
          # the ELF64 it links), so the app needs the toolchain rust-src
          # rides in.
          # LB-4 Step 3: the x86_64 std gate on the launch base (host symbolize xtask built for the tail).
          boot-r9-std-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-std-x64";
              runtimeInputs = bootR9X64RuntimeInputs ++ [ pkgs.stdenv.cc ];
              text = ''
                export R9_ROOT="''${R9_ROOT:-$PWD}"
                export R9_GATE_OUT="''${R9_GATE_OUT:-$R9_ROOT/target/gates/std-r9-x64}"
                if [ -z "''${R9_XTASK:-}" ] || [ ! -x "''${R9_XTASK:-}" ]; then
                  ( cd "$R9_ROOT" && cargo build --locked --package xtask --bin xtask )
                  export R9_XTASK="$R9_ROOT/target/debug/xtask"
                fi
                exec ${self.packages.${system}.r9-vm}/bin/r9-vm ${self.outPath}/gates/nix/std-r9-x64.nix "$@"
              '';
            }}/bin/boot-r9-std-x64";
          };
          # Plan 09-13 (STD-07): the suite gate — the std's own test suite
          # and upstream's own tests of the std, each held to what is
          # pinned for it.  The suite image carries both; assembling it
          # builds them (cargo xtask image: build-std over the overlay), so
          # the app needs what the std gate's does.
          boot-r9-std-suite-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-std-suite-x64" ./nix/gates/std-suite-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-std-suite-x64";
          };
          # SCALE-01: the large-memory gate — the kernel manages and uses a
          # machine's RAM at R9_MEM_SIZES (8G by default; the scale audit's
          # series is the KVM host's: 8G 32G 100G 128G).  The wrapper reads
          # the host's memory and disk and backs each guest with memory or
          # a sparse file, or refuses before any boot; CI runs the boot leg
          # (R9_LARGEMEM_LOAD=0).  Not in the full tier: the sizes above 8G
          # and the 1 GiB load need a host that can back them.
          # LB-4 Step 3: the x86_64 large-memory gate on the launch base (per-size boots over the one config).
          boot-r9-large-memory-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-large-memory-x64";
              runtimeInputs = [ pkgs.bash pkgs.coreutils pkgs.gawk pkgs.gnugrep pkgs.gnused pkgs.findutils pkgs.jq ];
              text = ''
                export R9_ROOT="''${R9_ROOT:-$PWD}"
                export R9_GATE_OUT="''${R9_GATE_OUT:-$R9_ROOT/target/gates/large-memory-r9-x64}"
                R9_MEM_SIZES="''${R9_MEM_SIZES:-8G}"
                R9_HEAP_CURSOR_SPREAD="''${R9_HEAP_CURSOR_SPREAD:-$((8 * 1024 * 1024))}"
                R9_LARGEMEM_LOAD="''${R9_LARGEMEM_LOAD:-1}"
                R9_LARGEMEM_BACKING="''${R9_LARGEMEM_BACKING:-auto}"
                export R9_MEM_SIZES R9_HEAP_CURSOR_SPREAD R9_LARGEMEM_LOAD R9_LARGEMEM_BACKING
                unset R9_MEM_PATH
                R9_VM="${self.packages.${system}.r9-vm}/bin/r9-vm"
                GATES="${self.outPath}/gates/nix"
                err() { echo "error: $*" >&2; exit 1; }
                case "$R9_LARGEMEM_LOAD" in
                	0|1) ;;
                	*) err "R9_LARGEMEM_LOAD=$R9_LARGEMEM_LOAD: want 0 (the boot leg) or 1 (with the 1 GiB load)" ;;
                esac
                case "$R9_LARGEMEM_BACKING" in
                	auto|mem|file) ;;
                	*) err "R9_LARGEMEM_BACKING=$R9_LARGEMEM_BACKING: want auto|mem|file" ;;
                esac
                HOST_HEADROOM=$((2 * 1024 * 1024 * 1024))
                BOOT_SET=$((1 * 1024 * 1024 * 1024))
                LOAD_SET=$((4 * 1024 * 1024 * 1024))
                if [ "$R9_LARGEMEM_LOAD" = 1 ]; then leg_set=$LOAD_SET; else leg_set=$BOOT_SET; fi
                size_bytes() {
                	local s=$1 n unit
                	case "$s" in
                		*[KkMmGgTt]) n=''${s%?}; unit=$(printf '%s' "''${s: -1}" | tr '[:lower:]' '[:upper:]') ;;
                		*) n=$s; unit="" ;;
                	esac
                	case "$n" in ""|*[!0-9]*) return 1 ;; esac
                	case "$unit" in
                		"") printf '%s' "$n" ;;
                		K) printf '%s' "$((n * 1024))" ;;
                		M) printf '%s' "$((n * 1024 * 1024))" ;;
                		G) printf '%s' "$((n * 1024 * 1024 * 1024))" ;;
                		T) printf '%s' "$((n * 1024 * 1024 * 1024 * 1024))" ;;
                		*) return 1 ;;
                	esac
                }
                gib() { awk -v b="$1" 'BEGIN { printf "%.1f GiB", b / 1073741824 }'; }
                host_avail() {
                	if [ -n "''${R9_LARGEMEM_HOST_MEM:-}" ]; then
                		size_bytes "$R9_LARGEMEM_HOST_MEM" || err "R9_LARGEMEM_HOST_MEM=$R9_LARGEMEM_HOST_MEM is not a size (a number with K, M, G or T)"
                	else
                		awk '/^MemAvailable:/ { print $2 * 1024; exit }' /proc/meminfo
                	fi
                }
                disk_free() { df -Pk "$R9_GATE_OUT" | awk 'NR == 2 { print $4 * 1024 }'; }
                for s in $R9_MEM_SIZES; do
                	size_bytes "$s" > /dev/null || err "R9_MEM_SIZES: $s is not a size (a number with K, M, G or T)"
                done
                mkdir -p "$R9_GATE_OUT"
                TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
                cleanup() {
                	status=$?
                	rm -rf "$TMPD"
                	exit "$status"
                }
                trap cleanup EXIT
                cursor_min=""
                cursor_max=""
                for size in $R9_MEM_SIZES; do
                	avail=$(host_avail)
                	disk=$(disk_free)
                	backing="$R9_LARGEMEM_BACKING"
                	bytes=$(size_bytes "$size")
                	if [ "$backing" = auto ]; then
                		if [ "$bytes" -le $((avail - HOST_HEADROOM)) ]; then
                			backing="mem"
                		elif [ "$leg_set" -le $((avail - HOST_HEADROOM)) ] && [ "$leg_set" -le $((disk - HOST_HEADROOM)) ]; then
                			backing="file"
                		else
                			err "large-memory will not run at $size on this host, and refuses before any boot: $(gib "$avail") of memory available, of which the host keeps $(gib "$HOST_HEADROOM"); $(gib "$disk") of disk free under $R9_GATE_OUT.  The guest would be $(gib "$bytes") and the leg touches about $(gib "$leg_set") (R9_LARGEMEM_LOAD=$R9_LARGEMEM_LOAD).  Run the boot leg (R9_LARGEMEM_LOAD=0) or a smaller size, or — on a host that knows better — force one (R9_LARGEMEM_BACKING=file)"
                		fi
                	fi
                	qargs=()
                	backing_file=""
                	if [ "$backing" = file ]; then
                		backing_file="$TMPD/guest-$size.img"
                		truncate -s "$size" "$backing_file"
                		qargs_json=$(jq -nc --arg size "$size" --arg path "$backing_file" '["-object", ("memory-backend-file,id=mem,size=" + $size + ",mem-path=" + $path + ",share=on"), "-machine", "memory-backend=mem"]')
                		qargs=(--set "venue.qemuArgs=$qargs_json")
                		backing_words="a sparse file"
                	else
                		unset R9_MEM_PATH
                		backing_words="memory"
                	fi
                	result="$TMPD/result-$size"
                	log="$R9_GATE_OUT/large-memory-r9-x64-$size-boot1.log"
                	rm -f "$result" "$log"
                	echo "== step 3/3: $size guest, backed by $backing_words — $(gib "$avail") of memory available, $(gib "$disk") of disk free"
                	echo "== capture: $log"
                	export R9_MEM="$size"
                	export R9_LARGEMEM_RESULT="$result"
                	if ! "$R9_VM" "''${qargs[@]}" --set "venue.memory=$size" --set "venue.series=large-memory-r9-x64-$size" "$GATES/large-memory-r9-x64.nix"; then
                		err "large-memory FAILED at $size (the r9-vm leg exited nonzero; capture: $log)"
                	fi
                	if [ ! -s "$result" ]; then
                		err "large-memory FAILED at $size — the driver's result file is incomplete (capture: $log)"
                	fi
                	mem=""; frames=""; low_water=""; heap_cursor=""; heap_total=""
                	while read -r kv; do
                		case "$kv" in
                			mem=*) mem="''${kv#mem=}" ;;
                			frames=*) frames="''${kv#frames=}" ;;
                			low_water=*) low_water="''${kv#low_water=}" ;;
                			heap_cursor=*) heap_cursor="''${kv#heap_cursor=}" ;;
                			heap_total=*) heap_total="''${kv#heap_total=}" ;;
                		esac
                	done < "$result"
                	if [ -z "$frames" ] || [ -z "$heap_cursor" ]; then
                		err "large-memory FAILED at $size — the driver's result file is incomplete (capture: $log)"
                	fi
                	echo "== $size: mem=$mem frames=$frames low_water=$low_water heap_cursor=$heap_cursor heap_total=$heap_total"
                	if [ -z "$cursor_min" ] || [ "$heap_cursor" -lt "$cursor_min" ]; then cursor_min=$heap_cursor; fi
                	if [ -z "$cursor_max" ] || [ "$heap_cursor" -gt "$cursor_max" ]; then cursor_max=$heap_cursor; fi
                	if [ -n "$backing_file" ]; then rm -f "$backing_file"; fi
                done
                if [ $((cursor_max - cursor_min)) -gt "$R9_HEAP_CURSOR_SPREAD" ]; then
                	err "large-memory FAILED — the kernel heap's cursor follows the machine's RAM: $cursor_min bytes at the smallest size, $cursor_max at the largest (R9_HEAP_CURSOR_SPREAD=$R9_HEAP_CURSOR_SPREAD)"
                fi
                echo "== kernel heap cursor: $cursor_min..$cursor_max bytes across $R9_MEM_SIZES (spread at most $R9_HEAP_CURSOR_SPREAD)"
                echo "== large-memory PASS — $R9_MEM_SIZES: captures retained under $R9_GATE_OUT"
              '';
            }}/bin/boot-r9-large-memory-x64";
          };
        }
        # 01-24 (D-07/D-09/HARN-08): the net-doctor preflight app —
        # read-only host-state checks (qemu on PATH, ip/ss link+addr+port
        # state, sysctl, the netfilter read, the setuid helper, the ACL
        # file).  It consumes NO r9 attrs, so its own isLinux gate keeps
        # evaluation lazy everywhere the checks are meaningless (the
        # vmnet leg is HNET-04 documented-manual) — the 16-03 shape.
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          net-doctor = {
            type = "app";
            program = "${netDoctorPkg}/bin/r9-net-doctor";
          };
        }
        # 01-24 (D-07/D-09/HARN-08): the moved x86_64 NET gate apps.
        # Each header exports r9's own supply: the kernel-x64 package,
        # r9's iso-builder and netdev emitter; the soak and stress headers
        # add R9_NET_DOCTOR (the preflight's ONE implementation) and
        # HOST_ECHO_X64 (hostEchoX64Pkg's echo peer).  The runtimeInputs
        # are bootR9X64RuntimeInputs (the Rust toolchain
        # for `cargo xtask image`, qemu, expect, procps, iproute2 and
        # the text tools).  x86_64-linux only: the BIOS ISO machinery
        # (iso-builder) is the q35 channel's venue (X64-05) and the tap
        # venue is Linux's.
        // nixpkgs.lib.optionalAttrs (system == "x86_64-linux") {
          # LB-4 Step 3: boot-r9-net-smoke-x64 on the launch base (one net-smoke config, venue overrides).
          boot-r9-net-smoke-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-net-smoke-x64";
              runtimeInputs = [ pkgs.iproute2 pkgs.procps pkgs.jq ];
              text = ''
                export R9_GATE_OUT="''${R9_GATE_OUT:-''${R9_ROOT:-$PWD}}/target/gates/smoke-r9-net-x64"
                SLIRP_ARGS="-netdev user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567 -device virtio-net-pci-non-transitional,netdev=n0"
                USER_QEMU_ARGV="''${R9_QEMU_ARGV:-}"
                unset R9_QEMU_ARGV
                if [ -n "$USER_QEMU_ARGV" ]; then
                  QEMU_ARGS=$(jq -nc --arg s "$USER_QEMU_ARGV $SLIRP_ARGS" '$s | split(" ") | map(select(length > 0))')
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm --set "venue.qemuArgs=$QEMU_ARGS" ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                else
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                fi
              '';
            }}/bin/boot-r9-net-smoke-x64";
          };
          # SCALE-AUDIT M8, the first leg: device memory above the 4 GiB
          # alias.  The net gate with the nicbar= token placing the NIC's
          # BAR at 6 GiB; the kernel maps it there and the driver requires
          # the line that says so.  (A second leg needs no app: at 8G and
          # above SeaBIOS itself places the BAR high — 448 GiB on the KVM
          # host — and the high-frames app below runs on that.)
          # LB-4 Step 3: boot-r9-net-smoke-high-bar-x64 on the launch base (one net-smoke config, venue overrides).
          boot-r9-net-smoke-high-bar-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-net-smoke-high-bar-x64";
              runtimeInputs = [ pkgs.iproute2 pkgs.procps pkgs.jq ];
              text = ''
                export R9_GATE_OUT="''${R9_GATE_OUT:-''${R9_ROOT:-$PWD}}/target/gates/net-smoke-high-bar-x64"
                export R9_ISO_APPEND="nicbar=0x180000000"
                export R9_REQUIRE="pci: bar4 0x180000000+0x4000 above the 4 GiB alias: mapped"
                SLIRP_ARGS="-netdev user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567 -device virtio-net-pci-non-transitional,netdev=n0"
                USER_QEMU_ARGV="''${R9_QEMU_ARGV:-}"
                unset R9_QEMU_ARGV
                if [ -n "$USER_QEMU_ARGV" ]; then
                  QEMU_ARGS=$(jq -nc --arg s "$USER_QEMU_ARGV $SLIRP_ARGS" '$s | split(" ") | map(select(length > 0))')
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm --set "venue.qemuArgs=$QEMU_ARGS" ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                else
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                fi
              '';
            }}/bin/boot-r9-net-smoke-high-bar-x64";
          };
          # SCALE-AUDIT M12: DMA reaches every frame the allocator manages.
          # The net gate on an 8G guest with palloc_high_first=1 — every
          # frame the kernel hands out lies above 4 GiB, the NIC's rings
          # and buffers among them — and the driver requires the line that
          # says the first such frame was handed out.
          # LB-4 Step 3: boot-r9-net-smoke-high-frames-x64 on the launch base (one net-smoke config, venue overrides).
          boot-r9-net-smoke-high-frames-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-net-smoke-high-frames-x64";
              runtimeInputs = [ pkgs.iproute2 pkgs.procps pkgs.jq ];
              text = ''
                export R9_GATE_OUT="''${R9_GATE_OUT:-''${R9_ROOT:-$PWD}}/target/gates/net-smoke-high-frames-x64"
                export R9_MEM="8G"
                export R9_ISO_APPEND="palloc_high_first=1"
                export R9_REQUIRE="palloc: first frame above 4 GiB handed out"
                SLIRP_ARGS="-netdev user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567 -device virtio-net-pci-non-transitional,netdev=n0"
                USER_QEMU_ARGV="''${R9_QEMU_ARGV:-}"
                unset R9_QEMU_ARGV
                if [ -n "$USER_QEMU_ARGV" ]; then
                  QEMU_ARGS=$(jq -nc --arg s "$USER_QEMU_ARGV $SLIRP_ARGS" '$s | split(" ") | map(select(length > 0))')
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm --set "venue.qemuArgs=$QEMU_ARGS" ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                else
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                fi
              '';
            }}/bin/boot-r9-net-smoke-high-frames-x64";
          };
          # SCALE-AUDIT M12, the IOMMU check: the net gate with qemu's
          # emulated Intel IOMMU between the devices and the memory.  The
          # kernel reads the DMAR table and each unit's status, says
          # whether it is translating, and its physical DMA addresses
          # reach their frames through the untranslated unit.
          # LB-4 Step 3: boot-r9-net-smoke-iommu-x64 on the launch base (one net-smoke config, venue overrides).
          boot-r9-net-smoke-iommu-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-net-smoke-iommu-x64";
              runtimeInputs = [ pkgs.iproute2 pkgs.procps pkgs.jq ];
              text = ''
                export R9_GATE_OUT="''${R9_GATE_OUT:-''${R9_ROOT:-$PWD}}/target/gates/net-smoke-iommu-x64"
                export R9_REQUIRE="q35: iommu: DMAR"
                SLIRP_ARGS="-netdev user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567 -device virtio-net-pci-non-transitional,netdev=n0"
                QEMU_ARGS=$(jq -nc --arg s "-machine kernel-irqchip=split -device intel-iommu $SLIRP_ARGS" '$s | split(" ") | map(select(length > 0))')
                unset R9_QEMU_ARGV
                exec ${self.packages.${system}.r9-vm}/bin/r9-vm --set "venue.qemuArgs=$QEMU_ARGS" ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
              '';
            }}/bin/boot-r9-net-smoke-iommu-x64";
          };
          # SCALE-AUDIT M13: UEFI.  The net gate with an ISO that boots by
          # EFI too, on OVMF: the kernel reads the EFI system table the
          # loader hands over and the driver requires the line that says
          # so.  (The BIOS ISO of every other gate is byte-identical to
          # before: --efi adds the entry, it changes nothing else.)
          # LB-4 Step 3: boot-r9-net-smoke-uefi-x64 on the launch base (one net-smoke config, venue overrides).
          boot-r9-net-smoke-uefi-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-net-smoke-uefi-x64";
              runtimeInputs = [ pkgs.iproute2 pkgs.procps pkgs.jq ];
              text = ''
                export R9_GATE_OUT="''${R9_GATE_OUT:-''${R9_ROOT:-$PWD}}/target/gates/net-smoke-uefi-x64"
                export R9_REQUIRE="q35: boot: efi system table"
                export R9_UEFI="1"
                unset R9_QEMU_ARGV
                exec ${self.packages.${system}.r9-vm}/bin/r9-vm ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
              '';
            }}/bin/boot-r9-net-smoke-uefi-x64";
          };
          # SCALE-AUDIT M6: the kernel heap grows from the frame allocator.
          # The net gate with the heapselftest=1 boot token: more blocks
          # live at once than the 32 MiB arena holds, every one freed at
          # once (more headers than the side table used to have), as many
          # taken back; the driver requires the line that says so.
          # LB-4 Step 3: boot-r9-net-smoke-heap-growth-x64 on the launch base (one net-smoke config, venue overrides).
          boot-r9-net-smoke-heap-growth-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-net-smoke-heap-growth-x64";
              runtimeInputs = [ pkgs.iproute2 pkgs.procps pkgs.jq ];
              text = ''
                export R9_GATE_OUT="''${R9_GATE_OUT:-''${R9_ROOT:-$PWD}}/target/gates/net-smoke-heap-growth-x64"
                export R9_ISO_APPEND="heapselftest=1"
                export R9_REQUIRE="heap: selftest ok"
                SLIRP_ARGS="-netdev user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567 -device virtio-net-pci-non-transitional,netdev=n0"
                USER_QEMU_ARGV="''${R9_QEMU_ARGV:-}"
                unset R9_QEMU_ARGV
                if [ -n "$USER_QEMU_ARGV" ]; then
                  QEMU_ARGS=$(jq -nc --arg s "$USER_QEMU_ARGV $SLIRP_ARGS" '$s | split(" ") | map(select(length > 0))')
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm --set "venue.qemuArgs=$QEMU_ARGS" ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                else
                  exec ${self.packages.${system}.r9-vm}/bin/r9-vm ${self.outPath}/gates/nix/smoke-r9-net-x64.nix "$@"
                fi
              '';
            }}/bin/boot-r9-net-smoke-heap-growth-x64";
          };
          # LB-4 Step 3: the x86_64 net soak gate on the launch base (tap preflight, peer, per-run pcap qemuArgs).
          boot-r9-net-soak-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-net-soak-x64";
              runtimeInputs = [ pkgs.bash pkgs.coreutils pkgs.gawk pkgs.gnugrep pkgs.gnused pkgs.jq pkgs.procps pkgs.iproute2 ];
              text = ''
                export R9_ROOT="''${R9_ROOT:-$PWD}"
                export R9_GATE_OUT="''${R9_GATE_OUT:-$R9_ROOT/target/gates/soak-r9-net-x64}"
                R9_FIXTURE_ROOT="''${R9_FIXTURE_ROOT:-$R9_ROOT/xtask/fixtures/root}"
                R9_VM="${self.packages.${system}.r9-vm}/bin/r9-vm"
                GATES="${self.outPath}/gates/nix"
                NETDEV_EMITTER="${self.packages.${system}.netdev-args}/bin/r9-netdev-args"
                NET_DOCTOR="${netDoctorPkg}/bin/r9-net-doctor"
                HOST_ECHO_X64="${hostEchoX64Pkg}/bin/host-echo"
                err() { echo "error: $*" >&2; exit 1; }
                case "$(uname -s)" in
                	Linux)	VENUE=linux ;;
                	Darwin)	VENUE=darwin ;;
                	*) err "uname $(uname -s): unsupported venue for --net (want linux|darwin)" ;;
                esac
                NET_FLAG=
                for ARG in "$@"; do
                	case "$ARG" in
                	--net=*)
                		[ -z "$NET_FLAG" ] || err "duplicate --net ('$ARG' after '$NET_FLAG') — one net mode per run"
                		NET_FLAG="$ARG"
                		;;
                	*) err "unknown argument '$ARG' — the accepted form is --net=<mode> (usage: nix run .#boot-r9-net-soak-x64 -- --net=tap)" ;;
                	esac
                done
                if [ -n "$NET_FLAG" ]; then
                	NET_MODE="''${NET_FLAG#--net=}"
                else
                	NET_MODE="''${R9_NET:-slirp}"
                fi
                case "$NET_MODE" in
                	slirp)
                		err "slirp evidence not accepted — the NETIP-08 soak verdict is the tap leg's (slirp is not L2 truth by contract and its captures say so); want --net=tap / R9_NET=tap; refusing before any assembly or boot (D-11's venue-honesty control)"
                		;;
                	tap)
                		[ "$VENUE" = linux ] || err "--net=tap on $VENUE: cross-venue (tap is the linux leg; $VENUE's valid net modes: slirp vmnet)"
                		;;
                	vmnet)
                		[ "$VENUE" = darwin ] || err "--net=vmnet on $VENUE: cross-venue (vmnet is darwin's manual leg, HNET-04; $VENUE's valid net modes: slirp tap)"
                		;;
                	*) err "--net/R9_NET=$NET_MODE: want slirp|tap|vmnet (the valid net modes; this gate runs tap only)" ;;
                esac
                echo "== fixture root:   $R9_FIXTURE_ROOT"
                echo "== r9 root:        $R9_ROOT"
                echo "== gate output:    $R9_GATE_OUT"
                echo "   netdev emitter: $NETDEV_EMITTER"
                echo "   net doctor:    $NET_DOCTOR"
                echo "   host peer:     $HOST_ECHO_X64"
                echo "   shape:         q35 accel=''${R9_ACCEL:-tcg} cpu=''${R9_CPU:-} net=$NET_MODE (slirp refused upstream of here)"
                mkdir -p "$R9_GATE_OUT"
                EVIDD=$(mktemp -d "$R9_GATE_OUT/evidence.XXXXXX")
                PEER_PID=
                cleanup() {
                	status=$?
                	if [ -n "''${PEER_PID:-}" ]; then
                		kill "$PEER_PID" 2>/dev/null || true
                	fi
                	echo "== soak evidence scratch retained: $EVIDD (netsoak.pcap + hostecho.log — this run's evidence)"
                	exit "$status"
                }
                trap cleanup EXIT
                DOCTOR_RC=0
                DOCTOR_OUT=$(HARVEY="$R9_FIXTURE_ROOT" "$NET_DOCTOR" --mode tap) || DOCTOR_RC=$?
                printf '%s\n' "$DOCTOR_OUT"
                if [ "$DOCTOR_RC" -ne 0 ]; then
                	err "tap prereqs unmet — the doctor's findings + per-issue remediation blocks are above; full report: nix run .#net-doctor -- --mode tap (the doctor is read-only: the human applies the remediations — the exact 'allow br0' line etc. — then the gate runs; no silent downgrade, ever)"
                fi
                echo "== doctor preflight PASS (tap mode)"
                SEAM_PATH="''${HARVEY_NETADDR_SEAM:-$R9_FIXTURE_ROOT/build/x86_64/root-tree/lib/netaddr.rc}"
                [ -f "$SEAM_PATH" ] || err "the netaddr seam is missing: $SEAM_PATH — set HARVEY_NETADDR_SEAM or keep the committed fixture root (the peer binds the seam's tap_gwv4, the guest dials it)"
                eval "$(grep -E '^(tap_gwv4|blastport)=' "$SEAM_PATH" || true)"
                [ -n "''${tap_gwv4:-}" ] || err "seam $SEAM_PATH: no tap_gwv4 key (16-02's tap leg expected)"
                [ -n "''${blastport:-}" ] || err "seam $SEAM_PATH: no blastport key"
                TAP_GWV4=$tap_gwv4
                BLASTPORT=$blastport
                echo "== seam: tap_gwv4=$TAP_GWV4 blastport=$BLASTPORT ($SEAM_PATH)"
                NETDEV_ARGV=$("$NETDEV_EMITTER" --mode tap --pcap "$EVIDD/netsoak.pcap") \
                	|| err "the netdev emitter failed for mode tap (its diagnostics are above; the argv comes only from the pinned r9 TOML — D-05)"
                [ -n "$NETDEV_ARGV" ] || err "the netdev emitter printed no netdev argv for mode tap"
                echo "== netdev argv (emitter, tap): $NETDEV_ARGV"
                echo "== pcap capture: $EVIDD/netsoak.pcap"
                "$HOST_ECHO_X64" "$TAP_GWV4" "$BLASTPORT" >"$EVIDD/hostecho.log" 2>&1 &
                PEER_PID=$!
                PEER_WAIT=0
                while ! grep -q 'hostecho: listening' "$EVIDD/hostecho.log" 2>/dev/null; do
                	if ! kill -0 "$PEER_PID" 2>/dev/null; then
                		err "the host echo peer exited early — its log: $EVIDD/hostecho.log (bind/listen failure? the doctor's blastport-free check passed moments ago)"
                	fi
                	PEER_WAIT=$((PEER_WAIT + 1))
                	[ "$PEER_WAIT" -gt 100 ] && err "the host echo peer did not announce listening within ~10s — log: $EVIDD/hostecho.log"
                	sleep 0.1
                done
                echo "== host echo peer up: pid $PEER_PID at $TAP_GWV4:$BLASTPORT (dies with this gate)"
                QARGS=$(jq -nc --arg s "$NETDEV_ARGV" '$s | split(" ") | map(select(length > 0))')
                if ! "$R9_VM" --set "venue.qemuArgs=$QARGS" "$GATES/soak-r9-net-x64.nix"; then
                	err "soak gate FAILED (capture: $R9_GATE_OUT/soak-r9-net-x64-boot1.log, peer log: $EVIDD/hostecho.log)"
                fi
                echo "== soak gate PASS — capture retained at $R9_GATE_OUT/soak-r9-net-x64-boot1.log; pcap + peer log at $EVIDD"
              '';
            }}/bin/boot-r9-net-soak-x64";
          };
          # LB-4 Step 3: the x86_64 net stress gate on the launch base (tap/slirp venue, peer, qemu -d cascade qemuArgs).
          boot-r9-stress-x64 = {
            type = "app";
            program = "${pkgs.writeShellApplication {
              name = "boot-r9-stress-x64";
              runtimeInputs = [ pkgs.bash pkgs.coreutils pkgs.gawk pkgs.gnugrep pkgs.gnused pkgs.jq pkgs.procps pkgs.iproute2 ];
              text = ''
                export R9_ROOT="''${R9_ROOT:-$PWD}"
                export R9_GATE_OUT="''${R9_GATE_OUT:-$R9_ROOT/target/gates/stress-r9-net-x64}"
                R9_FIXTURE_ROOT="''${R9_FIXTURE_ROOT:-$R9_ROOT/xtask/fixtures/root}"
                R9_VM="${self.packages.${system}.r9-vm}/bin/r9-vm"
                GATES="${self.outPath}/gates/nix"
                NETDEV_EMITTER="${self.packages.${system}.netdev-args}/bin/r9-netdev-args"
                NET_DOCTOR="${netDoctorPkg}/bin/r9-net-doctor"
                HOST_ECHO_X64="${hostEchoX64Pkg}/bin/host-echo"
                err() { echo "error: $*" >&2; exit 1; }
                case "$(uname -s)" in
                	Linux)	VENUE=linux ;;
                	Darwin)	VENUE=darwin ;;
                	*) err "uname $(uname -s): unsupported venue for --net (want linux|darwin)" ;;
                esac
                NET_FLAG=
                for ARG in "$@"; do
                	case "$ARG" in
                	--net=*)
                		[ -z "$NET_FLAG" ] || err "duplicate --net ('$ARG' after '$NET_FLAG') — one net mode per run"
                		NET_FLAG="$ARG"
                		;;
                	*) err "unknown argument '$ARG' — the accepted form is --net=<mode> (usage: nix run .#boot-r9-stress-x64 -- --net=tap|--net=slirp)" ;;
                	esac
                done
                if [ -n "$NET_FLAG" ]; then
                	NET_MODE="''${NET_FLAG#--net=}"
                else
                	NET_MODE="''${R9_NET:-tap}"
                fi
                case "$NET_MODE" in
                	tap)
                		[ "$VENUE" = linux ] || err "--net=tap on $VENUE: cross-venue (tap is the linux leg; $VENUE's valid net modes: slirp vmnet)"
                		;;
                	slirp) ;;
                	vmnet) err "--net=vmnet: darwin's manual leg is not a stress venue (want tap|slirp)" ;;
                	*) err "--net/R9_NET=$NET_MODE: want tap|slirp (tap is the preferred stress venue, doctor-gated; slirp is the RACE-STRESS-labeled fallback)" ;;
                esac
                echo "== fixture root:   $R9_FIXTURE_ROOT"
                echo "== r9 root:        $R9_ROOT"
                echo "== gate output:    $R9_GATE_OUT"
                echo "   netdev emitter: $NETDEV_EMITTER"
                echo "   net doctor:    $NET_DOCTOR"
                echo "   host peer:     $HOST_ECHO_X64"
                echo "   shape:         q35 accel=''${R9_ACCEL:-tcg} cpu=''${R9_CPU:-} net=$NET_MODE (slirp runs carry the RACE-STRESS label on the wire)"
                mkdir -p "$R9_GATE_OUT"
                EVIDD=$(mktemp -d "$R9_GATE_OUT/evidence.XXXXXX")
                R9_RUN_TAG="r9x64stress-$$-$(date +%s)"
                QEMU_DBG="$EVIDD/qemu-int-$R9_RUN_TAG.log"
                PEER_PID=
                cleanup() {
                	status=$?
                	if [ -n "''${PEER_PID:-}" ]; then
                		kill "$PEER_PID" 2>/dev/null || true
                	fi
                	echo "== stress evidence scratch retained: $EVIDD (qemu -d cascade: qemu-int-*.log$( [ "$NET_MODE" = tap ] && echo ' + netstress.pcap' ) + hostecho.log)"
                	exit "$status"
                }
                trap cleanup EXIT
                if [ "$NET_MODE" = tap ]; then
                	DOCTOR_RC=0
                	DOCTOR_OUT=$(HARVEY="$R9_FIXTURE_ROOT" "$NET_DOCTOR" --mode tap) || DOCTOR_RC=$?
                	printf '%s\n' "$DOCTOR_OUT"
                	if [ "$DOCTOR_RC" -ne 0 ]; then
                		err "tap prereqs unmet — the doctor's findings + per-issue remediation blocks are above; remediate and rerun, or use --net=slirp (the RACE-STRESS-labeled fallback — race evidence only, never L2 truth); no silent downgrade, ever"
                	fi
                	echo "== doctor preflight PASS (tap mode — the preferred stress venue, #66's own)"
                fi
                SEAM_PATH="''${HARVEY_NETADDR_SEAM:-$R9_FIXTURE_ROOT/build/x86_64/root-tree/lib/netaddr.rc}"
                [ -f "$SEAM_PATH" ] || err "the netaddr seam is missing: $SEAM_PATH — set HARVEY_NETADDR_SEAM or keep the committed fixture root"
                eval "$(grep -E '^(tap_gwv4|blastport)=' "$SEAM_PATH" || true)"
                [ -n "''${tap_gwv4:-}" ] || err "seam $SEAM_PATH: no tap_gwv4 key (the tap leg expected)"
                [ -n "''${blastport:-}" ] || err "seam $SEAM_PATH: no blastport key"
                TAP_GWV4=$tap_gwv4
                BLASTPORT=$blastport
                if [ "$NET_MODE" = tap ]; then PEER_ADDR=$TAP_GWV4; else PEER_ADDR=127.0.0.1; fi
                echo "== seam: tap_gwv4=$TAP_GWV4 blastport=$BLASTPORT ($SEAM_PATH); peer binds $PEER_ADDR (venue $NET_MODE)"
                if [ "$NET_MODE" = tap ]; then
                	NETDEV_ARGV=$("$NETDEV_EMITTER" --mode tap --pcap "$EVIDD/netstress.pcap") \
                		|| err "the netdev emitter failed for mode tap (its diagnostics are above; the argv comes only from the pinned r9 TOML — D-05)"
                	echo "== pcap capture: $EVIDD/netstress.pcap"
                else
                	NETDEV_ARGV=$("$NETDEV_EMITTER" --mode slirp) \
                		|| err "the netdev emitter failed for mode slirp (its diagnostics are above)"
                fi
                [ -n "$NETDEV_ARGV" ] || err "the netdev emitter printed no netdev argv for mode $NET_MODE"
                echo "== netdev argv (emitter, $NET_MODE): $NETDEV_ARGV"
                "$HOST_ECHO_X64" "$PEER_ADDR" "$BLASTPORT" >"$EVIDD/hostecho.log" 2>&1 &
                PEER_PID=$!
                PEER_WAIT=0
                while ! grep -q 'hostecho: listening' "$EVIDD/hostecho.log" 2>/dev/null; do
                	if ! kill -0 "$PEER_PID" 2>/dev/null; then
                		err "the host echo peer exited early — its log: $EVIDD/hostecho.log (bind/listen failure at $PEER_ADDR:$BLASTPORT?)"
                	fi
                	PEER_WAIT=$((PEER_WAIT + 1))
                	[ "$PEER_WAIT" -gt 100 ] && err "the host echo peer did not announce listening within ~10s — log: $EVIDD/hostecho.log"
                	sleep 0.1
                done
                echo "== host echo peer up: pid $PEER_PID at $PEER_ADDR:$BLASTPORT (dies with this gate)"
                export R9_STRESS_VENUE="$NET_MODE"
                QEMU_EXTRA="-d int,guest_errors -D $QEMU_DBG"
                if [ -n "''${R9_QEMU_APPEND:-}" ]; then QEMU_EXTRA="$QEMU_EXTRA $R9_QEMU_APPEND"; fi
                QARGS=$(jq -nc --arg s "$NETDEV_ARGV $QEMU_EXTRA" '$s | split(" ") | map(select(length > 0))')
                if ! "$R9_VM" --set "venue.qemuArgs=$QARGS" "$GATES/stress-r9-net-x64.nix"; then
                	err "stress gate FAILED (capture: $R9_GATE_OUT/stress-r9-net-x64-boot1.log, qemu cascade: $QEMU_DBG, peer log: $EVIDD/hostecho.log)"
                fi
                echo "== stress gate PASS — capture retained at $R9_GATE_OUT/stress-r9-net-x64-boot1.log; cascade + peer log at $EVIDD"
              '';
            }}/bin/boot-r9-stress-x64";
          };
        }
        # 01-31 (D-07/D-09/HARN-08): the last two moved x86_64 composed
        # apps — the plain boot (its tap mode gates on the 01-24
        # net-doctor, hence R9_NET_DOCTOR) and the auth smoke (mesh-only
        # since 2026-12-16: two chain guests, a host domctl domain and a
        # noise_ik mount; no p9sk1 bake).  Each header exports r9's own
        # supply: the kernel-x64 package, r9's iso-builder and (boot)
        # the netdev emitter.  bootR9X64RuntimeInputs
        # carries the Rust toolchain (`cargo xtask image`), qemu,
        # expect, procps (the auth gate's survivor sweep), iproute2
        # (the auth driver's hostfwd observation) and the text tools;
        # Harvey's plan9port and namespace-transport tools are no
        # longer consumed (there is no in-checkout 9 build left) and
        # stdenv.cc is not carried (the authdomain generator is r9's
        # prebuilt store package).  x86_64-linux only: the BIOS ISO
        # machinery (iso-builder) is the q35 channel's venue (X64-05).
        // nixpkgs.lib.optionalAttrs (system == "x86_64-linux") {
          # LB-4 Step 3: the x86_64 boot gate on the launch base.
          boot-r9-x64 = mkVmApp "boot-r9-x64" "boot-r9-x64.nix";
          boot-r9-auth-x64 = {
            type = "app";
            program = "${mkScriptApp pkgs "boot-r9-auth-x64" ./nix/gates/smoke-r9-auth-x64.sh ''
              export R9_KERNEL_X64_PKG="${self.packages.${system}.kernel-x64}"
              export R9_ISO_BUILDER="${self.packages.${system}.iso-builder}/bin/r9-iso-builder"
            '' bootR9X64RuntimeInputs}/bin/boot-r9-auth-x64";
          };
        })
        // (import ./gates/minimega/apps.nix {
          inherit self system;
          pkgs = pkgsFor system;
          lib = nixpkgs.lib;
        }));
    };
}
