//! Copies between user memory and kernel buffers.
//!
//! With CR4.SMAP set, ring 0 may not touch a user page unless RFLAGS.AC is
//! set, so every user buffer goes through the stubs below, which bracket their
//! accesses with `stac`/`clac` (only when the CPU actually has SMAP). A pointer
//! that `validate_user_range` accepted can still stop being mapped before the
//! copy reaches it -- another thread can `munmap` it -- so each stub records
//! the address of its faulting access alongside the address to resume at.
//! `exception_dispatch` looks a faulting RIP up in `USERCOPY_FIXUPS`, resumes at
//! the fixup, and the stub then reports how many bytes were left instead of
//! panicking in ring 0. The fixup, not the range check, is what keeps a bad
//! pointer from taking the machine down. The handler only records the fault;
//! the wrapper prints it once the stub is back, so the fault path itself never
//! takes the console lock.
//!
//! Kernel code that legitimately reaches a user page without copying bytes (the
//! fork stack copy, the ELF loader writing a new image over the old one) uses
//! [`allow_user_access`]/[`forbid_user_access`] around the access.

#[cfg(target_arch = "x86_64")]
mod imp {
    use crate::syscall::Errno;

    extern "C" {
        fn __usercopy_from_user(dst: *mut u8, src: *const u8, len: usize) -> usize;
        fn __usercopy_to_user(dst: *mut u8, src: *const u8, len: usize) -> usize;
        fn __usercopy_smap_probe(ptr: *const u8) -> u32;
        static USERCOPY_FIXUPS: [u64; 7];
    }

    core::arch::global_asm!(
        r#"
        .section .text
        .intel_syntax noprefix

        // rax = bytes not copied (0 on success), rdx = remaining count.
        .global __usercopy_from_user
        .type __usercopy_from_user, @function
        .align 16
    __usercopy_from_user:                // rdi = dst (kernel), rsi = src (user)
        cmp byte ptr [rip + USERCOPY_SMAP_ACTIVE], 0
        je .Lfu_loop
        stac
    .Lfu_loop:
        test rdx, rdx
        jz .Lfu_done
    .Lfu_load:
        mov al, [rsi]                    // the only user access: may fault
        mov [rdi], al
        inc rsi
        inc rdi
        dec rdx
        jmp .Lfu_loop
    .Lfu_done:
        xor eax, eax
        jmp .Lfu_leave
    .Lfu_fix:                            // resume here on a fault
        mov rax, rdx
    .Lfu_leave:
        cmp byte ptr [rip + USERCOPY_SMAP_ACTIVE], 0
        je .Lfu_ret
        clac
    .Lfu_ret:
        ret
        .size __usercopy_from_user, . - __usercopy_from_user

        .global __usercopy_to_user
        .type __usercopy_to_user, @function
        .align 16
    __usercopy_to_user:                  // rdi = dst (user), rsi = src (kernel)
        cmp byte ptr [rip + USERCOPY_SMAP_ACTIVE], 0
        je .Ltu_loop
        stac
    .Ltu_loop:
        test rdx, rdx
        jz .Ltu_done
        mov al, [rsi]
    .Ltu_store:
        mov [rdi], al                    // the only user access: may fault
        inc rsi
        inc rdi
        dec rdx
        jmp .Ltu_loop
    .Ltu_done:
        xor eax, eax
        jmp .Ltu_leave
    .Ltu_fix:
        mov rax, rdx
    .Ltu_leave:
        cmp byte ptr [rip + USERCOPY_SMAP_ACTIVE], 0
        je .Ltu_ret
        clac
    .Ltu_ret:
        ret
        .size __usercopy_to_user, . - __usercopy_to_user

        // Unvalidated ring 0 read of a user pointer. Returns 1 when the load
        // faulted (SMAP did its job and the fixup caught it), 0 when ring 0
        // read the byte, 2 when the CPU has no SMAP to enforce.
        .global __usercopy_smap_probe
        .type __usercopy_smap_probe, @function
        .align 16
    __usercopy_smap_probe:               // rdi = user pointer
        cmp byte ptr [rip + USERCOPY_SMAP_ACTIVE], 0
        je .Lsp_nosmap
        clac
    .Lsp_raw:
        mov al, [rdi]                    // must fault with AC clear
        xor eax, eax
        ret
    .Lsp_nosmap:
        mov eax, 2
        ret
    .Lsp_fix:
        mov eax, 1
        ret
        .size __usercopy_smap_probe, . - __usercopy_smap_probe

        .section .rodata
        .align 8
        .global USERCOPY_FIXUPS
    USERCOPY_FIXUPS:                     // (faulting rip, resume rip) pairs
        .quad .Lfu_load, .Lfu_fix
        .quad .Ltu_store, .Ltu_fix
        .quad .Lsp_raw, .Lsp_fix
        .quad 0, 0
        .section .text
    "#
    );

    use core::sync::atomic::{AtomicU64, Ordering};

    /// Set by the exception handler when a copy faulted, cleared by the wrapper
    /// that owns the copy. `0` means nothing is pending.
    static PENDING_FIXUP: AtomicU64 = AtomicU64::new(0);

    /// Remember where a user copy faulted.
    ///
    /// This runs inside the exception handler, before the stub resumes, and it
    /// must not touch the console: the copy can belong to a syscall that is
    /// already holding the console lock to report progress, and taking it here
    /// would deadlock the fault path instead of recovering from it. The line is
    /// printed by [`report_fixup`] from the wrapper, once the stub has returned.
    pub fn note_fixup(rip: u64) {
        let _ = PENDING_FIXUP.compare_exchange(0, rip, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Print and clear the fault the exception handler recorded, if any.
    fn report_fixup() {
        let rip = PENDING_FIXUP.swap(0, Ordering::AcqRel);
        if rip == 0 {
            return;
        }
        let side = fixup_side(rip).unwrap_or("user");
        let mut console = crate::drivers::serial::CONSOLE.lock();
        console.send_buffer(b"usercopy: fixup recovered a ring 0 fault on the ");
        console.send_buffer(side.as_bytes());
        console.send_buffer(b" page\n");
    }

    fn smap_active() -> bool {
        // SAFETY: the flag is a single byte written once, before ring 3 runs.
        unsafe { core::ptr::read_volatile(core::ptr::addr_of!(super::USERCOPY_SMAP_ACTIVE)) != 0 }
    }

    /// Let ring 0 reach user pages for the duration of one short access.
    pub fn allow_user_access() {
        if smap_active() {
            // SAFETY: `stac` only sets RFLAGS.AC on a CPU that has SMAP. It is
            // deliberately not `nomem`: the assembler has no idea the flag
            // gates memory access, so the block has to stay a compiler barrier
            // or the guarded accesses could be hoisted out of the window.
            unsafe { core::arch::asm!("stac", options(nostack)) };
        }
    }

    /// Undo [`allow_user_access`].
    pub fn forbid_user_access() {
        if smap_active() {
            // SAFETY: `clac` only clears RFLAGS.AC on a CPU that has SMAP.
            unsafe { core::arch::asm!("clac", options(nostack)) };
        }
    }

    /// Load one byte from `ptr` in ring 0 with SMAP enforced, so the caller can
    /// see whether the CPU really stopped an unvalidated user access.
    /// Returns 1 when it faulted, 0 when it did not, 2 when SMAP is unavailable.
    pub fn smap_probe(ptr: usize) -> u32 {
        // SAFETY: the load faults rather than reading when SMAP works, and the
        // fixup table turns the fault into a return value.
        let result = unsafe { __usercopy_smap_probe(ptr as *const u8) };
        if result == 1 {
            report_fixup();
        }
        result
    }

    /// Record whether CR4.SMAP is really enforced, so the stubs only emit
    /// `stac`/`clac` on a CPU that has SMAP (they are #UD otherwise).
    pub fn set_smap_active(active: bool) {
        // SAFETY: the flag is written once, before ring 3 runs, and the copy
        // stubs only ever read it.
        unsafe {
            core::ptr::write_volatile(
                core::ptr::addr_of_mut!(super::USERCOPY_SMAP_ACTIVE),
                active as u8,
            );
        }
    }

    /// Where to resume when `rip` faulted inside a user copy.
    pub fn fixup_for(rip: u64) -> Option<u64> {
        let table = core::ptr::addr_of!(USERCOPY_FIXUPS) as *const u64;
        let mut index = 0usize;
        loop {
            // SAFETY: the table is a static terminated by a zero entry, which
            // is the only way out of this loop.
            let (fault, fixup) = unsafe {
                (table.add(index).read(), table.add(index + 1).read())
            };
            if fault == 0 {
                return None;
            }
            if fault == rip {
                return Some(fixup);
            }
            index += 2;
        }
    }

    /// Which side of a user copy `rip` belongs to, for diagnostics: the source
    /// page, the destination page, or the user page of the bare SMAP probe.
    /// `USERCOPY_FIXUPS` lists the faulting addresses in that order, so the
    /// entry index is the side.
    pub fn fixup_side(rip: u64) -> Option<&'static str> {
        let table = core::ptr::addr_of!(USERCOPY_FIXUPS) as *const u64;
        let mut index = 0usize;
        loop {
            // SAFETY: the table is a static terminated by a zero entry.
            let fault = unsafe { table.add(index).read() };
            if fault == 0 {
                return None;
            }
            if fault == rip {
                return Some(match index / 2 {
                    0 => "source",
                    1 => "destination",
                    _ => "user",
                });
            }
            index += 2;
        }
    }

    pub fn copy_from_user(dst: &mut [u8], src: usize) -> Result<(), Errno> {
        if dst.is_empty() {
            return Ok(());
        }
        // SAFETY: the stub copies at most `dst.len()` bytes into `dst` and stops
        // at the first faulting source byte.
        let left = unsafe { __usercopy_from_user(dst.as_mut_ptr(), src as *const u8, dst.len()) };
        if left == 0 {
            Ok(())
        } else {
            // The fault itself is what proves the copy stopped: on a revoked
            // page the range check passed and the stub's access was the first
            // thing to fail.
            report_fixup();
            Err(Errno::EFAULT)
        }
    }

    pub fn copy_to_user(dst: usize, src: &[u8]) -> Result<(), Errno> {
        if src.is_empty() {
            return Ok(());
        }
        // SAFETY: the stub copies at most `src.len()` bytes out of `src` and
        // stops at the first faulting destination byte.
        let left = unsafe { __usercopy_to_user(dst as *mut u8, src.as_ptr(), src.len()) };
        if left == 0 {
            Ok(())
        } else {
            // The fault itself is what proves the copy stopped: on a revoked
            // page the range check passed and the stub's access was the first
            // thing to fail.
            report_fixup();
            Err(Errno::EFAULT)
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
mod imp {
    use crate::syscall::Errno;

    pub fn allow_user_access() {}
    pub fn forbid_user_access() {}

    pub fn smap_probe(_ptr: usize) -> u32 {
        2
    }

    pub fn set_smap_active(_active: bool) {}

    pub fn note_fixup(_rip: u64) {}

    pub fn fixup_for(_rip: u64) -> Option<u64> {
        None
    }

    pub fn fixup_side(_rip: u64) -> Option<&'static str> {
        None
    }

    pub fn copy_from_user(dst: &mut [u8], src: usize) -> Result<(), Errno> {
        // SAFETY: the identity map makes every pointer linear on this target.
        unsafe { core::ptr::copy_nonoverlapping(src as *const u8, dst.as_mut_ptr(), dst.len()) };
        Ok(())
    }

    pub fn copy_to_user(dst: usize, src: &[u8]) -> Result<(), Errno> {
        // SAFETY: the identity map makes every pointer linear on this target.
        unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, src.len()) };
        Ok(())
    }
}

/// Non-zero once CR4.SMAP is set. The copy stubs read it directly, so it is
/// declared here rather than behind an accessor.
#[cfg(target_arch = "x86_64")]
#[no_mangle]
pub static mut USERCOPY_SMAP_ACTIVE: u8 = 0;

pub use imp::{
    allow_user_access, copy_from_user, copy_to_user, fixup_for, fixup_side, forbid_user_access,
    note_fixup, set_smap_active, smap_probe,
};
