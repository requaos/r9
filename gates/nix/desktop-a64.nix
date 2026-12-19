# The aarch64 desktop configuration (T8.4.4): the shared module,
# system.arch and boot.kernelProfile alone (contract 2).
{ ... }:
{
  imports = [ ./desktop.nix ];

  system.arch = "arm64";
  boot.kernelProfile = "virtdesktop";
}
