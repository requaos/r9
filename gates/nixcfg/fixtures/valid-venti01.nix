# venti01 immutable CAS node: two arenas, one index section, and non-default
# compression/bloom settings.
{ ... }:
{
  networking = {
    sysname = "venti01";
    domain = "acme.r9";
  };

  mesh.join = {
    enable = true;
    authorityEndpoints = [ "10.20.0.2:564" ];
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    requestedGroups = [ "storage" ];
  };

  services.venti = {
    enable = true;
    arenas = [ "/dev/nvme0n1/arenas0" "/dev/nvme0n1/arenas1" ];
    index = [ "/dev/nvme0n1/isect0" ];
    bloomMiB = 512;
    compression = "zstd:9";
    beacon.tags = [ "blake3" "zstd" "tier=nvme" ];
  };

  system.stateVersion = "2026.12";
}
