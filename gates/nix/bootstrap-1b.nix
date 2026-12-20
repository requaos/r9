# LB-2 Task 8 (boot-r9-bootstrap / -x64): scenario 1B standalone over a bare
# Fossil root, with the passphrase-sealed r9nvram on #S/sdF1/data, a live
# Venti/Fossil pair on #S/sdF2/data and #S/sdF3/data, and the webfs role off
# in gen-0001 (the gate switches it on in gen-0002 and rolls back).
{ ... }:
{
  networking = {
    sysname = "boot01";
    domain = "mesh";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
    activeSigningKid = 1;
  };

  boot = {
    root = {
      method = "fossil";
      device = "#S/sdF0/data";
      budgetMiB = 128;
    };
    nvram = {
      partition = "/cfg/r9/r9nvram";
      unlockPolicy = "passphrase";
    };
    preActivationCommands = [
      "echo LB2-HOOK pre"
      "bind -a '#l' /net"
      "bind -a '#I' /net"
      "/bin/ip/ipconfig ether /net/ether0 add 10.0.2.15 255.255.255.0 10.0.2.2"
    ];

    postBootCommands = [ "echo LB2-HOOK post" ];
  };

  services.venti = {
    enable = true;
    listenAddr = "0.0.0.0:17034";
    arenas = [ "#S/sdF1/data" ];
    index = [ "#S/sdF2/data" ];
    budgetMiB = 64;
  };

  services.fossil = {
    enable = true;
    partition = "#S/sdF3/data";
    listenAddr = "0.0.0.0:564";
    budgetMiB = 64;
    ctlPath = "/adm/ctl";
  };

  services.webfs.enable = false;
  services.webfs.mountPoint = "/mnt/web";
  services.webfs.srvName = "webfs";
  services.webfs.userAgent = "r9-live/1.0";
  services.webfs.timeoutMs = 15000;
  services.webfs.maxRedirects = 8;

  mesh.discover.enable = false;
  services.crlsync.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;

  environment.systemPackages = [ "ventisrv" "fossilsrv" "beacon" "webfs" ];
  environment.variables = {
    R9_LIVE_GEN = "1";
    PATH = "/bin";
  };
  system.stateVersion = "2026.12";
}
