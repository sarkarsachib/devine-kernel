# Userspace Support

This repository ships a tiny userspace toolchain that is built entirely from the `userspace/` tree. The goal of these utilities is not to be feature complete; they are designed to provide deterministic fixtures for the kernel ELF loader, syscalls, and integration tests.

## Layout

```
userspace/
├── apps/          # Small C programs (init, shell, cat, ls, stress)
├── libc/          # Minimal syscall wrapper and crt0
├── prebuilt/      # Architecture specific ELF binaries used by the kernel
├── rootfs/        # Staging area used when producing disk images
└── build.sh       # Convenience wrapper that builds everything end-to-end
```

## Building the C runtime and programs

1. Build the libc and crt objects:

   ```bash
   ./userspace/build.sh x86_64
   ```

   The script automatically invokes `make` inside `userspace/libc` and `userspace/apps`, copies the resulting binaries into `userspace/prebuilt/<arch>/`, and assembles a simple rootfs hierarchy under `userspace/rootfs/<arch>/`.

2. Optional: create an Ext2 image. If `genext2fs` is available it is used automatically. Otherwise a tarball is produced under `userspace/build/<arch>/rootfs.tar` which can be loop-mounted or unpacked into an existing disk image.

3. The kernel embeds the prebuilt binaries via `include_bytes!`. These files must exist before running `cargo build`. Use `userspace/build.sh` whenever the userland sources change.

## Adding new programs

1. Drop a new C file under `userspace/apps/src/` and add the binary name to the `PROGRAMS` variable inside `userspace/apps/Makefile`.
2. Rebuild via `./userspace/build.sh <arch>`.
3. Register the new binary path inside `src/userspace/mod.rs` so that `sys_exec` can resolve it via the builtin registry.

## libc / syscall ABI

The minimal libc exposes the following syscalls:

| Symbol | Syscall Number | Notes |
|--------|----------------|-------|
| `write` | 9 | fds 1 and 2 append to the kernel console buffer and the serial port |
| `read`  | 10 | fd 0 polls the serial port; pipe read ends and files also read |
| `open`  | 11 | Resolves a path in the in-memory filesystem, returns an fd |
| `close` | 12 | Releases the fd slot |
| `getdents` | 14 | Enumerates a directory fd (used by `opendir`/`readdir`) |
| `stat`  | 26 | Fills a `struct stat` from the in-memory filesystem |
| `brk`   | 7 | Tracks a per-process break inside the heap window; `brk(0)` returns the current break, and libc `malloc` grows the heap through it |
| `mmap`  | 5 | Anonymous mappings only: allocates real frames, zeroes them, maps them user-accessible and returns the address |
| `munmap` | 6 | Releases a tracked mapping's frames and revokes ring 3 access to them |
| `fork`  | 1 | Copies the current process |
| `exec`  | 2 | Loads a new ELF via the in-kernel loader |
| `wait`  | 3 | Blocks on child exit |
| `exit`  | 0 | Terminates the current thread |
| `getpid` | 4 | Returns the numeric PID |

`pipe` (13), `dup2` (23), `mmap` (5) and `munmap` (6) also have libc wrappers.
The kernel implements `ioctl`, `yield` and `clone` too, but the minimal libc does
not wrap them yet. `fstat` exists but returns `-ENOSYS` because the ABI has no
`fstat` number.

The fd table of every process starts with fd 0 = stdin, fd 1 = stdout and
fd 2 = stderr. The libc macros `stdin`, `stdout` and `stderr` are sentinel
`FILE *` values (`1`, `2`, `3`) that the formatted-I/O layer maps back to those
fds, so `fprintf(stderr, ...)` reaches the console on fd 2.

`crt0` installs `_start` for both x86_64 and AArch64 and jumps into `kuser_entry`, which in turn calls `main(argc, argv)` and exits with its return value.

## Integration expectations

* `/sbin/init` is started automatically once the kernel enables user mode. It spawns `/bin/sh` and waits for it to complete.
* The shell reads from STDIN and writes its `sh$ ` prompt and command output to STDOUT. On start it prints `sh: ready`.
* `cat` and `ls` are real programs backed by the in-memory filesystem in `src/memfs.rs`: `ls` enumerates directories through `opendir`/`readdir` (`open` + `getdents`) and `cat` prints file contents through `open` + `read`. `stress` runs a CPU loop and does not touch the filesystem.
* The filesystem is a fixed, read-only seed tree created on first use. There is no write path, so `cat` cannot create files and shell redirection to a file is rejected with `redirection to files unsupported`.
* Tests can drive the shell by calling `syscall::feed_stdin` and inspect user output through `syscall::take_stdout`.

## Rebuilding for other architectures

The build script accepts `x86_64` and `arm64`. Building the AArch64 binaries requires an `aarch64-linux-gnu-*` toolchain to be installed. When the toolchain is not available the script can still be invoked for `x86_64`; prebuilt ARM64 binaries that match the ELF loader expectations ship with the repository.

## Verified behaviour

Under QEMU (x86_64) the following was exercised end to end from the shell:

| Command | Result |
|---|---|
| `ls` | `bin  sbin  usr  etc` |
| `ls /bin` | `sh  cat  ls` |
| `cat /etc/motd` | prints the message of the day |
| `cat /etc/hostname` | `devine` |
| `cat /nope` | `cat: /nope: No such file or directory` |
| `ls /nope` | `ls: cannot access '/nope'` |

The kernel builds for both `x86_64` and `arm64`. Only the x86_64 image was
booted; the arm64 build was not run because no arm64 QEMU is available here.
