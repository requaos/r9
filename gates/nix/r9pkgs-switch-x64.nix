# gates/nix/r9pkgs-switch-x64.nix — the x86_64 r9pkgs switch gate as a
# configuration: what boots (node) and where (venue).  LB-3,
# wave-3-image-venue-launcher.md Task 4.  The gate this file reproduces is
# nix/gates/r9pkgs-switch-r9-x64.sh with its driver
# gates/x86_64/r9pkgs-switch-r9.expect; nix run .#boot-r9-r9pkgs-switch-x64
# is its app.
#
# The node is the gate's gen-0001, as its script wrote the configuration to
# the root.  gen-0002's configuration, the one whose middle activation
# script fails, and the check scripts are the image's too: the driver reads
# them from the root.  mesh.join.rootCaPub is the publisher's public key,
# which the image builder writes (LB-3 Task 1); the value here is the
# placeholder that lets the launch plan be evaluated on the host.
#
# The venue's rootImage is left to the builder.  Until it lands, the gate
# runs on the root the retired script stages:
#   --set venue.rootImage=<dir>/fossil.img
#   --set venue.r9Config=/cfg/r9/configuration-gen1.nix
{
  node = { config, lib, pkgs, ... }: {
    system.arch = "x86_64";
    boot.loader.firmware = "bios";

    networking = { sysname = "pkg01"; domain = "glenda.r9"; };
    mesh.join = {
      enable = true;
      rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
    };
    boot.root = {
      method = "fossil";
      device = "#S/sdF0/data";
      budgetMiB = 128;
    };
    services.fossil.indexPartition = "#S/sdF0/data";
    services.cpu.migration = {
      enable = true;
      maxConcurrentIn = 2;
      listenAddr = "0.0.0.0:17039";
      mode = "sim";
      maxPreCopyRounds = 6;
      stopAndCopyThresholdPages = 128;
      cutoverDeadlineMs = 1500;
      allowV3Principal = true;
      evacuateOnDrain = true;
    };
    services.desktop.bar = {
      enable = false;
      position = "tl";
      separator = " | ";
      width = 240;
      dateFormat = "%H:%M";
      showSysstat = true;
      showSwap = false;
    };
    services.webfs = {
      enable = false;
      mountPoint = "/mnt/web";
      srvName = "webfs";
      userAgent = "r9-live/1.0";
      timeoutMs = 15000;
      maxRedirects = 8;
    };
    programs.git = {
      enable = true;
      geometricFactor = 4;
      packCacheMiB = 32;
      allowFullRepack = false;
      defaultBranch = "main";
      userName = "Glenda";
      userEmail = "glenda@r9.local";
    };
    time.timeZone = "America/New_York";

    # The activation's hooks (LB-1), each printing a marker: the network the
    # gate's hand-written termrc used to configure, and nothing else.
    boot.preActivationCommands = [
      "echo LB1-HOOK pre"
      "bind -a '#l' /net"
      "bind -a '#I' /net"
      "/bin/ip/ipconfig ether /net/ether0 add 10.0.2.15 255.255.255.0 10.0.2.2"
    ];
    system.activationScripts = {
      net = "echo LB1-HOOK script-net";
      say = "echo LB1-HOOK script-say";
    };
    boot.postBootCommands = [ "echo LB1-HOOK post" ];

    environment.variables = {
      R9_LIVE_GEN = "1";
      PATH = "/bin";
    };
    environment.systemPackages = with pkgs; [
      coreutils archivetools auxtools devtools doctools fstools nettools
      migd migctl r9-git stats bar paint vwhois webfs
    ];
    system.pkgIndex = "/cfg/r9/pkgs.idx";
    system.stateVersion = "2026.12";
  };

  venue = {
    series = "r9pkgs-switch-r9-x64";
    passMarker = "R9PKGS-SWITCH-X64-PASS";
    # Three boots over one Fossil image, QEMU killed outright after each.
    boots = 3;
    persistRoot = true;
    driver = ../x86_64/r9pkgs-switch-x64.tail;
  };
}
