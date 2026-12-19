# Expected error code in BOTH Nix & Rust: E_HOOK_NAME
{ ... }:
{
  networking = {
    sysname = "hook01";
    domain = "glenda.r9";
  };

  mesh.authority.enable = true;

  system = {
    activationScripts."bad/name" = "echo no";
    stateVersion = "2026.12";
  };
}
