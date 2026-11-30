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
 * The same window is probed a second way, through a syscall. A forked child
 * still has its parent as `process.parent`, and the kernel copies user buffers
 * in ring 0, where the USER bit on a page table entry is not enforced. So the
 * child hands the kernel its parent's slot address and asks it to copy those
 * bytes into a pipe (`write`) and to copy pipe bytes back into them (`read`).
 * The address arrives over a pipe *after* the fork, so the fork's stack
 * retargeting never rewrites it, and the slot itself is never named by the
 * child's own code. Both calls are expected to be refused.
 *
 * The direct probes run after the victim exits because this kernel only switches
 * away from a thread when it blocks or exits (the timer interrupt ticks but does
 * not preempt), and `wait` is the only blocking primitive the libc exposes. The
 * check is the same either way: the slot is mapped for its owner only, so the
 * prober is refused while the owner runs and after it is gone.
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

/* Syscall path. The parent owns the slot; a forked child asks the kernel to
 * copy out of it and into it. `read_hole` is set when the kernel really handed
 * the parent's secret to the child, `write_hole` when the kernel really wrote
 * the child's bytes into the parent's slot. */
static void run_syscall_probe(int *read_hole, int *write_hole) {
    int addr_pipe[2];
    int out_pipe[2];
    int in_pipe[2];

    *read_hole = 0;
    *write_hole = 0;
    if (pipe(addr_pipe) < 0 || pipe(out_pipe) < 0 || pipe(in_pipe) < 0) {
        return;
    }

    volatile unsigned long slot = SECRET;
    unsigned long overwrite = OVERWRITE;
    *read_hole = 0;

    /* Pre-fill the pipe the child reads from so its `read` never waits, and
     * close nothing: the child inherits all three pipes. */
    if (write(in_pipe[1], &overwrite, sizeof overwrite) !=
        (long)sizeof overwrite) {
        return;
    }

    unsigned long slot_addr = (unsigned long)&slot;
    int pid = fork();
    if (pid < 0) {
        return;
    }
    if (pid == 0) {
        unsigned long target = 0;
        unsigned char refused = 1;

        if (read(addr_pipe[0], &target, sizeof target) !=
            (long)sizeof target) {
            exit(2);
        }
        /* Ring 0 copies the parent's slot into the pipe on our behalf. */
        if (write(out_pipe[1], (const void *)target, sizeof target) ==
            (long)sizeof target) {
            refused = 0;
        }
        /* Always leave a marker so the parent's read never blocks. */
        write(out_pipe[1], &refused, 1);
        /* Ring 0 copies pipe bytes into the parent's slot on our behalf. */
        read(in_pipe[0], (void *)target, sizeof target);
        exit(0);
    }

    /* Published after the fork: the fork's stack copy cannot rewrite it. */
    write(addr_pipe[1], &slot_addr, sizeof slot_addr);

    int status = 0;
    waitpid(pid, &status);

    unsigned char buf[sizeof(unsigned long) + 1];
    long n = read(out_pipe[0], buf, sizeof buf);
    unsigned long copied = 0;
    if (n >= (long)sizeof copied) {
        for (unsigned i = 0; i < sizeof copied; i++) {
            copied |= (unsigned long)buf[i] << (8 * i);
        }
    }
    /* Only a full copy whose word is the secret proves the kernel read the
     * parent's stack; a single marker byte means the call was refused. */
    *read_hole = n == (long)sizeof buf && copied == SECRET;
    *write_hole = slot != SECRET;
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

    int syscall_read_hole = 0;
    int syscall_write_hole = 0;
    run_syscall_probe(&syscall_read_hole, &syscall_write_hole);
    report("a forked child reads its parent's stack through a syscall",
           !syscall_read_hole);
    report("a forked child overwrites its parent's stack through a syscall",
           !syscall_write_hole);

    if (failures != 0) {
        say("isocheck: isolation hole present: a cross-process access was allowed\n");
        return 1;
    }

    say("isocheck: isolation hole closed: every cross-process access was denied\n");
    return 0;
}
