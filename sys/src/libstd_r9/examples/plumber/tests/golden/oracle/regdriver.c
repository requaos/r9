/* libregexp oracle: each case line is 'pattern text bol' (pattern and text
 * hex); the answer is the compile error, or the ten subexpressions as byte
 * offsets into the text. */
#include <u.h>
#include <libc.h>
#include <regexp.h>
#include "hex.h"

static jmp_buf kaboom;
static char msg[256];

void
regerror(char *s)
{
	snprint(msg, sizeof msg, "%s", s);
	longjmp(kaboom, 1);
}

static char line[1<<16], pat[1<<15], text[1<<15];

int
main(int argc, char **argv)
{
	int f, i, bol;
	char *p;
	Reprog *re;
	Resub rs[10];

	if(argc < 2)
		exits("usage");
	f = open(argv[1], OREAD);
	while(readline(f, line, sizeof line) >= 0){
		p = line;
		unhex(p, pat);
		p = strchr(p, ' ') + 1;
		unhex(p, text);
		p = strchr(p, ' ') + 1;
		bol = atoi(p);
		if(setjmp(kaboom)){
			print("err ");
			phex(msg, -1);
			print("\n");
			continue;
		}
		re = regcomp(pat);
		memset(rs, 0, sizeof rs);
		if(!regexec(re, text+bol, rs, 10)){
			print("nomatch\n");
			free(re);
			continue;
		}
		print("match");
		for(i=0; i<10; i++){
			if(rs[i].sp == nil)
				print(" -");
			else if(rs[i].ep == nil)
				print(" %d,-", (int)(rs[i].sp-text));
			else
				print(" %d,%d", (int)(rs[i].sp-text), (int)(rs[i].ep-text));
		}
		print("\n");
		free(re);
	}
	exits(nil);
	return 0;
}
