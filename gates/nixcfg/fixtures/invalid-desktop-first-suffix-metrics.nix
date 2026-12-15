# plan9 .font suffix before metrics -> E_DESKTOP_PATH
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
    shell.font = { source = "plan9"; path = "/lib/font/x"; size = 97; };
  };

  system.stateVersion = "2026.12";
}
