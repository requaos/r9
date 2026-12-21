{ ... }:
{
  networking = {
    sysname = "hw-bad-platform-arch";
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

  hardware.platform = "q35";
}
