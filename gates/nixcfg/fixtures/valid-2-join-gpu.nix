{ config, lib, ... }:
let
  slot = 4;
in
{
  imports = [ ./profiles/datacenter-common.nix ];

  networking.sysname = "gpu0${toString slot}";
  boot.kernelParams = [ "baud=115200" ];
  system.autoUpgrade.enable = true;

  mesh.join = {
    enable = true;
    authorityEndpoints = [ "10.20.0.2:564" ];
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    enrollmentMethod = "token-file";
    tokenFile = "/tmp/bootstrap.r9tok";
    requestedGroups = [ "compute" "storage" "gpu" ];
  };

  services.venti = {
    enable = true;
    arenas = [ "/dev/nvme0n1/arenas0" ];
    index = [ "/dev/nvme0n1/isect0" ];
    beacon.tags = [ "blake3" "zstd" "tier=nvme" ];
  };

  services.cpu.enable = true;
}
