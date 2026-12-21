{ ... }:
{
  networking = {
    sysname = "hw-bad-dep-brcmfmac";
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

  hardware.drivers.network.ap6256BtWpa.enable = true;
  hardware.drivers.network.brcmfmac.enable = true;
}
