# Shell Reference

The integrated shell provides a basic command-line interface for interacting with the Devine OS kernel.

## Built-in Commands

Handled inside the shell process (no `fork`):

- `exit [code]`: Terminates the shell session.
- `cd`: Not supported - reports `cd: unsupported (no chdir syscall)`.
- `export [NAME=VALUE...]`: Sets or lists shell variables.
- `unset NAME...`: Removes a variable, alias or function.
- `alias [NAME=VALUE...]`: Sets or lists aliases.
- `history`: Prints the command history.
- `set [-e] [+e] [-x] [+x]`: Toggles errexit and xtrace.
- `jobs`, `fg [pid]`, `disown [pid]`: Job-table bookkeeping.
- `:` and `true`: Return 0. `false`: Return 1.

Other names are exec'd from `/bin/`, `/usr/bin/` or `/sbin/`.

Only `exit`, `:`, `true` and `false` were exercised during boot verification.
The rest are present in `userspace/apps/src/shell.c` but were not exercised.

## Features

- **Standard I/O**: Reads from standard input (serial port) and writes to standard output.
- **Process Management**: Uses `fork` and `exec` to launch commands.
- **Scripts**: `sh -c 'command'` evaluates a single string. Passing a script
  path is rejected: `sh: script execution unsupported (no filesystem); use: sh -c '...'`.
- **Redirection**: `>` to a file is rejected (`redirection to files unsupported`);
  there is no writable filesystem.

## Startup Behavior

On boot, `init` launches `/bin/sh`. The shell prints:
```
sh: ready
```
and then the prompt:
```
sh$
```

## Troubleshooting

- **No Output**: Ensure your serial port is configured correctly (115200 baud, 8N1).
- **No Input**: If typing doesn't work, check if the terminal emulator is sending characters correctly. The shell uses polling on the serial port.

## Utilities

Bundled utilities:
- `init` (`/sbin/init`): Process ID 1, system initializer.
- `sh` (`/bin/sh`): The shell.
- `cat` (`/bin/cat`): Print files (usage: `cat FILE...`). Reads the in-memory
  filesystem; a missing file prints `cat: PATH: No such file or directory`.
- `ls` (`/bin/ls`): List directory contents (usage: `ls [PATH...]`). Lists the
  in-memory filesystem; a missing path prints `ls: cannot access 'PATH'`.
- `stress` (`/usr/bin/stress`): Stress test tool.

All five paths appear in the in-memory filesystem so `ls` shows what the shell
can exec, but the executable bytes come from the initramfs embedded in the
kernel image.
