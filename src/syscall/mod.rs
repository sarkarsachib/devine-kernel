use core::{slice, str};

#[cfg(not(test))]
use alloc::{collections::VecDeque, string::String, vec::Vec};
#[cfg(test)]
use std::{collections::VecDeque, string::String, vec::Vec};

use spin::Mutex;

use crate::memory::{frame_allocator::allocate_frame, paging::Page, VirtAddr};
use crate::process::{
    self,
    create_process,
    create_thread,
    scheduler,
    thread::{self, ThreadState, THREAD_TABLE},
    Context,
    FdObject,
    PipeEnd,
    ProcessId,
    ThreadId,
};
use crate::process::loader::TargetArch;
use crate::security::{
    CapMask, PrivilegeLevel, CAP_CONSOLE_IO, CAP_PROC_MANAGE, CAP_VM_MANAGE,
};
use crate::process::loader;
use crate::userspace;
use crate::drivers::serial::SERIAL1;

pub mod entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Errno {
    EPERM = 1,
    ENOENT = 2,
    ESRCH = 3,
    ENOMEM = 12,
    EFAULT = 14,
    ENOTDIR = 20,
    EINVAL = 22,
    EBADF = 9,
    ENOSYS = 38,
    InvalidSyscall = 39,
    ProcessNotFound = 100,
    InvalidArgument = 101,
}

pub type SyscallResult = Result<usize, Errno>;
pub type SyscallError = Errno;

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct SyscallArgs {
    pub a1: usize,
    pub a2: usize,
    pub a3: usize,
    pub a4: usize,
    pub a5: usize,
    pub a6: usize,
}

impl SyscallArgs {
    pub const fn new(a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize) -> Self {
        Self { a1, a2, a3, a4, a5, a6 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyscallArgKind {
    None,
    Usize,
    Fd,
    Ptr,
    Len,
    Flags,
    Offset,
    CStringPtr,
    CStringArrayPtr,
}

pub type SyscallHandlerFn = fn(SyscallArgs) -> SyscallResult;

#[derive(Clone, Copy)]
pub struct SyscallDescriptor {
    pub number: usize,
    pub name: &'static str,
    pub handler: SyscallHandlerFn,
    pub max_caller_ring: PrivilegeLevel,
    pub required_capabilities: CapMask,
    pub args: [SyscallArgKind; 6],
}

const fn arg_spec(
    a1: SyscallArgKind,
    a2: SyscallArgKind,
    a3: SyscallArgKind,
    a4: SyscallArgKind,
    a5: SyscallArgKind,
    a6: SyscallArgKind,
) -> [SyscallArgKind; 6] {
    [a1, a2, a3, a4, a5, a6]
}

const CAP_NONE: CapMask = 0;

fn sys_unimplemented(_: SyscallArgs) -> SyscallResult {
    Err(Errno::ENOSYS)
}

pub const SYS_EXIT: usize = 0;
pub const SYS_FORK: usize = 1;
pub const SYS_EXEC: usize = 2;
pub const SYS_WAIT: usize = 3;
pub const SYS_GETPID: usize = 4;
pub const SYS_MMAP: usize = 5;
pub const SYS_MUNMAP: usize = 6;
pub const SYS_BRK: usize = 7;
pub const SYS_CLONE: usize = 8;
pub const SYS_WRITE: usize = 9;
pub const SYS_READ: usize = 10;
pub const SYS_OPEN: usize = 11;
pub const SYS_CLOSE: usize = 12;
pub const SYS_PIPE: usize = 13;
pub const SYS_GETDENTS: usize = 14;
pub const SYS_IOCTL: usize = 15;
pub const SYS_YIELD: usize = 16;
pub const SYS_NANOSLEEP: usize = 17;
pub const SYS_IPC_SEND: usize = 18;
pub const SYS_IPC_RECV: usize = 19;
pub const SYS_SHM_CREATE: usize = 20;
pub const SYS_SHM_MAP: usize = 21;
pub const SYS_SYSFS_READ: usize = 22;
pub const SYS_DUP2: usize = 23;
pub const SYS_DEBUG_LOG: usize = 24;
pub const SYS_SYSFS_WRITE: usize = 25;
pub const SYS_STAT: usize = 26;

pub const SYSCALL_MAX: usize = 32;

pub static SYSCALL_TABLE: [SyscallDescriptor; SYSCALL_MAX] = [
    SyscallDescriptor {
        number: SYS_EXIT,
        name: "exit",
        handler: sys_exit,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Usize, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_FORK,
        name: "fork",
        handler: sys_fork,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_PROC_MANAGE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_EXEC,
        name: "exec",
        handler: sys_exec,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_PROC_MANAGE,
        args: arg_spec(SyscallArgKind::CStringPtr, SyscallArgKind::CStringArrayPtr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_WAIT,
        name: "wait",
        handler: sys_wait,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_PROC_MANAGE,
        args: arg_spec(SyscallArgKind::Usize, SyscallArgKind::Ptr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_GETPID,
        name: "getpid",
        handler: sys_getpid,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_MMAP,
        name: "mmap",
        handler: sys_mmap,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_VM_MANAGE,
        args: arg_spec(SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::Flags, SyscallArgKind::Flags, SyscallArgKind::Fd, SyscallArgKind::Offset),
    },
    SyscallDescriptor {
        number: SYS_MUNMAP,
        name: "munmap",
        handler: sys_munmap,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_VM_MANAGE,
        args: arg_spec(SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_BRK,
        name: "brk",
        handler: sys_brk,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_VM_MANAGE,
        args: arg_spec(SyscallArgKind::Ptr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_CLONE,
        name: "clone",
        handler: sys_clone,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_PROC_MANAGE,
        args: arg_spec(SyscallArgKind::Flags, SyscallArgKind::Ptr, SyscallArgKind::Ptr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_WRITE,
        name: "write",
        handler: sys_write,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_CONSOLE_IO,
        args: arg_spec(SyscallArgKind::Fd, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_READ,
        name: "read",
        handler: sys_read,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_CONSOLE_IO,
        args: arg_spec(SyscallArgKind::Fd, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_OPEN,
        name: "open",
        handler: sys_open,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::CStringPtr, SyscallArgKind::Flags, SyscallArgKind::Flags, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_CLOSE,
        name: "close",
        handler: sys_close,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_CONSOLE_IO,
        args: arg_spec(SyscallArgKind::Fd, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_PIPE,
        name: "pipe",
        handler: sys_pipe,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_CONSOLE_IO,
        args: arg_spec(SyscallArgKind::Ptr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    // 14 reserved
    SyscallDescriptor {
        number: SYS_GETDENTS,
        name: "getdents",
        handler: sys_getdents,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Fd, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_IOCTL,
        name: "ioctl",
        handler: sys_ioctl,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_CONSOLE_IO,
        args: arg_spec(SyscallArgKind::Fd, SyscallArgKind::Flags, SyscallArgKind::Ptr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_YIELD,
        name: "yield",
        handler: sys_yield,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_NANOSLEEP,
        name: "nanosleep",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Ptr, SyscallArgKind::Ptr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_IPC_SEND,
        name: "ipc_send",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Usize, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::Flags, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_IPC_RECV,
        name: "ipc_recv",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Usize, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::Flags, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_SHM_CREATE,
        name: "shm_create",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Usize, SyscallArgKind::Len, SyscallArgKind::Flags, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_SHM_MAP,
        name: "shm_map",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Usize, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::Flags, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_SYSFS_READ,
        name: "sysfs_read",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::CStringPtr, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_DUP2,
        name: "dup2",
        handler: sys_dup2,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_CONSOLE_IO,
        args: arg_spec(SyscallArgKind::Fd, SyscallArgKind::Fd, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_DEBUG_LOG,
        name: "debug_log",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring0,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: SYS_SYSFS_WRITE,
        name: "sysfs_write",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::CStringPtr, SyscallArgKind::Ptr, SyscallArgKind::Len, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    // 26..31 reserved
    SyscallDescriptor {
        number: SYS_STAT,
        name: "stat",
        handler: sys_stat,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::CStringPtr, SyscallArgKind::Ptr, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: 27,
        name: "reserved27",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: 28,
        name: "reserved28",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: 29,
        name: "reserved29",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: 30,
        name: "reserved30",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
    SyscallDescriptor {
        number: 31,
        name: "reserved31",
        handler: sys_unimplemented,
        max_caller_ring: PrivilegeLevel::Ring3,
        required_capabilities: CAP_NONE,
        args: arg_spec(SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None, SyscallArgKind::None),
    },
];

struct ZombieChild {
    parent: ProcessId,
    child: ProcessId,
    status: usize,
}

struct Waiter {
    parent: ProcessId,
    tid: ThreadId,
    target: Option<ProcessId>,
}

static USER_STDOUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static USER_STDIN: Mutex<VecDeque<u8>> = Mutex::new(VecDeque::new());
static ZOMBIE_CHILDREN: Mutex<Vec<ZombieChild>> = Mutex::new(Vec::new());
static WAITERS: Mutex<Vec<Waiter>> = Mutex::new(Vec::new());

/// The table is indexed by syscall number, so entry `i` must describe syscall `i`.
/// This fails the build if the table and the numbering ever drift apart.
const _: () = {
    let mut i = 0;
    while i < SYSCALL_TABLE.len() {
        assert!(SYSCALL_TABLE[i].number == i);
        i += 1;
    }
};

fn syscall_descriptor(syscall_number: usize) -> Option<&'static SyscallDescriptor> {
    SYSCALL_TABLE.get(syscall_number)
}

fn current_thread_snapshot() -> Result<(ThreadId, thread::Thread), Errno> {
    let tid = scheduler::current_thread().ok_or(Errno::ESRCH)?;
    let thread = thread::get_thread(tid).ok_or(Errno::ESRCH)?;
    Ok((tid, thread))
}

fn current_process_id() -> Result<ProcessId, Errno> {
    let (_, thread) = current_thread_snapshot()?;
    Ok(thread.process_id)
}

fn current_arch() -> TargetArch {
    #[cfg(target_arch = "x86_64")]
    {
        TargetArch::X86_64
    }

    #[cfg(target_arch = "aarch64")]
    {
        TargetArch::AArch64
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        TargetArch::X86_64
    }
}

pub fn handle_syscall(syscall_number: usize, args: SyscallArgs) -> SyscallResult {
    let descriptor = syscall_descriptor(syscall_number).ok_or(Errno::ENOSYS)?;
    debug_assert_eq!(descriptor.number, syscall_number);

    let (_, thread) = current_thread_snapshot()?;

    // Read only the fields the policy needs. Cloning the `Process` here copied
    // its loaded image (tens of kilobytes) on every syscall, and the calls that
    // never return to this frame -- exec, exit, a blocking wait -- abandoned
    // that copy on a dead stack: a live leak of one image per external command.
    let (privileged, capable) = {
        let table = process::PROCESS_TABLE.lock();
        let process = table.get_process(thread.process_id).ok_or(Errno::ESRCH)?;
        (
            process.security.is_privileged_enough(descriptor.max_caller_ring),
            process
                .security
                .has_capabilities(descriptor.required_capabilities),
        )
    };

    if !privileged || !capable {
        return Err(Errno::EPERM);
    }

    (descriptor.handler)(args)
}

#[no_mangle]
pub extern "C" fn syscall_handler(
    syscall_number: usize,
    arg1: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
    arg6: usize,
) -> isize {
    let _ = arg6;
    let result =
        handle_syscall(syscall_number, SyscallArgs::new(arg1, arg2, arg3, arg4, arg5, arg6));
    match result {
        Ok(value) => value as isize,
        Err(errno) => -(errno as isize),
    }
}

fn sys_exit(args: SyscallArgs) -> SyscallResult {
    let (tid, thread) = current_thread_snapshot()?;
    finalize_thread(tid, thread, args.a1);
    #[cfg(target_arch = "x86_64")]
    crate::userspace::switch::switch_after_exit();
    Ok(args.a1)
}




fn sys_fork(_: SyscallArgs) -> SyscallResult {
    let (_, thread) = current_thread_snapshot()?;
    let parent_process = process::get_process(thread.process_id).ok_or(Errno::ESRCH)?;

    // No per-process page table: children share the boot identity map, so the
    // frame here is only an identity token (same as the init process).
    let new_page_frame = crate::memory::frame_allocator::Frame {
        start_address: crate::memory::PhysAddr(0),
    };
    let child_security = parent_process.security.clone();
    let child_fds = parent_process.file_descriptors.inherit();

    let child_pid = create_process(
        parent_process.name.clone(),
        new_page_frame,
        child_security,
        child_fds,
    )
    .ok_or(Errno::ENOMEM)?;

    {
        let mut table = process::PROCESS_TABLE.lock();
        if let Some(child) = table.get_process_mut(child_pid) {
            child.parent = Some(parent_process.id);
            child.image = parent_process.image.clone();
            let (stack_bottom, stack_top) = loader::stack_window(child_pid);
            child.address_space.stack_start = VirtAddr::new(stack_bottom);
            child.address_space.stack_end = VirtAddr::new(stack_top);
            let (heap_bottom, heap_top) = loader::heap_window(child_pid);
            child.address_space.heap_start = VirtAddr::new(heap_bottom);
            child.address_space.heap_end = VirtAddr::new(heap_top);
            child.address_space.heap_break = VirtAddr::new(heap_bottom);
        }
        if let Some(parent) = table.get_process_mut(parent_process.id) {
            parent.children.push(child_pid);
        }
    }

    // The child resumes at the parent's `syscall` return point with rax = 0,
    // on its own copy of the parent's stack window.
    let parent_ctx = crate::syscall::entry::captured_user_context();
    #[cfg(target_arch = "x86_64")]
    let child_rsp = fork_stack_window(parent_process.id, child_pid, parent_ctx.rsp)?;
    #[cfg(not(target_arch = "x86_64"))]
    let child_rsp = parent_ctx.rsp;

    let child_tid = create_thread(
        child_pid,
        thread.priority,
        VirtAddr::new(parent_ctx.rip),
        thread.kernel_stack,
        Some(VirtAddr::new(child_rsp)),
    )
    .ok_or(Errno::ENOMEM)?;

    {
        let mut threads = THREAD_TABLE.lock();
        if let Some(child) = threads.get_thread_mut(child_tid) {
            let mut ctx = parent_ctx;
            ctx.rax = 0;
            ctx.rsp = child_rsp;
            // rsp is not the only register that can still name the parent's
            // stack; move the rest into the child's copy too.
            #[cfg(target_arch = "x86_64")]
            rebase_fork_registers(parent_process.id, child_pid, &mut ctx);
            child.context = ctx;
            child.user_stack = Some(VirtAddr::new(child_rsp));
        }
    }

    scheduler::add_thread(child_tid);
    Ok(child_pid.0)
}

/// Give a forked child a private copy of the parent's stack window.
///
/// All processes share one address space, so a child that resumed on the
/// parent's stack would read whatever the parent pushed there after the fork
/// (the return address of its `call wait`, for instance). Copy the whole window
/// and return the matching stack pointer inside the child's copy.
#[cfg(target_arch = "x86_64")]
fn fork_stack_window(
    parent: process::ProcessId,
    child: process::ProcessId,
    parent_rsp: u64,
) -> Result<u64, Errno> {
    let (parent_bottom, parent_top) = loader::stack_window(parent);
    let (child_bottom, child_top) = loader::stack_window(child);
    if parent_rsp < parent_bottom || parent_rsp > parent_top {
        return Err(Errno::EFAULT);
    }
    let len = (parent_top - parent_bottom) as usize;
    unsafe {
        core::ptr::copy_nonoverlapping(
            parent_bottom as *const u8,
            child_bottom as *mut u8,
            len,
        );
    }
    loader::mark_user(
        child_bottom,
        len,
        crate::memory::paging::PageFlags::PRESENT
            | crate::memory::paging::PageFlags::WRITABLE
            | crate::memory::paging::PageFlags::USER_ACCESSIBLE,
    )
    .map_err(|_| Errno::ENOMEM)?;

    let child_rsp = child_bottom + (parent_rsp - parent_bottom);
    if child_rsp < child_bottom || child_rsp > child_top {
        return Err(Errno::EFAULT);
    }
    Ok(child_rsp)
}

/// Rebase the callee-saved registers that still address the parent's stack
/// window into the child's copy of it.
///
/// `fork_stack_window` copies the stack and moves `rsp`, but the registers the
/// caller saved across the `syscall` boundary can still hold parent-stack
/// addresses: `rbp` (a frame pointer, or a spilled address) and the
/// callee-saved `rbx`, `r12`-`r15`. Left alone, the child dereferences the
/// parent's window as soon as it uses one. Anything inside the parent's window
/// is moved by the window delta, so it names the same byte of the child's copy.
///
/// Pointer *values stored in the copied stack* (argv arrays and locals built
/// before the fork) cannot be fixed without guessing which words are pointers.
/// They still rely on the parent-window allowance in `validate_user_range`.
/// The complete fix is for the child to keep the parent's virtual addresses
/// with copy-on-write pages, which is impossible while every process shares
/// the single boot identity map.
#[cfg(target_arch = "x86_64")]
fn rebase_fork_registers(
    parent: process::ProcessId,
    child: process::ProcessId,
    ctx: &mut crate::process::Context,
) {
    let (parent_bottom, parent_top) = loader::stack_window(parent);
    let (child_bottom, _) = loader::stack_window(child);
    let delta = child_bottom.wrapping_sub(parent_bottom);

    for reg in [
        &mut ctx.rbp,
        &mut ctx.rbx,
        &mut ctx.r12,
        &mut ctx.r13,
        &mut ctx.r14,
        &mut ctx.r15,
    ] {
        if *reg >= parent_bottom && *reg < parent_top {
            *reg = (*reg).wrapping_add(delta);
        }
    }
}

fn sys_exec(args: SyscallArgs) -> SyscallResult {
    let (tid, thread) = current_thread_snapshot()?;
    let arch = current_arch();

    // `exec` never returns to this frame: `resume_current` jumps into the new
    // image. Every allocation made to load it (the path, the argv strings,
    // the argument-pointer vector, the loader's buffers) must therefore be
    // released before the jump, or each exec leaks its whole working set.
    let (entry, user_sp) = {
        let path = if args.a1 == 0 {
            String::from("/sbin/init")
        } else {
            read_user_cstring(args.a1)?
        };

        let mut argv = read_user_string_array(args.a2)?;
        if argv.is_empty() {
            argv.push(path.clone());
        }
        let argv_refs = argv.iter().map(|arg| arg.as_str()).collect::<Vec<_>>();

        let image = userspace::lookup(&path, arch).ok_or(Errno::ESRCH)?;

        let mut table = process::PROCESS_TABLE.lock();
        let env_refs: &[&str] = &["TERM=vt100", "COLORTERM=truecolor"];
        let process = table.get_process_mut(thread.process_id).ok_or(Errno::ESRCH)?;
        loader::exec_into_process(process, image, arch, &argv_refs, env_refs)
            .map_err(|_| Errno::EINVAL)?
    };

    {
        let mut threads = THREAD_TABLE.lock();
        if let Some(current) = threads.get_thread_mut(tid) {
            current.context = Context::new_user(entry, user_sp);
            current.user_stack = Some(user_sp);
        }
    }

    // exec never returns to the old image: jump into the new one.
    #[cfg(target_arch = "x86_64")]
    crate::userspace::switch::resume_current();

    Ok(0)
}

fn sys_wait(args: SyscallArgs) -> SyscallResult {
    let (tid, thread) = current_thread_snapshot()?;
    let status_ptr = args.a2 as *mut i32;
    if !status_ptr.is_null() {
        validate_user_range(args.a2, core::mem::size_of::<i32>(), true)?;
    }

    if let Some(zombie) = take_zombie(thread.process_id, args.a1) {
        if !status_ptr.is_null() {
            unsafe {
                status_ptr.write(zombie.status as i32);
            }
        }
        return Ok(zombie.child.0);
    }

    register_waiter(thread.process_id, tid, args.a1);

    // Block until a child exits; the syscall replays and collects it then.
    #[cfg(target_arch = "x86_64")]
    crate::userspace::switch::block_and_switch();

    #[cfg(not(target_arch = "x86_64"))]
    loop {
        scheduler::yield_cpu();
    }
}

fn sys_getpid(_: SyscallArgs) -> SyscallResult {
    let (_, thread) = current_thread_snapshot()?;
    Ok(thread.process_id.0)
}

fn sys_mmap(args: SyscallArgs) -> SyscallResult {
    let addr = args.a1;
    let length = args.a2;

    if length == 0 {
        return Err(Errno::EINVAL);
    }

    let start_page = Page::containing_address(VirtAddr::new(addr as u64));
    let num_pages = (length + 4095) / 4096;

    for i in 0..num_pages {
        let _page = Page::containing_address(VirtAddr::new(
            start_page.start_address.0 + (i * 4096) as u64,
        ));
        let _frame = allocate_frame().ok_or(Errno::ENOMEM)?;
    }

    Ok(addr)
}

fn sys_munmap(_: SyscallArgs) -> SyscallResult {
    Ok(0)
}

fn sys_brk(args: SyscallArgs) -> SyscallResult {
    let pid = current_process_id()?;
    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;
    let start = process.address_space.heap_start.0;
    let end = process.address_space.heap_end.0;
    let current = process.address_space.heap_break.0;

    // brk(0) asks for the current break. A request outside the window is
    // refused by reporting the unchanged break; the window itself is mapped
    // user writable at exec, so moving the break needs no page work.
    if args.a1 == 0 || (args.a1 as u64) < start || (args.a1 as u64) > end {
        return Ok(current as usize);
    }
    process.address_space.heap_break = VirtAddr::new(args.a1 as u64);
    Ok(args.a1)
}

fn sys_clone(args: SyscallArgs) -> SyscallResult {
    let (_, thread) = current_thread_snapshot()?;

    let stack = args.a2;
    let new_stack = if stack == 0 {
        thread.kernel_stack
    } else {
        VirtAddr::new(stack as u64)
    };

    let new_tid = create_thread(
        thread.process_id,
        thread.priority,
        VirtAddr::new(thread.context.rip),
        new_stack,
        thread.user_stack,
    )
    .ok_or(Errno::ENOMEM)?;

    scheduler::add_thread(new_tid);
    Ok(new_tid.0)
}

fn sys_write(args: SyscallArgs) -> SyscallResult {
    let fd = args.a1 as u32;
    let buf = args.a2;
    let len = args.a3;

    if len == 0 {
        return Ok(0);
    }
    validate_user_range(buf, len, false)?;

    let pid = current_process_id()?;
    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;
    let entry = process.file_descriptors.get(fd).ok_or(Errno::EBADF)?;

    let data = unsafe { slice::from_raw_parts(buf as *const u8, len) };

    match &entry.object {
        FdObject::Stdout | FdObject::Stderr => {
            USER_STDOUT.lock().extend_from_slice(data);
            
            // Also write to serial port
            let mut serial = SERIAL1.lock();
            for &byte in data {
                serial.send(byte);
            }
            
            Ok(len)
        }
        FdObject::Pipe(end) => {
            if end.kind() != crate::process::PipeEndKind::Write {
                return Err(Errno::EBADF);
            }
            Ok(end.write(data))
        }
        _ => Err(Errno::EPERM),
    }
}

fn sys_read(args: SyscallArgs) -> SyscallResult {
    let fd = args.a1 as u32;
    let buf = args.a2;
    let len = args.a3;

    if len == 0 {
        return Ok(0);
    }
    validate_user_range(buf, len, true)?;

    let pid = current_process_id()?;

    // Clone the handle so the filesystem read never runs with the process
    // table locked; the offset is committed afterwards.
    let object = {
        let mut table = process::PROCESS_TABLE.lock();
        let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;
        process
            .file_descriptors
            .get(fd)
            .ok_or(Errno::EBADF)?
            .object
            .clone()
    };

    match object {
        FdObject::File(handle) => {
            if handle.is_dir {
                return Err(Errno::EINVAL);
            }
            let dst = unsafe { slice::from_raw_parts_mut(buf as *mut u8, len) };
            let read = crate::memfs::read(handle.ino, handle.offset, dst);
            if read > 0 {
                let mut table = process::PROCESS_TABLE.lock();
                if let Some(process) = table.get_process_mut(pid) {
                    if let Some(entry) = process.file_descriptors.get_mut(fd) {
                        if let FdObject::File(handle) = &mut entry.object {
                            handle.offset += read;
                        }
                    }
                }
            }
            Ok(read)
        }
        FdObject::Pipe(end) => {
            if end.kind() != crate::process::PipeEndKind::Read {
                return Err(Errno::EBADF);
            }
            let dst = unsafe { slice::from_raw_parts_mut(buf as *mut u8, len) };
            Ok(end.read(dst))
        }
        FdObject::Stdin => {
            let mut stdin = USER_STDIN.lock();

            // If buffer is empty, block until we get data from serial
            if stdin.is_empty() {
                drop(stdin);
                // Cooperative kernel: the reader is the only runnable thread while it
                // waits for input, so poll the UART directly instead of scheduling.
                loop {
                    if let Some(byte) = SERIAL1.lock().try_receive() {
                        USER_STDIN.lock().push_back(byte);
                        break;
                    }
                    core::hint::spin_loop();
                }
                stdin = USER_STDIN.lock();
            }

            let mut read = 0;
            while read < len {
                match stdin.pop_front() {
                    Some(byte) => {
                        unsafe {
                            ((buf as *mut u8).add(read)).write(byte);
                        }
                        read += 1;
                    }
                    None => break,
                }
            }
            Ok(read)
        }
        _ => Err(Errno::EBADF),
    }
}

fn sys_close(args: SyscallArgs) -> SyscallResult {
    let fd = args.a1 as u32;
    let pid = current_process_id()?;

    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;

    if process.file_descriptors.remove(fd) {
        Ok(0)
    } else {
        Err(Errno::EBADF)
    }
}

fn sys_yield(_: SyscallArgs) -> SyscallResult {
    scheduler::yield_cpu();
    Ok(0)
}

fn sys_ioctl(args: SyscallArgs) -> SyscallResult {
    let fd = args.a1;
    let cmd = args.a2;
    let arg = args.a3;

    // For now, implement basic TTY ioctl operations
    // This would need integration with the file descriptor system
    // and TTY subsystem
    
    // Parse common TTY ioctls
    match cmd as u32 {
        // termios ioctls - these would be forwarded to the TTY subsystem
        0x5401..=0x5414 => {  // TCGETS through TIOCSSOFTCAR range
            // Placeholder implementation - would forward to TTY subsystem
            Ok(0)
        },
        
        // Unknown ioctl
        _ => {
            Err(Errno::EINVAL)
        }
    }
}

fn sys_open(args: SyscallArgs) -> SyscallResult {
    let path = read_user_cstring(args.a1)?;
    let (ino, _mode, is_dir) = crate::memfs::resolve(&path).ok_or(Errno::ENOENT)?;

    let pid = current_process_id()?;
    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;

    let fd = process.file_descriptors.allocate(
        0,
        true,
        FdObject::File(crate::process::FileHandle {
            ino,
            offset: 0,
            is_dir,
        }),
    );
    Ok(fd as usize)
}

fn sys_getdents(args: SyscallArgs) -> SyscallResult {
    let fd = args.a1 as u32;
    let buf = args.a2;
    let len = args.a3;

    validate_user_range(buf, len, true)?;

    let pid = current_process_id()?;
    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;
    let entry = process.file_descriptors.get_mut(fd).ok_or(Errno::EBADF)?;
    let FdObject::File(handle) = &mut entry.object else {
        return Err(Errno::EBADF);
    };
    if !handle.is_dir {
        return Err(Errno::ENOTDIR);
    }

    // Record layout: ino u64, next offset u64, reclen u16, type u8, pad, name.
    const HEADER: usize = 20;
    let mut written = 0usize;
    loop {
        let Some(dir_entry) = crate::memfs::dir_entry(handle.ino, handle.offset) else {
            break;
        };
        let name = dir_entry.name.as_bytes();
        let reclen = (HEADER + name.len() + 1 + 7) & !7;
        if written + reclen > len {
            break;
        }

        let base = unsafe { (buf as *mut u8).add(written) };
        unsafe {
            core::ptr::write_bytes(base, 0, reclen);
            core::ptr::write_unaligned(base as *mut u64, dir_entry.ino);
            core::ptr::write_unaligned(
                (base as *mut u64).add(1),
                (handle.offset + 1) as u64,
            );
            core::ptr::write_unaligned(base.add(16) as *mut u16, reclen as u16);
            *base.add(18) = dir_entry.entry_type;
            core::ptr::copy_nonoverlapping(name.as_ptr(), base.add(HEADER), name.len());
        }

        written += reclen;
        handle.offset += 1;
    }

    Ok(written)
}

fn sys_stat(args: SyscallArgs) -> SyscallResult {
    let path = read_user_cstring(args.a1)?;
    let stat = crate::memfs::stat(&path).ok_or(Errno::ENOENT)?;
    let out = args.a2 as *mut u8;
    if out.is_null() {
        return Err(Errno::EINVAL);
    }
    validate_user_range(args.a2, STAT_SIZE, true)?;

    // Mirrors `struct stat` in userspace/libc/include/sys/stat.h.
    unsafe {
        core::ptr::write_unaligned(out as *mut u64, 0);
        core::ptr::write_unaligned((out as *mut u64).add(1), stat.ino);
        core::ptr::write_unaligned((out as *mut u32).add(4), stat.mode);
        core::ptr::write_unaligned((out as *mut u32).add(5), stat.nlink);
        core::ptr::write_unaligned((out as *mut u32).add(6), 0);
        core::ptr::write_unaligned((out as *mut u32).add(7), 0);
        core::ptr::write_unaligned((out as *mut u64).add(4), 0);
        core::ptr::write_unaligned((out as *mut u64).add(5), stat.size);
        core::ptr::write_unaligned((out as *mut u64).add(6), 512);
        core::ptr::write_unaligned((out as *mut u64).add(7), (stat.size + 511) / 512);
        core::ptr::write_unaligned((out as *mut u64).add(8), 0);
        core::ptr::write_unaligned((out as *mut u64).add(9), 0);
        core::ptr::write_unaligned((out as *mut u64).add(10), 0);
    }

    Ok(0)
}

fn sys_pipe(args: SyscallArgs) -> SyscallResult {
    let pipefd_ptr = args.a1 as *mut u32;
    if pipefd_ptr.is_null() {
        return Err(Errno::EINVAL);
    }
    validate_user_range(args.a1, 2 * core::mem::size_of::<u32>(), true)?;

    let pid = current_process_id()?;
    let (read_end, write_end) = PipeEnd::new_pair();

    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;

    let read_fd = process
        .file_descriptors
        .allocate(0, true, FdObject::Pipe(read_end));
    let write_fd = process
        .file_descriptors
        .allocate(0, true, FdObject::Pipe(write_end));

    unsafe {
        pipefd_ptr.add(0).write(read_fd);
        pipefd_ptr.add(1).write(write_fd);
    }

    Ok(0)
}

fn sys_dup2(args: SyscallArgs) -> SyscallResult {
    let oldfd = args.a1 as u32;
    let newfd = args.a2 as u32;

    let pid = current_process_id()?;

    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;

    let entry = process.file_descriptors.get(oldfd).ok_or(Errno::EBADF)?;
    let object = entry.object.clone();
    let flags = entry.flags;
    let inheritable = entry.inheritable;

    let _ = process.file_descriptors.remove(newfd);
    process
        .file_descriptors
        .insert(newfd, flags, inheritable, object);

    Ok(newfd as usize)
}

pub fn feed_stdin(bytes: &[u8]) {
    USER_STDIN.lock().extend(bytes);
}

pub fn take_stdout() -> Vec<u8> {
    let mut buffer = USER_STDOUT.lock();
    let mut drained = Vec::new();
    core::mem::swap(&mut *buffer, &mut drained);
    drained
}

/// Largest `struct stat` the kernel writes; mirrors
/// `userspace/libc/include/sys/stat.h`, whose last field ends at byte 88.
const STAT_SIZE: usize = 88;

/// Reject a user pointer that does not point inside one of the current
/// process's user windows: an ELF load segment, its stack window or its heap
/// window.
///
/// There is no per-process page table (every process shares the boot identity
/// map), so a page-table walk would also bless kernel addresses. Checking the
/// ranges the loader handed to this pid is what actually constrains a user
/// pointer.
///
/// `write` additionally requires a writable image segment; stack and heap
/// windows are always mapped read-write.
fn validate_user_range(ptr: usize, len: usize, write: bool) -> Result<(), Errno> {
    if len == 0 {
        return Ok(());
    }
    let start = ptr as u64;
    let end = start.checked_add(len as u64).ok_or(Errno::EFAULT)?;

    let pid = current_process_id()?;
    let table = process::PROCESS_TABLE.lock();
    let process = table.get_process(pid).ok_or(Errno::ESRCH)?;

    let (stack_bottom, stack_top) = loader::stack_window(pid);
    let (heap_bottom, heap_top) = loader::heap_window(pid);
    if (start >= stack_bottom && end <= stack_top) || (start >= heap_bottom && end <= heap_top) {
        return Ok(());
    }

    if let Some(image) = process.image.as_ref() {
        for segment in &image.segments {
            let seg_start = segment.vaddr.0;
            let seg_end = seg_start + segment.mem_size as u64;
            if start >= seg_start && end <= seg_end {
                if write && !segment.flags.contains(crate::memory::paging::PageFlags::WRITABLE) {
                    return Err(Errno::EFAULT);
                }
                return Ok(());
            }
        }
    }

    // A forked child continues on a duplicate of its parent's stack, so locals
    // and arguments it computed before the fork still address the parent's
    // window. Accept that window for as long as the parent exists; the fork
    // copy keeps the parent's own stack private, so this does not let one
    // process reach an unrelated process's memory.
    if let Some(parent) = process.parent {
        let (parent_bottom, parent_top) = loader::stack_window(parent);
        if start >= parent_bottom && end <= parent_top {
            return Ok(());
        }
    }

    Err(Errno::EFAULT)
}

fn read_user_cstring(ptr: usize) -> Result<String, Errno> {
    if ptr == 0 {
        return Err(Errno::EINVAL);
    }

    let mut bytes = Vec::new();
    let mut offset = 0usize;
    loop {
        // Validate each byte before reading it: the pointer may run off the
        // end of the user's window before the terminating NUL appears.
        let addr = ptr.checked_add(offset).ok_or(Errno::EFAULT)?;
        validate_user_range(addr, 1, false)?;
        let byte = unsafe { (addr as *const u8).read() };
        if byte == 0 {
            break;
        }
        bytes.push(byte);
        offset += 1;
        if offset > 4096 {
            return Err(Errno::EINVAL);
        }
    }

    str::from_utf8(&bytes)
        .map(String::from)
        .map_err(|_| Errno::EINVAL)
}

fn read_user_string_array(ptr: usize) -> Result<Vec<String>, Errno> {
    if ptr == 0 {
        return Ok(Vec::new());
    }

    let mut result = Vec::new();
    let mut index = 0usize;
    loop {
        let slot = ptr
            .checked_add(index * core::mem::size_of::<usize>())
            .ok_or(Errno::EFAULT)?;
        validate_user_range(slot, core::mem::size_of::<usize>(), false)?;
        let entry_ptr = unsafe { *(slot as *const usize) };
        if entry_ptr == 0 {
            break;
        }
        result.push(read_user_cstring(entry_ptr)?);
        index += 1;
        if index > 128 {
            break;
        }
    }
    Ok(result)
}

fn register_waiter(parent: ProcessId, tid: ThreadId, pid: usize) {
    let mut waiters = WAITERS.lock();
    waiters.retain(|waiter| waiter.tid != tid);
    let target = if pid == 0 { None } else { Some(ProcessId(pid)) };
    waiters.push(Waiter { parent, tid, target });
}

fn take_zombie(parent: ProcessId, pid: usize) -> Option<ZombieChild> {
    let mut zombies = ZOMBIE_CHILDREN.lock();
    if pid == 0 {
        if let Some(index) = zombies.iter().position(|z| z.parent == parent) {
            return Some(zombies.remove(index));
        }
    } else {
        let target = ProcessId(pid);
        if let Some(index) = zombies
            .iter()
            .position(|z| z.parent == parent && z.child == target)
        {
            return Some(zombies.remove(index));
        }
    }
    None
}

fn record_child_exit(parent: Option<ProcessId>, child: ProcessId, status: usize) {
    if let Some(parent_pid) = parent {
        {
            let mut table = process::PROCESS_TABLE.lock();
            if let Some(parent_process) = table.get_process_mut(parent_pid) {
                parent_process.children.retain(|pid| *pid != child);
            }
        }

        {
            let mut zombies = ZOMBIE_CHILDREN.lock();
            zombies.push(ZombieChild {
                parent: parent_pid,
                child,
                status,
            });
        }

        let waiter = {
            let mut waiters = WAITERS.lock();
            if let Some(index) = waiters
                .iter()
                .position(|w| w.parent == parent_pid && (w.target.is_none() || w.target == Some(child)))
            {
                Some(waiters.remove(index))
            } else {
                None
            }
        };

        if let Some(waiter) = waiter {
            scheduler::unblock_thread(waiter.tid);
        }
    }
}

fn finalize_thread(tid: ThreadId, thread: thread::Thread, exit_code: usize) {
    thread::set_thread_state(tid, ThreadState::Terminated);
    scheduler::remove_thread(tid);
    THREAD_TABLE.lock().remove_thread(tid);

    let mut table = process::PROCESS_TABLE.lock();
    if let Some(process) = table.get_process_mut(thread.process_id) {
        process.remove_thread(tid);
        if process.threads.is_empty() {
            let parent = process.parent;
            let _ = table.remove_process(thread.process_id);
            drop(table);
            record_child_exit(parent, thread.process_id, exit_code);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{frame_allocator::Frame, PhysAddr, VirtAddr};
    use crate::process::{scheduler::SCHEDULER, thread::ThreadTable, FileDescriptorTable, ProcessTable};
    use crate::security::{SecurityContext, CAP_CONSOLE_IO};

    fn reset_state() {
        *crate::process::PROCESS_TABLE.lock() = ProcessTable::new();
        *crate::process::thread::THREAD_TABLE.lock() = ThreadTable::new();
        *SCHEDULER.lock() = crate::process::scheduler::Scheduler::new();

        USER_STDOUT.lock().clear();
        USER_STDIN.lock().clear();
        ZOMBIE_CHILDREN.lock().clear();
        WAITERS.lock().clear();
    }

    fn create_minimal_process_with_thread(security: SecurityContext) -> (ProcessId, ThreadId) {
        let frame = Frame {
            start_address: PhysAddr::new(0x1000),
        };
        let pid = create_process("test".into(), frame, security, FileDescriptorTable::new()).unwrap();

        let tid = create_thread(
            pid,
            crate::process::Priority::Normal,
            VirtAddr::new(0x2000),
            VirtAddr::new(0x3000),
            Some(VirtAddr::new(0x4000)),
        )
        .unwrap();

        scheduler::add_thread(tid);
        scheduler::schedule();

        (pid, tid)
    }

    #[test]
    fn test_syscall_numbers() {
        assert_eq!(SYS_EXIT, 0);
        assert_eq!(SYS_FORK, 1);
        assert_eq!(SYS_GETPID, 4);
        assert_eq!(SYS_WRITE, 9);
        assert_eq!(SYS_READ, 10);
    }

    #[test]
    fn test_capability_enforcement() {
        reset_state();

        let security = SecurityContext::as_user(1000);
        let (pid, _tid) = create_minimal_process_with_thread(security);

        let ok = syscall_handler(SYS_GETPID, 0, 0, 0, 0, 0, 0);
        assert_eq!(ok, pid.0 as isize);

        let denied = syscall_handler(SYS_WRITE, 1, 0, 0, 0, 0, 0);
        assert_eq!(denied, -(Errno::EPERM as isize));

        crate::process::grant_process_capabilities(pid, CAP_CONSOLE_IO);

        let ok2 = syscall_handler(SYS_WRITE, 1, 0, 0, 0, 0, 0);
        assert_eq!(ok2, 0);
    }

    #[test]
    fn test_privilege_ring_enforcement() {
        reset_state();

        let security = SecurityContext::as_user(1000).with_capabilities(u64::MAX);
        create_minimal_process_with_thread(security);

        let denied = syscall_handler(SYS_DEBUG_LOG, 0, 0, 0, 0, 0, 0);
        assert_eq!(denied, -(Errno::EPERM as isize));

        reset_state();
        let security = SecurityContext::kernel();
        create_minimal_process_with_thread(security);

        let allowed = syscall_handler(SYS_DEBUG_LOG, 0, 0, 0, 0, 0, 0);
        assert_eq!(allowed, -(Errno::ENOSYS as isize));
    }
}
