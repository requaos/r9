# Expected error code in BOTH Nix & Rust: E_HOOK_REFERENCE
{ ... }:
{
  networking = {
    sysname = "hook01";
    domain = "glenda.r9";
  };

  mesh.authority.enable = true;

  system = {
    activationScripts.motd = "echo welcome";
    # No script of this configuration has that name.
    activationContinueOnError = [ "system.activationScripts/absent" ];
    stateVersion = "2026.12";
  };
}
