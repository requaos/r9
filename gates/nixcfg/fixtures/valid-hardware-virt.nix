{ ... }:
{
  imports = [ ../../../nix/hardware/boards/virt.nix ];

  networking = {
    sysname = "hw-virt";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "aarch64";
    stateVersion = "2026.12";
  };
}
