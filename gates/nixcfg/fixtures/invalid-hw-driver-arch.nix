{ ... }:
{
  networking = {
    sysname = "hw-bad-driver-arch";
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

  hardware.drivers.soc.bcm2711Aux.enable = true;
}
