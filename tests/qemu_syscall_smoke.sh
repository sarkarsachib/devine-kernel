#!/bin/bash
#
# QEMU boot test for the x86_64 kernel.
#
# Boots the kernel, drives the shell over the serial console, and asserts on
# the serial output. This is the test that says the kernel still works:
#
#   ./tests/qemu_syscall_smoke.sh
#
# Environment:
#   QEMU_X86_64       qemu-system-x86_64 binary (default: from PATH)
#   QEMU_EXTRA_ARGS   extra QEMU arguments, e.g. "-L /usr/share/qemu"
#   BOOT_TIMEOUT      seconds to wait for each expected string (default 45)
#
# Exit status: 0 all assertions passed, 1 a boot/behaviour assertion failed,
# 77 skipped because qemu-system-x86_64 is not available.
#
# The stable ABI is documented in docs/SYSCALLS.md.

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

QEMU_X86_64="${QEMU_X86_64:-$(command -v qemu-system-x86_64 || true)}"
QEMU_AARCH64="${QEMU_AARCH64:-$(command -v qemu-system-aarch64 || true)}"
BOOT_TIMEOUT="${BOOT_TIMEOUT:-45}"

if [ -z "$QEMU_X86_64" ]; then
    echo "[skip] qemu-system-x86_64 not found; set QEMU_X86_64 to run this test"
    exit 77
fi

# The assertions below require SMEP and SMAP, and QEMU's default qemu64 model
# has neither, so the CPU model is part of the test rather than something the
# caller has to remember: `max` turns on every feature this QEMU implements.
# Extra arguments still append, so a caller can override the model (the last
# `-cpu` wins) or pass firmware paths such as `-L ...`.
QEMU_EXTRA=(-cpu max)
if [ -n "${QEMU_EXTRA_ARGS:-}" ]; then
    read -r -a QEMU_EXTRA_USER <<< "$QEMU_EXTRA_ARGS"
    QEMU_EXTRA+=("${QEMU_EXTRA_USER[@]}")
fi

WORK_DIR="$(mktemp -d)"
LOG="$WORK_DIR/serial.log"
FIFO="$WORK_DIR/stdin"
QEMU_PID=""

cleanup() {
    if [ -n "$QEMU_PID" ] && kill -0 "$QEMU_PID" 2>/dev/null; then
        kill "$QEMU_PID" 2>/dev/null || true
        wait "$QEMU_PID" 2>/dev/null || true
    fi
    exec 3>&- 2>/dev/null || true
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
    echo "[FAIL] $*"
    echo "--- serial output ---"
    cat "$LOG" 2>/dev/null || true
    if [ -f "$WORK_DIR/lines" ]; then
        echo "--- normalised lines (cat -A) ---"
        cat -A "$WORK_DIR/lines" 2>/dev/null || true
        echo "---------------------------------"
    fi
    echo "---------------------"
    exit 1
}

# wait_for <literal string> <what it proves> [timeout seconds]
wait_for() {
    local needle="$1"
    local what="$2"
    local deadline=$(($(date +%s) + ${3:-$BOOT_TIMEOUT}))

    while [ "$(date +%s)" -lt "$deadline" ]; do
        if grep -qF -- "$needle" "$LOG" 2>/dev/null; then
            return 0
        fi
        if [ -n "$QEMU_PID" ] && ! kill -0 "$QEMU_PID" 2>/dev/null; then
            fail "QEMU exited before $what appeared"
        fi
        sleep 0.2
    done

    fail "timed out after ${3:-$BOOT_TIMEOUT}s waiting for $what (expected: $needle)"
}

# wait_for_line <literal string> <what it proves> [timeout seconds]
#
# Like wait_for, but the string must be a whole line of output.
wait_for_line() {
    local needle="$1"
    local what="$2"
    local deadline=$(($(date +%s) + ${3:-$BOOT_TIMEOUT}))

    while [ "$(date +%s)" -lt "$deadline" ]; do
        # Snapshot the log first: `grep -q` exits as soon as it matches, and
        # with `pipefail` that SIGPIPE would fail the pipeline even on success.
        # Dropping the prompt makes the first output line after a command
        # ("sh$ bin") match on its own text; commands are never echoed.
        # `ls` colours entries, so the ANSI SGR sequences are removed too.
        tr -d '\r' < "$LOG" 2>/dev/null \
            | sed -e 's/^sh[$] //' -e 's/\x1b\[[0-9;]*m//g' \
            > "$WORK_DIR/lines" || true
        if grep -qxF -- "$needle" "$WORK_DIR/lines" 2>/dev/null; then
            return 0
        fi
        if [ -n "$QEMU_PID" ] && ! kill -0 "$QEMU_PID" 2>/dev/null; then
            fail "QEMU exited before $what appeared"
        fi
        sleep 0.2
    done

    fail "timed out after ${3:-$BOOT_TIMEOUT}s waiting for $what (expected line: $needle)"
}

# Send one line to the shell. Commands are not echoed, so each is sent once
# and its output asserted on separately: re-sending would restart the program
# and make an assertion pass on an earlier run's output.
send_line() {
    printf '%s\n' "$1" >&3
}

# assert_line <literal full line> <what it proves>
#
# Commands are not echoed and the boot banner shares the log, so matching a
# whole line keeps an assertion from passing on unrelated earlier text.
assert_line() {
    wait_for_line "$1" "$2"
}

# assert_line_count <literal full line> <minimum> <what it proves>
#
# For a program run repeatedly, a single whole-line match can come from an
# earlier run. Requiring a minimum number of matches proves the command
# completed that many times, not just once before the fix.
assert_line_count() {
    local needle="$1"
    local minimum="$2"
    local what="$3"
    local deadline=$(($(date +%s) + ${4:-$BOOT_TIMEOUT}))

    while [ "$(date +%s)" -lt "$deadline" ]; do
        # Same normalisation as wait_for_line: drop the carriage returns the
        # serial console emits, the prompt prefix, and `ls` colour codes.
        tr -d '\r' < "$LOG" 2>/dev/null \
            | sed -e 's/^sh[$] //' -e 's/\x1b\[[0-9;]*m//g' \
            > "$WORK_DIR/lines" || true
        local seen
        seen=$(grep -cxF -- "$needle" "$WORK_DIR/lines" 2>/dev/null || true)
        if [ "${seen:-0}" -ge "$minimum" ]; then
            return 0
        fi
        if [ -n "$QEMU_PID" ] && ! kill -0 "$QEMU_PID" 2>/dev/null; then
            fail "QEMU exited before $what appeared"
        fi
        sleep 0.2
    done

    fail "timed out after ${4:-$BOOT_TIMEOUT}s waiting for $minimum occurrences of $needle ($what)"
}

echo "[boot-test] Building x86_64 kernel..."
./build.sh x86_64 > /dev/null

if [ ! -f build/x86_64/kernel.elf ]; then
    fail "build/x86_64/kernel.elf missing after build"
fi

echo "[boot-test] Booting x86_64 kernel..."
mkfifo "$FIFO"

"$QEMU_X86_64" "${QEMU_EXTRA[@]}" \
    -kernel build/x86_64/kernel.elf \
    -m 256M \
    -serial stdio \
    -display none \
    -no-reboot \
    -nic none \
    < "$FIFO" > "$LOG" 2>&1 &
QEMU_PID=$!
exec 3> "$FIFO"

wait_for "Devine kernel booting" "the boot banner"
wait_for "Devine kernel initialized successfully" "kernel initialisation"
wait_for "userspace: entering ring 3 at 0x" "userspace ring 3 entry"

# SMEP and SMAP must be live before the first ring 3 instruction, and the
# kernel's own self-test must show that a raw ring 0 read of an unvalidated
# user pointer faults instead of returning the byte. The self-test runs with
# the init process's own tables installed, so the page it probes is user
# accessible and only SMAP can stop the read.
assert_line "userspace: smep live" "SMEP being enabled before ring 3"
assert_line "userspace: smap live" "SMAP being enabled before ring 3"
assert_line "userspace: ring 0 read of an unvalidated user page faulted (EFAULT)" "ring 0 refusing an unvalidated user pointer"

# The two stubs every syscall buffer copy goes through have fault fixups of
# their own, and no ring 3 pointer can reach them: the validator rejects every
# address outside the process's windows, and everything inside them is present
# in the identity map. Boot therefore hands each stub an address that is really
# absent (PML4 slot 2, 1 TiB) with the init process's tables installed. Each
# copy must return EFAULT from its fixup instead of panicking in ring 0, and the
# shell must still come up afterwards -- which the prompt and the commands
# below prove.
assert_line "usercopy: unmapped source page reported EFAULT through the copy fixup" "the from-user stub's fault fixup returning EFAULT"
assert_line "usercopy: unmapped destination page reported EFAULT through the copy fixup" "the to-user stub's fault fixup returning EFAULT"

wait_for "sh$ " "the shell prompt"
echo "[boot-test] Kernel booted and userspace is running"

# `ls` must enumerate the root directory one entry per line.
send_line "ls"
assert_line "bin" "ls listing /bin"
assert_line "sbin" "ls listing /sbin"
assert_line "usr" "ls listing /usr"
assert_line "etc" "ls listing /etc"

# Directory entries are printed one per line.
send_line "ls /bin"
assert_line "cat" "ls /bin listing cat"
assert_line "ls" "ls /bin listing ls"

# `cat` must print a known file's contents.
send_line "cat /etc/motd"
assert_line "Welcome to Devine OS." "cat /etc/motd printing file contents"

# A missing file must be reported, not hang the shell.
send_line "cat /nope"
assert_line "cat: /nope: No such file or directory" "cat reporting a missing file"

# A syscall handed a pointer outside the caller's own regions must fail with
# EFAULT rather than reading or writing memory it does not own. The probe
# checks write, read, open, stat and exec, and also that a valid pointer works.
send_line "ptrcheck"
assert_line "ptrcheck: valid pointers accepted" "a valid userspace pointer still being accepted"
assert_line "ptrcheck: all pointers rejected with EFAULT" "syscalls rejecting out-of-window pointers"

# `stress` allocates and writes 64 KiB through malloc, far past the old fixed
# 4 KiB cap, so a green run proves brk moves the per-process break and the heap
# window is really user writable.
send_line "stress"
assert_line "stress: done" "malloc growing the heap through brk"
if grep -qF "stress: malloc failed" "$LOG" || grep -qF "stress: heap corrupt" "$LOG"; then
    fail "stress reported a heap failure"
fi

# The mmap edges `stress` does not cover: MAP_FIXED onto free and occupied
# frames, a fixed address inside kernel memory, a PROT_READ mapping refusing a
# write, a partial munmap trimming the front of a mapping, a double munmap, and
# a syscall copy through a revoked page. Every case prints its own line, so one
# green summary line is not enough.
send_line "mmapcheck"
assert_line "mmapcheck: MAP_FIXED onto a free range: ok" "MAP_FIXED landing at the requested address"
assert_line "mmapcheck: MAP_FIXED onto an occupied range (ENOMEM): ok" "MAP_FIXED refusing occupied frames"
assert_line "mmapcheck: MAP_FIXED overlapping a mapping (ENOMEM): ok" "MAP_FIXED refusing partial overlap"
assert_line "mmapcheck: MAP_FIXED below the mmap window (EINVAL): ok" "MAP_FIXED refusing kernel memory"
assert_line "mmapcheck: write into a read-only mapping (EFAULT): ok" "a PROT_READ mapping rejecting writes"
assert_line "mmapcheck: partial munmap trims the front page: ok" "partial munmap trimming a mapping"
assert_line "mmapcheck: double munmap (EINVAL): ok" "a double munmap being refused"
assert_line "mmapcheck: revoked pages fault syscall copies (EFAULT): ok" "a syscall copy through a munmapped page reaching the fixup"
assert_line "mmapcheck: mmap/munmap loop reuses frames: ok" "a mmap/munmap loop reusing the frames munmap kept reserved"
assert_line "mmapcheck: mixed sizes unmapped out of order coalesce into one run: ok" "a fragmented revoked arena being merged back into one reusable run"
# The boot self-test already produces one fixup line per side, so a second one
# can only come from a real syscall whose copy hit a revoked page: the range
# check passed and the fault, not the check, stopped the copy.
assert_line_count "usercopy: fixup recovered a ring 0 fault on the source page" 2 "a syscall copy faulting on a revoked source page"
assert_line_count "usercopy: fixup recovered a ring 0 fault on the destination page" 2 "a syscall copy faulting on a revoked destination page"
assert_line "mmapcheck: all mmap edges behaved" "every mmap edge case passing"

# Ring 3 fault containment: each child faults (page fault, write fault on a
# read-only mapping, NX execute fault, invalid opcode) and must die alone while
# the parent and the shell keep running. A kernel without these handlers would
# have triple-faulted on the first one, so reaching the summary line proves the
# machine survived all four.
send_line "faultcheck"
assert_line "faultcheck: store to an unmapped address: ok" "a ring 3 page fault killing only its process"
assert_line "faultcheck: store into a read-only mapping: ok" "a ring 3 write fault on a PROT_READ page"
assert_line "faultcheck: call into a non-executable page: ok" "a ring 3 NX execute fault"
assert_line "faultcheck: privileged instruction: ok" "a ring 3 general protection fault"
assert_line "faultcheck: divide by zero: ok" "a ring 3 divide error"
assert_line "faultcheck: invalid opcode: ok" "a ring 3 invalid opcode"
assert_line "faultcheck: normal exit code is not a signal: ok" "a normal exit code not being reported as a signal"
assert_line "faultcheck: all ring 3 faults contained" "every ring 3 fault being contained"

# Cross-process stack isolation. `isocheck` forks a child that writes a secret
# into its own stack window, then has a sibling -- a different process with its
# own window -- read and overwrite that same address with direct ring 3
# accesses. The victim's slot is user accessible only in the victim's tables,
# so both accesses must fault and each prober reports `: ok`. It then forks a
# child that hands the kernel its parent's slot address over a pipe -- after the
# fork, so the stack copy cannot rewrite it -- and asks the kernel to copy those
# bytes out through `write` and back in through `read`. The handler runs in ring
# 0, so those two calls are refused only if `validate_user_range` rejects the
# parent's window. Nothing earlier in this test reaches across processes, so
# reaching the summary proves the prober really ran.
send_line "isocheck"
assert_line "isocheck: an unrelated process reads another process's stack: ok" "an unrelated process being denied a read of another process's stack"
assert_line "isocheck: an unrelated process overwrites another process's stack: ok" "an unrelated process being denied a write to another process's stack"
assert_line "isocheck: a forked child reads its parent's stack through a syscall: ok" "a forked child being denied a syscall read of its parent's stack"
assert_line "isocheck: a forked child overwrites its parent's stack through a syscall: ok" "a forked child being denied a syscall write to its parent's stack"
assert_line "isocheck: isolation hole closed: every cross-process access was denied" "every cross-process access being denied"

# Every external command forks and execs, and its syscalls must not leave a
# copy of the process behind: a per-command leak of the loaded image exhausted
# the 1 MiB kernel heap after about eight commands. Nothing earlier in this
# test prints `/etc/hostname`, so requiring one `devine` line per iteration
# proves each of these fork+exec commands ran to completion.
for _ in $(seq 1 12); do
    send_line "cat /etc/hostname"
    sleep 0.3
done
assert_line_count "devine" 12 "twelve fork+exec commands completing in a row"

# The shell must have survived every command above: QEMU is still running and
# the kernel never panicked.
if ! kill -0 "$QEMU_PID" 2>/dev/null; then
    fail "QEMU exited before the test finished"
fi
if grep -qF "KERNEL PANIC" "$LOG"; then
    fail "kernel panicked during the test"
fi

echo "[boot-test] x86_64 assertions passed"

# ARM64: build-only unless an aarch64 system emulator is present. There is no
# portable way to assert on the aarch64 console here, so a missing emulator is
# reported rather than silently ignored.
echo "[boot-test] Building arm64 kernel..."
./build.sh arm64 > /dev/null

if [ -z "$QEMU_AARCH64" ]; then
    echo "[skip] qemu-system-aarch64 not found: arm64 kernel built but not booted"
else
    echo "[skip] aarch64 boot assertions are not implemented; arm64 kernel built only"
fi

echo "[boot-test] Done"
