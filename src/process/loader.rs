use super::Process;
use crate::memory::VirtAddr;

pub use super::elf_loader::{
    load_executable,
    AuxEntry,
    ElfLoaderError,
    LoadedImage,
    Segment,
    StackImage,
    TargetArch,
};

/// Per-process user stack window, `(bottom, top)`.
///
/// Every process shares the identity-mapped low window, so each one gets its own
/// stack slice: a child that execs must not write over the stack its parent is
/// blocked on.
pub fn stack_window(pid: super::ProcessId) -> (u64, u64) {
    const TOP: u64 = 0x0100_0000;
    const PER_PROCESS: u64 = 0x2_0000;
    let top = TOP - (pid.0.saturating_sub(1) as u64) * PER_PROCESS;
    (top - PER_PROCESS, top)
}

/// Heap window for `pid`. Sits above the stack windows and stays inside the
/// identity-mapped 4 GiB, so the pages can be marked user writable directly.
pub fn heap_window(pid: super::ProcessId) -> (u64, u64) {
    const TOP: u64 = 0x0200_0000;
    const PER_PROCESS: u64 = 0x4_0000;
    let top = TOP - (pid.0.saturating_sub(1) as u64) * PER_PROCESS;
    (top - PER_PROCESS, top)
}

/// Replace `process`'s image with `image`: copy its load segments and argument
/// stack into memory, mark those pages user-accessible, and record the image.
pub fn exec_into_process(
    process: &mut Process,
    image: &[u8],
    arch: TargetArch,
    argv: &[&str],
    envp: &[&str],
) -> Result<(VirtAddr, VirtAddr), ElfLoaderError> {
    let (bottom, top) = stack_window(process.id);
    process.address_space.stack_start = VirtAddr::new(bottom);
    process.address_space.stack_end = VirtAddr::new(top);

    let (heap_bottom, heap_top) = heap_window(process.id);
    process.address_space.heap_start = VirtAddr::new(heap_bottom);
    process.address_space.heap_end = VirtAddr::new(heap_top);
    process.address_space.heap_break = VirtAddr::new(heap_bottom);

    let loaded = load_executable(image, arch, &process.address_space, argv, envp)?;

    // The new image does not inherit the old one's anonymous mappings: their
    // frames have to go back to the allocator, and ring 3 must stop being able
    // to reach them now that the program that owned them is gone.
    let stale = core::mem::take(&mut process.address_space.mmap_regions);
    super::release_mmap_regions(&stale);

    for segment in &loaded.segments {
        let start = segment.vaddr.0;
        let end = start + segment.mem_size as u64;
        if start == 0 || end > 0x1_0000_0000 || segment.data.len() > segment.mem_size {
            return Err(ElfLoaderError::InvalidProgramHeader);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                segment.data.as_ptr(),
                start as *mut u8,
                segment.data.len(),
            );
            // .bss: file bytes are followed by zeroed memory.
            core::ptr::write_bytes(
                (start as *mut u8).add(segment.data.len()),
                0,
                segment.mem_size - segment.data.len(),
            );
        }
        mark_user(start, segment.mem_size, segment.flags)?;
    }

    let sp = loaded.stack.user_sp.0;
    unsafe {
        core::ptr::copy_nonoverlapping(
            loaded.stack.data.as_ptr(),
            sp as *mut u8,
            loaded.stack.data.len(),
        );
    }
    mark_user(
        bottom,
        (top - bottom) as usize,
        crate::memory::paging::PageFlags::PRESENT
            | crate::memory::paging::PageFlags::WRITABLE
            | crate::memory::paging::PageFlags::USER_ACCESSIBLE,
    )?;

    mark_user(
        heap_bottom,
        (heap_top - heap_bottom) as usize,
        crate::memory::paging::PageFlags::PRESENT
            | crate::memory::paging::PageFlags::WRITABLE
            | crate::memory::paging::PageFlags::USER_ACCESSIBLE,
    )?;

    // Store the image in one place. Returning a second copy of the whole
    // image (every segment's bytes again) only to read `entry_point` and the
    // stack pointer below would double the peak heap use of every exec.
    let entry = loaded.entry_point;
    let user_sp = loaded.stack.user_sp;
    process.image = Some(loaded);
    Ok((entry, user_sp))
}

pub(crate) fn mark_user(
    addr: u64,
    len: usize,
    flags: crate::memory::paging::PageFlags,
) -> Result<(), ElfLoaderError> {
    #[cfg(target_arch = "x86_64")]
    {
        crate::x86_64::paging::mark_user_pages(addr, len, flags)
            .map_err(|_| ElfLoaderError::InvalidProgramHeader)
    }
    #[cfg(target_arch = "aarch64")]
    {
        let _ = (addr, len, flags);
        Err(ElfLoaderError::InvalidProgramHeader)
    }
}
