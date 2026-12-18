# Role auto-wiring adds migration, storage and desktop packages.
{ ... }:
{
  networking = {
    sysname = "deskmig";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop.enable = true;
  services.cpu = {
    enable = true;
    migration.enable = true;
  };

  system.stateVersion = "2026.12";
}
