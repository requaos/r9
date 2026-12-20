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
    domain = "glenda.r9";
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
  programs = {
    rc.enable = true;
    starship.enable = true;
  };

  # D-33, first root-disk boot: plumber, cpusrv and crlsync stay in the
  # termrc session; their supervisor units are not started yet.  The
  # desktop package set carries no discover binary, so the default
  # discovery unit is off too.
  mesh.discover.enable = false;
  services.crlsync.enable = false;
  services.desktop.plumber.enable = false;

  environment = {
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
