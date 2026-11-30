use core::{slice, str};

#[cfg(not(test))]
use alloc::{collections::VecDeque, string::String, vec::Vec};
#[cfg(test)]
use std::{collections::VecDeque, string::String, vec::Vec};

use spin::Mutex;

use crate::memory::{
    frame_allocator::{allocate_contiguous_frames, deallocate_frames, reserve_contiguous_at},
    paging::PageFlags,
    PhysAddr, VirtAddr, PAGE_SIZE,
};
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
pub mod usercopy;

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
    // Pack the code like a POSIX wait status: the low seven bits must stay
    // zero for a normal exit so it can never be read as a killing signal.
    finalize_thread(tid, thread, args.a1 << 8);
    #[cfg(target_arch = "x86_64")]
    crate::userspace::switch::switch_after_exit();
    Ok(args.a1)
}




fn sys_fork(_: SyscallArgs) -> SyscallResult {
    let (_, thread) = current_thread_snapshot()?;
    let parent_process = process::get_process(thread.process_id).ok_or(Errno::ESRCH)?;

    // The child gets tables of its own: nothing the parent mapped is user
    // accessible there until this function marks it.
    let new_page_frame = process::new_page_table_frame().ok_or(Errno::ENOMEM)?;
    let child_page_table = new_page_frame.start_address.0;

    // The child resumes at the parent's program counter, so its tables have to
    // expose the image it runs from or its first fetch would fault.
    if let Some(image) = parent_process.image.as_ref() {
        for segment in &image.segments {
            if loader::mark_user(
                child_page_table,
                segment.vaddr.0,
                segment.mem_size,
                segment.flags,
            )
            .is_err()
            {
                process::release_page_table(child_page_table);
                return Err(Errno::ENOMEM);
            }
        }
    }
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
    let child_rsp = {
        let child_rsp = fork_stack_window(
            parent_process.id,
            child_pid,
            child_page_table,
            parent_ctx.rsp,
        )?;
        // The child's heap window starts empty, but `brk` hands out addresses
        // from it, so it has to be writable in the child's own tables too.
        let (heap_bottom, heap_top) = loader::heap_window(child_pid);
        loader::mark_user(
            child_page_table,
            heap_bottom,
            (heap_top - heap_bottom) as usize,
            PageFlags::PRESENT | PageFlags::WRITABLE | PageFlags::USER_ACCESSIBLE,
        )
        .map_err(|_| Errno::ENOMEM)?;
        child_rsp
    };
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
/// A child that resumed on the parent's addresses would read whatever the
/// parent pushed there after the fork (the return address of its `call wait`,
/// for instance), and the parent's window is not user accessible in the child's
/// own tables anyway. Copy the whole window into the child's window, mark that
/// copy user writable in `child_page_table`, and return the matching stack
/// pointer inside it.
#[cfg(target_arch = "x86_64")]
fn fork_stack_window(
    parent: process::ProcessId,
    child: process::ProcessId,
    child_page_table: u64,
    parent_rsp: u64,
) -> Result<u64, Errno> {
    let (parent_bottom, parent_top) = loader::stack_window(parent);
    let (child_bottom, child_top) = loader::stack_window(child);
    if parent_rsp < parent_bottom || parent_rsp > parent_top {
        return Err(Errno::EFAULT);
    }
    let len = (parent_top - parent_bottom) as usize;
    // The source is the parent's user stack: ring 0 may only read it inside an
    // explicit SMAP window.
    usercopy::allow_user_access();
    unsafe {
        core::ptr::copy_nonoverlapping(
            parent_bottom as *const u8,
            child_bottom as *mut u8,
            len,
        );
    }
    usercopy::forbid_user_access();
    loader::mark_user(
        child_page_table,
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
    retarget_copied_stack(parent_bottom, parent_top, child_bottom, child_rsp, child_top);
    Ok(child_rsp)
}

/// Point every word of the child's copy of the stack that still names the
/// parent's window at the matching byte of the copy.
///
/// Only the bytes the parent had already used are copied up from `child_rsp`;
/// everything below the stack pointer was never live and is left alone. The
/// parent's window is supervisor-only in the child's tables, so a word that
/// still names it would fault the first time the child followed it -- which is
/// every caller that kept a pointer to one of its own locals across the fork.
/// Anything inside the parent's window moves by the window delta, so it names
/// the same byte of the child's copy.
///
/// This is a heuristic: a number that merely happens to fall inside the
/// parent's window moves too. It is confined to the inherited frames of one
/// window, and it is what lets a child keep its caller's locals without
/// copy-on-write page tables.
#[cfg(target_arch = "x86_64")]
fn retarget_copied_stack(
    parent_bottom: u64,
    parent_top: u64,
    child_bottom: u64,
    child_rsp: u64,
    child_top: u64,
) {
    let delta = child_bottom.wrapping_sub(parent_bottom);
    // The words read and rewritten here are the child's copy of a user stack
    // window, so the whole sweep runs inside an explicit SMAP window.
    usercopy::allow_user_access();
    let mut word = child_rsp & !7;
    while word + 8 <= child_top {
        unsafe {
            let slot = word as *mut u64;
            let value = core::ptr::read_unaligned(slot);
            if value >= parent_bottom && value < parent_top {
                core::ptr::write_unaligned(slot, value.wrapping_add(delta));
            }
        }
        word += 8;
    }
    usercopy::forbid_user_access();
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
/// before the fork) are moved by `retarget_copied_stack`, which treats every
/// word of the live part of the window as a candidate pointer.
/// The complete fix is for the child to keep the parent's virtual addresses
/// with copy-on-write pages, which this kernel does not have yet.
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
            usercopy::copy_to_user(args.a2, &(zombie.status as i32).to_ne_bytes())?;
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

/// Anonymous mapping protections and flags, mirroring
/// `userspace/libc/include/kuser.h`.
const PROT_READ: usize = 1;
const PROT_WRITE: usize = 2;
const PROT_EXEC: usize = 4;
const MAP_FIXED: usize = 0x10;
const MAP_ANONYMOUS: usize = 0x20;

/// Lowest address `mmap` hands out or accepts for `MAP_FIXED`.
///
/// Everything below it is the kernel image, a loaded program's segments or a
/// per-process stack/heap window, and all of those assume the frames they run
/// on are theirs.
const MMAP_MIN_ADDR: u64 = 0x0200_0000;

/// Every address space's identity map stops here; `mark_user` cannot expose
/// memory above it.
const MMAP_MAX_ADDR: u64 = 0x1_0000_0000;

fn page_align_up(length: usize) -> Result<usize, Errno> {
    length
        .checked_add(PAGE_SIZE - 1)
        .map(|value| value & !(PAGE_SIZE - 1))
        .ok_or(Errno::EINVAL)
}

fn sys_mmap(args: SyscallArgs) -> SyscallResult {
    let prot = args.a3;
    let flags = args.a4;
    let offset = args.a6;

    let len = page_align_up(args.a2)?;
    if len == 0 || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return Err(Errno::EINVAL);
    }
    // `mark_user_pages` always grants the USER bit, so a PROT_NONE mapping
    // would quietly read as readable. Refuse it rather than lie about it.
    if prot & (PROT_READ | PROT_WRITE) == 0 {
        return Err(Errno::EINVAL);
    }
    // There is no page cache to map a file from, and no shared mappings.
    if flags & MAP_ANONYMOUS == 0 || offset != 0 {
        return Err(Errno::ENOSYS);
    }

    let count = len / PAGE_SIZE;
    let pid = current_process_id()?;
    let page_table = {
        let table = process::PROCESS_TABLE.lock();
        let process = table.get_process(pid).ok_or(Errno::ESRCH)?;
        process.address_space.page_table_frame.start_address.0
    };

    // These are identity maps, so a mapping has to live at the physical address
    // of its frames: the frames must be one contiguous run, and `MAP_FIXED` can
    // only succeed where those exact frames are free.
    let (start, from_revoked) = if flags & MAP_FIXED != 0 {
        let start = args.a1 as u64 & !(PAGE_SIZE as u64 - 1);
        if start < MMAP_MIN_ADDR || start.saturating_add(len as u64) > MMAP_MAX_ADDR {
            return Err(Errno::EINVAL);
        }
        // A revoked run at exactly this address is memory this process already
        // owns: `munmap` keeps those frames reserved, so they can come back
        // out here instead of the allocator refusing frames it never got.
        match reuse_revoked_run(pid, Some(start), len)? {
            Some(reused) => (reused, true),
            None => {
                if overlaps_mmap_region(pid, start, len)? {
                    return Err(Errno::ENOMEM);
                }
                (
                    reserve_contiguous_at(PhysAddr(start), count)
                        .ok_or(Errno::ENOMEM)?
                        .start_address
                        .0,
                    false,
                )
            }
        }
    } else {
        // The address argument is only a hint: the frames decide the address.
        // A run this process already holds comes first, so a mmap/munmap loop
        // reuses its frames instead of draining the allocator.
        match reuse_revoked_run(pid, None, len)? {
            Some(reused) => (reused, true),
            None => (
                allocate_contiguous_frames(count)
                    .ok_or(Errno::ENOMEM)?
                    .start_address
                    .0,
                false,
            ),
        }
    };

    if start < MMAP_MIN_ADDR || start.saturating_add(len as u64) > MMAP_MAX_ADDR {
        discard_mapping(page_table, pid, start, len, count, from_revoked);
        return Err(Errno::ENOMEM);
    }

    let mut page_flags = PageFlags::PRESENT | PageFlags::USER_ACCESSIBLE;
    if prot & PROT_WRITE != 0 {
        page_flags |= PageFlags::WRITABLE;
    }
    if prot & PROT_EXEC == 0 {
        page_flags |= PageFlags::NO_EXECUTE;
    }
    // The mapping is made present before the clear: a `munmap` leaves its page
    // table entries not present while the range stays tracked, and the
    // allocator can hand those frames back here. Clearing through a leaf that
    // is not present would fault in ring 0 with no user copy to fix up.
    if loader::mark_user(page_table, start, len, page_flags).is_err() {
        discard_mapping(page_table, pid, start, len, count, from_revoked);
        return Err(Errno::ENOMEM);
    }

    // The frames may still hold another process's data: a fresh mapping reads
    // as zeroes. The range is user accessible, so the clear runs in an explicit
    // SMAP window.
    usercopy::allow_user_access();
    unsafe {
        core::ptr::write_bytes(start as *mut u8, 0, len);
    }
    usercopy::forbid_user_access();

    let mut table = process::PROCESS_TABLE.lock();
    match table.get_process_mut(pid) {
        Some(process) => process.address_space.mmap_regions.push(process::MmapRegion {
            start,
            len,
            writable: prot & PROT_WRITE != 0,
            revoked: false,
        }),
        None => {
            drop(table);
            discard_mapping(page_table, pid, start, len, count, from_revoked);
            return Err(Errno::ESRCH);
        }
    }

    Ok(start as usize)
}

fn sys_munmap(args: SyscallArgs) -> SyscallResult {
    let addr = args.a1 as u64;
    if args.a2 == 0 || addr % PAGE_SIZE as u64 != 0 {
        return Err(Errno::EINVAL);
    }
    let len = page_align_up(args.a2)?;

    let pid = current_process_id()?;
    let (tracked, page_table) = {
        let table = process::PROCESS_TABLE.lock();
        let process = table.get_process(pid).ok_or(Errno::ESRCH)?;
        let tracked = process
            .address_space
            .mmap_regions
            .iter()
            .any(|region| !region.revoked && region.start == addr && region.len >= len);
        (tracked, process.address_space.page_table_frame.start_address.0)
    };
    // Only unmaps that start at a tracked mapping's base are supported; the
    // pages have to be known before their frames go back to the allocator.
    if !tracked {
        return Err(Errno::EINVAL);
    }

    unmap_user_pages(page_table, addr, len)?;

    {
        let mut table = process::PROCESS_TABLE.lock();
        if let Some(process) = table.get_process_mut(pid) {
            if let Some(index) = process
                .address_space
                .mmap_regions
                .iter()
                .position(|region| !region.revoked && region.start == addr && region.len >= len)
            {
                let region = process.address_space.mmap_regions[index];
                if region.len == len {
                    // Keep the record but mark it revoked: the range stays
                    // listed so the range check still lets a syscall through to
                    // the copy, and the copy then faults on the page table
                    // entries `unmap_user_pages` just made not present.
                    process.address_space.mmap_regions[index].revoked = true;
                } else {
                    // The front is revoked; the tail stays live so a later
                    // munmap of it is still checked against frames that really
                    // exist.
                    process.address_space.mmap_regions[index] = process::MmapRegion {
                        start: region.start,
                        len,
                        writable: region.writable,
                        revoked: true,
                    };
                    process.address_space.mmap_regions.push(process::MmapRegion {
                        start: region.start + len as u64,
                        len: region.len - len,
                        writable: region.writable,
                        revoked: false,
                    });
                }
            }
            // Revoking a range between two revoked ranges leaves three records
            // where the process holds one hole: merge them so the next mmap can
            // take the whole range back instead of one piece of it.
            coalesce_revoked_runs(&mut process.address_space.mmap_regions);
        }
    }

    // The frames are not handed back to the allocator here. The entries just
    // made not present are still in this address space, so a frame reused by
    // someone else -- a page table the kernel zeroes through the identity map,
    // say -- would fault in ring 0 with no user copy around it to fix up. They
    // stay reserved to this process instead and `sys_mmap` takes them back
    // through `reuse_revoked_run`, so a loop of mmap and munmap reuses one run
    // rather than asking the allocator for more.
    Ok(0)
}

/// Undo a mapping that failed after its frames had been picked.
///
/// A run taken back from `munmap` is not free memory: its frames are still
/// reserved to this process, and its page table entries are still named here.
/// Returning them to the allocator would hand the same frames to two owners, so
/// the record goes back to `revoked` and the next `mmap` can take it again.
fn discard_mapping(
    page_table: u64,
    pid: ProcessId,
    start: u64,
    len: usize,
    count: usize,
    from_revoked: bool,
) {
    let _ = unmap_user_pages(page_table, start, len);
    if from_revoked {
        let mut table = process::PROCESS_TABLE.lock();
        if let Some(process) = table.get_process_mut(pid) {
            process.address_space.mmap_regions.push(process::MmapRegion {
                start,
                len,
                writable: false,
                revoked: true,
            });
            coalesce_revoked_runs(&mut process.address_space.mmap_regions);
        }
    } else {
        deallocate_frames(PhysAddr(start), count);
    }
}

/// Merge revoked runs that touch into one record.
///
/// Unmapping a pair of mappings in reverse order, or revoking the middle of a
/// range, leaves several revoked records where the process holds one hole. The
/// reuse path looks for a single record covering the request, so a hole split
/// into pieces would be missed and the next `mmap` would ask the allocator for
/// frames this process is already holding.
///
/// Only records with the same permissions merge. A revoked record is still
/// consulted by the range check, which refuses a write copy into a record that
/// was mapped read-only before it is allowed to reach the page fault the fixup
/// recovers; merging a read-only piece into a writable one would lose that.
fn coalesce_revoked_runs(regions: &mut Vec<process::MmapRegion>) {
    let mut merged = true;
    while merged {
        merged = false;
        'search: for a in 0..regions.len() {
            if !regions[a].revoked {
                continue;
            }
            for b in (a + 1)..regions.len() {
                if !regions[b].revoked || regions[b].writable != regions[a].writable {
                    continue;
                }
                let (first, second) = if regions[a].start < regions[b].start {
                    (a, b)
                } else {
                    (b, a)
                };
                if regions[first].end() != regions[second].start {
                    continue;
                }
                regions[first].len += regions[second].len;
                regions.remove(second);
                merged = true;
                break 'search;
            }
        }
    }
}

/// Hand back a revoked run of this process's frames, if one is long enough.
///
/// `munmap` cannot return the frames to the allocator: the page table entries it
/// made not present stay in this address space, so a frame reused elsewhere
/// would be written through a leaf that is not present, and ring 0 has no user
/// copy to fix that up. The frames stay reserved to this process and the next
/// `mmap` gets them from here, which is what keeps a mmap/munmap loop from
/// draining the allocator. Touching runs are merged by `coalesce_revoked_runs`
/// afterwards, so a hole that was unmapped in pieces is one run again.
///
/// With `at` set the run has to cover that address (`MAP_FIXED`); otherwise the
/// front of the first long enough run is used. The part that is taken is cut out
/// of the record, which becomes no record, one shorter run, or the two remainders
/// when the request came from the middle. The caller pushes the live record for
/// the new mapping.
fn reuse_revoked_run(
    pid: ProcessId,
    at: Option<u64>,
    len: usize,
) -> Result<Option<u64>, Errno> {
    let mut table = process::PROCESS_TABLE.lock();
    let process = table.get_process_mut(pid).ok_or(Errno::ESRCH)?;
    let regions = &mut process.address_space.mmap_regions;

    let index = match at {
        // A `MAP_FIXED` request can land anywhere in a run that was merged back
        // together, not only at its base: the whole hole is this process's own
        // memory, so a request in the middle takes that piece and leaves the
        // rest of the hole revoked on either side.
        Some(addr) => regions.iter().position(|region| {
            region.revoked && region.start <= addr && region.end() >= addr + len as u64
        }),
        // Without a fixed address only the length matters, and the front of the
        // first long enough run is taken.
        None => regions
            .iter()
            .position(|region| region.revoked && region.len >= len),
    };
    let index = match index {
        Some(index) => index,
        None => return Ok(None),
    };

    let region = regions.remove(index);
    let start = match at {
        Some(addr) => addr,
        None => region.start,
    };
    let end = start + len as u64;
    if region.start < start {
        regions.push(process::MmapRegion {
            start: region.start,
            len: (start - region.start) as usize,
            writable: region.writable,
            revoked: true,
        });
    }
    if region.end() > end {
        regions.push(process::MmapRegion {
            start: end,
            len: (region.end() - end) as usize,
            writable: region.writable,
            revoked: true,
        });
    }
    coalesce_revoked_runs(regions);
    Ok(Some(start))
}

fn overlaps_mmap_region(pid: ProcessId, start: u64, len: usize) -> Result<bool, Errno> {
    let end = start + len as u64;
    let table = process::PROCESS_TABLE.lock();
    let process = table.get_process(pid).ok_or(Errno::ESRCH)?;
    Ok(process
        .address_space
        .mmap_regions
        .iter()
        .any(|region| start < region.end() && region.start < end))
}

/// Revoke ring 3's access to `[addr, addr + len)` in `page_table`.
///
/// The entries are made not present, not merely supervisor-only: a syscall
/// given an address in this range passes the range check (the mapping stays
/// recorded) and then faults inside its user copy, which is what the fixup
/// recovers. A present supervisor-only entry would have let the copy succeed.
///
/// Only x86_64 has per-process tables this edits; on aarch64 `mark_user` never
/// succeeds, so there is never a mapping to revoke.
fn unmap_user_pages(page_table: u64, addr: u64, len: usize) -> Result<(), Errno> {
    #[cfg(target_arch = "x86_64")]
    {
        crate::x86_64::paging::revoke_user_pages_in(page_table, addr, len)
            .map_err(|_| Errno::EINVAL)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (page_table, addr, len);
        Ok(())
    }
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

    // Fill a kernel buffer through the fault-tolerant copy: the range check
    // passed, but the page can be unmapped before the copy reaches it.
    let mut data: Vec<u8> = Vec::new();
    data.resize(len, 0);
    usercopy::copy_from_user(&mut data, buf)?;

    match &entry.object {
        FdObject::Stdout | FdObject::Stderr => {
            USER_STDOUT.lock().extend_from_slice(&data);
            
            // Also write to serial port
            let mut serial = SERIAL1.lock();
            for &byte in data.iter() {
                serial.send(byte);
            }
            
            Ok(len)
        }
        FdObject::Pipe(end) => {
            if end.kind() != crate::process::PipeEndKind::Write {
                return Err(Errno::EBADF);
            }
            Ok(end.write(&data))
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
            let mut scratch: Vec<u8> = Vec::new();
            scratch.resize(len, 0);
            let read = crate::memfs::read(handle.ino, handle.offset, &mut scratch);
            if read > 0 {
                // Only commit the file offset once the bytes really reached the
                // user buffer.
                usercopy::copy_to_user(buf, &scratch[..read])?;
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
            let mut scratch: Vec<u8> = Vec::new();
            scratch.resize(len, 0);
            let read = end.read(&mut scratch);
            usercopy::copy_to_user(buf, &scratch[..read])?;
            Ok(read)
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

            let mut scratch: Vec<u8> = Vec::new();
            while scratch.len() < len {
                match stdin.pop_front() {
                    Some(byte) => scratch.push(byte),
                    None => break,
                }
            }
            usercopy::copy_to_user(buf, &scratch)?;
            Ok(scratch.len())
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

    let mut scratch: Vec<u8> = Vec::new();
    scratch.resize(len, 0);

    let written = {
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

        // Record layout: ino u64, next offset u64, reclen u16, type u8, pad,
        // name. The records are built in kernel memory and handed over in one
        // copy at the end.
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

            let base = unsafe { scratch.as_mut_ptr().add(written) };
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
        written
    };

    usercopy::copy_to_user(buf, &scratch[..written])?;
    Ok(written)
}

fn sys_stat(args: SyscallArgs) -> SyscallResult {
    let path = read_user_cstring(args.a1)?;
    let stat = crate::memfs::stat(&path).ok_or(Errno::ENOENT)?;
    if args.a2 == 0 {
        return Err(Errno::EINVAL);
    }
    validate_user_range(args.a2, STAT_SIZE, true)?;

    // Mirrors `struct stat` in userspace/libc/include/sys/stat.h. The struct is
    // assembled in kernel memory and copied out in one go.
    let mut out_buf = [0u8; STAT_SIZE];
    let out = out_buf.as_mut_ptr();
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

    usercopy::copy_to_user(args.a2, &out_buf)?;

    Ok(0)
}

fn sys_pipe(args: SyscallArgs) -> SyscallResult {
    if args.a1 == 0 {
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

    let mut buf = [0u8; 8];
    buf[..4].copy_from_slice(&read_fd.to_ne_bytes());
    buf[4..].copy_from_slice(&write_fd.to_ne_bytes());
    drop(table);

    usercopy::copy_to_user(args.a1, &buf)?;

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
/// process's user windows: an ELF load segment, its stack window, its heap
/// window or one of its `mmap` regions.
///
/// The syscall handler runs in ring 0, where the USER bit is not enforced, so
/// a pointer naming another process's window would be dereferenced happily.
/// Checking the ranges the loader handed to this pid is what keeps a user
/// argument inside the caller's own memory.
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

    for region in &process.address_space.mmap_regions {
        if start >= region.start && end <= region.end() {
            if write && !region.writable {
                return Err(Errno::EFAULT);
            }
            return Ok(());
        }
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

    // A forked child used to be allowed to name its parent's stack window,
    // because inherited locals and arguments still addressed it after fork.
    // `fork_stack_window` now copies the parent's window and retargets the
    // inherited words (`retarget_copied_stack`, `rebase_fork_registers`), so
    // nothing legitimate points at the parent's window any more. This handler
    // runs in ring 0, where the USER bit is not enforced, so accepting the
    // parent's window here let a child read and overwrite its parent's stack
    // through `write`/`read` even though a direct ring 3 access faulted.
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
        let mut raw = [0u8; 1];
        usercopy::copy_from_user(&mut raw, addr)?;
        let byte = raw[0];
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
        let mut raw = [0u8; core::mem::size_of::<usize>()];
        usercopy::copy_from_user(&mut raw, slot)?;
        let entry_ptr = usize::from_ne_bytes(raw);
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

pub(crate) fn finalize_thread(tid: ThreadId, thread: thread::Thread, exit_code: usize) {
    thread::set_thread_state(tid, ThreadState::Terminated);
    scheduler::remove_thread(tid);
    THREAD_TABLE.lock().remove_thread(tid);

    let mut table = process::PROCESS_TABLE.lock();
    if let Some(process) = table.get_process_mut(thread.process_id) {
        process.remove_thread(tid);
        if process.threads.is_empty() {
            let parent = process.parent;
            let removed = table.remove_process(thread.process_id);
            drop(table);
            // The process is gone: its anonymous mappings must not keep the
            // frames they reserved, or every exit that used `mmap` leaks them.
            if let Some(process) = removed {
                let page_table = process.address_space.page_table_frame.start_address.0;
                process::release_mmap_regions(page_table, &process.address_space.mmap_regions);
                // The tables cannot go back to the allocator while CR3 still
                // points at them; the next `activate` releases them.
                process::release_page_table(page_table);
            }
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
        // The zero frame is the "no page table" sentinel: the host tests have no
        // frame allocator, so there is nothing to allocate or release.
        let frame = Frame {
            start_address: PhysAddr::new(0),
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
