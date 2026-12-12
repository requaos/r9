# Expected error code in BOTH Nix & Rust: E_DMZ_REQUIRES_SUBORDINATE_MODE
{ ... }:
{
  networking = {
    sysname = "dmz-bad-mode";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    attenuatedGroups = [ "members" ];
  };
  services.dmz.enroll.enable = true;
  system.stateVersion = "2026.12";
}
