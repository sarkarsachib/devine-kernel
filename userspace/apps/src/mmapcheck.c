/*
 * mmap edge-case probe.
 *
 * The success path (map, zeroed, writable, unmap) is covered by `stress`.
 * This program asks for the edges instead, one line per case:
 *
 *   - MAP_FIXED onto a free range lands exactly at the requested address and
 *     the pages are usable;
 *   - MAP_FIXED onto that same (now occupied) range is refused with ENOMEM,
 *     and so is a MAP_FIXED that only partly overlaps it;
 *   - a MAP_FIXED below the kernel's mmap window is refused with EINVAL;
 *   - the kernel refuses to write into a PROT_READ mapping (EFAULT);
 *   - a partial munmap trims the front of a mapping, leaving the tail usable
 *     and revoking the trimmed page;
 *   - a second munmap of an already freed range is refused with EINVAL;
 *   - a revoked page is still tracked, so the range check accepts it and a
 *     syscall copy through it faults and is recovered by the user-copy fixup;
 *   - a mmap/munmap loop, and a mixed-size arena unmapped out of order, keep
 *     working without draining the allocator: munmapped frames stay reserved to
 *     the process and the next mmap takes them back, merging touching runs so a
 *     hole handed back in pieces is one run again.
 *
 * Writes here always go through a syscall, never a direct store: ring 3 has
 * no page-fault handler on the kernel side, so a stray store into an unmapped
 * page would take the machine down instead of reporting EFAULT.
 */

#include "../../libc/include/kuser.h"

#define EINVAL 22
#define ENOMEM 12
#define EFAULT 14

/* libc.c defines this; there is no errno.h in this libc. */
extern int errno;

#define PAGE 4096UL

/* Pages in the arena case 8 carves up, so a whole-arena request is larger than
 * any single piece the round left behind. */
#define ARENA_PAGES 512

/* Well above the kernel image and the per-process windows, and inside the
 * 256 MiB the boot test hands QEMU. */
#define FIXED_ADDR ((void *)0x08000000UL)

/* Below MMAP_MIN_ADDR (0x0200_0000), i.e. inside kernel/user-image memory. */
#define LOW_ADDR ((void *)0x00100000UL)

static int failures;

static size_t slen(const char *s) {
    size_t n = 0;
    while (s[n]) {
        n++;
    }
    return n;
}

static void say(const char *s) {
    write(1, s, slen(s));
}

static void result(const char *what, int ok) {
    say("mmapcheck: ");
    say(what);
    say(ok ? ": ok\n" : ": FAILED\n");
    if (!ok) {
        failures++;
    }
}

int main(void) {
    /* 1. A fixed mapping onto free frames must land where asked and work. */
    unsigned char *fixed = mmap(FIXED_ADDR, 3 * PAGE, PROT_READ | PROT_WRITE,
                                MAP_FIXED | MAP_ANONYMOUS, -1, 0);
    int ok = fixed == (unsigned char *)FIXED_ADDR;
    if (ok) {
        fixed[0] = 0x5a;
        fixed[3 * PAGE - 1] = 0xa5;
        ok = fixed[0] == 0x5a && fixed[3 * PAGE - 1] == 0xa5;
    }
    result("MAP_FIXED onto a free range", ok);

    /* 2. The same range is occupied now: the frames are not free. */
    errno = 0;
    void *p = mmap(FIXED_ADDR, PAGE, PROT_READ | PROT_WRITE,
                   MAP_FIXED | MAP_ANONYMOUS, -1, 0);
    result("MAP_FIXED onto an occupied range (ENOMEM)",
           p == (void *)-1 && errno == ENOMEM);

    /* 2b. Overlapping an existing mapping from inside it is just as illegal. */
    errno = 0;
    p = mmap((void *)((unsigned long)FIXED_ADDR + PAGE), PAGE,
             PROT_READ | PROT_WRITE, MAP_FIXED | MAP_ANONYMOUS, -1, 0);
    result("MAP_FIXED overlapping a mapping (ENOMEM)",
           p == (void *)-1 && errno == ENOMEM);

    /* 2c. A fixed address inside kernel memory is refused outright. */
    errno = 0;
    p = mmap(LOW_ADDR, PAGE, PROT_READ | PROT_WRITE,
             MAP_FIXED | MAP_ANONYMOUS, -1, 0);
    result("MAP_FIXED below the mmap window (EINVAL)",
           p == (void *)-1 && errno == EINVAL);

    /* 3. A PROT_READ mapping exists, but the kernel must not write into it.
     * read() takes a destination pointer, so it is the write-side path. */
    unsigned char *ro = mmap(NULL, PAGE, PROT_READ, MAP_ANONYMOUS, -1, 0);
    ok = ro != (void *)-1;
    if (ok) {
        long w = read(0, ro, 1);
        ok = w == -EFAULT;
    }
    result("write into a read-only mapping (EFAULT)", ok);

    /* 4. Partial munmap: drop the front page of a three page mapping. */
    unsigned char *three = mmap(NULL, 3 * PAGE, PROT_READ | PROT_WRITE,
                                MAP_ANONYMOUS, -1, 0);
    ok = three != (void *)-1 && munmap(three, PAGE) == 0;
    if (ok) {
        /* The tail is still ours and still writable. */
        three[PAGE] = 0x11;
        three[3 * PAGE - 1] = 0x22;
        ok = three[PAGE] == 0x11 && three[3 * PAGE - 1] == 0x22;
    }
    if (ok) {
        /* The trimmed front page is revoked but still tracked, so the range
         * check lets this through and the copy itself is what faults. */
        ok = write(1, three, 1) == -EFAULT;
    }
    result("partial munmap trims the front page", ok);

    /* 5. Freeing the same range twice must be refused the second time. */
    ok = munmap(three + PAGE, 2 * PAGE) == 0;
    if (ok) {
        errno = 0;
        ok = munmap(three + PAGE, 2 * PAGE) == -1 && errno == EINVAL;
    }
    result("double munmap (EINVAL)", ok);

    /* 6. A syscall copy through a revoked page. The range is still tracked, so
     * validation accepts the pointer and the copy is what faults: the source
     * side of write(2) and the destination side of read(2) both report EFAULT
     * through the user-copy fixup instead of taking the machine down. */
    ok = write(1, three + PAGE, 1) == -EFAULT;
    if (ok) {
        int fd = open("/etc/hostname", 0);
        ok = fd >= 0;
        if (ok) {
            ok = read(fd, three + 2 * PAGE, 1) == -EFAULT;
            close(fd);
        }
    }
    result("revoked pages fault syscall copies (EFAULT)", ok);

    /* 7. A mmap/munmap loop must not drain the allocator. munmap cannot give
     * the frames back while their entries are still named here, so the loop
     * only stays alive if the next mmap takes that run back. 512 rounds of
     * 256 KiB asks for 128 MiB in total, so leaking would run this 256 MiB
     * machine out of frames long before the last round. */
    ok = 1;
    for (int i = 0; i < 512 && ok; i++) {
        unsigned char *run = mmap(NULL, 64 * PAGE, PROT_READ | PROT_WRITE,
                                  MAP_ANONYMOUS, -1, 0);
        ok = run != (void *)-1;
        if (ok) {
            run[0] = (unsigned char)i;
            run[64 * PAGE - 1] = (unsigned char)i;
            ok = munmap(run, 64 * PAGE) == 0;
        }
    }
    result("mmap/munmap loop reuses frames", ok);

    /* 8. Reuse has to survive mixed sizes unmapped out of order. One arena is
     * carved into ten differently sized mappings, front to back, then unmapped
     * from the last slot down: every unmap leaves its hole next to a revoked
     * piece, so the arena is handed back as ten revoked runs. Asking for the
     * whole arena with MAP_FIXED can only succeed if those runs were merged
     * into one record again -- no single piece is large enough, and a request
     * over the hole would otherwise be refused as an overlap. The sizes rotate
     * each round, so the pieces one round leaves never line up with the next
     * round's requests. 48 rounds of 2 MiB is 96 MiB of mapping on a 256 MiB
     * machine, so a round that fell back to the allocator would run it out. */
    static const size_t mixed[10] = {20, 48, 80, 32, 112, 64, 56, 24, 40, 36};
    unsigned char *arena = mmap(NULL, ARENA_PAGES * PAGE, PROT_READ | PROT_WRITE,
                                MAP_ANONYMOUS, -1, 0);
    ok = arena != (void *)-1;
    if (ok) {
        ok = munmap(arena, ARENA_PAGES * PAGE) == 0;
    }
    for (int round = 0; round < 48 && ok; round++) {
        unsigned char *slot[10];
        size_t slot_pages[10];
        size_t offset = 0;
        for (int i = 0; i < 10 && ok; i++) {
            size_t pages = mixed[(i + round) % 10];
            unsigned char *want = arena + offset * PAGE;
            unsigned char *run = mmap(want, pages * PAGE,
                                      PROT_READ | PROT_WRITE,
                                      MAP_FIXED | MAP_ANONYMOUS, -1, 0);
            ok = run == want;
            if (ok) {
                run[0] = (unsigned char)(round + i);
                run[pages * PAGE - 1] = (unsigned char)(round ^ i);
                ok = run[0] == (unsigned char)(round + i) &&
                     run[pages * PAGE - 1] == (unsigned char)(round ^ i);
            }
            slot[i] = run;
            slot_pages[i] = pages;
            offset += pages;
        }
        /* Out of order: the highest slot first. */
        for (int i = 9; i >= 0 && ok; i--) {
            ok = munmap(slot[i], slot_pages[i] * PAGE) == 0;
        }
        /* The pieces have to be one run again for this to land. */
        unsigned char *whole = mmap(arena, ARENA_PAGES * PAGE,
                                    PROT_READ | PROT_WRITE,
                                    MAP_FIXED | MAP_ANONYMOUS, -1, 0);
        ok = ok && whole == arena;
        if (ok) {
            whole[0] = 0x33;
            whole[ARENA_PAGES * PAGE - 1] = 0xcc;
            ok = whole[0] == 0x33 && whole[ARENA_PAGES * PAGE - 1] == 0xcc;
            ok = ok && munmap(arena, ARENA_PAGES * PAGE) == 0;
        }
    }
    result("mixed sizes unmapped out of order coalesce into one run", ok);

    if (failures == 0) {
        say("mmapcheck: all mmap edges behaved\n");
        return 0;
    }

    say("mmapcheck: FAILED\n");
    return 1;
}
