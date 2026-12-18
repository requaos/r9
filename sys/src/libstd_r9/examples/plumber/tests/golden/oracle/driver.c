/* The plumbing oracle: Harvey's libplumb, rules.c and match.c, compiled for
 * the host, answering the case files the r9 plumber's golden tests replay.
 *
 *	driver mesg <cases>	each line a packed message (hex)
 *	driver attr <cases>	each line an attribute line (hex)
 *	driver rules <file> <cases>	the rules file, then each line a message (hex)
 *	driver write <cases>	each line a chunk written to rules (hex), '-' a
 *				close, 'T' an open with OTRUNC
 */
#include <u.h>
#include <libc.h>
#include <regexp.h>
#include <thread.h>
#include <plumb.h>
#include "src/plumber.h"
#include "hex.h"

extern int printerrors;
extern char **lastargv;
int dup2(int, int);
int dup(int);

void
makeports(Ruleset *rules[])
{
	int i;

	for(i=0; rules[i]; i++)
		addport(rules[i]->port);
}

static void
pattrs(Plumbattr *a)
{
	print("[");
	for(; a; a=a->next){
		phex(a->name, -1);
		print(":");
		phex(a->value, -1);
		if(a->next)
			print(",");
	}
	print("]");
}

static void
pmsg(Plumbmsg *m)
{
	char *p;
	int n;

	print("src=");
	phex(m->src, -1);
	print(" dst=");
	phex(m->dst, -1);
	print(" wdir=");
	phex(m->wdir, -1);
	print(" type=");
	phex(m->type, -1);
	print(" attr=");
	pattrs(m->attr);
	print(" data=");
	phex(m->data, m->ndata);
	p = plumbpack(m, &n);
	print(" pack=");
	phex(p, n);
	free(p);
}

static char buf[1<<20], bin[1<<19];

static void
mesg(int f)
{
	Plumbmsg *m;
	int n, more;

	while(readline(f, buf, sizeof buf) >= 0){
		n = unhex(buf, bin);
		m = plumbunpackpartial(bin, n, &more);
		if(m == nil){
			print("none more=%d\n", more);
			continue;
		}
		print("msg ");
		pmsg(m);
		print("\n");
		plumbfree(m);
	}
}

static void
attr(int f)
{
	Plumbattr *a;
	char *p;

	while(readline(f, buf, sizeof buf) >= 0){
		unhex(buf, bin);
		a = plumbunpackattr(bin);
		print("attr ");
		pattrs(a);
		p = plumbpackattr(a);
		print(" pack=");
		phex(p, -1);
		print("\n");
	}
}

static void
dumprules(void)
{
	char *p;

	p = printrules();
	print("rules ");
	phex(p, -1);
	print("\n");
	free(p);
}

static void
rulesmode(char *file, int f)
{
	int fd, n, i, saved;
	Plumbmsg *m;
	Exec *e;
	char *err, **av;

	user = "glenda";
	home = "/usr/glenda";
	fd = open(file, OREAD);
	if(fd < 0){
		print("noopen\n");
		return;
	}
	saved = dup(2);
	dup2(1, 2);
	if(setjmp(parsejmp)){
		dup2(saved, 2);
		print("parseerror ");
		phex(lasterror, -1);
		print("\n");
		return;
	}
	rules = readrules(file, fd);
	dup2(saved, 2);
	printerrors = 0;
	makeports(rules);
	dumprules();
	while(readline(f, buf, sizeof buf) >= 0){
		n = unhex(buf, bin);
		m = plumbunpack(bin, n);
		if(m == nil){
			print("badmsg\n");
			continue;
		}
		e = nil;
		for(i=0; rules[i]; i++)
			if((e=matchruleset(m, rules[i])) != nil)
				break;
		if(e == nil){
			print("nomatch ");
			pmsg(m);
			print("\n");
			plumbfree(m);
			continue;
		}
		print("match %d ", i);
		pmsg(m);
		print("\n");
		lastargv = nil;
		err = startup(rules[i], e);
		print("start err=");
		phex(err, -1);
		print(" hold=%d argv=[", e->holdforclient);
		for(av=lastargv; av && *av; av++){
			phex(*av, -1);
			if(av[1])
				print(",");
		}
		print("]\n");
		freeexec(e);
		plumbfree(m);
	}
}

static void
writemode(int f)
{
	int n;
	char *err;

	rules = emalloc(sizeof(Ruleset*));
	printerrors = 0;
	while(readline(f, buf, sizeof buf) >= 0){
		if(strcmp(buf, "-") == 0)
			err = writerules(nil, 0);
		else if(strcmp(buf, "T") == 0){
			err = writerules(nil, 0);
			rules[0] = nil;
		}else{
			n = unhex(buf, bin);
			err = writerules(bin, n);
		}
		print("write err=");
		phex(err, -1);
		print(" ports=");
		for(n=0; n<nports; n++){
			phex(ports[n], -1);
			if(n+1 < nports)
				print(",");
		}
		print("\n");
		dumprules();
	}
}

int
main(int argc, char **argv)
{
	if(argc < 3)
		exits("usage");
	if(strcmp(argv[1], "mesg") == 0)
		mesg(open(argv[2], OREAD));
	else if(strcmp(argv[1], "attr") == 0)
		attr(open(argv[2], OREAD));
	else if(strcmp(argv[1], "rules") == 0 && argc > 3)
		rulesmode(argv[2], open(argv[3], OREAD));
	else if(strcmp(argv[1], "write") == 0)
		writemode(open(argv[2], OREAD));
	else
		exits("usage");
	exits(nil);
	return 0;
}
