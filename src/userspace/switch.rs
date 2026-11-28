//! Cooperative switching between ring-3 threads.
//!
//! There is one address space and one CPU, so a thread gives up the CPU only
//! when it blocks or exits. The blocked thread's ring-3 context is stored in its
//! `Thread`, with `rip` pointing back at the `syscall` instruction, so resuming
//! it simply replays the syscall (and that time it finds what it was waiting
//! for). Exiting threads are dropped and the next runnable thread is entered.

use crate::process::{
    scheduler,
    thread::{self, ThreadState, THREAD_TABLE},
    Context, ThreadId,
};
use crate::syscall::entry;

extern "C" {
    fn enter_user_context(ctx: *const Context);
}

fn halt(msg: &[u8]) -> ! {
    crate::drivers::serial::CONSOLE.lock().send_buffer(msg);
    loop {
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack));
        }
    }
}

fn save_current(blocked: bool) {
    let Some(tid) = scheduler::current_thread() else {
        return;
    };
    let mut ctx = entry::captured_user_context();
    if blocked {
        ctx.rip = ctx.rip.wrapping_sub(2);
    }
    let mut threads = THREAD_TABLE.lock();
    if let Some(current) = threads.get_thread_mut(tid) {
        current.context = ctx;
        current.set_state(if blocked {
            ThreadState::Blocked
        } else {
            ThreadState::Ready
        });
    }
}

fn pick_next(exclude: Option<ThreadId>) -> Option<ThreadId> {
    let threads = THREAD_TABLE.lock();
    threads
        .all_threads()
        .filter(|t| t.state == ThreadState::Ready && Some(t.id) != exclude)
        .map(|t| t.id)
        .min_by_key(|id| id.0)
}

fn enter(tid: ThreadId) -> ! {
    let ctx = {
        let threads = THREAD_TABLE.lock();
        match threads.get_thread(tid) {
            Some(t) => t.context,
            None => halt(b"kernel: picked a missing thread\n"),
        }
    };
    thread::set_thread_state(tid, ThreadState::Running);
    scheduler::set_current_thread(tid);
    unsafe {
        enter_user_context(&ctx);
    }
    halt(b"kernel: iretq returned\n")
}

/// Block the calling thread and run the next runnable one.
pub fn block_and_switch() -> ! {
    let current = scheduler::current_thread();
    save_current(true);
    match pick_next(current) {
        Some(next) => enter(next),
        None => halt(b"kernel: every thread is blocked\n"),
    }
}

/// Finish the calling thread and run the next runnable one.
pub fn switch_after_exit() -> ! {
    let current = scheduler::current_thread();
    if let Some(tid) = current {
        thread::set_thread_state(tid, ThreadState::Terminated);
    }
    match pick_next(current) {
        Some(next) => enter(next),
        None => halt(b"kernel: no runnable thread; halting\n"),
    }
}

/// Enter ring 3 with the current thread's stored context.
pub fn resume_current() -> ! {
    match scheduler::current_thread() {
        Some(tid) => enter(tid),
        None => halt(b"kernel: resume without a thread\n"),
    }
}
