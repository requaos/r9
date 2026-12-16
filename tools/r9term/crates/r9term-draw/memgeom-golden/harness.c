/* Golden-raster harness: Harvey libmemdraw geometry over a raster model. */
#include <u.h>
#include <libc.h>
#include <draw.h>
#include <memdraw.h>

Point ZP;
Point Pt(int x, int y) { Point p = {x, y}; return p; }
Rectangle Rect(int a, int b, int c, int d) { Rectangle r = {{a, b}, {c, d}}; return r; }
Rectangle Rpt(Point a, Point b) { Rectangle r = {a, b}; return r; }
Point addpt(Point a, Point b) { return Pt(a.x + b.x, a.y + b.y); }
Point subpt(Point a, Point b) { return Pt(a.x - b.x, a.y - b.y); }
Point mulpt(Point a, int b) { return Pt(a.x * b, a.y * b); }
Rectangle rectsubpt(Rectangle r, Point p) { return Rpt(subpt(r.min, p), subpt(r.max, p)); }
Rectangle insetrect(Rectangle r, int n) { return Rect(r.min.x + n, r.min.y + n, r.max.x - n, r.max.y - n); }
Rectangle canonrect(Rectangle r) {
	int t;
	if(r.max.x < r.min.x) { t = r.min.x; r.min.x = r.max.x; r.max.x = t; }
	if(r.max.y < r.min.y) { t = r.min.y; r.min.y = r.max.y; r.max.y = t; }
	return r;
}
int rectclip(Rectangle *rp, Rectangle b) {
	Rectangle *bp = &b;
	if((rp->min.x<bp->max.x && bp->min.x<rp->max.x &&
	    rp->min.y<bp->max.y && bp->min.y<rp->max.y)==0)
		return 0;
	if(rp->min.x < bp->min.x) rp->min.x = bp->min.x;
	if(rp->min.y < bp->min.y) rp->min.y = bp->min.y;
	if(rp->max.x > bp->max.x) rp->max.x = bp->max.x;
	if(rp->max.y > bp->max.y) rp->max.y = bp->max.y;
	return 1;
}
static int drawreplxy(int min, int max, int x) {
	int sx = (x - min) % (max - min);
	if(sx < 0) sx += max - min;
	return sx + min;
}

static Memimage opaque;
static uint32_t opaquepx = 1;
Memimage *memopaque = &opaque;

Memimage* allocmemimage(Rectangle r, ulong chan) {
	Memimage *i = calloc(1, sizeof *i);
	long n = (long)(r.max.x - r.min.x) * (r.max.y - r.min.y);
	i->r = r; i->clipr = r; i->chan = chan; i->kind = KBITS;
	i->px = calloc(n > 0 ? n : 1, 4);
	return i;
}
void freememimage(Memimage *i) { if(i) { free(i->px); free(i); } }
void memfillcolor(Memimage *i, ulong v) {
	long n = (long)(i->r.max.x - i->r.min.x) * (i->r.max.y - i->r.min.y);
	for(long k = 0; k < n; k++) i->px[k] = v ? 1 : 0;
}

static uint32_t pattern(int x, int y) { return 0x01000000u | ((uint32_t)(x & 0xFFF) << 12) | (uint32_t)(y & 0xFFF); }

static uint32_t *at(Memimage *i, int x, int y) {
	return &i->px[(long)(y - i->r.min.y) * (i->r.max.x - i->r.min.x) + (x - i->r.min.x)];
}

static uint32_t srcval(Memimage *s, int x, int y) {
	if(s->flags & Frepl) { x = drawreplxy(s->r.min.x, s->r.max.x, x); y = drawreplxy(s->r.min.y, s->r.max.y, y); }
	if(s->kind == KSRC) return pattern(x, y);
	return *at(s, x, y);
}

/* libmemdraw draw.c drawclip (228-300). */
static int drawclip(Memimage *dst, Rectangle *r, Memimage *src, Point *p0, Memimage *mask, Point *p1, Rectangle *sr, Rectangle *mr) {
	Point rmin, delta;
	int splitcoords;
	Rectangle omr;

	if(r->min.x>=r->max.x || r->min.y>=r->max.y)
		return 0;
	splitcoords = (p0->x!=p1->x) || (p0->y!=p1->y);
	rmin = r->min;
	if(!rectclip(r, dst->r) || !rectclip(r, dst->clipr))
		return 0;
	p1->x += r->min.x-rmin.x;
	p1->y += r->min.y-rmin.y;
	p0->x += r->min.x-rmin.x;
	p0->y += r->min.y-rmin.y;
	sr->min = *p0;
	sr->max.x = p0->x+(r->max.x-r->min.x);
	sr->max.y = p0->y+(r->max.y-r->min.y);
	if(!(src->flags&Frepl) && !rectclip(sr, src->r))
		return 0;
	if(!rectclip(sr, src->clipr))
		return 0;
	if(splitcoords){
		p1->x += sr->min.x-p0->x;
		p1->y += sr->min.y-p0->y;
		mr->min = *p1;
		mr->max.x = p1->x+(sr->max.x-sr->min.x);
		mr->max.y = p1->y+(sr->max.y-sr->min.y);
		omr = *mr;
		if(!(mask->flags&Frepl) && !rectclip(mr, mask->r))
			return 0;
		if(!rectclip(mr, mask->clipr))
			return 0;
		sr->min.x += mr->min.x-omr.min.x;
		sr->min.y += mr->min.y-omr.min.y;
		sr->max.x += mr->max.x-omr.max.x;
		sr->max.y += mr->max.y-omr.max.y;
		*p1 = mr->min;
	}else{
		if(!(mask->flags&Frepl) && !rectclip(sr, mask->r))
			return 0;
		if(!rectclip(sr, mask->clipr))
			return 0;
		*p1 = sr->min;
	}
	delta.x = r->min.x - p0->x;
	delta.y = r->min.y - p0->y;
	r->min.x = sr->min.x + delta.x;
	r->min.y = sr->min.y + delta.y;
	r->max.x = sr->max.x + delta.x;
	r->max.y = sr->max.y + delta.y;
	*p0 = sr->min;
	return 1;
}

void memimagedraw(Memimage *dst, Rectangle r, Memimage *src, Point p0, Memimage *mask, Point p1, int op) {
	Rectangle sr, mr;
	if(mask == nil) mask = memopaque;
	if(drawclip(dst, &r, src, &p0, mask, &p1, &sr, &mr) == 0)
		return;
	if(op < Clear || op > SoverD)
		return;
	for(int y = r.min.y; y < r.max.y; y++)
		for(int x = r.min.x; x < r.max.x; x++){
			int dx = x - r.min.x, dy = y - r.min.y;
			int m = srcval(mask, p1.x + dx, p1.y + dy) != 0;
			uint32_t s = srcval(src, p0.x + dx, p0.y + dy);
			uint32_t *d = at(dst, x, y);
			if(!m){
				if(!(op & 1)) *d = 0;
				continue;
			}
			if(dst->kind == KBITS){
				*d = (op & 8) ? (s != 0) : ((op & 4) ? *d : 0);
			}else{
				int da = *d != 0;
				int fs = ((op & 8) && da) || ((op & 2) && !da);
				int fd = (op & 4) != 0;
				*d = fs ? s : (fd ? *d : 0);
			}
		}
}

static Memimage *mkdst(int which) {
	Rectangle r = which == 2 ? Rect(-10, -10, 40, 30) : Rect(0, 0, 64, 64);
	Memimage *d = allocmemimage(r, 0);
	d->kind = KDST;
	if(which == 1) d->clipr = Rect(5, 7, 50, 55);
	for(int y = r.min.y; y < r.max.y; y++)
		for(int x = r.min.x; x < r.max.x; x++)
			*at(d, x, y) = ((x + y) % 3 == 0) ? 0x0F000000u + (uint32_t)((x & 0xFF) * 256 + (y & 0xFF)) : 0;
	return d;
}

static Memimage srcs[4];
static void mksrcs(void) {
	srcs[0].r = Rect(-1000, -1000, 1000, 1000); srcs[0].clipr = srcs[0].r;
	srcs[1].r = Rect(8, 8, 30, 30); srcs[1].clipr = srcs[1].r;
	srcs[2].r = Rect(3, 2, 10, 7); srcs[2].clipr = Rect(-1000, -1000, 1000, 1000); srcs[2].flags = Frepl;
	srcs[3].r = Rect(0, 0, 5, 5); srcs[3].clipr = Rect(0, 0, 32, 32); srcs[3].flags = Frepl;
	for(int i = 0; i < 4; i++) srcs[i].kind = KSRC;
}

static uint64_t hash(Memimage *d) {
	uint64_t h = 0xcbf29ce484222325ull;
	long n = (long)(d->r.max.x - d->r.min.x) * (d->r.max.y - d->r.min.y);
	for(long k = 0; k < n; k++)
		for(int b = 0; b < 4; b++){ h ^= (d->px[k] >> (8 * b)) & 0xFF; h *= 0x100000001b3ull; }
	return h;
}

int main(int argc, char **argv) {
	char line[4096];
	int dump = argc > 1;
	opaque.r = Rect(0, 0, 1, 1);
	opaque.clipr = Rect(-0x3FFFFFF, -0x3FFFFFF, 0x3FFFFFF, 0x3FFFFFF);
	opaque.flags = Frepl; opaque.kind = KBITS; opaque.px = &opaquepx; opaque.chan = GREY1;
	mksrcs();
	while(fgets(line, sizeof line, stdin)){
		char k; int di, si, op, n, v[300]; int nv = 0;
		char *p = line;
		line[strcspn(line, "\n")] = 0;
		if(line[0] == 0 || line[0] == '#') continue;
		k = *p++;
		for(;;){ char *e; long x = strtol(p, &e, 0); if(e == p) break; v[nv++] = (int)x; p = e; }
		di = v[0]; si = v[1]; op = v[2];
		Memimage *d = mkdst(di), *s = &srcs[si];
		int *a = v + 3;
		switch(k){
		case 'L': memimageline(d, Pt(a[0], a[1]), Pt(a[2], a[3]), a[4], a[5], a[6], s, Pt(a[7], a[8]), op); break;
		case 'p': case 'P': {
			Point pts[100];
			int base = k == 'p' ? 5 : 3;
			n = a[base];
			for(int i = 0; i < n; i++) pts[i] = Pt(a[base + 1 + 2 * i], a[base + 2 + 2 * i]);
			if(k == 'p') mempoly(d, pts, n, a[0], a[1], a[2], s, Pt(a[3], a[4]), op);
			else memfillpoly(d, pts, n, a[0], s, Pt(a[1], a[2]), op);
			break;
		}
		case 'E': memellipse(d, Pt(a[0], a[1]), a[2], a[3], a[4], s, Pt(a[5], a[6]), op); break;
		case 'A': memarc(d, Pt(a[0], a[1]), a[2], a[3], a[4], s, Pt(a[5], a[6]), a[7], a[8], op); break;
		}
		printf("%016llx %s\n", (unsigned long long)hash(d), line);
		if(dump){
			for(int y = d->r.min.y; y < d->r.max.y; y++){
				for(int x = d->r.min.x; x < d->r.max.x; x++){
					uint32_t q = *at(d, x, y);
					putchar(q == 0 ? '.' : (q >> 24) == 1 ? '#' : 'o');
				}
				putchar('\n');
			}
		}
		freememimage(d);
	}
	return 0;
}
uchar* byteaddr(Memimage *i, Point p) { (void)i; (void)p; abort(); }
