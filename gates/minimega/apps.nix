# Nix app surface for the unified minimega experiment harness.
#
# The closures here contain only the host runner, Python, Nix (for lazy plan
# evaluation/builds), and venue CLI tools. Images/kernels are deliberately
# absent: they are built on demand by the runner from the experiment plan.
{ self, system, pkgs, lib ? pkgs.lib }:

let
  registry = import ./registry.nix;
  suites = import ./suites.nix;
  registryJson = pkgs.writeText "minimega-registry.json" (builtins.toJSON registry);
  suitesJson = pkgs.writeText "minimega-suites.json" (builtins.toJSON suites);

  runnerTree = pkgs.runCommand "r9-minimega-runner" { } ''
    mkdir -p "$out/gates/minimega"
    cp -r ${./runner} "$out/gates/minimega/runner"
    cp -r ${./schema} "$out/gates/minimega/schema"
    chmod -R u+w "$out"
  '';

  runtimeInputs = [
    pkgs.python3
    pkgs.nix
    pkgs.lima
    pkgs.openssh
    pkgs.dtc
    pkgs.git
    pkgs.coreutils
    pkgs.bash
    pkgs.jq
  ];

  mkRunner = name: prefix: fixedAttempts:
    let
      attemptEnv = lib.optionalString (fixedAttempts != null)
        "export R9_MM_FIXED_ATTEMPTS=${toString fixedAttempts}\n";
      execLine =
        if prefix == [ ] then
          ''exec ${pkgs.python3}/bin/python3 ${runnerTree}/gates/minimega/runner/cli.py "$@"''
        else
          ''exec ${pkgs.python3}/bin/python3 ${runnerTree}/gates/minimega/runner/cli.py ${lib.concatMapStringsSep " " lib.escapeShellArg prefix} "$@"'';
      script = pkgs.writeShellApplication {
        inherit name runtimeInputs;
        text = ''
          export R9_MM_REPO=${self}
          export R9_MM_REGISTRY_JSON=${registryJson}
          export R9_MM_SUITES_JSON=${suitesJson}
          ${attemptEnv}${execLine}
        '';
      };
    in {
      inherit name;
      value = {
        type = "app";
        program = "${script}/bin/${name}";
      };
    };

  experimentApps = lib.concatMap (entry:
    let
      app = entry.appName;
      expId = entry.id;
    in [
      (mkRunner "mm-${app}" [ "run" expId ] 1)
      (mkRunner "mm-${app}-2x" [ "run" expId ] 2)
      (mkRunner "mm-${app}-plan" [ "plan" expId ] null)
    ]) registry.experiments;

  suiteApps = lib.concatMap (suiteName:
    let
      suite = suites.suites.${suiteName};
      app = suite.appName;
      selector = suiteName;
    in [
      (mkRunner "mm-${app}" [ "suite" selector ] 1)
      (mkRunner "mm-${app}-2x" [ "suite" selector ] 2)
      (mkRunner "mm-${app}-plan" [ "plan" selector ] null)
    ]) suites.suiteOrder;

  fixedApps = [
    (mkRunner "mm" [ ] null)
    (mkRunner "mm-list" [ "list" ] null)
    (mkRunner "mm-doctor" [ "doctor" ] null)
    (mkRunner "mm-plan" [ "plan" ] null)
  ];

  all = experimentApps ++ suiteApps ++ fixedApps;
  names = map (item: item.name) all;
  duplicates = lib.unique (lib.filter (name: lib.count (other: other == name) names > 1) names);
in
if duplicates != [ ] then
  throw "minimega apps: duplicate app names: ${lib.concatStringsSep ", " duplicates}"
else
  lib.listToAttrs all
