# plan9-requires-path before metrics -> E_DESKTOP_FONT_SOURCE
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
    shell.font = { source = "plan9"; scale = 0; };
  };

  system.stateVersion = "2026.12";
}
