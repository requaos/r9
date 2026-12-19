/*
 * POSIX and C++17 support shims for the r9 APEX runtime.
 *
 * LLVM's Support library and rust-lld need clock_gettime, realpath,
 * getpagesize, pthread mutex/once/TLS keys, getrusage, getrlimit and
 * the reentrant passwd lookups.  Everything here is layered on the
 * existing r9 syscalls and APEX's libc; no new syscalls are added and
 * r9 stage-0 tools stay single-threaded.
 */
#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <locale.h>
#include <math.h>
#include <pthread.h>
#include <pwd.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#include <wchar.h>

#include "apex_r9.h"

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

#define R9_PAGE_SIZE 4096U
#define R9_NSEC_PER_SEC 1000000000L

static int clock_supported(int clk)
{
	switch (clk) {
	case CLOCK_REALTIME:
	case CLOCK_MONOTONIC:
	case CLOCK_MONOTONIC_RAW:
	case CLOCK_REALTIME_COARSE:
	case CLOCK_MONOTONIC_COARSE:
	case CLOCK_BOOTTIME:
		return 1;
	default:
		return 0;
	}
}

int clock_gettime(int clk, struct timespec *tp)
{
	long ns;

	if (!clock_supported(clk) || tp == 0) {
		errno = EINVAL;
		return -1;
	}
	ns = nsec();
	if (ns < 0) {
		_syserrno();
		return -1;
	}
	tp->tv_sec = (time_t)(ns / R9_NSEC_PER_SEC);
	tp->tv_nsec = (long)(ns % R9_NSEC_PER_SEC);
	return 0;
}

int clock_getres(int clk, struct timespec *res)
{
	if (!clock_supported(clk)) {
		errno = EINVAL;
		return -1;
	}
	if (res) {
		res->tv_sec = 0;
		res->tv_nsec = 1;
	}
	return 0;
}

int getpagesize(void)
{
	return (int)R9_PAGE_SIZE;
}

void quick_exit(int status)
{
	_Exit(status);
}

float ceilf(float x)
{
	return (float)ceil((double)x);
}

float floorf(float x)
{
	return (float)floor((double)x);
}

float fabsf(float x)
{
	return x < 0.0f ? -x : x;
}

double sqrt(double x)
{
	double r;
#if defined(__aarch64__)
	__asm__("fsqrt %d0, %d1" : "=w"(r) : "w"(x));
#elif defined(__x86_64__)
	__asm__("sqrtsd %1, %0" : "=x"(r) : "x"(x));
#else
	r = x;
#endif
	return r;
}

float sqrtf(float x)
{
	float r;
#if defined(__aarch64__)
	__asm__("fsqrt %s0, %s1" : "=w"(r) : "w"(x));
#elif defined(__x86_64__)
	__asm__("sqrtss %1, %0" : "=x"(r) : "x"(x));
#else
	r = x;
#endif
	return r;
}

int abs(int x)
{
	return x < 0 ? -x : x;
}

double round(double x)
{
	return x >= 0.0 ? floor(x + 0.5) : ceil(x - 0.5);
}

float roundf(float x)
{
	return (float)round((double)x);
}

long lround(double x)
{
	return (long)round(x);
}

double logb(double x)
{
	int e;

	if (x == 0.0)
		return -1.0 / 0.0;
	(void)frexp(x, &e);
	return (double)(e - 1);
}

double log1p(double x)
{
	return log(1.0 + x);
}

float log1pf(float x)
{
	return (float)log1p((double)x);
}

double rint(double x)
{
	double r;
#if defined(__aarch64__)
	__asm__("frintx %d0, %d1" : "=w"(r) : "w"(x));
#elif defined(__x86_64__)
	__asm__("frndint" : "=t"(r) : "0"(x));
#else
	r = x;
#endif
	return r;
}

float rintf(float x)
{
	return (float)rint((double)x);
}

double log2(double x)
{
	return log(x) / 0.693147180559945309417232121458176568;
}

float log2f(float x)
{
	return (float)log2((double)x);
}

long double log2l(long double x)
{
	return (long double)log2((double)x);
}

#undef sleep
extern long sleep(long);
int usleep(unsigned int usec)
{
	/* r9's sleep syscall takes milliseconds; round up sub-ms sleeps. */
	long ms = (long)((usec + 999U) / 1000U);
	if (ms == 0)
		ms = 1;
	return sleep(ms) < 0 ? -1 : 0;
}

pid_t getsid(pid_t pid)
{
	return pid == 0 ? getpid() : pid;
}

static int r9_dummy_locale;

locale_t newlocale(int mask, const char *name, locale_t base)
{
	(void)mask;
	(void)name;
	(void)base;
	return (locale_t)&r9_dummy_locale;
}

void freelocale(locale_t loc)
{
	(void)loc;
}

locale_t duplocale(locale_t loc)
{
	return loc;
}

locale_t uselocale(locale_t loc)
{
	static locale_t current;
	locale_t old = current;

	if (!loc)
		return current;
	if (loc == (locale_t)-1)
		current = 0;
	else
		current = loc;
	return old;
}

float strtof_l(const char *s, char **end, locale_t loc)
{
	(void)loc;
	return strtof(s, end);
}

double strtod_l(const char *s, char **end, locale_t loc)
{
	(void)loc;
	return strtod(s, end);
}

long double strtold_l(const char *s, char **end, locale_t loc)
{
	(void)loc;
	return strtold(s, end);
}

int strcoll_l(const char *a, const char *b, locale_t loc)
{
	(void)loc;
	return strcoll(a, b);
}

size_t strxfrm_l(char *dst, const char *src, size_t n, locale_t loc)
{
	(void)loc;
	return strxfrm(dst, src, n);
}

int toupper_l(int c, locale_t loc)
{
	(void)loc;
	return toupper(c);
}

int tolower_l(int c, locale_t loc)
{
	(void)loc;
	return tolower(c);
}

size_t strftime_l(char *s, size_t max, const char *fmt, const struct tm *tm,
		  locale_t loc)
{
	(void)loc;
	return strftime(s, max, fmt, tm);
}

size_t wcsxfrm_l(wchar_t *dst, const wchar_t *src, size_t n, locale_t loc)
{
	(void)loc;
	return wcsxfrm(dst, src, n);
}

size_t mbsnrtowcs(wchar_t *dst, const char **src, size_t nms, size_t len,
		  mbstate_t *ps)
{
	const char *s = src ? *src : 0;
	size_t n = 0;
	int st = ps ? *ps : 0;

	if (!s)
		return 0;
	while (nms > 0 && (dst == 0 || n < len)) {
		wchar_t wc;
		size_t k = mbrtowc(&wc, s, nms, &st);

		if (k == (size_t)-1) {
			if (ps)
				*ps = st;
			return (size_t)-1;
		}
		if (k == (size_t)-2) {
			if (ps)
				*ps = st;
			return (size_t)-2;
		}
		if (k == 0) {
			if (dst)
				dst[n] = 0;
			n++;
			s = 0;
			break;
		}
		if (dst)
			dst[n] = wc;
		n++;
		s += k;
		nms -= k;
	}
	if (dst && src)
		*src = s;
	if (ps)
		*ps = st;
	return n;
}

size_t wcsnrtombs(char *dst, const wchar_t **src, size_t nwc, size_t len,
		  mbstate_t *ps)
{
	const wchar_t *s = src ? *src : 0;
	size_t n = 0;
	int st = ps ? *ps : 0;

	if (!s)
		return 0;
	while (nwc > 0 && (dst == 0 || n < len)) {
		char tmp[8];
		size_t k = wcrtomb(dst ? tmp : tmp, *s, &st);

		if (k == (size_t)-1) {
			if (ps)
				*ps = st;
			return (size_t)-1;
		}
		if (dst && n + k > len)
			break;
		if (dst)
			memcpy(dst + n, tmp, k);
		n += k;
		if (*s == 0) {
			s = 0;
			nwc = 0;
			break;
		}
		s++;
		nwc--;
	}
	if (dst && src)
		*src = s;
	if (ps)
		*ps = st;
	return n;
}

long long llabs(long long v)
{
	return v < 0 ? -v : v;
}

lldiv_t lldiv(long long num, long long den)
{
	lldiv_t r;

	r.quot = num / den;
	r.rem = num % den;
	return r;
}

char *realpath(const char *path, char *resolved_path)
{
	char buf[PATH_MAX];
	char *out;
	int fd;
	long n;

	if (!path) {
		errno = EINVAL;
		return 0;
	}
	fd = open(path, O_RDONLY);
	if (fd < 0)
		return 0;
	if (fd2path(fd, buf, (long)sizeof(buf)) < 0) {
		_syserrno();
		close(fd);
		return 0;
	}
	close(fd);
	n = (long)strlen(buf);
	if (n == 0) {
		buf[0] = '/';
		buf[1] = 0;
		n = 1;
	}
	if (!resolved_path) {
		out = malloc((size_t)n + 1);
		if (!out) {
			errno = ENOMEM;
			return 0;
		}
		memcpy(out, buf, (size_t)n + 1);
		return out;
	}
	memcpy(resolved_path, buf, (size_t)n + 1);
	return resolved_path;
}

char *strpbrk(const char *s, const char *accept)
{
	for (; *s; s++) {
		const char *a;

		for (a = accept; *a; a++) {
			if (*s == *a)
				return (char *)s;
		}
	}
	return 0;
}

char *strsignal(int sig)
{
	switch (sig) {
	case SIGHUP:
		return "hangup";
	case SIGINT:
		return "interrupt";
	case SIGQUIT:
		return "quit";
	case SIGILL:
		return "illegal instruction";
	case SIGABRT:
		return "abort";
	case SIGFPE:
		return "floating point exception";
	case SIGKILL:
		return "killed";
	case SIGSEGV:
		return "segmentation violation";
	case SIGPIPE:
		return "write on closed pipe";
	case SIGALRM:
		return "alarm";
	case SIGTERM:
		return "terminated";
	case SIGUSR1:
		return "user defined signal 1";
	case SIGUSR2:
		return "user defined signal 2";
	case SIGBUS:
		return "bus error";
	default:
		return "unknown signal";
	}
}

int fchown(int fd, uid_t owner, gid_t group)
{
	(void)fd;
	(void)owner;
	(void)group;
	errno = ENOSYS;
	return -1;
}

int getrusage(int who, struct rusage *usage)
{
	if (!usage || (who != RUSAGE_SELF && who != RUSAGE_CHILDREN)) {
		errno = EINVAL;
		return -1;
	}
	memset(usage, 0, sizeof(*usage));
	return 0;
}

int getrlimit(int resource, struct rlimit *rl)
{
	if (!rl || resource < 0 || resource > RLIMIT_RSS) {
		errno = EINVAL;
		return -1;
	}
	rl->rlim_cur = RLIM_INFINITY;
	rl->rlim_max = RLIM_INFINITY;
	return 0;
}

int setrlimit(int resource, const struct rlimit *rl)
{
	if (!rl || resource < 0 || resource > RLIMIT_RSS) {
		errno = EINVAL;
		return -1;
	}
	return 0;
}

int getpwuid_r(uid_t uid, struct passwd *pwd, char *buf, size_t len,
	       struct passwd **result)
{
	struct passwd *pw;

	(void)buf;
	(void)len;
	if (!pwd || !result) {
		errno = EINVAL;
		return EINVAL;
	}
	pw = getpwuid(uid);
	if (!pw) {
		*result = 0;
		return 0;
	}
	*pwd = *pw;
	*result = pwd;
	return 0;
}

int getpwnam_r(const char *name, struct passwd *pwd, char *buf, size_t len,
	       struct passwd **result)
{
	struct passwd *pw;

	(void)buf;
	(void)len;
	if (!name || !pwd || !result) {
		errno = EINVAL;
		return EINVAL;
	}
	pw = getpwnam(name);
	if (!pw) {
		*result = 0;
		return 0;
	}
	*pwd = *pw;
	*result = pwd;
	return 0;
}

int pthread_mutexattr_init(pthread_mutexattr_t *attr)
{
	if (!attr)
		return EINVAL;
	attr->type = PTHREAD_MUTEX_DEFAULT;
	return 0;
}

int pthread_mutexattr_destroy(pthread_mutexattr_t *attr)
{
	(void)attr;
	return 0;
}

int pthread_mutexattr_settype(pthread_mutexattr_t *attr, int type)
{
	if (!attr || (type != PTHREAD_MUTEX_NORMAL &&
		      type != PTHREAD_MUTEX_RECURSIVE &&
		      type != PTHREAD_MUTEX_ERRORCHECK))
		return EINVAL;
	attr->type = type;
	return 0;
}

int pthread_mutexattr_gettype(const pthread_mutexattr_t *attr, int *type)
{
	if (!attr || !type)
		return EINVAL;
	*type = attr->type;
	return 0;
}

int pthread_mutex_init(pthread_mutex_t *mutex, const pthread_mutexattr_t *attr)
{
	if (!mutex)
		return EINVAL;
	mutex->type = attr ? attr->type : PTHREAD_MUTEX_DEFAULT;
	mutex->locked = 0;
	mutex->count = 0;
	return 0;
}

int pthread_mutex_destroy(pthread_mutex_t *mutex)
{
	if (!mutex)
		return EINVAL;
	if (mutex->locked)
		return EBUSY;
	mutex->type = PTHREAD_MUTEX_DEFAULT;
	return 0;
}

int pthread_mutex_lock(pthread_mutex_t *mutex)
{
	if (!mutex)
		return EINVAL;
	if (mutex->locked) {
		if (mutex->type == PTHREAD_MUTEX_RECURSIVE) {
			mutex->count++;
			return 0;
		}
		return EDEADLK;
	}
	mutex->locked = 1;
	mutex->count = 1;
	return 0;
}

int pthread_mutex_trylock(pthread_mutex_t *mutex)
{
	if (!mutex)
		return EINVAL;
	if (mutex->locked) {
		if (mutex->type == PTHREAD_MUTEX_RECURSIVE) {
			mutex->count++;
			return 0;
		}
		return EBUSY;
	}
	mutex->locked = 1;
	mutex->count = 1;
	return 0;
}

int pthread_mutex_timedlock(pthread_mutex_t *mutex, const struct timespec *abstime)
{
	(void)abstime;
	return pthread_mutex_lock(mutex);
}

int pthread_mutex_unlock(pthread_mutex_t *mutex)
{
	if (!mutex)
		return EINVAL;
	if (!mutex->locked || mutex->count == 0)
		return EPERM;
	if (mutex->count > 1) {
		if (mutex->type != PTHREAD_MUTEX_RECURSIVE)
			return EPERM;
		mutex->count--;
		return 0;
	}
	mutex->count = 0;
	mutex->locked = 0;
	return 0;
}

int pthread_once(pthread_once_t *once, void (*init)(void))
{
	if (!once || !init)
		return EINVAL;
	if (!once->done) {
		once->done = 1;
		init();
	}
	return 0;
}

#define R9_PTHREAD_KEYS PTHREAD_KEYS_MAX
static struct {
	int used;
	void (*destructor)(void *);
	void *value;
} r9_pthread_keys[R9_PTHREAD_KEYS];

int pthread_key_create(pthread_key_t *key, void (*destructor)(void *))
{
	unsigned int i;

	if (!key)
		return EINVAL;
	for (i = 0; i < R9_PTHREAD_KEYS; i++) {
		if (!r9_pthread_keys[i].used) {
			r9_pthread_keys[i].used = 1;
			r9_pthread_keys[i].destructor = destructor;
			r9_pthread_keys[i].value = 0;
			*key = i;
			return 0;
		}
	}
	return EAGAIN;
}

int pthread_key_delete(pthread_key_t key)
{
	if (key >= R9_PTHREAD_KEYS || !r9_pthread_keys[key].used)
		return EINVAL;
	r9_pthread_keys[key].used = 0;
	r9_pthread_keys[key].destructor = 0;
	r9_pthread_keys[key].value = 0;
	return 0;
}

void *pthread_getspecific(pthread_key_t key)
{
	if (key >= R9_PTHREAD_KEYS || !r9_pthread_keys[key].used)
		return 0;
	return r9_pthread_keys[key].value;
}

int pthread_setspecific(pthread_key_t key, const void *value)
{
	if (key >= R9_PTHREAD_KEYS || !r9_pthread_keys[key].used)
		return EINVAL;
	r9_pthread_keys[key].value = (void *)value;
	return 0;
}

pthread_t pthread_self(void)
{
	return 1;
}

int pthread_equal(pthread_t a, pthread_t b)
{
	return a == b;
}
