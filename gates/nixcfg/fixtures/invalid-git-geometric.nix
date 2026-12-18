# Expected error code in BOTH Nix & Rust: E_GIT_GEOMETRIC_FACTOR
{ ... }:
{
  networking = {
    sysname = "gitgeom";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.git = {
    enable = true;
    geometricFactor = 17;
  };

  system.stateVersion = "2026.12";
}
