# Expected error code in BOTH Nix & Rust: E_WEBFS_REDIRECTS
{ ... }:
{
  networking = {
    sysname = "webredir";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.webfs = {
    enable = true;
    maxRedirects = 33;
  };

  system.stateVersion = "2026.12";
}
