#ifndef ORACLE_DIR_H
#define ORACLE_DIR_H
typedef struct Qid { unsigned long long path; unsigned long vers; unsigned char type; } Qid;
typedef struct Dir { unsigned short type; unsigned int dev; Qid qid; unsigned long mode; unsigned long atime; unsigned long mtime; long long length; char *name; char *uid; char *gid; char *muid; } Dir;
#define DMDIR 0x80000000UL
#endif
