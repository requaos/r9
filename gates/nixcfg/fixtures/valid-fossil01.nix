# fossil01 storage server: joins da01 and keeps its mutable Fossil filesystem
# while consuming the fleet's remote Venti CAS.
{ ... }:
{
  networking = {
    sysname = "fossil01";
    domain = "acme.r9";
  };

  mesh.join = {
    enable = true;
    authorityEndpoints = [ "10.20.0.2:564" ];
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    requestedGroups = [ "storage" ];
  };

  services.fossil = {
    enable = true;
    partition = "/dev/sdC0/fossil";
    snapshotInterval = "30m";
  };

  system.stateVersion = "2026.12";
}
