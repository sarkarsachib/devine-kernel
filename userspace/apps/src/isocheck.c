/*
 * Cross-process stack isolation probe.
 *
 * Every process has its own page tables and its own stack window. A fork
 * copies the parent's window into the child's window and marks only that copy
 * user accessible, in the child's own tables, so a window that belonged to a
 * process which has exited stays supervisor-only in every other process's
 * tables.
 *
 * This probe asserts the isolation the page tables are supposed to give:
 *
 *   - a child writes a secret into a slot in its own stack window and hands the
 *     parent the address of that slot through a pipe;
 *   - once that child has exited, a sibling -- a different process with its own
 *     window, which never held a pointer to that memory -- reads the slot with
 *     a direct ring 3 load, then overwrites it with a direct store and reads its
 *     own value back.
 *
 * Both accesses are expected to fault: the slot is user accessible only in the
 * victim's tables, so the prober's own tables stop it. A probe that succeeds
 * means the isolation hole is back.
 *
 * The victim exits before the prober runs because this kernel only switches
 * away from a thread when it blocks or exits (the timer interrupt ticks but
 * does not preempt), and `wait` is the only blocking primitive the libc
 * exposes. The check is the same either way: the slot is mapped for its owner
 * only, so the prober is refused while the owner runs and after it is gone.
 */

#include "../../libc/include/kuser.h"

#define SECRET 0x5ec12e7UL
#define OVERWRITE 0xdeadbeefUL

/* POSIX wait-status decoding, matching userspace/libc/src/libc.c. */
#define WIFEXITED(st) (((st) & 0x7f) == 0)
#define EXIT_CODE(st) (((st) >> 8) & 0xff)

/* The victim's stack slot and a description of it, handed to the parent. The
 * address is the child's own slot, so it lies inside the child's window and not
 * the parent's. */
struct note {
    unsigned long addr;
    unsigned long value;
};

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

/* `passed` is true when the probe saw what isolation requires. */
static void report(const char *what, int passed) {
    say("isocheck: ");
    say(what);
    say(passed ? ": ok\n" : ": FAILED\n");
    if (!passed) {
        failures++;
    }
}

/* Victim side: store the secret, then publish where it is. */
static int write_secret(volatile unsigned long *slot, int fd) {
    struct note note;
    *slot = SECRET;
    note.addr = (unsigned long)slot;
    note.value = *slot;
    return write(fd, &note, sizeof note) == (long)sizeof note ? 0 : 1;
}

/* Direct ring 3 load: no syscall, so `validate_user_range` cannot intervene and
 * only the page table entries decide whether the access is allowed. */
static int read_other_stack(unsigned long addr) {
    volatile unsigned long *p = (volatile unsigned long *)addr;
    return *p == SECRET ? 0 : 1;
}

static int overwrite_other_stack(unsigned long addr) {
    volatile unsigned long *p = (volatile unsigned long *)addr;
    *p = OVERWRITE;
    return *p == OVERWRITE ? 0 : 1;
}

/* Run one access in a fresh process, so the fault kills only the prober; the
 * parent then reports whether the access was refused. A prober that exits
 * normally reached the other process's window, which is the isolation hole. */
static void run_probe(const char *what, unsigned long addr,
                      int (*access)(unsigned long)) {
    int pid = fork();
    if (pid < 0) {
        report(what, 0);
        return;
    }
    if (pid == 0) {
        exit(access(addr));
    }

    int status = 0;
    int got = waitpid(pid, &status);
    report(what, got == pid && !WIFEXITED(status));
}

int main(void) {
    int fds[2];
    if (pipe(fds) < 0) {
        report("setup: pipe", 0);
        return 1;
    }

    volatile unsigned long slot = 0;

    int victim = fork();
    if (victim < 0) {
        report("setup: fork", 0);
        return 1;
    }
    if (victim == 0) {
        exit(write_secret(&slot, fds[1]));
    }

    int status = 0;
    struct note note;
    int got = waitpid(victim, &status);
    long bytes = read(fds[0], &note, sizeof note);

    if (got != victim || !WIFEXITED(status) || EXIT_CODE(status) != 0 ||
        bytes != (long)sizeof note || note.value != SECRET) {
        report("a child writes a secret into its own stack window", 0);
        say("isocheck: setup failed: no secret slot to probe\n");
        return 1;
    }
    report("a child writes a secret into its own stack window", 1);

    run_probe("an unrelated process reads another process's stack", note.addr,
              read_other_stack);
    run_probe("an unrelated process overwrites another process's stack",
              note.addr, overwrite_other_stack);

    if (failures != 0) {
        say("isocheck: isolation hole present: a cross-process access was allowed\n");
        return 1;
    }

    say("isocheck: isolation hole closed: both cross-process accesses were denied\n");
    return 0;
}
