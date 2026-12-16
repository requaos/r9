#ifndef ORACLE_U_H
#define ORACLE_U_H
#include <stddef.h>
#include <stdint.h>
#include <setjmp.h>
#include <stdarg.h>
#include <string.h>
#include <stdlib.h>
#include <assert.h>
typedef unsigned char uchar;
typedef unsigned short ushort;
typedef unsigned int uint;
typedef unsigned long ulong;
typedef long long vlong;
typedef unsigned long long uvlong;
typedef unsigned int Rune;
#define nil ((void*)0)
#define USED(x) ((void)(x))
#define SET(x) ((x)=0)
#define nelem(x) (sizeof(x)/sizeof((x)[0]))
#endif
