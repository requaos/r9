# binding syntax: second '=' -> E_DESKTOP_BINDING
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
    input.mouse.bindings = [ "left=button1" "left=button1=button2" ];
  };

  system.stateVersion = "2026.12";
}
