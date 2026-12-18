{ pkgs, fleetLib }:

let
  inherit (pkgs) lib;
  parity = import ./parity-fixtures.nix { inherit fleetLib; };

  expectFailure = arch: name: expected:
    let
      attempt = builtins.tryEval
        (builtins.deepSeq (parity.evalNode arch name).spec true);
      codes = parity.negativeCodes arch name;
    in
    if attempt.success then
      throw "negative fixture ${name} (${arch}) unexpectedly passed"
    else if codes != [ expected ] then
      throw "negative fixture ${name} (${arch}) expected [${expected}], got ${builtins.toJSON codes}"
    else
      "ok:${name}";

  positiveSummary = arch: builtins.concatStringsSep ","
    (map
      (name: (parity.evalNode arch name).spec.sysname)
      parity.positive);

  positiveManifest = arch: builtins.toJSON
    (builtins.listToAttrs
      (map
        (name: {
          inherit name;
          value = (parity.evalNode arch name).spec;
        })
        parity.positive));

  negativeSummary = arch: builtins.concatStringsSep ","
    (map
      (name: expectFailure arch name parity.negative.${name})
      (builtins.attrNames parity.negative));

  isolatedSummary = arch:
    let
      results = parity.isolatedFor arch;
      checkCase = name:
        let result = results.${name};
        in
        if result.success then
          throw "isolated fixture ${name} (${arch}) unexpectedly passed"
        else if result.codes != null && result.codes != [ ] then
          throw "isolated fixture ${name} (${arch}) misreported as coded ${builtins.toJSON result.codes}"
        else
          "ok:${name}";
    in
    builtins.concatStringsSep "," (map checkCase parity.isolated);

  fleetNegatives = arch:
    let
      cases = parity.fleetNegativeFor arch;
      checkCase = name: case:
        if case.ok then
          throw "fleet case ${name} (${arch}) unexpectedly passed"
        else if !(builtins.any (error: lib.hasPrefix "[${case.expected}]" error) case.errors) then
          throw "fleet case ${name} (${arch}) expected [${case.expected}], got ${builtins.toJSON case.errors}"
        else
          "ok:${name}";
    in
    builtins.concatStringsSep ","
      (map (name: checkCase name cases.${name}) (builtins.attrNames cases));

  fleetX64 = parity.fleetFor "x86_64";
  fleetArm64 = parity.fleetFor "aarch64";

in
pkgs.runCommand "r9-nixcfg-module-schema-check"
  {
    passAsFile = [ "fleetX64" "fleetArm64" "positivesX64" "positivesArm64" ];
    fleetX64 = fleetX64.jsonManifest;
    fleetArm64 = fleetArm64.jsonManifest;
    positivesX64 = positiveManifest "x86_64";
    positivesArm64 = positiveManifest "aarch64";
    positiveNodesX64 = positiveSummary "x86_64";
    positiveNodesArm64 = positiveSummary "aarch64";
    negativesX64 = negativeSummary "x86_64";
    negativesArm64 = negativeSummary "aarch64";
    isolatedX64 = isolatedSummary "x86_64";
    isolatedArm64 = isolatedSummary "aarch64";
    fleetNegativesX64 = fleetNegatives "x86_64";
    fleetNegativesArm64 = fleetNegatives "aarch64";
  }
  ''
    echo "positive x86_64:  $positiveNodesX64"
    echo "positive aarch64: $positiveNodesArm64"
    echo "negative x86_64:  $negativesX64"
    echo "negative aarch64: $negativesArm64"
    echo "isolated x86_64:  $isolatedX64"
    echo "isolated aarch64: $isolatedArm64"
    echo "fleet traps x86_64:  $fleetNegativesX64"
    echo "fleet traps aarch64: $fleetNegativesArm64"
    mkdir -p "$out"
    cp "$fleetX64Path" "$out/acme-fleet-x86_64.json"
    cp "$fleetArm64Path" "$out/acme-fleet-aarch64.json"
    cp "$positivesX64Path" "$out/node-specs-x86_64.json"
    cp "$positivesArm64Path" "$out/node-specs-aarch64.json"
  ''
