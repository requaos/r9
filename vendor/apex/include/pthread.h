/*
 * Minimal single-threaded pthread surface for the freestanding APEX/r9
 * runtime.  LLVM Support and C++17 std::mutex/call_once need the mutex,
 * once and TLS-key primitives; r9 stage-0 tools are single-threaded, so
 * there is one implicit thread and no pthread_create().
 */
#ifndef __PTHREAD_H
#define __PTHREAD_H

#include <stddef.h>
#include <sys/types.h>
#include <time.h>

#ifndef PTHREAD_KEYS_MAX
#define PTHREAD_KEYS_MAX 128
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef unsigned long pthread_t;

typedef struct {
	int type;
} pthread_mutexattr_t;

typedef struct {
	int type;
	int locked;
	unsigned int count;
} pthread_mutex_t;

#define PTHREAD_MUTEX_NORMAL 0
#define PTHREAD_MUTEX_RECURSIVE 1
#define PTHREAD_MUTEX_ERRORCHECK 2
#define PTHREAD_MUTEX_DEFAULT PTHREAD_MUTEX_NORMAL

#define PTHREAD_MUTEX_INITIALIZER { PTHREAD_MUTEX_NORMAL, 0, 0 }
#define PTHREAD_RECURSIVE_MUTEX_INITIALIZER { PTHREAD_MUTEX_RECURSIVE, 0, 0 }

typedef struct {
	int done;
} pthread_once_t;

#define PTHREAD_ONCE_INIT { 0 }

typedef unsigned int pthread_key_t;

extern int pthread_mutexattr_init(pthread_mutexattr_t *);
extern int pthread_mutexattr_destroy(pthread_mutexattr_t *);
extern int pthread_mutexattr_settype(pthread_mutexattr_t *, int);
extern int pthread_mutexattr_gettype(const pthread_mutexattr_t *, int *);
extern int pthread_mutex_init(pthread_mutex_t *, const pthread_mutexattr_t *);
extern int pthread_mutex_destroy(pthread_mutex_t *);
extern int pthread_mutex_lock(pthread_mutex_t *);
extern int pthread_mutex_trylock(pthread_mutex_t *);
extern int pthread_mutex_timedlock(pthread_mutex_t *, const struct timespec *);
extern int pthread_mutex_unlock(pthread_mutex_t *);

extern int pthread_once(pthread_once_t *, void (*)(void));
extern int pthread_key_create(pthread_key_t *, void (*)(void *));
extern int pthread_key_delete(pthread_key_t);
extern void *pthread_getspecific(pthread_key_t);
extern int pthread_setspecific(pthread_key_t, const void *);

extern pthread_t pthread_self(void);
extern int pthread_equal(pthread_t, pthread_t);

#ifdef __cplusplus
}
#endif

#endif /* __PTHREAD_H */
