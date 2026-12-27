{ ... }:
{
  networking.domain = "mesh";
  mesh.rbac = {
    groups64 = {
      member = 0;
      auditor = 3;
    };
    quotaProfiles = {
      telemetryLive = {
        sustainedBps = "1M";
        burstBytes = "256K";
        maxIops = 200;
        maxFids = 32;
        qosClass = "member";
        elastic = true;
      };
    };
    roles = {
      telemetry = {
        quota = "telemetryLive";
        acls."/" = { grant = [ "walk" ]; };
        acls."/net/mesh" = {
          grant = [ "walk" "read" "stat" ];
        };
      };
      auditor = {
        acls."/" = { grant = [ "walk" ]; };
        acls."/net/mesh" = {
          grant = [ "walk" "read" "stat" "delegate" ];
        };
      };
      denied = {
        acls."/" = { guardrailDeny = [ "walk" "read" "stat" ]; };
        acls."/net/mesh" = { guardrailDeny = [ "walk" "read" "stat" ]; };
      };
    };
    memberships = {
      telemetry = [ "local:1001" ];
      auditor = [ "local:1002" ];
      denied = [ "local:1003" ];
    };
  };
}
