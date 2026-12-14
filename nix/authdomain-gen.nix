# nix/authdomain-gen.nix — r9's host p9sk1 domain generator package
# (`r9-authdomain-gen`), installed as `bin/authdomain-gen` (D-16, T-01-48).
#
# The assembler's `generator = "authdomain"` entries run this tool at
# bake time. The sources under ./authdomain-gen are the last Harvey pin's
# (c697666) build/x86_64 generator and donor files, vendored verbatim in
# Phase 16 so the tool builds with no flake input.
#
# The donor crypt.c declares `encrypt(void*, void*, int)`, which collides
# with macOS <unistd.h>'s `encrypt(char *, int)`. The build copies the
# donors into its own directory and renames that pair; the algorithms and
# the bytes the generator writes are unchanged, so one derivation serves
# every host.
#
# Threat T-01-48: this derivation packages the TOOL only. No domain is
# generated inside the derivation and no key material is installed —
# the generator runs at bake time, on the host, into a private
# directory; the world-readable store carries only the executable.
{
  pkgs,
}:

pkgs.stdenv.mkDerivation {
  pname = "r9-authdomain-gen";
  version = "0";

  dontUnpack = true;

  nativeBuildInputs = [ pkgs.stdenv.cc pkgs.gnused ];

  buildCommand = ''
    set -euo pipefail
    mkdir -p "$out/bin" build

    cp -R ${./authdomain-gen/donors} build/authdom-donors
    cp ${./authdomain-gen/authdomain-gen.c} build/authdomain-gen.c
    chmod -R u+w build

    # The donor pair takes Plan 9's (void*, void*, int) shape; macOS's
    # unistd.h owns the name with (char *, int).  Rename only the donor's
    # copy, so the header, the definitions and passtokey's call agree.
    ${pkgs.gnused}/bin/sed -i \
      -e 's/\<encrypt\>/r9encrypt/g' \
      -e 's/\<decrypt\>/r9decrypt/g' \
      build/authdom-donors/libc.h \
      build/authdom-donors/crypt.c \
      build/authdom-donors/passtokey.c

    # The donors are byte-verbatim Plan 9 sources with thin shim headers
    # (u.h/libc.h/authsrv.h/libsec.h/mp.h/os.h); the generator and every
    # donor .c compile together into one host binary.
    cc -O2 -Wno-unknown-pragmas \
      -Ibuild/authdom-donors \
      -o "$out/bin/authdomain-gen" \
      build/authdomain-gen.c \
      build/authdom-donors/passtokey.c \
      build/authdom-donors/nvcsum.c \
      build/authdom-donors/crypt.c \
      build/authdom-donors/des.c \
      build/authdom-donors/desCBC.c \
      build/authdom-donors/desmodes.c \
      build/authdom-donors/sha1.c \
      build/authdom-donors/sha1block.c \
      build/authdom-donors/hmac.c \
      build/authdom-donors/strecpy.c

    # A compile-only proof: no generate/verify run happens here, so no
    # domain bytes can ever land in the store (T-01-48).
    test -x "$out/bin/authdomain-gen"
    echo "authdomain-gen: host tool installed (no domain generated)"
  '';
}
