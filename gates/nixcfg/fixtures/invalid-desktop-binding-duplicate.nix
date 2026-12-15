# identical binding strings -> E_DESKTOP_BINDING_CONFLICT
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
    input.mouse.bindings = [ "ctrl+left=plumb" "alt+left=exec" "ctrl+left=plumb" ];
  };

  system.stateVersion = "2026.12";
}
