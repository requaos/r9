/*
 * APEX's aarch64 atomic.h.  The amd64 file uses x86 mnemonics; these
 * builtins are the arm64 equivalents and are the only operations APEX
 * reaches at this layer.
 */
#ifndef _INTERNAL_ATOMIC_H
#define _INTERNAL_ATOMIC_H

#include <stdint.h>

static inline void a_barrier(void)
{
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
}

static inline void a_store(volatile int *p, int x)
{
	__atomic_store_n(p, x, __ATOMIC_SEQ_CST);
}

static inline void *a_cas_p(volatile void *p, void *t, void *s)
{
	void *expected = t;
	__atomic_compare_exchange_n((void * volatile *)p, &expected, s, 0,
		__ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
	return expected;
}

static inline int a_cas(volatile int *p, int t, int s)
{
	int expected = t;
	__atomic_compare_exchange_n(p, &expected, s, 0,
		__ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
	return expected;
}

static inline void a_or(volatile int *p, int v)
{
	__atomic_fetch_or(p, v, __ATOMIC_SEQ_CST);
}

static inline void a_and(volatile int *p, int v)
{
	__atomic_fetch_and(p, v, __ATOMIC_SEQ_CST);
}

static inline int a_swap(volatile int *x, int v)
{
	return __atomic_exchange_n(x, v, __ATOMIC_SEQ_CST);
}

static inline int a_fetch_add(volatile int *x, int v)
{
	return __atomic_fetch_add(x, v, __ATOMIC_SEQ_CST);
}

static inline void a_inc(volatile int *x)
{
	__atomic_fetch_add(x, 1, __ATOMIC_SEQ_CST);
}

static inline void a_dec(volatile int *x)
{
	__atomic_fetch_sub(x, 1, __ATOMIC_SEQ_CST);
}

static inline void a_spin(void)
{
	__asm__ __volatile__("yield");
}

static inline void a_crash(void)
{
	__asm__ __volatile__("brk #0");
}

#endif
