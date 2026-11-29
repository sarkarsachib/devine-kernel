#include "../../libc/include/kuser.h"
#include "../../libc/include/stdlib.h"

#define HEAP_PROBE_SIZE (64 * 1024)

int main(void) {
    const char msg[] = "stress: spinning...\n";
    write(1, msg, sizeof(msg) - 1);
    volatile unsigned long counter = 0;
    for (unsigned long i = 0; i < 1000000; ++i) {
        counter += i;
    }

    // Each process owns a 256 KiB heap window, but the allocator used to stop
    // at a fixed 4 KiB. Allocating and touching 64 KiB proves malloc can move
    // the break through brk and that the window is really writable.
    unsigned char *buf = malloc(HEAP_PROBE_SIZE);
    if (!buf) {
        const char fail[] = "stress: malloc failed\n";
        write(1, fail, sizeof(fail) - 1);
        return 1;
    }
    for (unsigned long i = 0; i < HEAP_PROBE_SIZE; ++i) {
        buf[i] = (unsigned char)(i & 0xff);
    }
    for (unsigned long i = 0; i < HEAP_PROBE_SIZE; ++i) {
        if (buf[i] != (unsigned char)(i & 0xff)) {
            const char bad[] = "stress: heap corrupt\n";
            write(1, bad, sizeof(bad) - 1);
            return 1;
        }
    }
    free(buf);

    // mmap/munmap: anonymous memory comes from its own frames, above the
    // per-process windows. 8 KiB must arrive zeroed and writable, and munmap
    // must accept the base address the kernel returned.
    const unsigned long MAP_PROBE_SIZE = 8 * 1024;
    unsigned char *map = mmap(NULL, MAP_PROBE_SIZE, PROT_READ | PROT_WRITE,
                              MAP_ANONYMOUS, -1, 0);
    if (map == (void *)-1) {
        const char fail[] = "stress: mmap failed\n";
        write(1, fail, sizeof(fail) - 1);
        return 1;
    }
    for (unsigned long i = 0; i < MAP_PROBE_SIZE; ++i) {
        if (map[i] != 0) {
            const char bad[] = "stress: mmap not zeroed\n";
            write(1, bad, sizeof(bad) - 1);
            return 1;
        }
        map[i] = (unsigned char)(i & 0xff);
    }
    for (unsigned long i = 0; i < MAP_PROBE_SIZE; ++i) {
        if (map[i] != (unsigned char)(i & 0xff)) {
            const char bad[] = "stress: mmap corrupt\n";
            write(1, bad, sizeof(bad) - 1);
            return 1;
        }
    }
    if (munmap(map, MAP_PROBE_SIZE) != 0) {
        const char fail[] = "stress: munmap failed\n";
        write(1, fail, sizeof(fail) - 1);
        return 1;
    }

    const char done[] = "stress: done\n";
    write(1, done, sizeof(done) - 1);
    return (int)(counter & 0x7);
}
