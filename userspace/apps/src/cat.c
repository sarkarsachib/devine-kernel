#include "../../libc/include/kuser.h"
#include "../../libc/include/stdio.h"
#include "../../libc/include/string.h"

#define CAT_BUF_SIZE 256

int main(int argc, char **argv) {
    if (argc < 2) {
        const char msg[] = "usage: cat FILE...\n";
        write(2, msg, sizeof(msg) - 1);
        return 1;
    }

    int status = 0;

    for (int i = 1; i < argc; i++) {
        const char *path = argv[i];
        int fd = open(path, 0);
        if (fd < 0) {
            fprintf(stderr, "cat: %s: No such file or directory\n", path);
            status = 1;
            continue;
        }

        char buf[CAT_BUF_SIZE];
        for (;;) {
            long n = read(fd, buf, sizeof(buf));
            if (n < 0) {
                fprintf(stderr, "cat: %s: read error\n", path);
                status = 1;
                break;
            }
            if (n == 0) {
                break;
            }
            long off = 0;
            while (off < n) {
                long w = write(1, buf + off, (size_t)(n - off));
                if (w <= 0) {
                    close(fd);
                    return 1;
                }
                off += w;
            }
        }

        close(fd);
    }

    return status;
}
