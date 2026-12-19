/*
 * Minimal x86 cpuid.h floor for the freestanding APEX/r9 compiler-rt
 * builtins build (-nostdinc excludes the compiler resource headers).
 */
#ifndef APEX_CPUID_H
#define APEX_CPUID_H

#ifdef __cplusplus
extern "C" {
#endif

static inline void __apex_cpuid_leaf(unsigned int leaf, unsigned int subleaf,
				     unsigned int *eax, unsigned int *ebx,
				     unsigned int *ecx, unsigned int *edx)
{
	__asm__ __volatile__("cpuid"
			     : "=a"(*eax), "=b"(*ebx),
			       "=c"(*ecx), "=d"(*edx)
			     : "a"(leaf), "c"(subleaf));
}

static inline void __cpuid(unsigned int info[4], int level)
{
	__apex_cpuid_leaf((unsigned int)level, 0U, &info[0], &info[1],
			  &info[2], &info[3]);
}

static inline void __cpuidex(unsigned int info[4], int level, int count)
{
	__apex_cpuid_leaf((unsigned int)level, (unsigned int)count,
			  &info[0], &info[1], &info[2], &info[3]);
}

static inline unsigned int __get_cpuid_max(unsigned int ext,
					   unsigned int *sig)
{
	unsigned int a, b, c, d;

	__apex_cpuid_leaf(0U, 0U, &a, &b, &c, &d);
	if (ext == 0U) {
		if (sig)
			*sig = b;
		return a;
	}
	__apex_cpuid_leaf(0x80000000U, 0U, &a, &b, &c, &d);
	if (sig)
		*sig = b;
	return a;
}

static inline int __get_cpuid(unsigned int leaf, unsigned int *eax,
			      unsigned int *ebx, unsigned int *ecx,
			      unsigned int *edx)
{
	unsigned int max = __get_cpuid_max(0U, 0);

	if (leaf > max) {
		*eax = 0;
		*ebx = 0;
		*ecx = 0;
		*edx = 0;
		return 0;
	}
	__apex_cpuid_leaf(leaf, 0U, eax, ebx, ecx, edx);
	return 1;
}

static inline int __get_cpuid_count(unsigned int leaf, unsigned int subleaf,
				    unsigned int *eax, unsigned int *ebx,
				    unsigned int *ecx, unsigned int *edx)
{
	unsigned int max = __get_cpuid_max(0U, 0);

	if (leaf > max) {
		*eax = 0;
		*ebx = 0;
		*ecx = 0;
		*edx = 0;
		return 0;
	}
	__apex_cpuid_leaf(leaf, subleaf, eax, ebx, ecx, edx);
	return 1;
}

#ifdef __cplusplus
}
#endif

#endif /* APEX_CPUID_H */
