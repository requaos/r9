/*
 * APEX C smoke for r9: the C runtime surface Phase 15 promises.
 *
 * The host harness checks the linked ELF against r9's port::elf rules;
 * under r9 this program exercises the same calls at run time.
 */
#include <errno.h>
#include <fcntl.h>
#include <locale.h>
#include <math.h>
#include <pthread.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

extern long errstr(char *, long);
extern long pread(long, void *, long, long);
extern long pwrite(long, const void *, long, long);

static int failures;
static int once_calls;

#define CHECK(cond) \
	do { \
		if (!(cond)) { \
			fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
			failures++; \
		} \
	} while (0)

static int intcmp(const void *a, const void *b)
{
	const int *x = a;
	const int *y = b;
	return (*x > *y) - (*x < *y);
}

static void memory_smoke(void)
{
	unsigned char *p;
	unsigned char *q;
	unsigned char *big;
	size_t i;

	p = malloc(64);
	CHECK(p != 0);
	if (p) {
		for (i = 0; i < 64; i++)
			p[i] = (unsigned char)i;
		q = realloc(p, 256);
		CHECK(q != 0);
		if (q) {
			for (i = 0; i < 64; i++)
				CHECK(q[i] == (unsigned char)i);
			free(q);
		} else {
			free(p);
		}
	}
	printf("apex-c: malloc ok\n");
	p = calloc(32, 8);
	CHECK(p != 0);
	if (p) {
		for (i = 0; i < 32 * 8; i++)
			CHECK(p[i] == 0);
		free(p);
	}
	printf("apex-c: calloc ok\n");

	big = malloc(512 * 1024);
	CHECK(big != 0);
	if (big) {
		big[0] = 0x5a;
		big[512 * 1024 - 1] = 0xa5;
		CHECK(big[0] == 0x5a && big[512 * 1024 - 1] == 0xa5);
		q = realloc(big, 1024);
		CHECK(q != 0);
		if (q) {
			CHECK(q[0] == 0x5a);
			free(q);
		} else {
			free(big);
		}
	}
	printf("apex-c: realloc ok\n");

	/* The five-argument segattach/segfree path: >= 2 MiB. */
	big = malloc(2 * 1024 * 1024);
	CHECK(big != 0);
	if (big) {
		big[0] = 0x11;
		big[2 * 1024 * 1024 - 1] = 0x22;
		CHECK(big[0] == 0x11 && big[2 * 1024 * 1024 - 1] == 0x22);
		free(big);
	}
	printf("apex-c: segattach ok\n");
	printf("apex-c: free ok\n");
	printf("apex-c: alloc ok\n");
}

static void string_smoke(void)
{
	char a[32];
	char b[32];
	const char *s = "apex string";
	char *p;

	CHECK(strlen(s) == 11);
	CHECK(strcmp(s, "apex string") == 0);
	CHECK(strncmp(s, "apex", 4) == 0);
	CHECK(strchr(s, 's') == s + 5);
	CHECK(strstr(s, "string") == s + 5);
	CHECK(strcmp(strpbrk("hello world", "ow"), "o world") == 0);
	CHECK(strpbrk("hello", "xyz") == 0);
	memset(a, 0, sizeof a);
	strcpy(a, "hello");
	strcat(a, " ");
	strcat(a, "apex");
	CHECK(strcmp(a, "hello apex") == 0);
	memcpy(b, a, sizeof a);
	CHECK(memcmp(a, b, sizeof a) == 0);
	memmove(b + 1, b, 8);
	b[9] = 0;
	CHECK(strcmp(b, "hhello ap") == 0);
	p = strdup("copy");
	CHECK(p != 0 && strcmp(p, "copy") == 0);
	free(p);
	printf("apex-c: string ok\n");
}

static void stdio_smoke(void)
{
	char buf[128];
	FILE *f;

	CHECK(snprintf(buf, sizeof buf, "%s:%d:%ld", "apex", 42, strtol("17", 0, 10)) > 0);
	CHECK(strcmp(buf, "apex:42:17") == 0);
	printf("apex-c: snprintf ok\n");
	printf("printf %s %d %.2f\n", "ok", 42, 3.25);
	printf("apex-c: printf ok\n");
	fprintf(stderr, "fprintf %s\n", "ok");
	CHECK(write(1, "apex-c: write ok\n", 17) == 17);

	f = fopen("/dev/null", "w");
	CHECK(f != 0);
	if (f) {
		CHECK(fwrite("smoke", 1, 5, f) == 5);
		CHECK(fclose(f) == 0);
	}
	f = fopen("/dev/null", "r");
	CHECK(f != 0);
	if (f) {
		CHECK(fread(buf, 1, sizeof buf, f) == 0);
		CHECK(fclose(f) == 0);
	}
	printf("apex-c: stdio ok\n");
}

static void fd_smoke(void)
{
	int fd;
	int fds[2] = { -1, -1 };
	char buf[64];
	char path[256];

	fd = open("/dev/null", O_RDWR);
	CHECK(fd >= 0);
	if (fd >= 0) {
		CHECK(write(fd, "x", 1) == 1);
		CHECK(pwrite(fd, "y", 1, 0) == 1);
		CHECK(pread(fd, buf, 1, 0) == 0);
		CHECK(lseek(fd, 0, SEEK_SET) == 0);
		CHECK(close(fd) == 0);
	}

	CHECK(pipe(fds) == 0);
	if (fds[0] >= 0 && fds[1] >= 0) {
		CHECK(write(fds[1], "z", 1) == 1);
		CHECK(read(fds[0], buf, 1) == 1 && buf[0] == 'z');
		CHECK(dup(fds[0]) >= 0);
		CHECK(close(fds[0]) == 0);
		CHECK(close(fds[1]) == 0);
	}

	/* open/read/close a kernel file, and parse its contents. */
	fd = open("#c/pid", O_RDONLY);
	CHECK(fd >= 0);
	if (fd >= 0) {
		long n = read(fd, buf, sizeof buf - 1);
		CHECK(n > 0);
		if (n > 0) {
			buf[n] = 0;
			CHECK(strtol(buf, 0, 10) > 0);
		}
		CHECK(close(fd) == 0);
	}
	printf("apex-c: file ok\n");

	CHECK(getcwd(path, sizeof path) != 0 || errno != 0);

	fd = open("/definitely/not/here", O_RDONLY);
	CHECK(fd < 0);
	if (fd < 0) {
		CHECK(errno != 0);
		CHECK(errstr(buf, sizeof buf) >= 0);
	}
}

static void once_init(void)
{
	once_calls++;
}

static void posix_smoke(void)
{
	struct timespec ts;
	struct rlimit rl;
	struct rusage ru;
	pthread_mutex_t mtx = PTHREAD_MUTEX_INITIALIZER;
	pthread_once_t once = PTHREAD_ONCE_INIT;
	pthread_key_t key;
	int marker = 7;
	char cwd[1024];
	char resolved[1024];

	CHECK(clock_gettime(CLOCK_REALTIME, &ts) == 0);
	CHECK(ts.tv_nsec >= 0 && ts.tv_nsec < 1000000000L);
	CHECK(clock_getres(CLOCK_MONOTONIC, &ts) == 0);
	CHECK(getpagesize() == 4096);
	CHECK(sysconf(_SC_PAGESIZE) == 4096);
	CHECK(sysconf(_SC_PAGE_SIZE) == 4096);
	CHECK(sysconf(_SC_NPROCESSORS_ONLN) >= 1);
	CHECK(pthread_mutex_lock(&mtx) == 0);
	CHECK(pthread_mutex_unlock(&mtx) == 0);
	CHECK(pthread_mutex_destroy(&mtx) == 0);
	once_calls = 0;
	CHECK(pthread_once(&once, once_init) == 0);
	CHECK(pthread_once(&once, once_init) == 0);
	CHECK(once_calls == 1);
	CHECK(pthread_key_create(&key, 0) == 0);
	CHECK(pthread_setspecific(key, &marker) == 0);
	CHECK(pthread_getspecific(key) == &marker);
	CHECK(pthread_key_delete(key) == 0);
	CHECK(getrusage(RUSAGE_SELF, &ru) == 0);
	CHECK(getrlimit(RLIMIT_CORE, &rl) == 0);
	CHECK(rl.rlim_cur == RLIM_INFINITY);
	if (getcwd(cwd, sizeof cwd) != 0 && cwd[0])
		CHECK(realpath(cwd, resolved) != 0 && resolved[0] == '/');
	printf("apex-c: posix ok\n");
}

static void align_smoke(void)
{
	void *aligned = 0;
	unsigned char *p;
	unsigned char *a;
	size_t i;

	CHECK(posix_memalign(&aligned, 64, 100) == 0);
	CHECK(aligned != 0 && ((uintptr_t)aligned % 64) == 0);
	if (aligned) {
		memset(aligned, 0x3c, 100);
		CHECK(((unsigned char *)aligned)[0] == 0x3c &&
		      ((unsigned char *)aligned)[99] == 0x3c);
		free(aligned);
	}
	CHECK(posix_memalign(&aligned, 3, 16) == EINVAL);
	CHECK(posix_memalign(&aligned, 4, 16) == EINVAL);
	{
		void *small = 0;
		CHECK(posix_memalign(&small, sizeof(void *), 32) == 0);
		CHECK(small != 0 && ((uintptr_t)small % sizeof(void *)) == 0);
		free(small);
	}

	a = aligned_alloc(256, 1024);
	CHECK(a != 0 && ((uintptr_t)a % 256) == 0);
	if (a) {
		for (i = 0; i < 1024; i++)
			a[i] = (unsigned char)i;
		p = realloc(a, 2048);
		CHECK(p != 0);
		if (p) {
			for (i = 0; i < 1024; i++)
				CHECK(p[i] == (unsigned char)i);
			free(p);
		} else {
			free(a);
		}
	}
	/* A 1 MiB alignment crosses the segment threshold. */
	a = aligned_alloc(1024 * 1024, 4096);
	CHECK(a != 0 && ((uintptr_t)a % (1024 * 1024)) == 0);
	if (a) {
		a[0] = 0x7e;
		a[4095] = 0x81;
		CHECK(a[0] == 0x7e && a[4095] == 0x81);
		free(a);
	}
	printf("apex-c: align ok\n");
}

static void sort_smoke(void)
{
	int v[8] = { 7, 2, 5, 0, 4, 1, 6, 3 };
	int i;

	qsort(v, 8, sizeof v[0], intcmp);
	for (i = 0; i < 8; i++)
		CHECK(v[i] == i);
	CHECK(atoi("-13") == -13);
	CHECK(atol("2147483648") == 2147483648L);
	{
		char *end = 0;
		CHECK(strtod("2.5x", &end) == 2.5);
		CHECK(end && *end == 'x');
		CHECK(strtof("1.5", 0) == 1.5f);
		CHECK(strtold("3.25", 0) == 3.25L);
	}
	printf("apex-c: sort ok\n");
}


static jmp_buf misc_jmp;

static void misc_smoke(void)
{
	volatile int landed = 0;
	locale_t loc;
	int v;

	v = setjmp(misc_jmp);
	if (v == 0) {
		landed = 1;
		longjmp(misc_jmp, 42);
	}
	CHECK(v == 42 && landed == 1);
	CHECK(sqrt(9.0) == 3.0);
	CHECK(abs(-7) == 7);
	CHECK(round(2.6) == 3.0);
	CHECK(lround(2.6) == 3 && lround(-2.6) == -3);
	CHECK(logb(8.0) == 3.0);
	CHECK(rint(2.4) == 2.0);
	CHECK(log2(8.0) > 2.999 && log2(8.0) < 3.001);
	CHECK(log1p(0.0) == 0.0);
	loc = newlocale(LC_ALL_MASK, "C", 0);
	CHECK(loc != 0);
	if (loc) {
		CHECK(strtof_l("1.5", 0, loc) == 1.5f);
		CHECK(strtod_l("2.5", 0, loc) == 2.5);
		CHECK(toupper_l('a', loc) == 'A');
		CHECK(tolower_l('A', loc) == 'a');
		freelocale(loc);
	}
	printf("apex-c: misc ok\n");
}

int main(int argc, char **argv)
{
	memory_smoke();
	string_smoke();
	stdio_smoke();
	fd_smoke();
	posix_smoke();
	align_smoke();
	sort_smoke();
	misc_smoke();
	printf("apex c smoke: argc=%d argv0=%s failures=%d\n",
	       argc, argv && argv[0] ? argv[0] : "?", failures);
	fflush(stdout);
	exit(failures ? 1 : 0);
}
