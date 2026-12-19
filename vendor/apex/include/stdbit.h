/*
 * ISO C23 bit and byte utilities (<stdbit.h>).
 *
 * All functions are header-only over Clang's bit builtins, with explicit
 * zero-input guards so __builtin_clz/ctz never see a zero argument.
 */
#ifndef _STDBIT_H
#define _STDBIT_H

#include <stdbool.h>
#include <stddef.h>

#define __STDC_VERSION_STDBIT_H__ 202311L

#define __STDC_ENDIAN_LITTLE__ 123456789
#define __STDC_ENDIAN_BIG__ 987654321
#if defined(__BYTE_ORDER__) && defined(__ORDER_BIG_ENDIAN__) && \
	__BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
#define __STDC_ENDIAN_NATIVE__ __STDC_ENDIAN_BIG__
#else
#define __STDC_ENDIAN_NATIVE__ __STDC_ENDIAN_LITTLE__
#endif

#define __STDC_BIT_WIDTH(T) ((unsigned int)(sizeof(T) * 8))

#define __STDC_BIT_HELPERS(SFX, T, LZB, CTZB, POPB) \
static inline unsigned int __stdc_lz_##SFX(T x) \
{ \
	return x ? (unsigned int)(LZB) : __STDC_BIT_WIDTH(T); \
} \
static inline unsigned int __stdc_tz_##SFX(T x) \
{ \
	return x ? (unsigned int)(CTZB) : __STDC_BIT_WIDTH(T); \
} \
static inline unsigned int __stdc_pop_##SFX(T x) \
{ \
	return (unsigned int)(POPB); \
}

__STDC_BIT_HELPERS(uc, unsigned char,
	__builtin_clz((unsigned int)x) -
		(__STDC_BIT_WIDTH(unsigned int) - __STDC_BIT_WIDTH(unsigned char)),
	__builtin_ctz((unsigned int)x),
	__builtin_popcount((unsigned int)x))
__STDC_BIT_HELPERS(us, unsigned short,
	__builtin_clz((unsigned int)x) -
		(__STDC_BIT_WIDTH(unsigned int) - __STDC_BIT_WIDTH(unsigned short)),
	__builtin_ctz((unsigned int)x),
	__builtin_popcount((unsigned int)x))
__STDC_BIT_HELPERS(ui, unsigned int,
	__builtin_clz(x), __builtin_ctz(x), __builtin_popcount(x))
__STDC_BIT_HELPERS(ul, unsigned long,
	__builtin_clzl(x), __builtin_ctzl(x), __builtin_popcountl(x))
__STDC_BIT_HELPERS(ull, unsigned long long,
	__builtin_clzll(x), __builtin_ctzll(x), __builtin_popcountll(x))

#define __STDC_BIT_FAMILY(SFX, T) \
static inline unsigned int stdc_leading_zeros_##SFX(T x) \
{ \
	return __stdc_lz_##SFX(x); \
} \
static inline unsigned int stdc_leading_ones_##SFX(T x) \
{ \
	return __stdc_lz_##SFX((T)~x); \
} \
static inline unsigned int stdc_trailing_zeros_##SFX(T x) \
{ \
	return __stdc_tz_##SFX(x); \
} \
static inline unsigned int stdc_trailing_ones_##SFX(T x) \
{ \
	return __stdc_tz_##SFX((T)~x); \
} \
static inline unsigned int stdc_first_leading_zero_##SFX(T x) \
{ \
	return (T)~x ? __stdc_lz_##SFX((T)~x) + 1u : 0u; \
} \
static inline unsigned int stdc_first_leading_one_##SFX(T x) \
{ \
	return x ? __stdc_lz_##SFX(x) + 1u : 0u; \
} \
static inline unsigned int stdc_first_trailing_zero_##SFX(T x) \
{ \
	return (T)~x ? __stdc_tz_##SFX((T)~x) + 1u : 0u; \
} \
static inline unsigned int stdc_first_trailing_one_##SFX(T x) \
{ \
	return x ? __stdc_tz_##SFX(x) + 1u : 0u; \
} \
static inline unsigned int stdc_count_zeros_##SFX(T x) \
{ \
	return __stdc_pop_##SFX((T)~x); \
} \
static inline unsigned int stdc_count_ones_##SFX(T x) \
{ \
	return __stdc_pop_##SFX(x); \
} \
static inline bool stdc_has_single_bit_##SFX(T x) \
{ \
	return __stdc_pop_##SFX(x) == 1u; \
} \
static inline unsigned int stdc_bit_width_##SFX(T x) \
{ \
	return x ? __STDC_BIT_WIDTH(T) - __stdc_lz_##SFX(x) : 0u; \
} \
static inline T stdc_bit_floor_##SFX(T x) \
{ \
	return x ? (T)((T)1 << (__STDC_BIT_WIDTH(T) - __stdc_lz_##SFX(x) - 1u)) \
		 : (T)0; \
} \
static inline T stdc_bit_ceil_##SFX(T x) \
{ \
	unsigned int w; \
	if (x <= (T)1) \
		return (T)1; \
	w = __STDC_BIT_WIDTH(T) - __stdc_lz_##SFX((T)(x - 1u)); \
	if (w >= __STDC_BIT_WIDTH(T)) \
		return (T)0; \
	return (T)((T)1 << w); \
}

__STDC_BIT_FAMILY(uc, unsigned char)
__STDC_BIT_FAMILY(us, unsigned short)
__STDC_BIT_FAMILY(ui, unsigned int)
__STDC_BIT_FAMILY(ul, unsigned long)
__STDC_BIT_FAMILY(ull, unsigned long long)

#define __STDC_BIT_GENERIC(x, fn) \
	_Generic((x), \
		unsigned char: fn##_uc((x)), \
		unsigned short: fn##_us((x)), \
		unsigned int: fn##_ui((x)), \
		unsigned long: fn##_ul((x)), \
		unsigned long long: fn##_ull((x)), \
		signed char: fn##_uc((x)), \
		short: fn##_us((x)), \
		int: fn##_ui((x)), \
		long: fn##_ul((x)), \
		long long: fn##_ull((x)), \
		char: fn##_uc((x)), \
		_Bool: fn##_uc((x)))

#define stdc_leading_zeros(x) __STDC_BIT_GENERIC(x, stdc_leading_zeros)
#define stdc_leading_ones(x) __STDC_BIT_GENERIC(x, stdc_leading_ones)
#define stdc_trailing_zeros(x) __STDC_BIT_GENERIC(x, stdc_trailing_zeros)
#define stdc_trailing_ones(x) __STDC_BIT_GENERIC(x, stdc_trailing_ones)
#define stdc_first_leading_zero(x) \
	__STDC_BIT_GENERIC(x, stdc_first_leading_zero)
#define stdc_first_leading_one(x) \
	__STDC_BIT_GENERIC(x, stdc_first_leading_one)
#define stdc_first_trailing_zero(x) \
	__STDC_BIT_GENERIC(x, stdc_first_trailing_zero)
#define stdc_first_trailing_one(x) \
	__STDC_BIT_GENERIC(x, stdc_first_trailing_one)
#define stdc_count_zeros(x) __STDC_BIT_GENERIC(x, stdc_count_zeros)
#define stdc_count_ones(x) __STDC_BIT_GENERIC(x, stdc_count_ones)
#define stdc_has_single_bit(x) __STDC_BIT_GENERIC(x, stdc_has_single_bit)
#define stdc_bit_width(x) __STDC_BIT_GENERIC(x, stdc_bit_width)
#define stdc_bit_floor(x) __STDC_BIT_GENERIC(x, stdc_bit_floor)
#define stdc_bit_ceil(x) __STDC_BIT_GENERIC(x, stdc_bit_ceil)

#endif
