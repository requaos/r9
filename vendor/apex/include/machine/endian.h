/*
 * Minimal <machine/endian.h> floor for the freestanding APEX/r9 runtime.
 * LLVM's ADT/bit.h includes this on non-Linux POSIX targets; r9 is
 * little-endian on both supported architectures.
 */
#ifndef APEX_MACHINE_ENDIAN_H
#define APEX_MACHINE_ENDIAN_H

#ifndef BIG_ENDIAN
#define BIG_ENDIAN 4321
#endif
#ifndef LITTLE_ENDIAN
#define LITTLE_ENDIAN 1234
#endif
#ifndef BYTE_ORDER
#define BYTE_ORDER __BYTE_ORDER__
#endif

#endif /* APEX_MACHINE_ENDIAN_H */
