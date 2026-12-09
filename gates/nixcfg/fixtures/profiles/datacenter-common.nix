{ config, lib, ... }:
{
  networking.domain = lib.mkDefault "acme.r9";
  boot.kernelParams = [ "console=0" ];
  services.gpu = lib.mkIf config.services.cpu.enable {
    enable = lib.mkDefault true;
    requiredGroups = [ "gpu" ];
  };
  system.stateVersion = "2026.12";
}
