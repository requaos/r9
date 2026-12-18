/*
 * The raw r9 calls the APEX seam makes.  Kept in one place so the C
 * runtime files agree on r9's wider wire forms: five-argument segattach
 * (64-bit len, fd -1 for the anonymous classes), 64-bit segfree, and the
 * four-argument seek/pread/pwrite calls.
 */
#ifndef APEX_R9_H
#define APEX_R9_H

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

void *r9_segattach(long attr, const char *class, void *va, unsigned long len, long fd);
long segfree(void *va, unsigned long len);
long segdetach(void *addr);
long brk_(void *addr);
long pread(long fd, void *buf, long nbuf, long off);
long pwrite(long fd, const void *buf, long nbuf, long off);
long r9_seek(unsigned long *rv, long fd, long off, long base);
long fd2path(long fd, char *buf, long nbuf);
long nsec(void);
long errstr(char *buf, long nbuf);
void _exits(const char *msg);
void _syserrno(void);

#ifdef __cplusplus
}
#endif

#endif
