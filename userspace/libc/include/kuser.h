#ifndef KUSER_LIBC_H
#define KUSER_LIBC_H

#include <stddef.h>
#include <stdint.h>

int open(const char *pathname, int flags);

long write(int fd, const void *buf, size_t len);
long read(int fd, void *buf, size_t len);
int fork(void);
int exec(const char *path, const char *const argv[]);

int wait(int pid);
int waitpid(int pid, int *status);

int pipe(int pipefd[2]);
int dup2(int oldfd, int newfd);
int close(int fd);

int getpid(void);
void exit(int code) __attribute__((noreturn));

/* Anonymous mappings. Every value below mirrors PROT_/MAP_ in
   src/syscall/mod.rs. */
#define PROT_READ  1
#define PROT_WRITE 2
#define PROT_EXEC  4

#define MAP_FIXED     0x10
#define MAP_ANONYMOUS 0x20

void *mmap(void *addr, size_t length, int prot, int flags, int fd, long offset);
int munmap(void *addr, size_t length);

#endif /* KUSER_LIBC_H */
