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

    const char done[] = "stress: done\n";
    write(1, done, sizeof(done) - 1);
    return (int)(counter & 0x7);
}
