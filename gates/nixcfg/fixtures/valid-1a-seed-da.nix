{ config, lib, ... }:
{
  imports = [ ./profiles/datacenter-common.nix ];

  networking.sysname = "da01";

  mesh.authority = {
    enable = true;
    mode = "company-seed";
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    clusterPskRef = "nvram://acme.r9/cluster-psk";
    fleetNodesDir = "/cfg/fleet/nodes";
  };
}
