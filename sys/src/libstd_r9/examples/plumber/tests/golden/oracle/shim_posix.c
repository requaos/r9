/* The host side of the oracle: POSIX under Plan 9 names. */
#include <stdio.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include "inc/dir.h"

static char errbuf[128];

static void seterr(void) { snprintf(errbuf, sizeof errbuf, "%s", strerror(errno)); }

char*
vseprint(char *buf, char *e, char *fmt, va_list ap)
{
	int n;
	if(e <= buf)
		return buf;
	n = vsnprintf(buf, e-buf, fmt, ap);
	if(n < 0)
		n = 0;
	if(n >= e-buf)
		n = e-buf-1;
	return buf+n;
}

int
sprint(char *buf, char *fmt, ...)
{
	va_list ap; int n;
	va_start(ap, fmt);
	n = vsprintf(buf, fmt, ap);
	va_end(ap);
	return n;
}

int
snprint(char *buf, int len, char *fmt, ...)
{
	va_list ap; int n;
	va_start(ap, fmt);
	n = vsnprintf(buf, len, fmt, ap);
	va_end(ap);
	if(n >= len) n = len-1;
	return n;
}

int
fprint(int fd, char *fmt, ...)
{
	va_list ap; char buf[8192]; int n;
	va_start(ap, fmt);
	n = vsnprintf(buf, sizeof buf, fmt, ap);
	va_end(ap);
	if(n > (int)sizeof buf - 1) n = sizeof buf - 1;
	fflush(stdout);
	write(fd, buf, n);
	return n;
}

int
print(char *fmt, ...)
{
	va_list ap; int n;
	va_start(ap, fmt);
	n = vprintf(fmt, ap);
	va_end(ap);
	return n;
}

int p9open(char *name, int mode) { int fd = open(name, mode&3); if(fd < 0) seterr(); return fd; }
int p9create(char *name, int mode, unsigned long perm) { int fd = open(name, (mode&3)|O_CREAT|O_TRUNC, perm&0777); if(fd < 0) seterr(); return fd; }
int p9close(int fd) { return close(fd); }
long p9read(int fd, void *buf, long n) { return read(fd, buf, n); }
long p9write(int fd, void *buf, long n) { return write(fd, buf, n); }
long readn(int fd, void *buf, long n) { return read(fd, buf, n); }
int p9access(char *s, int m) { (void)m; return access(s, W_OK); }
int p9mount(int a, int b, char *c, int d, char *e) { (void)a; (void)b; (void)c; (void)d; (void)e; return -1; }
char* p9getenv(char *s) { char *v = getenv(s); return v ? strdup(v) : NULL; }

Dir*
dirstat(char *name)
{
	struct stat st;
	Dir *d;
	if(stat(name, &st) < 0){
		seterr();
		return NULL;
	}
	d = calloc(1, sizeof *d);
	d->mode = st.st_mode & 0777;
	if(S_ISDIR(st.st_mode))
		d->mode |= DMDIR;
	return d;
}

int errstr(char *buf, unsigned int n) { char tmp[128]; snprintf(tmp, sizeof tmp, "%s", errbuf); snprintf(errbuf, sizeof errbuf, "%s", buf); snprintf(buf, n, "%s", tmp); return 0; }
void rerrstr(char *buf, unsigned int n) { snprintf(buf, n, "%s", errbuf); }
void exits(char *s) { fflush(stdout); exit(s && *s ? 1 : 0); }
int rfork(int f) { (void)f; return 0; }
char *argv0;
char* p9getwd(char *buf, int n) { return getcwd(buf, n); }

typedef struct Biobuf { int fd; } Biobuf;
int Binit(Biobuf *b, int fd, int mode) { (void)mode; b->fd = fd; return 0; }
int Bgetc(Biobuf *b) { unsigned char c; if(read(b->fd, &c, 1) != 1) return -1; return c; }
int Bterm(Biobuf *b) { (void)b; return 0; }
