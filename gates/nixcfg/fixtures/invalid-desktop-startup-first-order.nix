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
    theme.borderWidth = 17;
    startupWindows = [
      { command = ""; x = "bad"; y = 0; width = 0; height = 1; workspace = 99; }
    ];
  };

  system.stateVersion = "2026.12";
}
