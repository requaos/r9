# cpu01 headless compute worker: joins da01, exports the namespace, and
# accepts migrated processes; no desktop role is enabled.
{ ... }:
{
  networking = {
    sysname = "cpu01";
    domain = "acme.r9";
  };

  mesh.join = {
    enable = true;
    authorityEndpoints = [ "10.20.0.2:564" ];
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    requestedGroups = [ "compute" ];
  };

  services.cpu = {
    enable = true;
    migration.maxConcurrentIn = 8;
  };

  system.stateVersion = "2026.12";
}
