/*
 * The small r9 seam under vendored APEX.
 *
 * APEX's Plan 9 layer expects a few facilities that belong to the host
 * libc in Harvey: the fd table, errno, sbrk, the four-argument segattach
 * wrapper, the three-argument seek wrapper, writev, and the plain C
 * memory/string primitives.  r9 supplies them here, over the generated
 * syscall stubs.  No mmap is used anywhere: the heap is brk_/sbrk.
 */
#include <errno.h>
#include <stdint.h>
#include <string.h>
#include <sys/types.h>
#include <sys/uio.h>

#include "lib.h"
#include "apex_r9.h"

int errno;
uint32_t _clock;
int _finishing = 0;
int _sessleader = 0;

char *_ultoa(char *p, uint32_t v)
{
	char s[16];
	int i;

	s[15] = 0;
	for (i = 14; i; i--) {
		s[i] = (char)('0' + (v % 10));
		v /= 10;
		if (v == 0)
			break;
	}
	strcpy(p, s + i);
	return p + (15 - i);
}

void _finish(int status, char *term)
{
	char buf[16];
	char *e;

	if (_finishing)
		_exits("");
	_finishing = 1;
	if (status) {
		e = _ultoa(buf, (uint32_t)(status & 0xff));
		*e = 0;
		_exits(buf);
	}
	_exits(term ? term : "");
}

void _notetramp(int sig, void (*hdlr)(int, char *, struct Ureg *), struct Ureg *u)
{
	(void)sig;
	(void)hdlr;
	(void)u;
}

/* APEX checks these flags before every descriptor operation. */
Fdinfo _fdinfo[OPEN_MAX] = {
	[0] = { .flags = FD_ISOPEN, .oflags = O_RDONLY, .uid = -2, .gid = -2 },
	[1] = { .flags = FD_ISOPEN, .oflags = O_WRONLY, .uid = -2, .gid = -2 },
	[2] = { .flags = FD_ISOPEN, .oflags = O_WRONLY, .uid = -2, .gid = -2 },
};

void abort(void)
{
	_exits("abort");
	__builtin_unreachable();
}

void _exit(int status)
{
	char msg[16];
	int i = (int)sizeof(msg) - 1;
	unsigned int value = (unsigned int)status & 0xff;

	msg[i] = 0;
	if (value != 0) {
		do {
			msg[--i] = (char)('0' + value % 10);
			value /= 10;
		} while (value != 0);
	}
	_exits(msg + i);
	__builtin_unreachable();
}

void _Exit(int status)
{
	_exit(status);
}

static uintptr_t heap_break;

void *sbrk(uint64_t increment)
{
	extern char _end[];
	uintptr_t old;

	if (heap_break == 0)
		heap_break = ((uintptr_t)_end + 0xfff) & ~(uintptr_t)0xfff;
	old = heap_break;
	if (increment == 0)
		return (void *)old;
	if (increment > (uint64_t)(UINTPTR_MAX - old) ||
	    brk_((void *)(old + increment)) != 0) {
		errno = ENOMEM;
		return (void *)-1;
	}
	heap_break = old + increment;
	return (void *)old;
}

int64_t seek(int fd, int64_t offset, int base)
{
	unsigned long result = 0;

	if (r9_seek(&result, fd, offset, base) < 0)
		return -1;
	return (int64_t)result;
}

void *segattach(int attr, const char *class, void *va, unsigned long len)
{
	return r9_segattach(attr, class, va, len, -1);
}

int ioctl(int fd, unsigned long request, ...)
{
	(void)fd;
	(void)request;
	errno = ENOTTY;
	return -1;
}

ssize_t writev(int fd, const struct iovec *iov, int iovcnt)
{
	ssize_t total = 0;
	int i;

	if (iovcnt < 0 || (iovcnt > 0 && iov == 0)) {
		errno = EINVAL;
		return -1;
	}
	for (i = 0; i < iovcnt; i++) {
		long n;

		// r9's UserSlice rejects a zero-length null buffer (the C
		// stdio flush calls writev(fd, {null,0}, ...)), so an empty
		// iovec contributes nothing here instead of reaching the kernel.
		if (iov[i].iov_len == 0)
			continue;
		n = pwrite(fd, iov[i].iov_base, (long)iov[i].iov_len, -1);
		if (n < 0) {
			_syserrno();
			return total == 0 ? (ssize_t)n : total;
		}
		total += n;
		if ((size_t)n != iov[i].iov_len)
			break;
	}
	return total;
}

ssize_t readv(int fd, const struct iovec *iov, int iovcnt)
{
	ssize_t total = 0;
	int i;

	if (iovcnt < 0 || (iovcnt > 0 && iov == 0)) {
		errno = EINVAL;
		return -1;
	}
	for (i = 0; i < iovcnt; i++) {
		long n;

		if (iov[i].iov_len == 0)
			continue;
		n = pread(fd, iov[i].iov_base, (long)iov[i].iov_len, -1);
		if (n < 0) {
			_syserrno();
			return total == 0 ? (ssize_t)n : total;
		}
		total += n;
		if ((size_t)n != iov[i].iov_len)
			break;
	}
	return total;
}

size_t strlen(const char *s)
{
	const char *p = s;
	while (*p)
		p++;
	return (size_t)(p - s);
}

int strcmp(const char *a, const char *b)
{
	while (*a && *a == *b) {
		a++;
		b++;
	}
	return (unsigned char)*a - (unsigned char)*b;
}

int strncmp(const char *a, const char *b, size_t n)
{
	while (n && *a && *a == *b) {
		a++;
		b++;
		n--;
	}
	if (n == 0)
		return 0;
	return (unsigned char)*a - (unsigned char)*b;
}

char *strcpy(char *d, const char *s)
{
	char *r = d;
	while ((*d++ = *s++) != 0)
		;
	return r;
}

char *strncpy(char *d, const char *s, size_t n)
{
	char *r = d;
	while (n && (*d++ = *s++) != 0)
		n--;
	while (n--)
		*d++ = 0;
	return r;
}

char *strcat(char *d, const char *s)
{
	char *r = d;
	while (*d)
		d++;
	while ((*d++ = *s++) != 0)
		;
	return r;
}

char *strchr(const char *s, int c)
{
	char ch = (char)c;
	for (;; s++) {
		if (*s == ch)
			return (char *)s;
		if (*s == 0)
			return 0;
	}
}

char *strrchr(const char *s, int c)
{
	const char *last = 0;
	char ch = (char)c;
	for (;; s++) {
		if (*s == ch)
			last = s;
		if (*s == 0)
			return (char *)last;
	}
}

char *strstr(const char *haystack, const char *needle)
{
	size_t n = strlen(needle);
	if (n == 0)
		return (char *)haystack;
	for (; *haystack; haystack++)
		if (strncmp(haystack, needle, n) == 0)
			return (char *)haystack;
	return 0;
}

void *memcpy(void *d, const void *s, size_t n)
{
	unsigned char *dd = d;
	const unsigned char *ss = s;
	while (n--)
		*dd++ = *ss++;
	return d;
}

void *memmove(void *d, const void *s, size_t n)
{
	unsigned char *dd = d;
	const unsigned char *ss = s;
	if (dd < ss) {
		while (n--)
			*dd++ = *ss++;
	} else {
		dd += n;
		ss += n;
		while (n--)
			*--dd = *--ss;
	}
	return d;
}

void *memset(void *d, int c, size_t n)
{
	unsigned char *dd = d;
	while (n--)
		*dd++ = (unsigned char)c;
	return d;
}

int memcmp(const void *a, const void *b, size_t n)
{
	const unsigned char *aa = a;
	const unsigned char *bb = b;
	while (n--) {
		if (*aa != *bb)
			return *aa - *bb;
		aa++;
		bb++;
	}
	return 0;
}

void *memchr(const void *s, int c, size_t n)
{
	const unsigned char *p = s;
	unsigned char ch = (unsigned char)c;
	while (n--) {
		if (*p == ch)
			return (void *)p;
		p++;
	}
	return 0;
}

unsigned long strtoul(const char *s, char **end, int base)
{
	const char *begin = s;
	unsigned long value = 0;
	int digit;
	int any = 0;

	while (*s == ' ' || *s == '\t' || *s == '\n')
		s++;
	if (base == 0) {
		if (s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) {
			base = 16;
			s += 2;
		} else if (s[0] == '0' && (s[1] == 'b' || s[1] == 'B')) {
			base = 2;
			s += 2;
		} else if (s[0] == '0') {
			base = 8;
		} else {
			base = 10;
		}
	} else if (base == 16 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) {
		s += 2;
	} else if (base == 2 && s[0] == '0' && (s[1] == 'b' || s[1] == 'B')) {
		s += 2;
	}
	for (;; s++) {
		if (*s >= '0' && *s <= '9')
			digit = *s - '0';
		else if (*s >= 'a' && *s <= 'f')
			digit = *s - 'a' + 10;
		else if (*s >= 'A' && *s <= 'F')
			digit = *s - 'A' + 10;
		else
			break;
		if (digit >= base)
			break;
		value = value * (unsigned long)base + (unsigned long)digit;
		any = 1;
	}
	if (end)
		*end = (char *)(any ? s : begin);
	return value;
}

long strtol(const char *s, char **end, int base)
{
	const char *p = s;
	int negative = 0;
	unsigned long value;

	while (*p == ' ' || *p == '\t' || *p == '\n')
		p++;
	if (*p == '-' || *p == '+') {
		negative = *p == '-';
		p++;
	}
	value = strtoul(p, end, base);
	return negative ? -(long)value : (long)value;
}

int atoi(const char *s)
{
	return (int)strtol(s, 0, 10);
}

long atol(const char *s)
{
	return strtol(s, 0, 10);
}

long long strtoll(const char *s, char **end, int base)
{
	const char *p = s;
	int negative = 0;
	unsigned long value;

	while (*p == ' ' || *p == '\t' || *p == '\n')
		p++;
	if (*p == '-' || *p == '+') {
		negative = *p == '-';
		p++;
	}
	value = strtoul(p, end, base);
	return negative ? -(long long)value : (long long)value;
}

unsigned long long strtoull(const char *s, char **end, int base)
{
	const char *p = s;
	int negative = 0;
	unsigned long value;

	while (*p == ' ' || *p == '\t' || *p == '\n')
		p++;
	if (*p == '-' || *p == '+') {
		negative = *p == '-';
		p++;
	}
	value = strtoul(p, end, base);
	return negative ? -(unsigned long long)value : (unsigned long long)value;
}

long long atoll(const char *s)
{
	return strtoll(s, 0, 10);
}
