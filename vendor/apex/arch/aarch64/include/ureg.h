/*
 * APEX's aarch64 compile shim for <ureg.h>.  APEX's note trampoline is
 * architecture-specific and is not compiled here; lib.h only names Ureg
 * through pointers and callbacks.  r9's real aarch64 note frame is
 * TrapFrame in aarch64/src/trap.rs, which is the kernel's, not libc's.
 */
#ifndef __UREG_H
#define __UREG_H

#include <stdint.h>

#if !defined(_PLAN9_SOURCE)
    This header file is an extension to ANSI/POSIX
#endif

struct Ureg {
	uint64_t x[31];
	uint64_t sp;
	uint64_t elr;
	uint64_t spsr;
};

#endif
