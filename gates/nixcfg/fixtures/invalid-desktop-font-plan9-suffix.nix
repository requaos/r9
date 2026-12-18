# plan9 font path not ending in .font -> E_DESKTOP_PATH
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
    shell.font = { source = "plan9"; path = "/lib/font/mono/regular.ttf"; };
  };

  system.stateVersion = "2026.12";
}
