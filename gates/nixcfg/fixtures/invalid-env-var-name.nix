# Expected error code in BOTH Nix & Rust: E_ENV_VAR_NAME
{ ... }:
{
  networking = {
    sysname = "env-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  environment.variables = {
    "bad/name" = "value";
  };
  system.stateVersion = "2026.12";
}
