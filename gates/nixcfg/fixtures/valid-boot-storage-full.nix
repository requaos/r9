# Full boot root, firmware, swap, debug, Venti and Fossil storage configuration.
{ ... }:
{
  networking = {
    sysname = "stor01";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;

  boot = {
    root = {
      method = "fossil";
      device = "#S/sdF0/data";
      indexDevice = "#S/sdF1/data";
      budgetMiB = 128;
    };
    loader.firmware = "uefi";
    swap = {
      partition = "#S/sdF0/swap";
      ramTierMiB = 256;
      encrypted = true;
    };
    debug = {
      smp = 4;
      flags = [ "proc" "net" ];
      console = "both";
      aeadLoopback = true;
    };
  };

  services.venti = {
    enable = true;
    arenas = [ "/dev/sdF2/arenas0" ];
    index = [ "/dev/sdF1/isect0" ];
    budgetMiB = 96;
    gcInterval = "12h";
    trimEnable = false;
  };

  services.fossil = {
    enable = true;
    partition = "#S/sdF0/data";
    indexPartition = "#S/sdF1/data";
    budgetMiB = 128;
    rbacPolicy = "/adm/rbac/policy";
    rbacKey = "/adm/rbac/key";
    ctlPath = "/adm/ctl";
  };

  system.stateVersion = "2026.12";
}
