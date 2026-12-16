#ifndef ORACLE_LIBC_H
#define ORACLE_LIBC_H
#include "u.h"
#include "dir.h"
enum { UTFmax = 4, Runesync = 0x80, Runeself = 0x80, Runeerror = 0xFFFD, Runemax = 0x10FFFF };
#define ERRMAX 128
#define OREAD 0
#define OWRITE 1
#define ORDWR 2
#define OEXEC 3
#define OTRUNC 16
#define OCEXEC 32
#define ORCLOSE 64
#define RFFDG (1<<2)
#define AWRITE 2
#define MREPL 0
#define access p9access
#define mount p9mount
#define write p9write
int access(char*, int);
int mount(int, int, char*, int, char*);
long write(int, void*, long);
long readn(int, void*, long);
#define atoi p9atoi
#define atol p9atol
#define open p9open
#define create p9create
#define close p9close
#define read p9read
#define getenv p9getenv
int atoi(char*);
long atol(char*);
int chartorune(Rune*, char*);
int runetochar(char*, Rune*);
int runelen(long);
int runenlen(Rune*, int);
int fullrune(char*, int);
char* utfrune(char*, long);
char* cleanname(char*);
int tokenize(char*, char**, int);
int gettokens(char*, char**, int, char*);
int print(char*, ...);
int fprint(int, char*, ...);
int sprint(char*, char*, ...);
int snprint(char*, int, char*, ...);
char* vseprint(char*, char*, char*, va_list);
int open(char*, int);
int create(char*, int, ulong);
int close(int);
long read(int, void*, long);
char* getenv(char*);
Dir* dirstat(char*);
int rfork(int);
void exits(char*);
int errstr(char*, uint);
void rerrstr(char*, uint);
void setmalloctag(void*, uintptr_t);
uintptr_t getcallerpc(void*);
#define getwd p9getwd
char* getwd(char*, int);

extern char *argv0;
#define	ARGBEGIN	for((argv0||(argv0=*argv)),argv++,argc--;\
			    argv[0] && argv[0][0]=='-' && argv[0][1];\
			    argc--, argv++) {\
				char *_args, *_argt;\
				Rune _argc;\
				_args = &argv[0][1];\
				if(_args[0]=='-' && _args[1]==0){\
					argc--; argv++; break;\
				}\
				_argc = 0;\
				while(*_args && (_args += chartorune(&_argc, _args)))\
				switch(_argc)
#define	ARGEND		SET(_argt);USED(_argt);USED(_argc);USED(_args);}USED(argv);USED(argc);
#define	ARGF()		(_argt=_args, _args="",\
				(*_argt? _argt: argv[1]? (argc--, *++argv): 0))
#endif
