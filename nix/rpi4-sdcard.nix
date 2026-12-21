# Host-specific Raspberry Pi 4B SD card builder & smart-flasher derivations.
#
# Guarded cleanly by hostPlatform:
#   - Darwin: wraps scripts/mk-rpi4-sdcard-darwin.sh (hdiutil/newfs_msdos/diskutil)
#   - Linux:  wraps scripts/mk-rpi4-sdcard-linux.sh  (dosfstools/mtools/util-linux)
{ pkgs, lib, toolchain, objcopyExport, scriptsDir }:

let
  isDarwin = pkgs.stdenv.hostPlatform.isDarwin;
  isLinux = pkgs.stdenv.hostPlatform.isLinux;

  commonInputs = [
    toolchain
    pkgs.coreutils
    pkgs.curl
    pkgs.gawk
    pkgs.git
  ];

  linuxInputs = [
    pkgs.dosfstools
    pkgs.mtools
    pkgs.util-linux
  ];

  # Copy scripts/lib + target script into one self-contained store tree so
  # `source "${SCRIPT_DIR}/lib/rpi4-sdcard-common.sh"` resolves hermetically.
  mkVariant = { name, scriptName, extraInputs }:
    let
      bundle = pkgs.runCommand "${name}-scripts" { } ''
        mkdir -p $out/lib
        cp ${scriptsDir}/lib/rpi4-sdcard-common.sh $out/lib/rpi4-sdcard-common.sh
        cp ${scriptsDir}/${scriptName} $out/${scriptName}
        chmod +x $out/${scriptName}
      '';
    in
    pkgs.writeShellApplication {
      inherit name;
      runtimeInputs = commonInputs ++ extraInputs;
      text = ''
        ${objcopyExport toolchain}
        exec ${bundle}/${scriptName} "$@"
      '';
    };
in
lib.optionalAttrs isDarwin {
  mk-rpi4-sdcard-darwin = mkVariant {
    name = "mk-rpi4-sdcard-darwin";
    scriptName = "mk-rpi4-sdcard-darwin.sh";
    extraInputs = [ ];
  };
}
// lib.optionalAttrs isLinux {
  mk-rpi4-sdcard-linux = mkVariant {
    name = "mk-rpi4-sdcard-linux";
    scriptName = "mk-rpi4-sdcard-linux.sh";
    extraInputs = linuxInputs;
  };
}
