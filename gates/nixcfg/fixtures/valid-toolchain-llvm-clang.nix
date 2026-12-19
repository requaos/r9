# Self-hosting toolchain auto-wiring (llvm backend + clang): rustc-llvm,
# rust-lld, cargo, clang and apex-sysroot are pulled into
# environment.systemPackages.
{ ... }:
{
  networking = {
    sysname = "tcllvm";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.toolchain = {
    enable = true;
    rustcBackend = "llvm";
    clangEnable = true;
  };

  system.stateVersion = "2026.12";
}
