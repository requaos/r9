/* plumber.c's helpers and fsys.c's addport, with proccreate recording the
 * argument vector a start or client action would exec. */
#include <u.h>
#include <libc.h>
#include <regexp.h>
#include <thread.h>
#include <plumb.h>
#include "src/plumber.h"

int printerrors = 1;
char **lastargv;

void
error(char *fmt, ...)
{
	char buf[512];
	va_list args;

	va_start(args, fmt);
	vseprint(buf, buf+sizeof buf, fmt, args);
	va_end(args);
	fprint(2, "plumber: %s\n", buf);
	exits("error");
}

void
parseerror(char *fmt, ...)
{
	char buf[512];
	va_list args;

	va_start(args, fmt);
	vseprint(buf, buf+sizeof buf, fmt, args);
	va_end(args);

	if(printerrors){
		printinputstack();
		fprint(2, "%s\n", buf);
	}
	do; while(popinput());
	lasterror = estrdup(buf);
	longjmp(parsejmp, 1);
}

void*
emalloc(long n)
{
	void *p;

	p = malloc(n);
	if(p == nil)
		error("malloc failed");
	memset(p, 0, n);
	return p;
}

void*
erealloc(void *p, long n)
{
	p = realloc(p, n);
	if(p == nil)
		error("realloc failed");
	return p;
}

char*
estrdup(char *s)
{
	char *t;

	t = strdup(s);
	if(t == nil)
		error("estrdup failed");
	return t;
}

void
addport(char *port)
{
	int i;

	if(port == nil)
		return;
	for(i=0; i<nports; i++)
		if(strcmp(port, ports[i]) == 0)
			return;
	if(nports+3 == 50){
		fprint(2, "plumb: too many ports; max %d\n", 50);
		return;
	}
	nports++;
	ports = erealloc(ports, nports*sizeof(char*));
	ports[nports-1] = estrdup(port);
}

int
proccreate(void (*f)(void*), void *arg, uint stack)
{
	USED(f);
	USED(stack);
	lastargv = arg;
	return 0;
}

void procexec(void *c, char *p, char **a) { USED(c); USED(p); USED(a); }
void threadexits(char *s) { USED(s); }
void threadexitsall(char *s) { exits(s); }
void setmalloctag(void *p, uintptr_t t) { USED(p); USED(t); }
uintptr_t getcallerpc(void *p) { USED(p); return 0; }
