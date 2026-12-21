{ ... }:
{
  networking = {
    sysname = "hw-defaults";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system.stateVersion = "2026.12";
}
