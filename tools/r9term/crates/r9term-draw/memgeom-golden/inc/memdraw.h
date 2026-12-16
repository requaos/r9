typedef struct Memimage { Rectangle r, clipr; int flags; ulong chan; int depth; int kind; uint32_t *px; } Memimage;
enum { Frepl = 1 };
enum { KDST, KBITS, KSRC };
extern Memimage *memopaque;
Memimage* allocmemimage(Rectangle, ulong);
void freememimage(Memimage*);
void memfillcolor(Memimage*, ulong);
void memimagedraw(Memimage*, Rectangle, Memimage*, Point, Memimage*, Point, int);
#define memdraw memimagedraw
void memimageline(Memimage*, Point, Point, int, int, int, Memimage*, Point, int);
void _memimageline(Memimage*, Point, Point, int, int, int, Memimage*, Point, Rectangle, int);
#define memline memimageline
void memellipse(Memimage*, Point, int, int, int, Memimage*, Point, int);
void memarc(Memimage*, Point, int, int, int, Memimage*, Point, int, int, int);
void memfillpoly(Memimage*, Point*, int, int, Memimage*, Point, int);
void _memfillpolysc(Memimage*, Point*, int, int, Memimage*, Point, int, int, int, int);
void mempoly(Memimage*, Point*, int, int, int, int, Memimage*, Point, int);
int memlineendsize(int);
Rectangle memlinebbox(Point, Point, int, int, int);
uchar* byteaddr(Memimage*, Point);
