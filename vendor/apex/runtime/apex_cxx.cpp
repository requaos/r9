/*
 * The minimal C++ ABI floor for APEX: global new/delete over malloc/free
 * and the pure-virtual trap.  Built with -fno-exceptions -fno-rtti.
 */
#include <stddef.h>
#include <stdlib.h>

#include <new>

static void *allocate(size_t n)
{
	void *p = malloc(n ? n : 1);
	if (!p)
		abort();
	return p;
}

void *operator new(size_t n)
{
	return allocate(n);
}

void *operator new[](size_t n)
{
	return allocate(n);
}

void operator delete(void *p) noexcept
{
	free(p);
}

void operator delete[](void *p) noexcept
{
	free(p);
}

void operator delete(void *p, size_t) noexcept
{
	free(p);
}

void operator delete[](void *p, size_t) noexcept
{
	free(p);
}

extern "C" void __cxa_pure_virtual(void)
{
	abort();
}

extern "C" void __cxa_deleted_virtual(void)
{
	abort();
}
