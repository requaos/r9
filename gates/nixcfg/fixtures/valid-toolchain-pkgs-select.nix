# Explicit selection of every toolchain r9pkgs catalog entry through the
# `pkgs` module argument.
{ pkgs, ... }:
{
  networking = {
    sysname = "tcsel";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.toolchain.enable = false;

  environment.systemPackages = with pkgs; [
    apex-sysroot
    cargo
    clang
    r9-build
    rust-lld
    rustc
    rustc-llvm
  ];

  system.stateVersion = "2026.12";
}
