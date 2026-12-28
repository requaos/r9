# r9-git geometric packfiles, self-hosting toolchain and per-user profiles.
{ ... }:
{
  networking = {
    sysname = "gitusers";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.git = {
    enable = true;
    geometricFactor = 4;
    packCacheMiB = 32;
    allowFullRepack = false;
    defaultBranch = "main";
    userName = "Glenda";
    userEmail = "glenda@r9.local";
  };

  programs.toolchain = {
    enable = true;
    rustcBackend = "cranelift";
    clangEnable = true;
    apexSysroot = "/sys/lib/apex";
    vendorDir = "/sys/src/r9/vendor";
    pipeProcMacros = true;
  };

  users.principals = {
    glenda = {
      uid = "9007199254740993";
      groups = [ "wheel" "compute" ];
    };
    drawterm = {
      uid = "18446744073709551615";
      groups = [ "members" ];
    };
  };

  users.users = {
    glenda = {
      home = "/usr/glenda";
      groups = [ "wheel" "compute" ];
      packages = [ "bar" "webfs" "r9-git" "faces" ];
      shell = "/bin/rc";
      profile = "/usr/glenda/.profile";
    };
    drawterm = {
      groups = [ "members" ];
      packages = [ "vwhois" ];
      profile = null;
    };
  };

  system.stateVersion = "2026.12";
}
