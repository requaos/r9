/*
 * Narrow floating-point scanners for the freestanding APEX/r9 runtime.
 *
 * libc++'s std::sto{f,d,ld} wrappers call strtof/strtod/strtold.  APEX
 * ships only the wide scanners (wcstod.c) over its musl __floatscan
 * engine, so this file supplies the narrow entry points with the same
 * shlim/shcnt protocol.  No new syscall or mmap path is involved.
 */
#include <ctype.h>
#include <stdlib.h>

#include "shgetc.h"
#include "floatscan.h"

static size_t str_read(FILE *f, unsigned char *buf, size_t len)
{
	const char *s = f->cookie;
	size_t i;

	for (i = 0; i < f->buf_size && s[i]; i++)
		f->buf[i] = (unsigned char)s[i];
	f->rpos = f->buf;
	f->rend = f->buf + i;
	f->cookie = (void *)(s + i);
	if (i && len) {
		*buf = *f->rpos++;
		return 1;
	}
	return 0;
}

static long double strtox(const char *s, char **p, int prec)
{
	const char *t = s;
	unsigned char buf[64];
	FILE f = { 0 };
	long double y;
	size_t cnt;

	f.flags = 0;
	f.rpos = f.rend = 0;
	f.buf = buf + 4;
	f.buf_size = sizeof(buf) - 4;
	f.lock = -1;
	f.read = str_read;
	while (isspace((unsigned char)*t))
		t++;
	f.cookie = (void *)t;
	shlim(&f, 0);
	y = __floatscan(&f, prec, 1);
	if (p) {
		cnt = shcnt(&f);
		*p = (char *)(cnt ? t + cnt : s);
	}
	return y;
}

float strtof(const char *s, char **p)
{
	return (float)strtox(s, p, 0);
}

double strtod(const char *s, char **p)
{
	return (double)strtox(s, p, 1);
}

long double strtold(const char *s, char **p)
{
	return strtox(s, p, 2);
}
