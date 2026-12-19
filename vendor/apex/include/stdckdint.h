/*
 * ISO C23 checked integer arithmetic (<stdckdint.h>).
 */
#ifndef _STDCKDINT_H
#define _STDCKDINT_H

#include <stdbool.h>

#define ckd_add(R, A, B) ((bool)__builtin_add_overflow((A), (B), (R)))
#define ckd_sub(R, A, B) ((bool)__builtin_sub_overflow((A), (B), (R)))
#define ckd_mul(R, A, B) ((bool)__builtin_mul_overflow((A), (B), (R)))

#endif
