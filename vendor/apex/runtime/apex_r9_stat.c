/*
 * Plan 9 stat(5) conversion for APEX's dirstat/dirread.
 *
 * APEX expects the host libc to carry convM2D/convD2M/sizeD2M; r9's
 * kernel writes the same little-endian record as Plan 9.  The decoders
 * copy the four strings into the caller's buffer, as the donor does.
 */
#include <stdint.h>
#include <string.h>

#include "lib.h"
#include "dir.h"

#define STAT_FIXED 41U
#define STAT_STRINGS (STATFIXLEN - 4 * BIT16SZ)

static uint32_t g16(const unsigned char *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8;
}

static uint32_t g32(const unsigned char *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 |
	       (uint32_t)p[3] << 24;
}

static uint64_t g64(const unsigned char *p)
{
	return (uint64_t)g32(p) | (uint64_t)g32(p + 4) << 32;
}

static const char *dir_string(const char *s)
{
	return s ? s : "";
}

uint32_t sizeD2M(Dir *d)
{
	return STATFIXLEN + strlen(dir_string(d->name)) + strlen(dir_string(d->uid)) +
	       strlen(dir_string(d->gid)) + strlen(dir_string(d->muid));
}

uint32_t convM2D(unsigned char *buf, uint32_t nbuf, Dir *d, char *str)
{
	uint32_t size;
	uint32_t p;
	uint32_t end;
	int i;
	char *strings[4];

	if (nbuf < STATFIXLEN)
		return 0;
	size = g16(buf);
	if (size > nbuf - BIT16SZ || size < STAT_FIXED)
		return 0;
	end = BIT16SZ + size;

	d->type = (uint16_t)g16(buf + 2);
	d->dev = g32(buf + 4);
	d->qid.type = buf[8];
	d->qid.vers = g32(buf + 9);
	d->qid.path = g64(buf + 13);
	d->mode = g32(buf + 21);
	d->atime = g32(buf + 25);
	d->mtime = g32(buf + 29);
	d->length = (int64_t)g64(buf + 33);

	strings[0] = str;
	strings[1] = 0;
	strings[2] = 0;
	strings[3] = 0;
	p = STAT_STRINGS;
	for (i = 0; i < 4; i++) {
		uint32_t len;

		if (p + BIT16SZ > end)
			return 0;
		len = g16(buf + p);
		p += BIT16SZ;
		if (p + len > end)
			return 0;
		memcpy(str, buf + p, len);
		str[len] = 0;
		if (i == 0)
			strings[1] = str + len + 1;
		else if (i == 1)
			strings[2] = str + len + 1;
		else if (i == 2)
			strings[3] = str + len + 1;
		str += len + 1;
		p += len;
	}
	d->name = strings[0];
	d->uid = strings[1];
	d->gid = strings[2];
	d->muid = strings[3];
	if (p != end)
		return 0;
	return end;
}

uint32_t convD2M(Dir *d, unsigned char *buf, uint32_t nbuf)
{
	uint32_t size = sizeD2M(d);
	unsigned char *p;
	const char *fields[4];
	int i;

	if (nbuf < size)
		return BIT16SZ;
	PBIT16(buf, size - BIT16SZ);
	p = buf + BIT16SZ;
	PBIT16(p, d->type);
	p += BIT16SZ;
	PBIT32(p, d->dev);
	p += BIT32SZ;
	PBIT8(p, d->qid.type);
	p += BIT8SZ;
	PBIT32(p, d->qid.vers);
	p += BIT32SZ;
	PBIT64(p, d->qid.path);
	p += BIT64SZ;
	PBIT32(p, d->mode);
	p += BIT32SZ;
	PBIT32(p, d->atime);
	p += BIT32SZ;
	PBIT32(p, d->mtime);
	p += BIT32SZ;
	PBIT64(p, d->length);
	p += BIT64SZ;

	fields[0] = dir_string(d->name);
	fields[1] = dir_string(d->uid);
	fields[2] = dir_string(d->gid);
	fields[3] = dir_string(d->muid);
	for (i = 0; i < 4; i++) {
		uint32_t len = strlen(fields[i]);
		PBIT16(p, len);
		p += BIT16SZ;
		memcpy(p, fields[i], len);
		p += len;
	}
	return size;
}
