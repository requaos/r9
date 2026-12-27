# minimega.fixtures.common.v1 — canonical lab.r9 RBAC policy for perm.team-explicit-deny.
# Curly inherits stooges read but the explicit principal deny for local:1002
# overrides inherited write/append/create/remove/wstat on /usr/moe/collab.
# The older symmetric Curly-write variant is deliberately absent.
{ mesh.rbac = {
    groups64 = { dev = 0; stooges = 1; pair_ab = 2; audit = 3; };
    roles = {
      owner_larry = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/larry" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
          "/usr/larry/shared_ab" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
          "/usr/larry/private" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
        };
      };
      pair_ab = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/larry" = { grant = [ "walk" ]; };
          "/usr/larry/shared_ab" = { grant = [ "walk" "read" "stat" "lease_read" ]; };
        };
      };
      owner_moe = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/moe" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
          "/usr/moe/collab" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
        };
      };
      stooges = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/moe" = { grant = [ "walk" ]; };
          "/usr/moe/collab" = { grant = [ "walk" "read" "write" "append" "create" "stat" "lease_read" "lease_write" ]; };
        };
      };
      guest_public = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { guardrailDeny = [ "walk" ]; };
          "/usr/larry/shared_ab" = { guardrailDeny = [ "walk" ]; };
          "/pub" = { grant = [ "walk" "read" "stat" ]; };
        };
      };
      rbac_admin = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/adm" = { grant = [ "walk" ]; };
          "/adm/ctl" = { grant = [ "walk" "read" "write" "stat" ]; };
        };
      };
    };
    anonymous = {
      enable = true;
      permCeiling = [ "walk" "read" "stat" ];
      acls = {
        "/" = { grant = [ "walk" ]; };
        "/usr" = { guardrailDeny = [ "walk" ]; };
        "/usr/larry/shared_ab" = { guardrailDeny = [ "walk" ]; };
        "/pub" = { grant = [ "walk" "read" "stat" ]; };
      };
    };
    memberships = {
      owner_larry = [ "local:1001" ];
      pair_ab = [ "local:1001" "local:1002" ];
      owner_moe = [ "local:1003" ];
      stooges = [ "local:1001" "local:1002" "local:1003" ];
      guest_public = [ "local:1005" ];
      rbac_admin = [ "local:1001" ];
    };
    principalOverrides = {
      "local:1002" = {
        acls."/usr/moe/collab" = { deny = [ "write" "append" "create" "remove" "wstat" ]; };
      };
      "local:1003" = {
        acls."/usr/larry/shared_ab" = { deny = [ "walk" ]; };
      };
    };
}; }
