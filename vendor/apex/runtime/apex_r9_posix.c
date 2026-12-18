/*
 * POSIX and C++17 support shims for the r9 APEX runtime.
 *
 * LLVM's Support library and rust-lld need clock_gettime, realpath,
 * getpagesize, pthread mutex/once/TLS keys, getrusage, getrlimit and
 * the reentrant passwd lookups.  Everything here is layered on the
 * existing r9 syscalls and APEX's libc; no new syscalls are added and
 * r9 stage-0 tools stay single-threaded.
 */
#include <errno.h>
#include <fcntl.h>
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
