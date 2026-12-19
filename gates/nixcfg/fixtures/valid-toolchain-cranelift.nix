# Self-hosting toolchain auto-wiring (cranelift backend): rustc, rust-lld,
# r9-build are pulled into environment.systemPackages.
{ ... }:
{
  networking = {
    sysname = "tcclif";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.toolchain = {
    enable = true;
    rustcBackend = "cranelift";
    clangEnable = false;
  };

  system.stateVersion = "2026.12";
}
