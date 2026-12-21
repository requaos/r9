{ ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = {
    enable = true;
    startupWindows = [
      { command = ""; x = 0; y = 0; width = 1; height = 1; }
    ];
  };

  system.stateVersion = "2026.12";
}
