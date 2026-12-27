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
    policySeq = 42;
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
        allow = [ "walk" "read" "write" ];
        quota = "memberInteractive";
      };
      publicGuest = {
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
        ceilingQuota = "gpuInferencePublic";
      };
    };
    principalOverrides = {
      "local:1001" = "memberInteractive";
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
