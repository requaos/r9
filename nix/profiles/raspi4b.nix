# Default Plan r9 bare-metal desktop configuration for Raspberry Pi 4B (8 GB).
#
# Maps Ctrl+Right-click to Plan 9 middle button (button2) by default so
# two-button trackpads such as the Logitech K400+ work cleanly in rio/acme.
{ lib, ... }:
{
  imports = [ ../hardware/boards/raspi4b.nix ];

  networking = {
    sysname = lib.mkDefault "raspi4b";
    domain = lib.mkDefault "glenda.r9";
    # Wired ether0 and wireless ether1 both run IPv4 DHCP and per-NIC IPv6
    # SLAAC/RA. The generation's declarative network hook realizes these
    # declarations; Wi-Fi association is owned by post-login netmgr --auto.
    interfaces = {
      ether0 = {
        ipv4 = "dhcp";
        ipv6LinkLocal = true;
      };
      ether1 = {
        ipv4 = "dhcp";
        ipv6LinkLocal = true;
      };
    };
  };

  mesh.join.enable = lib.mkDefault true;
  mesh.discover.enable = lib.mkDefault false;
  services.crlsync.enable = lib.mkDefault false;

  system = {
    arch = "arm64";
    stateVersion = "2026.12";
  };

  boot = {
    kernelProfile = lib.mkDefault "raspi4bshell";
    root = {
      method = lib.mkDefault "fossil";
      device = lib.mkDefault "#S/sdF0/fossil";
    };
  };

  services.audio.mux.enable = lib.mkDefault false;

  services.desktop = {
    enable = lib.mkDefault true;
    fbcons.enable = lib.mkDefault false;
    plumber.enable = lib.mkDefault false;
    theme.preset = lib.mkDefault "plan9-classic";
    effects.dropShadow.enable = lib.mkDefault true;
    shell.font = {
      source = lib.mkDefault "ttf";
      path = lib.mkDefault "/lib/font/ttf/HackNerdFontMono-Regular.ttf";
      fallbackPaths = lib.mkDefault [ "/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf" ];
      size = lib.mkDefault 16;
      antialias = lib.mkDefault true;
    };
    input.mouse.bindings = lib.mkDefault [
      "ctrl+right=button2"
    ];

    # Declarative startup layout: compact status widgets share the top
    # 88px strip (stats left, netmgr + square clock right); the rc shell fills
    # the workspace below it. Anchors/offsets resolve on any HDMI resolution.
    autoLaunch = lib.mkDefault [ ];
    startupWindows = lib.mkDefault [
      {
        command = "clock";
        x = "right";
        y = "top";
        width = 88;
        height = 88;
        label = "clock";
      }
      {
        command = "netmgr";
        x = "right-96";
        y = "top";
        width = 240;
        height = 88;
        label = "netmgr";
      }
      {
        command = "stats -lmg";
        x = "left";
        y = "top";
        width = "full-344";
        height = 88;
        label = "stats";
      }
      {
        command = "rc";
        x = "left";
        y = "top+96";
        width = "full";
        height = "full-96";
        label = "rc";
      }
    ];
  };

  programs = {
    rc.enable = lib.mkDefault true;
    starship.enable = lib.mkDefault true;
  };

  system.activationScripts.desktop-services = ''
    /bin/bind '#i/mouse' /dev/mouse || echo -n
    if(! /bin/factotum -s factotum -m /mnt)
        echo 'desktop-services: factotum mount failed'
    if(! /bin/ramfs -m /n/dom)
        echo 'desktop-services: /n/dom ramfs failed'
    if(! /bin/ramfs)
        echo 'desktop-services: /tmp ramfs failed'
    /bin/bind -c /tmp /n/tmp || echo -n
  '';

  # Restore mesh identity, CRL/users and peer certificates after factotum is
  # mounted and before the supervisor's cpusrv unit accepts sessions.
  system.activationScripts.meshsetup-activate = ''
    if(/bin/test -e /adm/mesh/active)
      /bin/meshsetup activate --no-start-cpusrv || echo 'meshsetup-activate: failed (run meshsetup verify)'
  '';

  environment = {
    variables = lib.mkDefault {
      user = "glenda";
      home = "/usr/glenda";
    };
    systemPackages = lib.mkDefault [
      "acme"
      "archivetools"
      "auxtools"
      "bar"
      "bind"
      "cat"
      "clock"
      "coreutils"
      "cpusrv"
      "devtools"
      "doctools"
      "domctl"
      "echo"
      "exportfs"
      "factotum"
      "fbcons"
      "fstools"
      "games"
      "guitools"
      "init"
      "ipconfig"
      "ls"
      "meshsetup"
      "mount"
      "netmgr"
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
      "stats"
      "vwhois"
      "wc"
      "webfs"
    ];
    sourceTrees = lib.mkDefault [ "r9-fonts" "r9-nerd-fonts" "r9-wallpapers" ];
  };
}
