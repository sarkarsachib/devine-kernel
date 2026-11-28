#ifndef DIRENT_H
#define DIRENT_H

#include <stddef.h>

#ifndef DT_UNKNOWN
#define DT_UNKNOWN 0
#define DT_DIR     4
#define DT_REG     8
#endif

struct dirent {
    unsigned long d_ino;
    unsigned long d_off;
    unsigned short d_reclen;
    unsigned char d_type;
    char d_name[256];
};

/* Backing storage for one directory stream. Kept small: the userspace heap is
 * only a few kilobytes. */
typedef struct __dirstream {
    int fd;
    unsigned long pos;
    long nread;
    struct dirent entry;
    char buf[512];
} DIR;

DIR *opendir(const char *name);
struct dirent *readdir(DIR *dirp);
int closedir(DIR *dirp);

#endif /* DIRENT_H */
