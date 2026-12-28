# Users/principals options, with placeholder seams for time.*.
{ config, lib, ... }:

let
  inherit (lib) mkOption types;

  r9pkgs = import ../../pkgs/r9pkgs.nix;

  inRange = lo: hi: v: v >= lo && v <= hi;

  boolOption = default: mkOption { type = types.bool; inherit default; };
  strOption = default: mkOption { type = types.str; inherit default; };
  intOption = default: mkOption { type = types.int; inherit default; };
  isCanonicalUintString = allowZero: value:
    builtins.isString value
    && (
      (value == "0" && allowZero)
      || (
        let len = builtins.stringLength value;
        in len >= 1 && len <= 20
          && builtins.match "[1-9][0-9]*" value != null
          && (len < 20 || value <= "18446744073709551615")
      )
    );
  nullOrStrOption = mkOption { type = types.nullOr types.str; default = null; };
  strListOption = default: mkOption { type = types.listOf types.str; inherit default; };
  strAttrsOption = mkOption { type = types.attrsOf types.str; default = { }; };

  controlChars = map
    (n: builtins.fromJSON "\"\\u${lib.fixedWidthString 4 "0" (lib.toHexString n)}\"")
    (lib.range 1 31 ++ [ 127 ]);
  isGuestPath = s:
    let len = builtins.stringLength s;
    in len >= 2 && len <= 1024 && lib.hasPrefix "/" s
      && !(builtins.any (c: builtins.elem c controlChars) (lib.stringToCharacters s))
      && builtins.all (c: c != "" && c != "." && c != "..")
        (lib.splitString "/" (builtins.substring 1 len s));

  isRcColor = s: builtins.match "#[0-9a-fA-F]{6}" s != null;
  isTomlSafe = value:
    lib.all
      (char:
        char == "\n" || char == "\r" || char == "\t"
        || builtins.match "[[:cntrl:]]" char == null)
      (lib.stringToCharacters value);

  rcColorRoles = [
    "commandValid" "commandInvalid" "keyword" "variable" "string" "operator"
    "redirect" "comment" "error" "suggestion" "menuSelectedBg" "menuSelectedFg"
  ];

  starshipPresets = [
    "nerd-font-symbols" "pastel-powerline" "tokyo-night" "gruvbox-rainbow"
    "plain-text-symbols" "pure-preset" "plan9-r9"
  ];
  starshipEnvVarStringFields = [ "variable" "symbol" "style" "format" ];
  starshipCustomStringFields = [ "command" "when" "symbol" "style" "format" ];

  programCheck = code: path: ok: message: { inherit code path ok message; };

  rcChecks =
    let
      rc = config.programs.rc;
      check = programCheck;
    in
    [
      (check "E_RC_LINE_EDITOR" "lineEditor"
        (builtins.elem rc.lineEditor [ "auto" "raw" "cooked" ])
        "must be one of auto, raw, cooked")
    ]
    ++ map
      (role: check "E_RC_COLOR" "syntaxHighlight.colors.${role}"
        (rc.syntaxHighlight.colors.${role} == null || isRcColor rc.syntaxHighlight.colors.${role})
        "must be null or '#RRGGBB'")
      rcColorRoles
    ++ lib.imap0
      (i: dir: check "E_RC_PATH" "completions.dirs[${toString i}]" (isGuestPath dir)
        "must be an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
      rc.completions.dirs
    ++ [
      (check "E_RC_SUGGEST_SOURCE" "autosuggest.sources"
        (builtins.length rc.autosuggest.sources > 0
          && builtins.all (s: builtins.elem s [ "history" "completion" ]) rc.autosuggest.sources
          && builtins.length rc.autosuggest.sources
            == builtins.length (lib.unique rc.autosuggest.sources))
        "must be a non-empty subset of history and completion without duplicates")
      (check "E_RC_PATH" "history.path"
        (rc.history.path == null || isGuestPath rc.history.path)
        "must be null or an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
      (check "E_RC_HISTORY_LIMIT" "history.maxEntries"
        (inRange 100 1000000 rc.history.maxEntries)
        "must be 100..1000000")
    ];

  starshipChecks =
    let
      s = config.programs.starship;
      check = programCheck;
      entryChecks = prefix: allowedStrings: entries:
        lib.concatMap
          (name:
            let fields = entries.${name};
            in map
              (field:
                let value = fields.${field};
                in check "E_STARSHIP_MODULE" "${prefix}.${name}.${field}"
                  (if field == "disabled" then builtins.isBool value
                  else if builtins.elem field allowedStrings then builtins.isString value
                  else false)
                  (if field == "disabled" then "must be a bool"
                  else if builtins.elem field allowedStrings then "must be a string"
                  else "is not a known field"))
              (builtins.attrNames fields))
          (builtins.attrNames entries);
    in
    [
      (check "E_STARSHIP_MODE" "mode"
        (builtins.elem s.mode [ "daemon" "oneshot" ])
        "must be daemon or oneshot")
      (check "E_STARSHIP_PRESET" "preset"
        (s.preset == null || builtins.elem s.preset starshipPresets)
        "must be null or a known preset")
      (check "E_STARSHIP_PATH" "configPath"
        (s.configPath == null || isGuestPath s.configPath)
        "must be null or an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
      (check "E_STARSHIP_TOML" "extraToml"
        (s.extraToml == null || isTomlSafe s.extraToml)
        "must be null or free of NUL/control bytes other than LF, CR and TAB")
      (check "E_STARSHIP_TIMEOUT" "settings.commandTimeoutMs"
        (inRange 50 30000 s.settings.commandTimeoutMs)
        "must be 50..30000")
    ]
    ++ lib.concatMap
      (paletteName:
        let colors = s.settings.palettes.${paletteName};
        in map
          (colorKey: check "E_STARSHIP_COLOR" "settings.palettes.${paletteName}.${colorKey}"
            (isRcColor colors.${colorKey}) "must be '#RRGGBB'")
          (builtins.attrNames colors))
      (builtins.attrNames s.settings.palettes)
    ++ [
      (check "E_STARSHIP_PALETTE" "settings.palette"
        (s.settings.palette == null
          || builtins.hasAttr s.settings.palette s.settings.palettes)
        "must name a palette declared in settings.palettes")
      (check "E_STARSHIP_MODULE" "settings.modules.directory.truncationLength"
        (s.settings.modules.directory.truncationLength >= 0) "must be >= 0")
      (check "E_STARSHIP_MODULE" "settings.modules.gitBranch.truncationLength"
        (s.settings.modules.gitBranch.truncationLength >= 0) "must be >= 0")
      (check "E_STARSHIP_MODULE" "settings.modules.hostname.trimAt"
        (s.settings.modules.hostname.trimAt >= 0) "must be >= 0")
      (check "E_STARSHIP_MODULE" "settings.modules.cmdDuration.minTime"
        (s.settings.modules.cmdDuration.minTime >= 0) "must be >= 0")
      (check "E_STARSHIP_MODULE" "settings.modules.jobs.threshold"
        (s.settings.modules.jobs.threshold >= 0) "must be >= 0")
      (check "E_STARSHIP_MODULE" "settings.modules.memoryUsage.threshold"
        (s.settings.modules.memoryUsage.threshold >= 0) "must be >= 0")
    ]
    ++ entryChecks "settings.envVar" starshipEnvVarStringFields s.settings.envVar
    ++ entryChecks "settings.custom" starshipCustomStringFields s.settings.custom;

  rcFirstFailure = lib.lists.findFirstIndex (c: !c.ok) null rcChecks;
  rcAssertions = lib.imap0
    (i: c: {
      inherit (c) code;
      assertion = rcFirstFailure != i;
      message = "programs.rc.${c.path} ${c.message}";
    })
    rcChecks;

  starshipFirstFailure = lib.lists.findFirstIndex (c: !c.ok) null starshipChecks;
  starshipAssertions = lib.imap0
    (i: c: {
      inherit (c) code;
      assertion = starshipFirstFailure != i;
      message = "programs.starship.${c.path} ${c.message}";
    })
    starshipChecks;

  principalSubmodule = { name, ... }: {
    options = {
      uid = mkOption {
        type = types.str;
        description = "Full-width canonical principal UID as an unsigned decimal string (1..18446744073709551615).";
      };
      groups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Group directory labels or canonical decimal GIDs.";
      };
      home = mkOption {
        type = types.str;
        default = "/usr/${name}";
        description = "Home directory created on Snapshot Fossil.";
      };
    };
  };

  userSubmodule = { name, ... }: {
    options = {
      home = mkOption {
        type = types.str;
        default = "/usr/${name}";
        description = "Per-user home directory.";
      };
      groups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Symbolic group memberships.";
      };
      packages = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Per-user r9pkgs package list.";
      };
      shell = mkOption {
        type = types.str;
        default = "/bin/rc";
        description = "Login shell path.";
      };
      profile = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional per-user profile path.";
      };
    };
  };

  programAssertions = [
    {
      code = "E_GIT_GEOMETRIC_FACTOR";
      assertion = inRange 2 16 config.programs.git.geometricFactor;
      message = "programs.git.geometricFactor must be 2..16";
    }
    {
      code = "E_GIT_PACK_CACHE";
      assertion = inRange 1 4096 config.programs.git.packCacheMiB;
      message = "programs.git.packCacheMiB must be 1..4096";
    }
    {
      code = "E_UNKNOWN_PKG";
      assertion =
        builtins.all
          (user: builtins.all r9pkgs.has_package user.packages)
          (builtins.attrValues config.users.users);
      message = "users.users.<name>.packages entry not found in r9pkgs catalog";
    }
    {
      code = "E_INVALID_UID";
      assertion =
        builtins.all
          (principal: isCanonicalUintString false principal.uid)
          (builtins.attrValues config.users.principals);
      message = "users.principals.<name>.uid must be a canonical unsigned decimal string in 1..=18446744073709551615";
    }
  ];

  moduleTable = fields: mkOption {
    type = types.attrsOf fields;
    default = { };
  };

in
{
  options = {
    users.principals = mkOption {
      type = types.attrsOf (types.submodule principalSubmodule);
      default = { };
      description = "Local operator principals with full-width canonical UID strings and group labels/GIDs.";
    };

    users.users = mkOption {
      type = types.attrsOf (types.submodule userSubmodule);
      default = { };
      description = "NixOS-style per-user profiles, shells and package lists.";
    };

    programs.git = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "Install and configure r9-git with geometric packfiles.";
      };
      geometricFactor = mkOption {
        type = types.ints.positive;
        default = 2;
        description = "Geometric packfile fanout factor (2..16).";
      };
      packCacheMiB = mkOption {
        type = types.ints.positive;
        default = 16;
        description = "Page-cache budget for 64 KiB paged pack pread (1..4096 MiB).";
      };
      allowFullRepack = mkOption {
        type = types.bool;
        default = false;
        description = "Permit full repacking (preserves QTIMMUTABLE base packs by default).";
      };
      defaultBranch = mkOption {
        type = types.str;
        default = "main";
        description = "Default branch name for new repositories.";
      };
      userName = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional git user.name.";
      };
      userEmail = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional git user.email.";
      };
    };

    programs.toolchain = {
      enable = mkOption {
        type = types.bool;
        default = false;
        description = "Self-hosting Rust/C toolchain configuration.";
      };
      rustcBackend = mkOption {
        type = types.enum [ "cranelift" "llvm" ];
        default = "cranelift";
        description = "Codegen backend for self-hosted rustc.";
      };
      clangEnable = mkOption {
        type = types.bool;
        default = false;
        description = "Stage the clang-compatible C toolchain.";
      };
      apexSysroot = mkOption {
        type = types.str;
        default = "/sys/lib/apex";
        description = "Apex sysroot used by the self-hosting toolchain.";
      };
      vendorDir = mkOption {
        type = types.str;
        default = "/sys/src/r9/vendor";
        description = "Vendored Rust crate directory.";
      };
      pipeProcMacros = mkOption {
        type = types.bool;
        default = true;
        description = "Pipe proc-macro expansions through the host bridge.";
      };
    };

    programs.rc = {
      enable = boolOption true;
      lineEditor = strOption "auto";
      trueColor = boolOption true;
      syntaxHighlight = {
        enable = boolOption true;
        colors = {
          commandValid = nullOrStrOption;
          commandInvalid = nullOrStrOption;
          keyword = nullOrStrOption;
          variable = nullOrStrOption;
          string = nullOrStrOption;
          operator = nullOrStrOption;
          redirect = nullOrStrOption;
          comment = nullOrStrOption;
          error = nullOrStrOption;
          suggestion = nullOrStrOption;
          menuSelectedBg = nullOrStrOption;
          menuSelectedFg = nullOrStrOption;
        };
      };
      completions = {
        enable = boolOption true;
        menu = boolOption true;
        dirs = strListOption [ "/lib/rc/completions" ];
      };
      autosuggest = {
        enable = boolOption true;
        sources = strListOption [ "history" "completion" ];
      };
      history = {
        enable = boolOption true;
        path = nullOrStrOption;
        maxEntries = intOption 10000;
        ignoreDuplicates = boolOption true;
        ignoreSpace = boolOption true;
      };
    };

    programs.starship = {
      enable = boolOption false;
      mode = strOption "daemon";
      preset = nullOrStrOption;
      configPath = nullOrStrOption;
      extraToml = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional raw TOML appended after generated settings; must not contain NUL or control bytes other than LF, CR and TAB.";
      };
      settings = {
        format = nullOrStrOption;
        rightFormat = nullOrStrOption;
        addNewline = boolOption true;
        commandTimeoutMs = intOption 500;
        palette = nullOrStrOption;
        palettes = mkOption {
          type = types.attrsOf (types.attrsOf types.str);
          default = { };
          description = "Named 24-bit hex palettes (#RRGGBB values).";
        };
        modules = {
          character = {
            disabled = boolOption false;
            format = nullOrStrOption;
            successSymbol = nullOrStrOption;
            errorSymbol = nullOrStrOption;
          };
          directory = {
            disabled = boolOption false;
            format = nullOrStrOption;
            style = nullOrStrOption;
            truncationLength = intOption 3;
            truncationSymbol = nullOrStrOption;
            truncateToRepo = boolOption true;
            readOnly = boolOption false;
            readOnlyStyle = nullOrStrOption;
            homeSymbol = nullOrStrOption;
            substitutions = strAttrsOption;
          };
          gitBranch = {
            disabled = boolOption false;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
            truncationLength = intOption 0;
            onlyAttached = boolOption false;
          };
          gitStatus = {
            disabled = boolOption false;
            format = nullOrStrOption;
            style = nullOrStrOption;
            conflicted = nullOrStrOption;
            ahead = nullOrStrOption;
            behind = nullOrStrOption;
            diverged = nullOrStrOption;
            untracked = nullOrStrOption;
            stashed = nullOrStrOption;
            modified = nullOrStrOption;
            staged = nullOrStrOption;
            renamed = nullOrStrOption;
            deleted = nullOrStrOption;
          };
          username = {
            disabled = boolOption false;
            showAlways = boolOption false;
            format = nullOrStrOption;
            styleUser = nullOrStrOption;
            styleRoot = nullOrStrOption;
          };
          hostname = {
            disabled = boolOption false;
            sshOnly = boolOption true;
            format = nullOrStrOption;
            style = nullOrStrOption;
            trimAt = intOption 0;
          };
          cmdDuration = {
            disabled = boolOption false;
            minTime = intOption 2000;
            format = nullOrStrOption;
            style = nullOrStrOption;
            showMilliseconds = boolOption false;
          };
          status = {
            disabled = boolOption false;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
            mapSymbol = boolOption false;
          };
          time = {
            disabled = boolOption false;
            format = nullOrStrOption;
            style = nullOrStrOption;
            timeFormat = nullOrStrOption;
            use12hr = boolOption false;
          };
          jobs = {
            disabled = boolOption false;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
            threshold = intOption 1;
          };
          rust = {
            disabled = boolOption false;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
            detectExtensions = strListOption [ "rs" ];
            detectFiles = strListOption [ "Cargo.toml" ];
          };
          nixShell = {
            disabled = boolOption false;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
            impureMsg = nullOrStrOption;
            pureMsg = nullOrStrOption;
          };
          memoryUsage = {
            disabled = boolOption false;
            threshold = intOption 75;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
          };
          r9Mesh = {
            disabled = boolOption false;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
          };
          r9Generation = {
            disabled = boolOption false;
            format = nullOrStrOption;
            symbol = nullOrStrOption;
            style = nullOrStrOption;
          };
        };
        envVar = moduleTable (types.attrsOf types.anything);
        custom = moduleTable (types.attrsOf types.anything);
      };
    };

    # Plan 14-02's T7 (D-05, D-07): GFX-05's program.  gfx05 renders a
    # triangle through Venus, reads it back through the kernel and checks it;
    # a package alone, it starts no unit.  It needs a kernel that drives the
    # GL device (the desktop profiles) and the device on the venue.
    programs.gfx05 = {
      enable = boolOption false;
    };

    # Seam for time.* option tree.
  };

  config.system.assertions =
    programAssertions ++ rcAssertions ++ starshipAssertions;
}
