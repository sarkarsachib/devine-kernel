# Devine Kernel

A modern, cross-architecture kernel written in Rust. Supports x86_64 and ARM64/aarch64 architectures.

## Features

- **Multi-architecture support**: x86_64 and aarch64 targets
- **SMP Support**: Multi-core scheduling and execution
- **Userspace**: Ring‑3 `init` and `sh` plus utilities (`ls`, `cat`, `stress`) backed by an in-memory filesystem
- **Memory Management**: Paging, Heap, NUMA-aware allocation
- **Process Management**: Processes, Threads, Scheduler

## Documentation

- [Shell Reference](docs/SHELL.md)
- [Userspace Guide](docs/USERSPACE.md)
- [Syscall ABI](docs/SYSCALLS.md) — including userspace pointer validation and `EFAULT`

## Building

```bash
./build.sh x86_64
# or
./build.sh arm64
```

## Userspace

The userspace environment includes a `libc`, `init`, and `shell`. To build
userspace:
```bash
./userspace/build.sh
```

### What runs today

Boot-verified under QEMU (x86_64): the kernel loads `/sbin/init` and `/bin/sh`
in ring 3, the shell prints `sh: ready` and a `sh$ ` prompt, and the utilities
read a small in-memory filesystem exposed through `open`, `read`, `getdents`
and `stat`:

| Command | Result |
|---|---|
| `ls` | lists `/`: `bin  sbin  usr  etc` |
| `ls /bin` | lists `sh  cat  ls` |
| `cat /etc/motd` | prints the message of the day |
| `cat /etc/hostname` | prints `devine` |
| `cat /nope` | `cat: /nope: No such file or directory` |
| `ls /nope` | `ls: cannot access '/nope'` |
| `ptrcheck` | every bad pointer rejected with `EFAULT` |

The filesystem is a fixed seed tree initialised on first use
(`src/memfs.rs`). It is read-only and is not connected to the unlinked Ext2
code in `src/fs/`. `/bin/sh`, `/bin/cat`, `/bin/ls`, `/sbin/init` and
`/usr/bin/stress` appear in that tree so `ls` shows the paths the shell can
exec; their bytes are the binaries embedded in the kernel image, not files in
the tree, and `cat` on them says so.

## Running

```bash
make qemu-x86_64
```

## Project Structure

- `src/`: Kernel source code
- `userspace/`: Userspace applications and libc
- `tests/`: Integration tests
- `docs/`: Documentation
