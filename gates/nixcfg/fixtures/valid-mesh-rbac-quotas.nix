{ ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
    rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
  };

  mesh.rbac = {
    policySeq = "18446744073709551615";
    groupCeiling = [ "dev" "import" "4294967297" ];
    groupClaims."4294967297" = {
      role = "dev";
      required = [ "import" ];
    };
    quotaProfiles = {
      memberInteractive = {
        sustainedBps = "250M";
        burstBytes = "16M";
        maxIops = 5000;
        maxFids = 2048;
        qosClass = "member";
        elastic = true;
      };
      gpuInferencePublic = {
        sustainedBps = "20M";
        burstBytes = "2M";
        maxIops = 200;
        maxFids = 32;
        qosClass = "federated";
        hardReject = true;
      };
      anonPublicRead = {
        sustainedBps = "2M";
        burstBytes = "256K";
        maxIops = 120;
        maxFids = 0;
        qosClass = "scavenger";
        denyBulkOnCongestion = true;
      };
    };
    roles = {
      dev = {
        groups = [ "dev" "import" "4294967297" ];
        allow = [ "walk" "read" "write" ];
        quota = "memberInteractive";
      };
      publicGuest = {
        groups = [ "18446744073709551615" ];
        allow = [ "walk" "read" "stat" ];
        quota = "anonPublicRead";
      };
    };
    scopes = {
      "/dev/gpu" = {
        guardrailQuota = "gpuInferencePublic";
      };
      "/n/venti" = {
        roleQuotas = {
          dev = "unlimited";
        };
      };
    };
    federation = {
      providers."north.roads.r9" = {
        slot = 1;
        groupCeiling = [ "dev" "import" ];
        groupClaims = {
          import = {
            role = "dev";
            required = [ "dev" ];
          };
        };
        projections = {
          "16" = "import";
          "64" = "dev";
        };
        mappings = {
          "0" = "18446744073709551615";
          "4011" = "9007199254740993";
        };
        ceilingQuota = "gpuInferencePublic";
      };
    };
    principalOverrides = {
      "local:9007199254740993" = "memberInteractive";
    };
  };

  services = {
    venti = {
      enable = true;
      arenas = [ "/dev/nvme0n1/arenas0" ];
      index = [ "/dev/nvme0n1/isect0" ];
    };
    fossil = {
      enable = true;
      partition = "/dev/nvme0n1/fossil";
    };
    cpu.enable = true;
    gpu.enable = true;
    desktop.enable = true;
    r9sl.enable = true;
  };

  system.stateVersion = "2026.12";
}
