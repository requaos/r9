{ ... }:
{
  imports = [ ../../../nix/hardware/boards/raspi4b.nix ];

  networking = {
    sysname = "hw-raspi4b-stripped";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "arm64";
    stateVersion = "2026.12";
  };

  hardware.drivers.bus.usbHid.enable = false;
}
