#!/bin/sh
# Check that libapex.a carries the Phase 15 C and C++ surface.
set -eu

arch=${1:?usage: check_symbols.sh <x86_64|aarch64> <libapex.a>}
lib=${2:?usage: check_symbols.sh <x86_64|aarch64> <libapex.a>}
nm=${LLVM_NM:-llvm-nm}

[ -f "$lib" ] || { echo "check_symbols: $lib: no such file" >&2; exit 1; }

syms=$(mktemp)
trap 'rm -f "$syms"' EXIT
"$nm" -g --defined-only "$lib" 2>/dev/null | awk 'NF >= 2 { print $NF }' | sort -u > "$syms"

required="
_start _exits errno errstr
memcpy memmove memset memcmp strlen strcmp strncmp strchr strstr strpbrk
memset_explicit memccpy
malloc calloc realloc free posix_memalign aligned_alloc atoi strtol qsort abort exit quick_exit _Exit llabs lldiv
free_sized free_aligned_sized memalignment
strtod strtof strtold ceilf floorf fabsf
open create __read __write pread pwrite __close lseek __pipe __dup getcwd __chdir
__open
printf snprintf fprintf fopen fread fwrite fclose
clock_gettime clock_getres timespec_get timespec_getres timegm getpagesize realpath
getrusage getrlimit setrlimit getpwuid_r getpwnam_r strsignal fchown
pthread_mutex_init pthread_mutex_lock pthread_mutex_unlock
pthread_once pthread_key_create pthread_key_delete
pthread_getspecific pthread_setspecific
r9_segattach segfree segdetach
convM2D convD2M sizeD2M
_Znwm _ZdlPv _ZnwmSt11align_val_t _ZdlPvSt11align_val_t __cxa_pure_virtual
__cxa_atexit __cxa_thread_atexit
setjmp longjmp sqrt abs round lround logb log1p rint log2 log2f log2l usleep getsid
newlocale freelocale duplocale uselocale strtof_l strtod_l strtold_l
strcoll_l strxfrm_l toupper_l tolower_l strftime_l wcsxfrm_l
mbsnrtowcs wcsnrtombs
_finishing _sessleader _finish _ultoa _notetramp
"
case "$arch" in
  aarch64) required="$required __addtf3 __multf3 __eqtf2 __trunctfdf2" ;;
  x86_64) ;;
  *) echo "check_symbols: unknown arch $arch" >&2; exit 1 ;;
esac

missing=""
for sym in $required; do
  grep -qx "$sym" "$syms" || missing="$missing $sym"
done
[ -z "$missing" ] || { echo "check_symbols: $lib misses:$missing" >&2; exit 1; }

if grep -qx mmap "$syms"; then
  echo "check_symbols: $lib defines mmap (forbidden)" >&2
  exit 1
fi

echo "check_symbols: $arch $lib: C, C++ and r9 seam symbols present"
