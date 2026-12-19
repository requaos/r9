/*
 * The minimal C++ ABI floor for APEX: global new/delete (including the
 * C++17 aligned and nothrow forms) over malloc/free and the pure-virtual
 * trap.  Built with -fno-exceptions -fno-rtti; no exceptions or RTTI
 * support is implied.
 */
#include <stddef.h>
#include <stdlib.h>

#include <new>

__attribute__((weak)) const std::nothrow_t std::nothrow{};

static void *allocate(size_t n)
{
	void *p = malloc(n ? n : 1);
	if (!p)
		abort();
	return p;
}

static void *allocate_aligned(size_t n, size_t alignment)
{
	void *p = 0;

	if (alignment < sizeof(void *))
		alignment = sizeof(void *);
	if (posix_memalign(&p, alignment, n ? n : 1) != 0)
		return 0;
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

void *operator new(size_t n, const std::nothrow_t &) noexcept
{
	return malloc(n ? n : 1);
}

void *operator new[](size_t n, const std::nothrow_t &) noexcept
{
	return malloc(n ? n : 1);
}

void *operator new(size_t n, std::align_val_t alignment)
{
	void *p = allocate_aligned(n, static_cast<size_t>(alignment));
	if (!p)
		abort();
	return p;
}

void *operator new[](size_t n, std::align_val_t alignment)
{
	return operator new(n, alignment);
}

void *operator new(size_t n, std::align_val_t alignment,
		   const std::nothrow_t &) noexcept
{
	return allocate_aligned(n, static_cast<size_t>(alignment));
}

void *operator new[](size_t n, std::align_val_t alignment,
		     const std::nothrow_t &) noexcept
{
	return allocate_aligned(n, static_cast<size_t>(alignment));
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

void operator delete(void *p, const std::nothrow_t &) noexcept
{
	free(p);
}

void operator delete[](void *p, const std::nothrow_t &) noexcept
{
	free(p);
}

void operator delete(void *p, std::align_val_t) noexcept
{
	free(p);
}

void operator delete[](void *p, std::align_val_t) noexcept
{
	free(p);
}

void operator delete(void *p, size_t, std::align_val_t) noexcept
{
	free(p);
}

void operator delete[](void *p, size_t, std::align_val_t) noexcept
{
	free(p);
}

extern "C" {
int __atexit(void (*func)(void));
}

struct ApexAtExit {
	void (*fn)(void *);
	void *arg;
};

static ApexAtExit apex_atexit_table[128];
static int apex_atexit_count;

static void apex_run_atexit(void)
{
	while (apex_atexit_count > 0) {
		ApexAtExit &e = apex_atexit_table[--apex_atexit_count];
		e.fn(e.arg);
	}
}

extern "C" int __cxa_atexit(void (*fn)(void *), void *arg, void *dso)
{
	(void)dso;
	if (!fn)
		return 0;
	if (apex_atexit_count >= (int)(sizeof(apex_atexit_table) / sizeof(apex_atexit_table[0])))
		return -1;
	apex_atexit_table[apex_atexit_count].fn = fn;
	apex_atexit_table[apex_atexit_count].arg = arg;
	if (apex_atexit_count++ == 0)
		__atexit(apex_run_atexit);
	return 0;
}

extern "C" int __cxa_thread_atexit(void (*fn)(void *), void *arg, void *dso)
{
	return __cxa_atexit(fn, arg, dso);
}

extern "C" void __cxa_pure_virtual(void)
{
	abort();
}

extern "C" void __cxa_deleted_virtual(void)
{
	abort();
}
