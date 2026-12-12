/*
 * APEX's heap on r9.
 *
 * The ordinary path is Plan 9's brk_/sbrk heap with a boundary-tagged
 * first-fit free list.  An allocation at or above SEG_MIN is a segment
 * of r9's anonymous "shared" class, attached through the five-argument
 * segattach with a full 64-bit length; free releases its frames with
 * segfree and then detaches it.  There is no mmap path.
 */
#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "apex_r9.h"

extern void *sbrk(uint64_t);

#define ALIGNMENT 16U
#define SEG_MIN (256U * 1024U)
#define PAGE_SIZE 4096U

#define FLAG_FREE ((size_t)1)
#define FLAG_SEG ((size_t)2)

typedef struct Block Block;
struct Block {
	size_t size;
	size_t prev;
};

#define HDR_SIZE (sizeof(Block))
#define SIZE_MASK (~(size_t)(ALIGNMENT - 1))
#define BLOCK_SIZE(b) ((b)->size & SIZE_MASK)
#define BLOCK_NEXT(b) ((Block *)((char *)(b) + BLOCK_SIZE(b)))
#define BLOCK_PREV(b) ((b)->prev ? (Block *)((char *)(b) - (b)->prev) : 0)
#define BLOCK_DATA(b) ((void *)((char *)(b) + HDR_SIZE))

static Block *heap_first;
static Block *heap_last;

static size_t align_up(size_t n)
{
	return (n + ALIGNMENT - 1) & ~(size_t)(ALIGNMENT - 1);
}

static int in_heap(Block *b)
{
	return heap_first && b >= heap_first && b <= heap_last;
}

static void clear_free(Block *b)
{
	b->size &= ~FLAG_FREE;
}

static Block *heap_extend(size_t need)
{
	size_t chunk = need < 64U * 1024U ? 64U * 1024U : need;
	Block *b;
	void *p;

	chunk = align_up(chunk);
	p = sbrk(chunk);
	if (p == (void *)-1)
		return 0;
	if (heap_last && (heap_last->size & FLAG_FREE)) {
		heap_last->size = (BLOCK_SIZE(heap_last) + chunk) | FLAG_FREE;
		return heap_last;
	}
	b = (Block *)p;
	b->size = chunk | FLAG_FREE;
	b->prev = heap_last ? BLOCK_SIZE(heap_last) : 0;
	if (!heap_first)
		heap_first = b;
	heap_last = b;
	return b;
}

static void split_block(Block *b, size_t total)
{
	size_t size = BLOCK_SIZE(b);
	Block *rest;
	Block *after;

	if (size < total + HDR_SIZE + ALIGNMENT)
		return;
	rest = (Block *)((char *)b + total);
	rest->size = (size - total) | FLAG_FREE;
	rest->prev = total;
	b->size = total | (b->size & FLAG_SEG);
	if (b == heap_last) {
		heap_last = rest;
		return;
	}
	after = BLOCK_NEXT(rest);
	if (in_heap(after))
		after->prev = BLOCK_SIZE(rest);
}

static void *segment_alloc(size_t total)
{
	size_t len = align_up((total + PAGE_SIZE - 1) & ~(size_t)(PAGE_SIZE - 1));
	void *base = r9_segattach(0, "shared", 0, len, -1);
	Block *b;

	if (base == 0 || base == (void *)-1) {
		errno = ENOMEM;
		return 0;
	}
	b = (Block *)base;
	b->size = len | FLAG_SEG;
	b->prev = 0;
	return BLOCK_DATA(b);
}

static void segment_free(Block *b)
{
	size_t len = BLOCK_SIZE(b);
	segfree(b, len);
	segdetach(b);
}

void *malloc(size_t n)
{
	size_t total;
	Block *b;

	if (n == 0)
		n = 1;
	if (n > (size_t)-1 - HDR_SIZE - ALIGNMENT) {
		errno = ENOMEM;
		return 0;
	}
	total = align_up(n + HDR_SIZE);
	if (total >= SEG_MIN)
		return segment_alloc(total);

	for (b = heap_first; b; b = b == heap_last ? 0 : BLOCK_NEXT(b)) {
		if (!(b->size & FLAG_FREE) || BLOCK_SIZE(b) < total)
			continue;
		split_block(b, total);
		clear_free(b);
		return BLOCK_DATA(b);
	}
	b = heap_extend(total);
	if (!b)
		return segment_alloc(total);
	split_block(b, total);
	clear_free(b);
	return BLOCK_DATA(b);
}

void free(void *p)
{
	Block *b;
	Block *next;

	if (!p)
		return;
	b = (Block *)((char *)p - HDR_SIZE);
	if (b->size & FLAG_SEG) {
		segment_free(b);
		return;
	}
	if (!in_heap(b) || (b->size & FLAG_FREE))
		return;
	b->size |= FLAG_FREE;

	if (b != heap_last) {
		next = BLOCK_NEXT(b);
		if ((next->size & FLAG_FREE) && in_heap(next)) {
			b->size = (BLOCK_SIZE(b) + BLOCK_SIZE(next)) | FLAG_FREE;
			if (next == heap_last)
				heap_last = b;
			else
				BLOCK_NEXT(b)->prev = BLOCK_SIZE(b);
		}
	}
	if (b->prev) {
		next = BLOCK_PREV(b);
		if (in_heap(next) && (next->size & FLAG_FREE)) {
			next->size = (BLOCK_SIZE(next) + BLOCK_SIZE(b)) | FLAG_FREE;
			if (b == heap_last)
				heap_last = next;
			else
				BLOCK_NEXT(next)->prev = BLOCK_SIZE(next);
			b = next;
		}
	}
}

void *calloc(size_t nmemb, size_t size)
{
	size_t n;
	void *p;

	if (nmemb != 0 && size > (size_t)-1 / nmemb) {
		errno = ENOMEM;
		return 0;
	}
	n = nmemb * size;
	p = malloc(n);
	if (p)
		memset(p, 0, n);
	return p;
}

void *realloc(void *p, size_t n)
{
	Block *b;
	Block *next;
	size_t total;
	size_t old;
	void *newp;

	if (!p)
		return malloc(n);
	if (n == 0) {
		free(p);
		return 0;
	}
	b = (Block *)((char *)p - HDR_SIZE);
	if (b->size & FLAG_SEG) {
		old = BLOCK_SIZE(b) - HDR_SIZE;
		if (n <= old)
			return p;
		newp = malloc(n);
		if (!newp)
			return 0;
		memcpy(newp, p, old);
		free(p);
		return newp;
	}
	if (!in_heap(b))
		return 0;
	old = BLOCK_SIZE(b) - HDR_SIZE;
	if (n <= old) {
		if (!(b->size & FLAG_SEG)) {
			total = align_up(n + HDR_SIZE);
			split_block(b, total);
		}
		return p;
	}
	if (n > (size_t)-1 - HDR_SIZE - ALIGNMENT) {
		errno = ENOMEM;
		return 0;
	}
	total = align_up(n + HDR_SIZE);
	if (b != heap_last) {
		next = BLOCK_NEXT(b);
		if ((next->size & FLAG_FREE) &&
		    BLOCK_SIZE(b) + BLOCK_SIZE(next) >= total &&
		    in_heap(next)) {
			size_t combined = BLOCK_SIZE(b) + BLOCK_SIZE(next);
			b->size = combined | (b->size & FLAG_SEG);
			if (next == heap_last)
				heap_last = b;
			else
				BLOCK_NEXT(b)->prev = BLOCK_SIZE(b);
			split_block(b, total);
			return p;
		}
	}
	newp = malloc(n);
	if (!newp)
		return 0;
	memcpy(newp, p, old);
	free(p);
	return newp;
}
