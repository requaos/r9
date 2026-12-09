# Expected error code in BOTH Nix & Rust: E_DMZ_PRIVILEGE_LEAK
{ ... }:
{
  networking = {
    sysname = "enroll-bad";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "subordinate-enroll";
    attenuatedGroups = [ "members" "wheel" ];
  };

  services.dmz.enroll.enable = true;
  system.stateVersion = "2026.12";
}
