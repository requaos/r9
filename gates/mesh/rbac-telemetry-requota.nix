{ ... }:
{
  networking.domain = "mesh";
  mesh.rbac = {
    policySeq = "2";
    groupCeiling = [ "0" "3" "4" ];
    groupClaims = {
      "3" = {
        role = "auditor";
        required = [ "0" ];
      };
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
        groups = [ "0" ];
        acls."/" = { grant = [ "walk" ]; };
        acls."/net/mesh" = {
          grant = [ "walk" "read" "stat" ];
        };
      };
      auditor = {
        groups = [ "3" ];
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
    principalOverrides = {
      "local:1001".projectedGroups = [ "import" ];
      "local:1002".projectedGroups = [ "import" ];
      "local:1003".projectedGroups = [ "import" ];
    };
  };
}
