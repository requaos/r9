# binding syntax: missing '=' -> E_DESKTOP_BINDING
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
    input.mouse.bindings = [ "left=button1" "ctrl+left" ];
  };

  system.stateVersion = "2026.12";
}
