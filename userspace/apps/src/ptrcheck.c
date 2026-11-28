/*
 * Pointer-validation probe.
 *
 * Every syscall that takes a userspace pointer must refuse an address that is
 * not inside one of the calling process's own regions, and must report EFAULT
 * (14). This program asks the kernel for exactly that, one line per case, so
 * the boot test proves the real ring-3 failure path instead of trusting the
 * validator in isolation.
 */

#include "../../libc/include/kuser.h"
#include "../../libc/include/sys/stat.h"

#define EFAULT 14

/* libc.c defines this; there is no errno.h in this libc. */
extern int errno;

/* 0x1000 is below the userspace images (4 MiB), the stack windows
 * (0x0100_0000) and the heap windows (0x0200_0000), so it is outside every
 * range the kernel is willing to touch for this process. */
#define BAD ((void *)0x1000)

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

/* write/read/exec hand the raw syscall result back, so a rejection is -EFAULT. */
static void expect_raw(const char *what, long got) {
    say("ptrcheck: ");
    say(what);
    if (got == -EFAULT) {
        say(" -> EFAULT\n");
    } else {
        say(" -> not rejected\n");
        failures++;
    }
}

/* open/stat are libc wrappers: they return -1 and put EFAULT in errno. */
static void expect_errno(const char *what, int ret) {
    say("ptrcheck: ");
    say(what);
    if (ret == -1 && errno == EFAULT) {
        say(" -> EFAULT\n");
    } else {
        say(" -> not rejected\n");
        failures++;
    }
}

int main(void) {
    const char *const bad_argv[] = {"ptrcheck", 0};
    struct stat st;

    /* A good pointer must still work, so a blanket failure cannot pass. */
    const char ok[] = "ptrcheck: valid pointers accepted\n";
    if (write(1, ok, slen(ok)) != (long)slen(ok)) {
        say("ptrcheck: valid write failed\n");
        failures++;
    }

    expect_raw("write(buf=0x1000)", write(1, BAD, 1));
    expect_raw("read(buf=0x1000)", read(0, BAD, 1));
    expect_errno("open(path=0x1000)", open(BAD, 0));
    expect_errno("stat(path=0x1000)", stat(BAD, &st));
    expect_errno("stat(statbuf=0x1000)", stat("/etc/motd", (struct stat *)BAD));
    expect_raw("exec(path=0x1000)", exec(BAD, bad_argv));

    if (failures == 0) {
        say("ptrcheck: all pointers rejected with EFAULT\n");
        return 0;
    }

    say("ptrcheck: FAILED\n");
    return 1;
}
