typedef struct Point { int x, y; } Point;
typedef struct Rectangle { Point min, max; } Rectangle;
enum { ICOSSCALE = 1024, Endsquare = 0, Enddisc = 1, Endarrow = 2, Endmask = 0x1F };
#define ARROW(a, b, c) (Endarrow|((a)<<5)|((b)<<14)|((c)<<23))
enum { DTransparent = 0 };
#define GREY1 0x31
enum { Clear = 0, SinD = 8, DinS = 4, SoutD = 2, DoutS = 1, S = 10, SoverD = 11 };
Point Pt(int, int);
Rectangle Rect(int, int, int, int);
Rectangle Rpt(Point, Point);
Point addpt(Point, Point);
Point subpt(Point, Point);
Point mulpt(Point, int);
Rectangle rectsubpt(Rectangle, Point);
Rectangle insetrect(Rectangle, int);
Rectangle canonrect(Rectangle);
int rectclip(Rectangle*, Rectangle);
void icossin(int, int*, int*);
void icossin2(int, int, int*, int*);
extern Point ZP;
