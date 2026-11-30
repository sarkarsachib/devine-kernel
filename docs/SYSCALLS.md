# System Call ABI

This document specifies the **stable, cross‑architecture system call ABI** exposed to userspace.

The syscall interface is the single, stable boundary between userspace and the kernel. Syscall numbers and their metadata (privilege/capability requirements and argument layout) are defined by the kernel’s syscall descriptor table in `src/syscall/mod.rs`.

## Common semantics

- **Syscall number namespace**: one global numbering scheme shared by all architectures.
- **Maximum arguments**: 6 machine‑word arguments.
- **Return value**:
  - On success: a non‑negative integer result.
  - On failure: a **negative errno** value (Linux‑style), e.g. `-EPERM`.
- **Errors**: the kernel returns a negative errno. The values currently used are `-EPERM` (1), `-ENOENT` (2), `-ESRCH` (3), `-EINVAL` (22), `-ENOTDIR` (20), `-EBADF` (9), `-ENOMEM` (12), `-EFAULT` (14) and `-ENOSYS` (38).
- **Denied calls**: if a syscall fails the privilege ring check or the capability mask check, it returns **`-EPERM`**.
- **Userspace pointers**: every pointer argument is validated before the kernel dereferences it (see [Userspace pointer validation](#userspace-pointer-validation)). A pointer the caller does not own fails with **`-EFAULT`**.

## Userspace pointer validation

Syscalls that take a userspace pointer (`write`, `read`, `open`, `stat`, `exec`, `getdents`, `pipe`, `wait`'s status word) validate the range before touching it. The kernel has one shared address space, so there is no per-process page table to walk: validation is bounds-based against the regions that belong to the calling process.

A range is accepted when it lies entirely within one of:

- an ELF `PT_LOAD` segment of the process's current image,
- the process's own stack window,
- the process's own heap window,
- for a forked child, its parent's stack window. A fork here copies the parent's stack into a different window, so the child's registers are rebased into the copy (`rsp`, `rbp`, `rbx`, `r12`-`r15`), but pointer values already spilled onto that stack still name the parent's window. Keeping the child at the parent's addresses with copy-on-write pages would remove the allowance; it needs per-process page tables, which this kernel does not have.

Writes additionally require a writable target: an image segment must carry the `WRITABLE` flag, and the stack and heap windows are always writable. Strings and pointer arrays are validated element by element, one byte and one pointer slot at a time, so a NUL terminator cannot be read from memory the caller does not own.

A rejected pointer returns `-EFAULT`. The libc wrappers turn that into `-1` with `errno` set to `EFAULT` (14). `tests/qemu_syscall_smoke.sh` boots `/usr/bin/ptrcheck`, which passes an address outside every window to `write`, `read`, `open`, `stat` and `exec` and asserts each one is rejected.

## x86_64 ABI (`syscall` / `sysretq`)

### Userspace → kernel entry

Userspace must invoke:

- `syscall`

Register convention on entry:

| Purpose | Register |
|---|---|
| Syscall number | `RAX` |
| Arg0 | `RDI` |
| Arg1 | `RSI` |
| Arg2 | `RDX` |
| Arg3 | `R10` |
| Arg4 | `R8` |
| Arg5 | `R9` |

Clobbers (as with Linux):
- `RCX` and `R11` are clobbered by the CPU during `syscall`.

### Kernel → userspace return

- Return instruction: `sysretq`
- Return value is placed in `RAX`.
- `RCX` contains the return RIP and `R11` contains the return RFLAGS when executing `sysretq`.

### Required MSR configuration

The kernel must configure the syscall MSRs during early boot:

- `IA32_EFER.SCE` (enable `syscall`/`sysret`)
- `IA32_STAR` (kernel/user CS/SS selectors)
- `IA32_LSTAR` (64‑bit entry point RIP)
- `IA32_FMASK` (RFLAGS mask applied on entry)

In this tree, the intended configuration is performed during early boot in `src/x86_64/boot.s` and the entry stub targets the symbol `syscall_entry`.

## AArch64 ABI (`svc #0`)

### Userspace → kernel entry

Userspace must invoke:

- `svc #0`

Register convention on entry:

| Purpose | Register |
|---|---|
| Syscall number | `X8` |
| Arg0..Arg5 | `X0..X5` |

### Kernel → userspace return

- Return instruction: `eret`
- Return value is placed in `X0`.

### Exception vector

The kernel must install an exception vector base (`VBAR_EL1`) containing a handler for **synchronous exceptions from EL0** (the `svc` path). In this tree, the boot code in `src/arm64/boot.s` installs the vector base and routes the EL0 SVC case to the symbol `svc_entry`.

## Syscall numbering and metadata

Syscall numbers are stable. Unimplemented/reserved numbers are retained as placeholders so that the ABI remains stable as new subsystems (VFS, IPC, sysfs, …) are brought up.

The authoritative table is in `src/syscall/mod.rs` (search for `SYSCALL_TABLE`). A snapshot of the currently reserved ABI:

| Number | Name | Status |
|---:|---|---|
| 0 | `exit` | implemented — terminates the calling thread |
| 1 | `fork` | implemented — copies the current process |
| 2 | `exec` | implemented — loads an ELF from the kernel's embedded program registry |
| 3 | `wait` | implemented — blocks on a child, returns its pid and writes a POSIX-style status word to the optional pointer: a normal exit packs its code into bits 8-15 (`status & 0x7f == 0`), a fault death puts its signal number in the low seven bits |
| 4 | `getpid` | implemented — returns the numeric pid |
| 5 | `mmap` | implemented — anonymous only (`MAP_ANONYMOUS`, offset 0): allocates contiguous frames, zeroes them, maps them user-accessible with the requested `PROT_` flags and tracks the region; range is `[0x0200_0000, 0x1_0000_0000)` |
| 6 | `munmap` | implemented — unmaps a tracked region from its base, revokes ring 3 access and returns the frames to the allocator; a larger length trims the region's front |
| 7 | `brk` | implemented — the whole per-process heap window is mapped at exec; `brk` tracks a per-process break inside it, `brk(0)` returns the current break, and an out-of-window request returns the unchanged break |
| 8 | `clone` | implemented — creates a thread |
| 9 | `write` | implemented — fds 1 and 2 go to the console and serial port; pipe write ends accept bytes |
| 10 | `read` | implemented — fd 0 polls the serial port, pipe read ends and files are also readable |
| 11 | `open` | implemented — resolves a path in the in-memory filesystem, returns an fd |
| 12 | `close` | implemented — releases the fd slot |
| 13 | `pipe` | implemented — writes a read/write pipe fd pair to userspace |
| 14 | `getdents` | implemented — enumerates a directory fd, `.` then `..` then children |
| 15 | `ioctl` | partial — `0x5401`–`0x5414` return 0, anything else `-EINVAL` |
| 16 | `yield` | implemented — yields the CPU |
| 17 | `nanosleep` | `-ENOSYS` |
| 18 | `ipc_send` | `-ENOSYS` |
| 19 | `ipc_recv` | `-ENOSYS` |
| 20 | `shm_create` | `-ENOSYS` |
| 21 | `shm_map` | `-ENOSYS` |
| 22 | `sysfs_read` | `-ENOSYS` |
| 23 | `dup2` | implemented — duplicates an fd onto a target number |
| 24 | `debug_log` | `-ENOSYS` |
| 25 | `sysfs_write` | `-ENOSYS` |
| 26 | `stat` | implemented — fills the userspace `struct stat` from the in-memory filesystem |
| 27–31 | reserved | `-ENOSYS` placeholders (`SYSCALL_MAX` is 32) |

`fstat` has no syscall number; the libc wrapper returns `-ENOSYS`.

## Filesystem-backed calls

`open`, `read`, `getdents` and `stat` are served by the in-memory filesystem in
`src/memfs.rs`. It is a fixed, read-only seed tree created on first use; there
is no write path and no connection to the unlinked Ext2 code in `src/fs/`.
Paths are resolved from the root, because there is no per-process working
directory (and no `chdir` syscall).

### `getdents` record layout

Each record is 8-byte aligned:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `ino` |
| 8 | 8 | next offset |
| 16 | 2 | record length |
| 18 | 1 | entry type (`4` directory, `8` regular file) |
| 19 | 1 | padding |
| 20 | … | name, NUL-terminated |

Index 0 is `.`, index 1 is `..`, and children start at index 2 in creation
order.
