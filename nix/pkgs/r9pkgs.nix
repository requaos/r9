# Canonical r9pkgs catalog shared by the host Nix module and mirrored 1:1 by
# sys/src/lib/r9-nixcfg/src/pkgs.rs.
let
  binFor = name: [ "/<objtype>/bin/${name}" ];

  mkPkg = { name, binary_crate ? name, allowed_layers, bins ? binFor name, sysroot_files ? [ ] }: {
    inherit name binary_crate allowed_layers bins sysroot_files;
  };

  rustcSysrootFiles = [
    "lib/rustlib/<triple>/lib/*.rlib"
    "lib/rustlib/<triple>/ld/<arch>-r9-user.ld"
    "lib/rustlib/<triple>/<triple>.json"
  ];

  apexSysrootFiles = [
    "sys/lib/apex/include"
    "sys/lib/apex/include/c++/v1"
    "sys/lib/apex/lib/libapex.a"
    "sys/lib/apex/lib/libc++.a"
    "sys/lib/apex/lib/libc++abi.a"
    "sys/lib/apex/lib/libclang_rt.builtins.a"
    "sys/lib/apex/ld/<arch>-r9-user.ld"
  ];

  guitoolsAliases = [
    "stats"
    "clock"
    "mclock"
    "colors"
    "winwatch"
    "faces"
    "lens"
    "page"
    "vt"
    "gview"
    "abaco"
    "png"
    "jpg"
    "gif"
    "bmp"
    "tga"
    "ico"
    "ppm"
    "topng"
    "toppm"
    "togif"
    "toico"
    "awd"
    "vncs"
    "vncv"
    "astro"
    "crop"
    "getmap"
    "graph"
    "kbmap"
    "map"
    "mug"
    "plot"
    "resample"
    "scat"
    "screenlock"
    "tweak"
    "v210"
    "yuv"
  ];

  gamesAliases = [
    "4s"
    "5s"
    "ana"
    "blabs"
    "catclock"
    "festoon"
    "jukebox"
    "jukefs"
    "juggle"
    "life"
    "mahjongg"
    "memo"
    "mp3dec"
    "mp3enc"
    "playlistfs"
    "sokoban"
    "sudoku"
    "xs"
  ];

  initrdNames = [
    "boot"
    "fossilsrv"
    "ventisrv"
    "paqfs"
    "factotum"
    "ipconfig"
    "mount"
    "bind"
    "rc"
    "cat"
    "ramfs"
    "inst"
  ];

  systemNames = [
    "init"
    "echo"
    "ls"
    "wc"
    "coreutils"
    "archivetools"
    "auxtools"
    "devtools"
    "doctools"
    "fstools"
    "nettools"
    "cpusrv"
    "exportfs"
    "migd"
    "migctl"
    "r9-cc"
    "r9-rebuild"
    "beacon"
    "discover"
    "domctl"
    "enroll"
    "enrollsrv"
    "roadssrv"
    "crlsync"
    "upas"
    "upas-tools"
    "audiomux"
    "r9sl"
    "r9-infer"
    "r9-git"
    "r9-starship"
    "gfx05"
    "rio"
    "acme"
    "sam"
    "plumber"
    "plumb"
    "fbcons"
    "chat-rs"
    "games"
    "bar"
    "paint"
    "netmgr"
    "vwhois"
    "webfs"
  ];

  toolchainPackages = [
    (mkPkg {
      name = "rust-lld";
      allowed_layers = [ "system" ];
      bins = [ "/<objtype>/bin/rust-lld" ];
      sysroot_files = [ "lib/rustlib/<triple>/bin/rust-lld" ];
    })
    (mkPkg {
      name = "rustc";
      allowed_layers = [ "system" ];
      bins = [ "/<objtype>/bin/rustc" ];
      sysroot_files = rustcSysrootFiles;
    })
    (mkPkg {
      name = "rustc-llvm";
      allowed_layers = [ "system" ];
      bins = [ "/<objtype>/bin/rustc" ];
      sysroot_files = rustcSysrootFiles;
    })
    (mkPkg {
      name = "r9-build";
      allowed_layers = [ "system" ];
    })
    (mkPkg {
      name = "clang";
      allowed_layers = [ "system" ];
    })
    (mkPkg {
      name = "cargo";
      allowed_layers = [ "system" ];
    })
    (mkPkg {
      name = "apex-sysroot";
      binary_crate = null;
      allowed_layers = [ "system" ];
      bins = [ ];
      sysroot_files = apexSysrootFiles;
    })
  ];

  sourceNames = [
    "r9-src"
    "libstd-r9-src"
    "r9-man"
    "r9-fonts"
    "r9-nerd-fonts"
    "r9-wallpapers"
  ];

  initrdPackages = map
    (name:
      if name == "ipconfig"
      then mkPkg {
        inherit name;
        binary_crate = "nettools";
        allowed_layers = [ "initrd" "system" ];
        bins = [ "/<objtype>/bin/ip/ipconfig" "/<objtype>/bin/ipconfig" ];
      }
      else if name == "factotum"
      then mkPkg {
        inherit name;
        allowed_layers = [ "initrd" "system" ];
        bins = [ "/<objtype>/bin/factotum" "/<objtype>/bin/session" ];
      }
      else mkPkg { inherit name; allowed_layers = [ "initrd" "system" ]; })
    initrdNames;

  systemPackages = map
    (name: mkPkg {
      inherit name;
      allowed_layers = [ "system" ];
      bins =
        if name == "init" then [ "/<objtype>/init" ]
        else if name == "cpusrv" then [ "/<objtype>/bin/cpusrv" "/<objtype>/bin/cpu" "/<objtype>/bin/import" ]
        else if name == "sam" then [ "/<objtype>/bin/sam" "/<objtype>/bin/aux/samterm" ]
        else if name == "games" then [ "/<objtype>/bin/games" ] ++ map (alias: "/<objtype>/bin/${alias}") gamesAliases
        else if name == "r9-git" then [ "/<objtype>/bin/r9-git" "/bin/git" ]
        else if name == "r9-starship" then [ "/<objtype>/bin/r9-starship" "/bin/starship" ]
        else binFor name;
    })
    systemNames;

  systemAliasPackages = [
    (mkPkg {
      name = "cpu";
      binary_crate = "cpusrv";
      allowed_layers = [ "system" ];
    })
    (mkPkg {
      name = "import";
      binary_crate = "cpusrv";
      allowed_layers = [ "system" ];
    })
    (mkPkg {
      name = "samterm";
      binary_crate = "sam";
      allowed_layers = [ "system" ];
      bins = [ "/<objtype>/bin/aux/samterm" ];
    })
  ];

  guitoolsPackage = mkPkg {
    name = "guitools";
    binary_crate = "guitools";
    allowed_layers = [ "system" ];
    bins = [ "/<objtype>/bin/guitools" ] ++ map (alias: "/<objtype>/bin/${alias}") guitoolsAliases;
  };

  guitoolsAliasPackages = map
    (name: mkPkg {
      inherit name;
      binary_crate = "guitools";
      allowed_layers = [ "system" ];
    })
    guitoolsAliases;

  gamesAliasPackages = map
    (name: mkPkg {
      inherit name;
      binary_crate = "games";
      allowed_layers = [ "system" ];
      bins = [ "/<objtype>/bin/${name}" ];
    })
    gamesAliases;

  sourcePackages = map
    (name: mkPkg {
      inherit name;
      binary_crate = null;
      allowed_layers = [ "source" ];
      bins = [ ];
    })
    sourceNames;

  allPackages =
    initrdPackages
    ++ systemPackages
    ++ systemAliasPackages
    ++ toolchainPackages
    ++ [ guitoolsPackage ]
    ++ guitoolsAliasPackages
    ++ gamesAliasPackages
    ++ sourcePackages;

  catalog = builtins.listToAttrs
    (map (pkg: { name = pkg.name; value = pkg; }) allPackages);

  names = map (pkg: pkg.name) allPackages;

  pkgs = builtins.listToAttrs
    (map (name: { inherit name; value = name; }) names);

  has_package = name: builtins.hasAttr name catalog;

  allowed_in_layer = layer: name:
    has_package name && builtins.elem layer catalog.${name}.allowed_layers;

  initrdProfileBase = [
    "boot"
    "fossilsrv"
    "paqfs"
    "mount"
    "bind"
    "rc"
    "cat"
  ];

  profile_packages = profile:
    if profile == "local" then
      initrdProfileBase
    else if profile == "net" then
      initrdProfileBase ++ [ "factotum" "ipconfig" ]
    else if profile == "install" then
      initrdProfileBase ++ [ "inst" "r9-rebuild" "ramfs" "ventisrv" ]
    else
      throw "unknown boot.initrd.profile '${profile}'";

  base_system_packages = [
    "coreutils"
    "archivetools"
    "auxtools"
    "devtools"
    "doctools"
    "fstools"
    "nettools"
  ];

  desktop_system_packages = [
    "rio"
    "acme"
    "sam"
    "plumber"
    "plumb"
    "stats"
    "clock"
    "winwatch"
    "colors"
    "bar"
    "paint"
    "netmgr"
    "vwhois"
    "webfs"
  ];

  desktop_source_trees = [ "r9-fonts" ];

  role_source_trees =
    { desktopEnable ? false
    , ttfFont ? false
    , starshipEnable ? false
    }:
    (if desktopEnable then desktop_source_trees else [ ])
    ++ (if desktopEnable && (ttfFont || starshipEnable) then [ "r9-nerd-fonts" ] else [ ]);

  # Self-hosting toolchain auto-wiring, mirrored 1:1 by
  # pkgs::toolchain_system_packages in sys/src/lib/r9-nixcfg/src/pkgs.rs.
  toolchain_system_packages =
    { enable ? false
    , rustcBackend ? "cranelift"
    , clangEnable ? false
    }:
    if !enable then
      [ ]
    else
      (if rustcBackend == "llvm" then
        [ "rustc-llvm" "rust-lld" "cargo" ]
      else if rustcBackend == "cranelift" then
        [ "rustc" "rust-lld" "r9-build" ]
      else
        [ ])
      ++ (if clangEnable then [ "clang" "apex-sysroot" "rust-lld" ] else [ ]);

  # Role daemon auto-wiring, mirrored 1:1 by pkgs::RoleAutoWire in
  # sys/src/lib/r9-nixcfg/src/pkgs.rs.  User packages are filtered to the
  # known r9pkgs catalog so an invalid entry fails only E_UNKNOWN_PKG at its
  # own options assertion.
  role_system_packages =
    { cpuEnable ? false
    , cpuMigrationEnable ? false
    , gpuInferEnable ? false
    , ventiEnable ? false
    , fossilEnable ? false
    , desktopEnable ? false
    , desktopPlumberEnable ? false
    , roadsEnable ? false
    , enrollsrvEnable ? false
    , crlsyncEnable ? false
    , webfsEnable ? false
    , upasEnable ? false
    , desktopBarEnable ? false
    , desktopFbconsEnable ? false
    , audioMuxEnable ? false
    , chatEnable ? false
    , r9slEnable ? false
    , ccAgentAlways ? false
    , autoUpgradeEnable ? false
    , gitEnable ? false
    , starshipEnable ? false
    , gfx05Enable ? false
    , userPackages ? [ ]
    }:
    (if cpuEnable then [ "cpusrv" "exportfs" "beacon" ] else [ ])
    ++ (if cpuMigrationEnable then [ "migd" "migctl" ] else [ ])
    ++ (if gpuInferEnable then [ "r9-infer" ] else [ ])
    ++ (if ventiEnable then [ "ventisrv" ] else [ ])
    ++ (if fossilEnable then [ "fossilsrv" ] else [ ])
    ++ (if desktopEnable then desktop_system_packages else [ ])
    ++ (if desktopPlumberEnable then [ "plumber" "plumb" ] else [ ])
    ++ (if roadsEnable then [ "roadssrv" ] else [ ])
    ++ (if enrollsrvEnable then [ "enrollsrv" ] else [ ])
    ++ (if crlsyncEnable then [ "crlsync" ] else [ ])
    ++ (if webfsEnable then [ "webfs" ] else [ ])
    ++ (if upasEnable then [ "upas" "upas-tools" ] else [ ])
    ++ (if desktopBarEnable then [ "bar" ] else [ ])
    ++ (if desktopFbconsEnable then [ "fbcons" ] else [ ])
    ++ (if audioMuxEnable then [ "audiomux" ] else [ ])
    ++ (if chatEnable then [ "chat-rs" ] else [ ])
    ++ (if r9slEnable then [ "r9sl" ] else [ ])
    ++ (if ccAgentAlways then [ "r9-cc" ] else [ ])
    ++ (if autoUpgradeEnable then [ "r9-rebuild" ] else [ ])
    ++ (if gitEnable then [ "r9-git" ] else [ ])
    ++ (if starshipEnable then [ "r9-starship" ] else [ ])
    ++ (if gfx05Enable then [ "gfx05" ] else [ ])
    ++ builtins.filter has_package userPackages;
in
{
  inherit catalog names pkgs profile_packages base_system_packages
    desktop_system_packages desktop_source_trees toolchain_system_packages
    role_system_packages role_source_trees;
  inherit has_package allowed_in_layer;
}
