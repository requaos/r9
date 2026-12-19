/*
 * ISO C23 libc additions for the r9 APEX runtime.
 *
 * Everything here layers on the existing r9 runtime and APEX primitives:
 * free_sized/free_aligned_sized forward to free, timespec_get/timespec_getres
 * use the existing clock_gettime/clock_getres wrappers, and timegm is pure C.
 * No new syscall and no mmap path is added.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

void *memset_explicit(void *s, int c, size_t n)
{
	volatile unsigned char *p = (volatile unsigned char *)s;

	while (n--)
		*p++ = (unsigned char)c;
	__asm__ volatile("" : : "r"(s) : "memory");
	return s;
}

void *memccpy(void *d, const void *s, int c, size_t n)
{
	unsigned char *dd = d;
	const unsigned char *ss = s;

	while (n--) {
		*dd = *ss++;
		if (*dd == (unsigned char)c)
			return dd + 1;
		dd++;
	}
	return 0;
}

void free_sized(void *ptr, size_t size)
{
	(void)size;
	free(ptr);
}

void free_aligned_sized(void *ptr, size_t alignment, size_t size)
{
	(void)alignment;
	(void)size;
	free(ptr);
}

size_t memalignment(const void *p)
{
	uintptr_t v;

	if (!p)
		return 0;
	v = (uintptr_t)p;
	return (size_t)(v & (uintptr_t)-v);
}

int timespec_get(struct timespec *ts, int base)
{
	int clk;

	if (!ts)
		return 0;
	switch (base) {
	case TIME_UTC:
		clk = CLOCK_REALTIME;
		break;
	case TIME_MONOTONIC:
		clk = CLOCK_MONOTONIC;
		break;
	default:
		return 0;
	}
	if (clock_gettime(clk, ts) != 0)
		return 0;
	return base;
}

int timespec_getres(struct timespec *ts, int base)
{
	int clk;

	switch (base) {
	case TIME_UTC:
		clk = CLOCK_REALTIME;
		break;
	case TIME_MONOTONIC:
		clk = CLOCK_MONOTONIC;
		break;
	default:
		return 0;
	}
	if (clock_getres(clk, ts) != 0)
		return 0;
	return base;
}

static int64_t floor_div64(int64_t a, int64_t b)
{
	int64_t q = a / b;
	int64_t r = a % b;

	if (r < 0)
		q--;
	return q;
}

static int64_t days_from_civil(int64_t y, unsigned m, unsigned d)
{
	int64_t ya = y - (m <= 2);
	int64_t era = (ya >= 0 ? ya : ya - 399) / 400;
	unsigned yoe = (unsigned)(ya - era * 400);
	int mp = (int)m + (m > 2 ? -3 : 9);
	unsigned doy = (unsigned)((153 * mp + 2) / 5) + d - 1;
	unsigned doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;

	return era * 146097 + (int64_t)doe - 719468;
}

static void civil_from_days(int64_t z, int *y, int *m, int *d)
{
	int64_t era;
	unsigned doe, yoe, doy;
	int64_t yy;
	int mp, dd, mm;

	z += 719468;
	era = (z >= 0 ? z : z - 146096) / 146097;
	doe = (unsigned)(z - era * 146097);
	yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
	yy = (int64_t)yoe + era * 400;
	doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	mp = (int)((5 * doy + 2) / 153);
	dd = (int)(doy - (153 * (unsigned)mp + 2) / 5 + 1);
	mm = mp + (mp < 10 ? 3 : -9);
	yy += (mm <= 2);
	*y = (int)yy;
	*m = mm;
	*d = dd;
}

time_t timegm(struct tm *tm)
{
	int64_t year, mon, q, days, sod, secs;
	int64_t hour, min, sec;
	int ny, nm, nd;
	int wday;

	if (!tm)
		return (time_t)-1;
	year = (int64_t)tm->tm_year + 1900;
	mon = tm->tm_mon;
	q = floor_div64(mon, 12);
	mon -= q * 12;
	year += q;

	days = days_from_civil(year, (unsigned)(mon + 1), 1) +
	       ((int64_t)tm->tm_mday - 1);
	hour = tm->tm_hour;
	min = tm->tm_min;
	sec = tm->tm_sec;
	sod = hour * 3600 + min * 60 + sec;
	q = floor_div64(sod, 86400);
	days += q;
	sod -= q * 86400;
	secs = days * 86400 + sod;

	civil_from_days(days, &ny, &nm, &nd);
	tm->tm_year = ny - 1900;
	tm->tm_mon = nm - 1;
	tm->tm_mday = nd;
	tm->tm_hour = (int)(sod / 3600);
	sod %= 3600;
	tm->tm_min = (int)(sod / 60);
	tm->tm_sec = (int)(sod % 60);
	wday = (int)((days + 4) % 7);
	if (wday < 0)
		wday += 7;
	tm->tm_wday = wday;
	tm->tm_yday = (int)(days - days_from_civil(ny, 1, 1));
	tm->tm_isdst = 0;
	return (time_t)secs;
}
