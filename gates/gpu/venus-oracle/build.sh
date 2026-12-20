#!/usr/bin/env bash
# Build the Venus oracle from virglrenderer's own decoder/encoder sources.
# usage: build.sh VIRGLRENDERER_SRC [OUT]
set -euo pipefail
src=${1:?usage: build.sh VIRGLRENDERER_SRC [OUT]}
out=${2:-oracle}
here=$(cd "$(dirname "$0")" && pwd)
build=$(mktemp -d)
trap 'rm -rf "$build"' EXIT

sed -e 's/@VIRGL_MAJOR_VERSION@/1/' \
    -e 's/@VIRGL_MINOR_VERSION@/3/' \
    -e 's/@VIRGL_MICRO_VERSION@/0/' \
    "$src/src/virgl-version.h.meson" >"$build/virgl-version.h"

arch_def=()
case "$(uname -m)" in
arm64 | aarch64) arch_def=(-DPIPE_ARCH_AARCH64=1) ;;
x86_64 | amd64) arch_def=(-DPIPE_ARCH_X86_64=1) ;;
esac

cc=${CC:-cc}
defs=(
    -DUTIL_ARCH_LITTLE_ENDIAN=1 -DUTIL_ARCH_BIG_ENDIAN=0 "${arch_def[@]}"
    -DHAVE_PTHREAD=1
    -DHAVE___BUILTIN_BSWAP32=1 -DHAVE___BUILTIN_BSWAP64=1
    -DHAVE___BUILTIN_CLZ=1 -DHAVE___BUILTIN_CLZLL=1
    -DHAVE___BUILTIN_EXPECT=1
    -DHAVE___BUILTIN_FFS=1 -DHAVE___BUILTIN_FFSLL=1
    -DHAVE___BUILTIN_POPCOUNT=1 -DHAVE___BUILTIN_POPCOUNTLL=1
    -DHAVE___BUILTIN_TYPES_COMPATIBLE_P=1
    -DHAVE___BUILTIN_UNREACHABLE=1
    -DHAVE_FUNC_ATTRIBUTE_CONST=1 -DHAVE_FUNC_ATTRIBUTE_FLATTEN=1
    -DHAVE_FUNC_ATTRIBUTE_FORMAT=1 -DHAVE_FUNC_ATTRIBUTE_MALLOC=1
    -DHAVE_FUNC_ATTRIBUTE_NORETURN=1 -DHAVE_FUNC_ATTRIBUTE_PACKED=1
    -DHAVE_FUNC_ATTRIBUTE_PURE=1 -DHAVE_FUNC_ATTRIBUTE_RETURNS_NONNULL=1
    -DHAVE_FUNC_ATTRIBUTE_UNUSED=1 -DHAVE_FUNC_ATTRIBUTE_WARN_UNUSED_RESULT=1
    -DHAVE_FUNC_ATTRIBUTE_WEAK=1
)
inc=(
    -I"$here" -I"$build"
    -I"$src/src"
    -I"$src/src/venus"
    -I"$src/src/mesa"
    -I"$src/src/mesa/compat"
    -I"$src/src/gallium/auxiliary"
    -I"$src/src/venus/venus-protocol"
)
objs=()
for unit in \
    "$src/src/venus/vkr_cs.c" \
    "$src/src/venus/vkr_common.c" \
    "$src/src/mesa/util/hash_table.c" \
    "$src/src/mesa/util/ralloc.c" \
    "$here/oracle.c"; do
    obj="$build/$(basename "${unit%.c}").o"
    "$cc" -O2 -std=gnu11 -pthread -w -c "${defs[@]}" "${inc[@]}" "$unit" -o "$obj"
    objs+=("$obj")
done
"$cc" -pthread "${objs[@]}" -o "$out"
