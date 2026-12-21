{ ... }:
{
  imports = [ ../../../nix/hardware/boards/q35.nix ];

  networking = {
    sysname = "hw-q35";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "x86_64";
    stateVersion = "2026.12";
  };
}
