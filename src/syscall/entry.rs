//! Architecture entry stubs for the syscall ABI.
//!
//! Every `syscall` records the full ring-3 register state in `USER_ENTER_CTX`
//! (and runs the handler on a dedicated kernel stack), so a syscall that has to
//! give up the CPU can be resumed later by replaying its instruction.

use crate::process::Context;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use core::arch::global_asm;

#[cfg(target_arch = "x86_64")]
#[no_mangle]
pub static mut USER_ENTER_CTX: Context = Context::empty();

#[cfg(target_arch = "x86_64")]
#[no_mangle]
pub static mut SYSCALL_STACK: [u8; 64 * 1024] = [0; 64 * 1024];

/// The ring-3 context at the most recent `syscall` instruction.
pub fn captured_user_context() -> Context {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let mut ctx = core::ptr::read_volatile(core::ptr::addr_of!(USER_ENTER_CTX));
        // Cooperative only: a timer interrupt in ring 3 must never preempt a
        // thread, because nothing saves its kernel continuation.
        ctx.rflags &= !0x200;
        ctx
    }
    #[cfg(not(target_arch = "x86_64"))]
    Context::empty()
}

#[cfg(target_arch = "x86_64")]
global_asm!(r#"
    .section .text
    .att_syntax
    .global syscall_entry
    .type syscall_entry, @function

// Field offsets are `Context`'s: r15 0, r14 8, r13 16, r12 24, r11 32,
// r10 40, r9 48, r8 56, rdi 64, rsi 72, rbp 80, rbx 88, rdx 96, rcx 104,
// rax 112, rip 120, cs 128, rflags 136, rsp 144, ss 152.
syscall_entry:
    movq %rsp, USER_ENTER_CTX+144(%rip)
    leaq SYSCALL_STACK+65536(%rip), %rsp
    andq $-16, %rsp

    movq %r15, USER_ENTER_CTX+0(%rip)
    movq %r14, USER_ENTER_CTX+8(%rip)
    movq %r13, USER_ENTER_CTX+16(%rip)
    movq %r12, USER_ENTER_CTX+24(%rip)
    movq %r11, USER_ENTER_CTX+32(%rip)
    movq %r10, USER_ENTER_CTX+40(%rip)
    movq %r9,  USER_ENTER_CTX+48(%rip)
    movq %r8,  USER_ENTER_CTX+56(%rip)
    movq %rdi, USER_ENTER_CTX+64(%rip)
    movq %rsi, USER_ENTER_CTX+72(%rip)
    movq %rbp, USER_ENTER_CTX+80(%rip)
    movq %rbx, USER_ENTER_CTX+88(%rip)
    movq %rdx, USER_ENTER_CTX+96(%rip)
    movq %rcx, USER_ENTER_CTX+120(%rip)
    movq %rax, USER_ENTER_CTX+112(%rip)
    movq $0x23, USER_ENTER_CTX+128(%rip)
    movq %r11, USER_ENTER_CTX+136(%rip)
    movq $0x1b, USER_ENTER_CTX+152(%rip)

    pushq %rax
    pushq %r9
    movq %r8, %r9
    movq %r10, %r8
    movq %rdx, %rcx
    movq %rsi, %rdx
    movq %rdi, %rsi
    movq %rax, %rdi
    call syscall_handler
    addq $16, %rsp

    movq USER_ENTER_CTX+0(%rip), %r15
    movq USER_ENTER_CTX+8(%rip), %r14
    movq USER_ENTER_CTX+16(%rip), %r13
    movq USER_ENTER_CTX+24(%rip), %r12
    movq USER_ENTER_CTX+40(%rip), %r10
    movq USER_ENTER_CTX+48(%rip), %r9
    movq USER_ENTER_CTX+56(%rip), %r8
    movq USER_ENTER_CTX+64(%rip), %rdi
    movq USER_ENTER_CTX+72(%rip), %rsi
    movq USER_ENTER_CTX+80(%rip), %rbp
    movq USER_ENTER_CTX+88(%rip), %rbx
    movq USER_ENTER_CTX+96(%rip), %rdx
    movq USER_ENTER_CTX+120(%rip), %rcx
    movq USER_ENTER_CTX+136(%rip), %r11
    // Back onto the caller's own stack before returning to ring 3.
    movq USER_ENTER_CTX+144(%rip), %rsp
    sysretq

// Resume ring 3 from a saved `Context` (`rdi`). Never returns.
    .global enter_user_context
    .type enter_user_context, @function
enter_user_context:
    movq %rdi, %rax
    pushq 96(%rax)
    pushq 152(%rax)
    pushq 144(%rax)
    pushq 136(%rax)
    pushq 128(%rax)
    pushq 120(%rax)
    movq 0(%rax), %r15
    movq 8(%rax), %r14
    movq 16(%rax), %r13
    movq 24(%rax), %r12
    movq 32(%rax), %r11
    movq 40(%rax), %r10
    movq 48(%rax), %r9
    movq 56(%rax), %r8
    movq 64(%rax), %rdi
    movq 72(%rax), %rsi
    movq 80(%rax), %rbp
    movq 88(%rax), %rbx
    movq 104(%rax), %rcx
    movq 96(%rax), %rdx
    movq 112(%rax), %rax
    iretq
"#);

#[cfg(target_arch = "aarch64")]
global_asm!(r#"
    .section .text
    .global svc_entry
    .type svc_entry, %function

// AArch64 SVC entry from EL0.
//
// Userspace ABI:
//   x8 = syscall number
//   x0..x5 = args 1..6
//
// Kernel ABI (AAPCS64):
//   x0..x6 = syscall_handler(number, a1..a6)
svc_entry:
    stp x29, x30, [sp, #-16]!
    mov x29, sp

    mov x6, x5
    mov x5, x4
    mov x4, x3
    mov x3, x2
    mov x2, x1
    mov x1, x0
    mov x0, x8

    bl syscall_handler

    ldp x29, x30, [sp], #16
    eret
"#);
