/*
 * Ring 3 fault containment probe.
 *
 * A fault in a userspace program must kill that program and nothing else. Each
 * case below runs in its own forked child, so the fault is taken in ring 3 by a
 * process the parent can watch die; the parent then waits for it and checks the
 * wait status names the signal the kernel should have reported:
 *
 *   - a store to an address above the kernel's 4 GiB identity map (#PF, no
 *     page table entry at all);
 *   - a store into a PROT_READ mapping (#PF, present but not writable);
 *   - a call into a mapping that was never given PROT_EXEC (#PF, the NX bit);
 *   - a privileged instruction, which ring 3 is not allowed to run (#GP);
 *   - a divide by zero (#DE);
 *   - an invalid opcode (#UD).
 *
 * A contained fault is reported to the parent as `status & 0x7f` holding the
 * signal number: SIGSEGV (11) for the page faults, SIGILL (4) for #UD. If the
 * parent instead sees a normal exit, the child did not fault, and if the kernel
 * had no handler the machine would have gone down before any line was printed.
 */

#include "../../libc/include/kuser.h"

#define PAGE 4096UL

#define SIGILL 4
#define SIGFPE 8
#define SIGSEGV 11

/* Above the 4 GiB the boot stub identity-maps, so the page table entries are
 * genuinely absent rather than merely lacking the USER bit. */
#define UNMAPPED ((volatile unsigned char *)0x200000000UL)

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
    say("faultcheck: ");
    say(what);
    say(ok ? ": ok\n" : ": FAILED\n");
    if (!ok) {
        failures++;
    }
}

static void fault_unmapped(void) {
    *UNMAPPED = 1;
}

static void fault_read_only(void) {
    volatile unsigned char *ro = mmap(0, PAGE, PROT_READ, MAP_ANONYMOUS, -1, 0);
    if (ro == (void *)-1) {
        return;
    }
    ro[0] = 1;
}

static void fault_execute(void) {
    volatile unsigned char *nx =
        mmap(0, PAGE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, -1, 0);
    if (nx == (void *)-1) {
        return;
    }
    ((void (*)(void))nx)();
}

static void fault_general_protection(void) {
    /* CLI is IOPL-sensitive: at CPL 3 with IOPL 0 it raises #GP(0). */
    __asm__ volatile("cli");
}

static void fault_divide_error(void) {
    /* Both operands are volatile so the compiler cannot fold this away; the
     * hardware raises #DE when idiv sees a zero divisor. */
    volatile int zero = 0;
    volatile int one = 1;
    one = one / zero;
    (void)one;
}

static void fault_invalid_opcode(void) {
    __asm__ volatile("ud2");
}

/* Fork, fault in the child, and check the parent saw it die by `want_signal`.
 * `body` returning at all means the access was allowed: the child exits
 * normally and the case fails. */
static void run_case(const char *what, void (*body)(void), int want_signal) {
    int pid = fork();
    if (pid < 0) {
        result(what, 0);
        return;
    }
    if (pid == 0) {
        body();
        exit(0);
    }

    int status = 0;
    int got = waitpid(pid, &status);
    int signal = status & 0x7f;
    result(what, got == pid && signal == want_signal);
}

int main(void) {
    run_case("store to an unmapped address", fault_unmapped, SIGSEGV);
    run_case("store into a read-only mapping", fault_read_only, SIGSEGV);
    run_case("call into a non-executable page", fault_execute, SIGSEGV);
    run_case("privileged instruction", fault_general_protection, SIGSEGV);
    run_case("divide by zero", fault_divide_error, SIGFPE);
    run_case("invalid opcode", fault_invalid_opcode, SIGILL);

    if (failures == 0) {
        say("faultcheck: all ring 3 faults contained\n");
        return 0;
    }

    say("faultcheck: FAILED\n");
    return 1;
}
