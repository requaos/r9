typedef struct Biobuf { int fd; } Biobuf;
enum { Beof = -1 };
int Binit(Biobuf*, int, int);
int Bgetc(Biobuf*);
int Bterm(Biobuf*);
