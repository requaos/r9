/*
 * APEX's aarch64 float.h.  The values are IEEE 754 binary64/binary128 for
 * the arm64 C ABI (long double is quad precision there).
 */
#ifndef _FLOAT_H
#define _FLOAT_H

#define FLT_ROUNDS 1
#define FLT_RADIX 2

#define FLT_DIG 6
#define FLT_EPSILON 1.19209290e-07
#define FLT_MANT_DIG 24
#define FLT_MAX 3.40282347e+38
#define FLT_MAX_10_EXP 38
#define FLT_MAX_EXP 128
#define FLT_MIN 1.17549435e-38
#define FLT_MIN_10_EXP -37
#define FLT_MIN_EXP -125

#define DBL_DIG 15
#define DBL_EPSILON 2.2204460492503131e-16
#define DBL_MANT_DIG 53
#define DBL_MAX 1.797693134862315708145e+308
#define DBL_MAX_10_EXP 308
#define DBL_MAX_EXP 1024
#define DBL_MIN 2.225073858507201383090233e-308
#define DBL_MIN_10_EXP -307
#define DBL_MIN_EXP -1021
#define DBL_HAS_SUBNORM 1
#define DBL_DECIMAL_DIG 17

#define LDBL_HAS_SUBNORM 1
#define LDBL_DECIMAL_DIG DECIMAL_DIG
#define LDBL_TRUE_MIN 6.47517511943802511092443895822764655e-4966L
#define LDBL_MIN 3.36210314311209350626267781732175260e-4932L
#define LDBL_MAX 1.18973149535723176508575932662800702e+4932L
#define LDBL_EPSILON 1.92592994438723585305597794258492732e-34L

#define LDBL_MANT_DIG 113
#define LDBL_MIN_EXP (-16381)
#define LDBL_MAX_EXP 16384
#define LDBL_DIG 33
#define LDBL_MIN_10_EXP (-4931)
#define LDBL_MAX_10_EXP 4932
#define DECIMAL_DIG 36

typedef union FPdbleword FPdbleword;
union FPdbleword {
	double x;
	struct {
		long lo;
		long hi;
	};
};

#ifdef _RESEARCH_SOURCE
/* aarch64 is little-endian IEEE; the dtoa family selects on this. */
#define IEEE_8087 1
#define Sudden_Underflow 1
#endif

#endif
