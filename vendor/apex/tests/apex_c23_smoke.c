/*
 * APEX C23 smoke for r9: language features, <stdckdint.h>, <stdbit.h>
 * and the C23 libc surface.  Built with clang -std=c23 for both targets.
 */
#include <assert.h>
#include <limits.h>
#include <stdbool.h>
#include <stdckdint.h>
#include <stddef.h>
#include <stdint.h>
#include <stdbit.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#if !defined(__STDC_VERSION__) || __STDC_VERSION__ < 202311L
#error "apex_c23_smoke requires -std=c23"
#endif

#ifdef bool
#error "C23 bool must not be a macro"
#endif
#ifdef true
#error "C23 true must not be a macro"
#endif
#ifdef false
#error "C23 false must not be a macro"
#endif
#ifdef static_assert
#error "C23 static_assert must not be a macro"
#endif

static_assert(BOOL_WIDTH == 1);
static_assert(CHAR_WIDTH == 8);
static_assert(SCHAR_WIDTH == 8);
static_assert(UCHAR_WIDTH == 8);
static_assert(SHRT_WIDTH == 16);
static_assert(USHRT_WIDTH == 16);
static_assert(INT_WIDTH == 32);
static_assert(UINT_WIDTH == 32);
static_assert(LONG_WIDTH == 64);
static_assert(ULONG_WIDTH == 64);
static_assert(LLONG_WIDTH == 64);
static_assert(ULLONG_WIDTH == 64);
static_assert(INT8_WIDTH == 8);
static_assert(UINT8_WIDTH == 8);
static_assert(INT16_WIDTH == 16);
static_assert(UINT16_WIDTH == 16);
static_assert(INT32_WIDTH == 32);
static_assert(UINT32_WIDTH == 32);
static_assert(INT64_WIDTH == 64);
static_assert(UINT64_WIDTH == 64);
static_assert(INTPTR_WIDTH == 64);
static_assert(UINTPTR_WIDTH == 64);
static_assert(SIZE_WIDTH == 64);
static_assert(PTRDIFF_WIDTH == 64);
static_assert(INTMAX_WIDTH == 64);
static_assert(UINTMAX_WIDTH == 64);
static_assert(BITINT_MAXWIDTH >= 64);

static const unsigned char embedded[] = {
#embed "apex_c23_embed.txt"
};

static int failures;

#define CHECK(cond) \
	do { \
		if (!(cond)) { \
			fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
			failures++; \
		} \
	} while (0)

struct pair {
	int a;
	long b;
};

static void language_smoke(void)
{
	constexpr int answer = 42;
	typeof(answer) typed = 7;
	nullptr_t np = nullptr;
	int *ptr = nullptr;
	bool flag = true;
	unsigned int binary = 0b1010'0110u;
	int sep = 1'000'000;
	int empty_arr[4] = {};
	struct pair pr = {};

	static_assert(true);
	static_assert(answer == 42);

	CHECK(answer == 42);
	CHECK(typed == 7);
	CHECK(np == nullptr);
	CHECK(ptr == nullptr);
	CHECK(flag == true && false == false);
	CHECK(binary == 0xa6u);
	CHECK(sep == 1000000);
	CHECK(empty_arr[0] == 0 && empty_arr[1] == 0 &&
	      empty_arr[2] == 0 && empty_arr[3] == 0);
	CHECK(pr.a == 0 && pr.b == 0);

	CHECK(sizeof(embedded) == 8);
	CHECK(embedded[0] == 'A' && embedded[1] == 'P' &&
	      embedded[2] == 'E' && embedded[3] == 'X' &&
	      embedded[4] == '-' && embedded[5] == 'C' &&
	      embedded[6] == '2' && embedded[7] == '3');
}

static void ckd_smoke(void)
{
	int r = 0;
	unsigned int ur = 0;
	long long lr = 0;

	CHECK(!ckd_add(&r, 20, 22) && r == 42);
	CHECK(ckd_add(&r, INT_MAX, 1));
	CHECK(!ckd_add(&ur, 1u, 2u) && ur == 3u);
	CHECK(ckd_add(&ur, UINT_MAX, 1u));
	CHECK(!ckd_mul(&lr, 1000000LL, 1000000LL) &&
	      lr == 1000000000000LL);
	CHECK(ckd_mul(&lr, LLONG_MAX, 2LL));
	CHECK(!ckd_sub(&r, 50, 8) && r == 42);
	CHECK(ckd_sub(&ur, 0u, 1u));
	CHECK(!ckd_sub(&lr, 100LL, 150LL) && lr == -50LL);
	CHECK(!ckd_mul(&r, 6, 7) && r == 42);
}

static void bit_smoke(void)
{
	CHECK(__STDC_VERSION_STDBIT_H__ == 202311L);
	CHECK(__STDC_ENDIAN_NATIVE__ == __STDC_ENDIAN_LITTLE__);
	CHECK(__STDC_ENDIAN_NATIVE__ != __STDC_ENDIAN_BIG__);

	CHECK(stdc_leading_zeros(0u) == 32u);
	CHECK(stdc_leading_zeros(1u) == 31u);
	CHECK(stdc_leading_zeros_uc(0) == 8u);
	CHECK(stdc_leading_zeros_ull(0) == 64u);
	CHECK(stdc_leading_ones_uc(0xf0u) == 4u);
	CHECK(stdc_leading_ones(0u) == 0u);
	CHECK(stdc_trailing_zeros(8u) == 3u);
	CHECK(stdc_trailing_zeros(0u) == 32u);
	CHECK(stdc_trailing_zeros_ull(0) == 64u);
	CHECK(stdc_trailing_ones_ui(0x7u) == 3u);
	CHECK(stdc_trailing_ones(0u) == 0u);

	CHECK(stdc_first_leading_one_ui(0x80000000u) == 1u);
	CHECK(stdc_first_leading_one_ui(0u) == 0u);
	CHECK(stdc_first_leading_zero_ui(0x7fffffffu) == 1u);
	CHECK(stdc_first_leading_zero_ui(0xffffffffu) == 0u);
	CHECK(stdc_first_trailing_one_ui(0x8u) == 4u);
	CHECK(stdc_first_trailing_one_ui(0u) == 0u);
	CHECK(stdc_first_trailing_zero_ui(0x7u) == 4u);
	CHECK(stdc_first_trailing_zero_ui(0xffffffffu) == 0u);

	CHECK(stdc_count_ones(0xf0f0u) == 8u);
	CHECK(stdc_count_ones(0u) == 0u);
	CHECK(stdc_count_zeros(0u) == 32u);
	CHECK(stdc_count_zeros(0xffffffffu) == 0u);
	CHECK(stdc_has_single_bit(16u));
	CHECK(!stdc_has_single_bit(0u));
	CHECK(!stdc_has_single_bit(3u));
	CHECK(stdc_has_single_bit_uc(0x80u));

	CHECK(stdc_bit_width(0u) == 0u);
	CHECK(stdc_bit_width(1u) == 1u);
	CHECK(stdc_bit_width(0x8000u) == 16u);
	CHECK(stdc_bit_floor(0u) == 0u);
	CHECK(stdc_bit_floor(17u) == 16u);
	CHECK(stdc_bit_ceil(0u) == 1u);
	CHECK(stdc_bit_ceil(16u) == 16u);
	CHECK(stdc_bit_ceil(17u) == 32u);
	CHECK(stdc_bit_ceil_uc(65) == 128u);
	CHECK(stdc_bit_ceil_uc(128) == 128u);
}

static void libc_smoke(void)
{
	unsigned char secret[17];
	unsigned char *exp;
	void *aligned;
	void *small;
	size_t i;
	size_t m;
	char d[8];
	char *end;
	char *dup;
	char *ndup;
	struct timespec ts = {};
	struct timespec res = {};
	struct tm tm = {};
	unsigned int sval = 0;
	unsigned int ival = 0;
	unsigned char sv8 = 0;

	exp = memset(secret, 0xa5, sizeof secret);
	CHECK(exp == secret);
	CHECK(memset_explicit(secret, 0, sizeof secret) == secret);
	for (i = 0; i < sizeof secret; i++)
		CHECK(secret[i] == 0);

	memset(d, 0, sizeof d);
	end = memccpy(d, "abc", 'b', 3);
	CHECK(end == d + 2 && d[0] == 'a' && d[1] == 'b' && d[2] == 0);
	CHECK(memccpy(d, "xyz", 'q', 3) == NULL);
	CHECK(d[0] == 'x' && d[1] == 'y' && d[2] == 'z');

	aligned = aligned_alloc(64, 128);
	CHECK(aligned != NULL);
	if (aligned) {
		m = memalignment(aligned);
		CHECK(m >= 64 && (m & (m - 1)) == 0);
		free_aligned_sized(aligned, 64, 128);
	}
	small = malloc(32);
	CHECK(small != NULL);
	if (small) {
		m = memalignment(small);
		CHECK(m >= sizeof(void *) && (m & (m - 1)) == 0);
		free_sized(small, 32);
	}
	CHECK(memalignment(NULL) == 0);
	free_sized(NULL, 0);
	free_aligned_sized(NULL, 64, 0);

	CHECK(strtol("0b10110", NULL, 0) == 22);
	CHECK(strtoul("0B1111", NULL, 2) == 15);
	CHECK(strtol("0b10110", NULL, 2) == 22);
	CHECK(strtoul("0B1111", NULL, 0) == 15);
	CHECK(strtol("0755", NULL, 0) == 493);
	CHECK(strtol("-0x1f", NULL, 0) == -31);

	dup = strdup("c23");
	CHECK(dup != NULL && strcmp(dup, "c23") == 0);
	free(dup);
	ndup = strndup("abcdef", 3);
	CHECK(ndup != NULL && strcmp(ndup, "abc") == 0);
	free(ndup);

	CHECK(timespec_get(&ts, TIME_UTC) == TIME_UTC);
	CHECK(ts.tv_sec >= 0 && ts.tv_nsec >= 0 && ts.tv_nsec < 1000000000L);
	CHECK(timespec_get(&ts, TIME_MONOTONIC) == TIME_MONOTONIC);
	CHECK(timespec_getres(&res, TIME_UTC) == TIME_UTC);
	CHECK(res.tv_sec >= 0 && res.tv_nsec > 0);
	CHECK(timespec_getres(&res, TIME_MONOTONIC) == TIME_MONOTONIC);

	tm.tm_year = 70;
	tm.tm_mon = 0;
	tm.tm_mday = 1;
	CHECK(timegm(&tm) == (time_t)0);
	CHECK(tm.tm_wday == 4 && tm.tm_yday == 0);

	tm = (struct tm){};
	tm.tm_year = 124;
	tm.tm_mon = 0;
	tm.tm_mday = 1;
	CHECK(timegm(&tm) == (time_t)1704067200LL);
	CHECK(tm.tm_wday == 1 && tm.tm_yday == 0);

	CHECK(sscanf("10110", "%b", &sval) == 1 && sval == 22);
	CHECK(sscanf("0b1111", "%b", &sval) == 1 && sval == 15);
	CHECK(sscanf("0b10110", "%i", &ival) == 1 && ival == 22);
	CHECK(sscanf("255", "%w8u", &sv8) == 1 && sv8 == 255);
}

static void stdio_smoke(void)
{
	char buf[128];
	uint32_t u32 = 4000000000u;
	uint64_t u64 = 0x123456789abcdef0ULL;
	uint_fast32_t uf32 = 123u;
	int8_t s8 = -5;
	uint8_t u8 = 200;

	CHECK(snprintf(buf, sizeof buf, "%b", 22u) == 5);
	CHECK(strcmp(buf, "10110") == 0);
	CHECK(snprintf(buf, sizeof buf, "%#B", 11u) == 6);
	CHECK(strcmp(buf, "0B1011") == 0);
	CHECK(snprintf(buf, sizeof buf, "%08b", 5u) == 8);
	CHECK(strcmp(buf, "00000101") == 0);
	CHECK(snprintf(buf, sizeof buf, "%.6b", 5u) == 6);
	CHECK(strcmp(buf, "000101") == 0);
	CHECK(snprintf(buf, sizeof buf, "%#010b", 5u) == 10);
	CHECK(strcmp(buf, "0b00000101") == 0);
	CHECK(snprintf(buf, sizeof buf, "%w32u", u32) == 10);
	CHECK(strcmp(buf, "4000000000") == 0);
	CHECK(snprintf(buf, sizeof buf, "%w64x", u64) == 16);
	CHECK(strcmp(buf, "123456789abcdef0") == 0);
	CHECK(snprintf(buf, sizeof buf, "%w8d", s8) == 2);
	CHECK(strcmp(buf, "-5") == 0);
	CHECK(snprintf(buf, sizeof buf, "%w8u", u8) == 3);
	CHECK(strcmp(buf, "200") == 0);
	CHECK(snprintf(buf, sizeof buf, "%wf32u", uf32) == 3);
	CHECK(strcmp(buf, "123") == 0);
}

int main(void)
{
	language_smoke();
	ckd_smoke();
	bit_smoke();
	libc_smoke();
	stdio_smoke();
	printf("APEX-C23-SMOKE %s\n", failures ? "FAIL" : "PASS");
	fflush(stdout);
	return failures ? 1 : 0;
}
