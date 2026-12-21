# The desktop configuration shared by both architectures (T8.4.4,
# contract 2 of docs/r9-desktop-convergence-plan.md §3.2).
#
# The per-architecture node modules (desktop-a64-node.nix, desktop-x64-node.nix)
# import this module and differ in system.arch and boot.kernelProfile alone.
# desktop-a64.nix is the gate file: its node plus the host-side venue (T8.7).
{ config, lib, ... }:
{
  networking = {
    sysname = "desktop";
    domain = "r9";
  };

  # The image builder writes the package publisher's public key into
  # mesh.join.rootCaPub; host evaluation accepts the null pin.
  mesh.join.enable = true;

  system.stateVersion = "2026.12";

  boot = {
    kernelProfile = "virtdesktop";
    root = {
      method = "fossil";
      device = "#S/sdF0/data";
      budgetMiB = 128;
    };
  };

  # Today's desktop defaults; Phase 20's rc and starship engines on the
  # paqfs desktop's terms (D-28).
  services.desktop.enable = true;
  # The shell's face: the real Nerd Fonts the desktop carries under
  # /lib/font/ttf (Hack Mono, with DejaVu Sans Mono as its fallback) — a
  # real face with descender rows (the builtin 5x7 table has none: p drew
  # as P, g as 9).
  services.desktop.shell.font = {
    source = "ttf";
    path = "/lib/font/ttf/HackNerdFontMono-Regular.ttf";
    fallbackPaths = [ "/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf" ];
    size = 16;
    antialias = true;
  };
  programs = {
    rc.enable = true;
    starship.enable = true;
  };

  # D-33 step 2: plumber, cpusrv and crlsync are resident-supervisor units
  # (cpusrv is emitted because the desktop package set carries it); rio stays
  # session-owned.  The desktop package set carries no discover binary, so
  # the default discovery unit is off.
  mesh.discover.enable = false;
  services.crlsync.enable = true;
  services.crlsync.keyFile = "/adm/mesh/login.keys";
  services.crlsync.sources = [ "r9=/adm/mesh" ];
  services.desktop.plumber.enable = true;
  services.desktop.plumber.rulesFiles = [ "/usr/glenda/lib/plumbing" ];

  # Unit processes see a copy of the activation's name space and environment,
  # so the service namespace is set up before the supervisor starts them.
  system.activationScripts.desktop-services = ''
    /bin/bind -a '#l' /net || echo -n
    /bin/bind -a '#I' /net || echo -n
    /bin/bind -a '#G' /dev || echo -n
    /bin/bind -a '#A' /dev || echo -n
    /bin/bind '#i/mouse' /dev/mouse || echo -n
    /bin/ipconfig loopback /dev/null || echo -n
    if(! /bin/ipconfig -D ether /net/ether0)
        echo 'desktop-services: DHCP unavailable; continuing offline'
    if(! /bin/factotum -s factotum -m /mnt)
        exit 'desktop-services: factotum mount failed'
    if(! /bin/ramfs -m /n/dom)
        exit 'desktop-services: /n/dom ramfs failed'
    if(! /bin/ramfs)
        exit 'desktop-services: /tmp ramfs failed'
    /bin/bind -c /tmp /n/tmp || echo -n
  '';

  environment = {
    variables = {
      user = "glenda";
      home = "/usr/glenda";
    };
    # The full arm64 desktop manifest's builds (D-08, D-28): every
    # /arm64/bin name of xtask/manifests/arm64/desktop.toml is a bin of
    # these packages (the multicall aliases are bins of games/guitools,
    # session is a bin of factotum, and ipconfig carries both its paths).
    systemPackages = [
      "acme"
      "auxtools"
      "bar"
      "bind"
      "cat"
      "coreutils"
      "cpusrv"
      "crlsync"
      "domctl"
      "echo"
      "exportfs"
      "factotum"
      "fbcons"
      "games"
      "guitools"
      "init"
      "ipconfig"
      "ls"
      "migctl"
      "migd"
      "mount"
      "nettools"
      "paint"
      "plumb"
      "plumber"
      "r9-git"
      "r9-starship"
      "ramfs"
      "rc"
      "rio"
      "sam"
      "vwhois"
      "wc"
      "webfs"
    ];
    sourceTrees = [ "r9-fonts" "r9-nerd-fonts" "r9-wallpapers" ];
  };
}
