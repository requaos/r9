# GPU, desktop, audio and r9sl options and assertions.
{ config, lib, ... }:

let
  inherit (lib)
    mkEnableOption
    mkOption
    types
    ;

  normalizedArch =
    if config.system.arch == "amd64" then "x86_64"
    else if config.system.arch == "arm64" then "aarch64"
    else config.system.arch;

  desktopColorRoles = [
    "desktop" "windowBg" "windowBgUnfocused" "windowFg" "cursor" "focusBorder" "idleBorder"
    "scrollBg" "scrollThumb" "scrollRule" "menuBg" "menuBorder" "menuHover" "menuText"
    "menuHoverText" "sweep" "selectionBg" "selectionFg" "pointerFill" "pointerOutline"
    "titleBg" "titleFocused" "titleIdle" "gpuPlaceholder" "vdbarBg" "vdbarActive" "vdbarTab"
    "vdbarText" "vdbarBadge"
  ];

  # Order-preserving subsets, so every generated spelling is canonical.
  subsets = xs:
    if xs == [ ] then [ [ ] ]
    else
      let rest = subsets (builtins.tail xs);
      in map (s: [ (builtins.head xs) ] ++ s) rest ++ rest;
  nonEmptySubsets = xs: builtins.filter (s: s != [ ]) (subsets xs);
  joinPlus = lib.concatStringsSep "+";

  desktopTriggers = lib.concatMap
    (mods: map (buttons: joinPlus (mods ++ buttons)) (nonEmptySubsets [ "left" "middle" "right" ]))
    (subsets [ "ctrl" "alt" "shift" "meta" ]);
  desktopTargets = map joinPlus (nonEmptySubsets [ "button1" "button2" "button3" ])
    ++ [ "middle" "exec" "plumb" "cut" "snarf" "paste" ];

  bindingParts = s: builtins.match "([^=]*)=(.*)" s;
  isDesktopBinding = s:
    let parts = bindingParts s;
    in parts != null
      && builtins.elem (builtins.elemAt parts 0) desktopTriggers
      && builtins.elem (builtins.elemAt parts 1) desktopTargets;
  bindingTrigger = s: builtins.elemAt (bindingParts s) 0;

  isDesktopColor = s: builtins.match "#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})" s != null;
  isNullOrColor = s: s == null || isDesktopColor s;

  controlChars = map
    (n: builtins.fromJSON "\"\\u${lib.fixedWidthString 4 "0" (lib.toHexString n)}\"")
    (lib.range 1 31 ++ [ 127 ]);
  isGuestPath = s:
    let len = builtins.stringLength s;
    in len >= 2 && len <= 1024 && lib.hasPrefix "/" s
      && !(builtins.any (c: builtins.elem c controlChars) (lib.stringToCharacters s))
      && builtins.all (c: c != "" && c != "." && c != "..")
        (lib.splitString "/" (builtins.substring 1 len s));

  inRange = lo: hi: v: v >= lo && v <= hi;

  desktopChecks =
    let
      d = config.services.desktop;
      shadow = d.effects.dropShadow;
      font = d.shell.font;
      bindings = d.input.mouse.bindings;
      step = d.input.scroll.linesPerStep;
      check = code: path: ok: message: { inherit code path ok message; };
    in
    [
      (check "E_DESKTOP_PATH" "background.image"
        (d.background.image == null || isGuestPath d.background.image)
        "must be an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
      (check "E_DESKTOP_FIT" "background.fit"
        (builtins.elem d.background.fit [ "cover" "fill" "contain" "fit" "stretch" "center" "tile" ])
        "must be one of cover, fill, contain, fit, stretch, center, tile")
      (check "E_DESKTOP_COLOR" "background.color" (isNullOrColor d.background.color)
        "must be '#' followed by 6 or 8 hex digits")
      (check "E_DESKTOP_PRESET" "theme.preset"
        (builtins.elem d.theme.preset [ "plan9-classic" "dark" "light" ])
        "must be one of plan9-classic, dark, light")
    ]
    ++ map
      (role: check "E_DESKTOP_COLOR" "theme.colors.${role}" (isNullOrColor d.theme.colors.${role})
        "must be '#' followed by 6 or 8 hex digits")
      desktopColorRoles
    ++ [
      (check "E_DESKTOP_BORDER" "theme.borderWidth" (inRange 0 16 d.theme.borderWidth) "must be 0..16")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.offsetX" (inRange (-128) 128 shadow.offsetX) "must be -128..128")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.offsetY" (inRange (-128) 128 shadow.offsetY) "must be -128..128")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.radius" (inRange 0 64 shadow.radius) "must be 0..64")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.spread" (inRange 0 32 shadow.spread) "must be 0..32")
      (check "E_DESKTOP_COLOR" "effects.dropShadow.color" (isDesktopColor shadow.color)
        "must be '#' followed by 6 or 8 hex digits")
      (check "E_DESKTOP_OPACITY" "effects.dropShadow.opacity" (inRange 0 100 shadow.opacity) "must be 0..100")
      (check "E_DESKTOP_OPACITY" "effects.windowOpacity.focused"
        (inRange 0 100 d.effects.windowOpacity.focused) "must be 0..100")
      (check "E_DESKTOP_OPACITY" "effects.windowOpacity.unfocused"
        (inRange 0 100 d.effects.windowOpacity.unfocused) "must be 0..100")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.source" (builtins.elem font.source [ "builtin" "plan9" "ttf" ])
        "must be builtin, plan9 or ttf")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.family" (font.family == "mono") "must be mono")
      (check "E_DESKTOP_PATH" "shell.font.path" (font.path == null || isGuestPath font.path)
        "must be an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.path" (font.source != "builtin" || font.path == null)
        "must be null for the builtin source")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.path" (font.source != "plan9" || font.path != null)
        "is required for the plan9 source")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.path" (font.source != "ttf" || font.path != null)
        "is required for the ttf source")
      (check "E_DESKTOP_PATH" "shell.font.path" (font.source != "plan9" || lib.hasSuffix ".font" font.path)
        "must name a .font file for the plan9 source")
      (check "E_DESKTOP_PATH" "shell.font.path"
        (font.source != "ttf" || lib.hasSuffix ".ttf" font.path || lib.hasSuffix ".otf" font.path)
        "must name a .ttf or .otf file for the ttf source")
      (check "E_DESKTOP_PATH" "shell.font.fallbackPaths" (builtins.length font.fallbackPaths <= 8)
        "must hold at most 8 fallback paths")
    ]
    ++ lib.concatLists (lib.imap0
      (i: p: [
        (check "E_DESKTOP_PATH" "shell.font.fallbackPaths[${toString i}]" (isGuestPath p)
          "must be an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
        (check "E_DESKTOP_PATH" "shell.font.fallbackPaths[${toString i}]"
          (lib.hasSuffix ".ttf" p || lib.hasSuffix ".otf" p)
          "must name a .ttf or .otf file")
      ])
      font.fallbackPaths)
    ++ [
      (check "E_DESKTOP_FONT_METRICS" "shell.font.scale" (inRange 1 6 font.scale) "must be 1..6")
      (check "E_DESKTOP_FONT_METRICS" "shell.font.size" (font.size == 0 || inRange 6 96 font.size)
        "must be 0 or 6..96")
      (check "E_DESKTOP_FONT_METRICS" "shell.font.lineSpacing" (inRange 0 32 font.lineSpacing) "must be 0..32")
      (check "E_DESKTOP_FONT_METRICS" "shell.font.padding" (inRange 0 32 font.padding) "must be 0..32")
      (check "E_DESKTOP_FONT_WEIGHT" "shell.font.weight" (builtins.elem font.weight [ "normal" "bold" ])
        "must be normal or bold")
    ]
    ++ lib.imap0
      (i: b: check "E_DESKTOP_BINDING" "input.mouse.bindings[${toString i}]" (isDesktopBinding b)
        "must be a canonical trigger=target binding")
      bindings
    ++ lib.imap0
      (i: b: check "E_DESKTOP_BINDING_CONFLICT" "input.mouse.bindings[${toString i}]"
        (!builtins.elem (bindingTrigger b) (map bindingTrigger (lib.take i bindings)))
        "duplicates or conflicts with an earlier trigger")
      bindings
    ++ [
      (check "E_DESKTOP_BINDING" "input.mouse.bindings" (builtins.length bindings <= 112)
        "must hold at most 112 bindings")
      (check "E_DESKTOP_CHORD_TIMING" "input.mouse.chordWindowMs" (inRange 0 250 d.input.mouse.chordWindowMs)
        "must be 0..250")
      (check "E_DESKTOP_CHORD_TIMING" "input.mouse.chordSlopPx" (inRange 0 32 d.input.mouse.chordSlopPx)
        "must be 0..32")
      (check "E_DESKTOP_SCROLL" "input.scroll.linesPerStep"
        (if builtins.isInt step then step >= 1 else step == "page")
        "must be a positive integer or \"page\"")
    ];

  # findFirst stops forcing checks at the first failure, so later checks may
  # assume earlier ones held and exactly one desktop assertion can be false.
  desktopFirstFailure = lib.lists.findFirstIndex (c: !c.ok) null desktopChecks;

  desktopAssertions = lib.imap0
    (i: c: {
      inherit (c) code;
      assertion = desktopFirstFailure != i;
      message = "services.desktop.${c.path} ${c.message}";
    })
    desktopChecks;

  appCheck = code: path: ok: message: { inherit code path ok message; };

  appChecks = [
    (appCheck "E_DESKTOP_BAR_POS" "services.desktop.bar.position"
      (builtins.elem config.services.desktop.bar.position [ "tl" "tr" "bl" "br" "t" "b" ])
      "must be one of tl, tr, bl, br, t, b")
    (appCheck "E_AUDIO_SAMPLE_RATE" "services.audio.mux.sampleRate"
      (inRange 8000 192000 config.services.audio.mux.sampleRate)
      "must be 8000..192000")
    (appCheck "E_AUDIO_CHANNELS" "services.audio.mux.channels"
      (inRange 1 8 config.services.audio.mux.channels)
      "must be 1..8")
    (appCheck "E_WEBFS_REDIRECTS" "services.webfs.maxRedirects"
      (inRange 0 32 config.services.webfs.maxRedirects)
      "must be 0..32")
  ];

  appAssertions = map
    (c: {
      inherit (c) code;
      assertion = c.ok;
      message = "${c.path} ${c.message}";
    })
    appChecks;

  intOption = default: mkOption { type = types.int; inherit default; };
  strOption = default: mkOption { type = types.str; inherit default; };
  boolOption = default: mkOption { type = types.bool; inherit default; };
  nullOrStrOption = mkOption { type = types.nullOr types.str; default = null; };

in
{
  options = {
    services = {
      gpu = {
        enable = mkEnableOption "#G VirtIO-GPU Venus compute & remote rendering export";
        devices = mkOption {
          type = types.listOf types.ints.unsigned;
          default = [ 0 ];
        };
        headless = mkOption {
          type = types.bool;
          default = !config.services.desktop.enable;
          description = "Defaults to !config.services.desktop.enable.";
        };
        requiredGroups = mkOption {
          type = types.listOf types.str;
          default = [ "gpu" ];
        };
        inferDaemon.enable = mkEnableOption "r9-infer distributed transformer pipeline worker";
      };

      desktop = {
        enable = mkEnableOption "Interactive graphical terminal (rio r9-gpui compositor + vdbar + acme)";
        windowManager = mkOption {
          type = types.enum [ "rio-gpui" ];
          default = "rio-gpui";
        };
        vdbar = {
          enable = mkOption {
            type = types.bool;
            default = true;
          };
          localWorkspaces = mkOption {
            type = types.ints.positive;
            default = 4;
          };
        };
        autoLaunch = mkOption {
          type = types.listOf types.str;
          default = [ "acme" ];
        };
        exportRemoteRio = mkEnableOption "Export desktop over 9P2000.aead RRF1/RRI1";
        bar = {
          enable = boolOption false;
          position = strOption "br";
          separator = strOption " | ";
          width = mkOption {
            type = types.ints.unsigned;
            default = 0;
          };
          dateFormat = strOption "%Y-%m-%d %H:%M";
          showSysstat = boolOption true;
          showSwap = boolOption true;
        };
        plumber = {
          enableR9Enroll = mkOption {
            type = types.bool;
            default = true;
          };
          enable = mkOption {
            type = types.bool;
            default = config.services.desktop.enable;
          };
          rulesFiles = mkOption {
            type = types.listOf types.str;
            default = [ "/sys/lib/plumb/basic" ];
          };
          extraRules = mkOption {
            type = types.listOf types.str;
            default = [ ];
          };
        };
        fbcons = {
          enable = boolOption false;
          font = nullOrStrOption;
        };

        background = {
          image = nullOrStrOption;
          fit = strOption "cover";
          color = nullOrStrOption;
        };
        theme = {
          preset = strOption "plan9-classic";
          colors = lib.genAttrs desktopColorRoles (_: nullOrStrOption);
          borderWidth = intOption 4;
        };
        effects = {
          dropShadow = {
            enable = boolOption false;
            offsetX = intOption 4;
            offsetY = intOption 6;
            radius = intOption 8;
            spread = intOption 0;
            color = strOption "#000000";
            opacity = intOption 35;
          };
          windowOpacity = {
            focused = intOption 100;
            unfocused = intOption 100;
          };
        };
        shell = {
          font = {
            source = strOption "builtin";
            family = strOption "mono";
            path = nullOrStrOption;
            fallbackPaths = mkOption {
              type = types.listOf types.str;
              default = [ ];
              description = "Ordered list of up to 8 fallback guest TTF/OTF font paths.";
            };
            scale = intOption 2;
            size = intOption 0;
            lineSpacing = intOption 2;
            padding = intOption 6;
            weight = strOption "normal";
            antialias = boolOption false;
          };
          trueColor = mkOption {
            type = types.bool;
            default = true;
            description = "Enable 24-bit SGR rendering in rio shell windows and export COLORTERM=truecolor.";
          };
        };
        input = {
          mouse = {
            bindings = mkOption {
              type = types.listOf types.str;
              default = [ ];
            };
            chordWindowMs = intOption 55;
            chordSlopPx = intOption 4;
          };
          scroll = {
            linesPerStep = mkOption {
              type = types.either types.int types.str;
              default = 1;
            };
            invert = boolOption false;
            followsPointer = boolOption true;
            wheel.enable = boolOption true;
          };
        };
      };

      audio = {
        enable = mkOption {
          type = types.bool;
          default = config.services.desktop.enable;
          description = "Initialize #A /dev/audio (defaults to config.services.desktop.enable).";
        };
        exportSink = mkEnableOption "Advertise audio:<instance> beacon for synchronized mesh playback";
        instance = mkOption {
          type = types.str;
          default = config.networking.sysname;
        };
        hwDelayMs = mkOption {
          type = types.ints.unsigned;
          default = 12;
        };
        mux = {
          enable = mkOption {
            type = types.bool;
            default = config.services.audio.enable;
          };
          sampleRate = mkOption {
            type = types.ints.positive;
            default = 48000;
          };
          channels = mkOption {
            type = types.ints.positive;
            default = 2;
          };
          bufferMs = mkOption {
            type = types.ints.positive;
            default = 20;
          };
        };
      };

      webfs = {
        enable = mkOption {
          type = types.bool;
          default = config.services.desktop.enable;
        };
        mountPoint = strOption "/mnt/web";
        srvName = mkOption {
          type = types.nullOr types.str;
          default = "webfs";
        };
        userAgent = strOption "r9-webfs/1.0";
        timeoutMs = mkOption {
          type = types.ints.positive;
          default = 30000;
        };
        maxRedirects = mkOption {
          type = types.ints.unsigned;
          default = 10;
        };
      };

      upas = {
        enable = boolOption false;
        maildir = strOption "/mail/box";
        faceDict = strOption "/lib/face/.dict";
        imap = {
          enable = boolOption false;
          listenAddr = strOption "tcp!*!143";
        };
        smtp.enable = boolOption false;
      };

      chat = {
        enable = boolOption false;
        srvName = strOption "chat";
      };

      r9sl = {
        enable = mkEnableOption "#V Plan r9 Subsystem for Linux";
        vcpus = mkOption {
          type = types.ints.positive;
          default = 4;
        };
        memoryMiB = mkOption {
          type = types.ints.positive;
          default = 4096;
        };
        kernel = mkOption {
          type = types.str;
          default =
            if normalizedArch == "aarch64"
            then "/boot/linux/Image"
            else "/boot/linux/bzImage";
        };
        initramfs = mkOption {
          type = types.str;
          default = "/boot/linux/initramfs-waybridge.cpio.zst";
        };
        sharedMounts = mkOption {
          type = types.attrsOf types.str;
          default = { r9host = "/usr"; };
        };
        seamlessWayland = mkOption {
          type = types.bool;
          default = true;
        };
      };
    };
  };

  config.system.assertions = desktopAssertions ++ appAssertions;
}
