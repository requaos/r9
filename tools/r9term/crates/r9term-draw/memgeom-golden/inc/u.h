#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
typedef unsigned long ulong;
typedef unsigned char uchar;
typedef long long vlong;
typedef unsigned int uint;
typedef uintptr_t uintptr;
typedef unsigned short ushort;
#define nil ((void*)0)
#define USED(x) ((void)(x))
void p9qsort(void*, long, long, int(*)(void*, void*));
#define qsort p9qsort
