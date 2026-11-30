//! Devine kernel entry point.
//!
//! Boot assembly (`src/x86_64/boot64.rs` / `src/arm64/boot64.rs`) sets up the
//! minimal CPU state and calls `kmain` with the boot information pointer:
//! a Multiboot2 information block on x86_64, a device tree blob on aarch64.

#![no_std]
#![no_main]

extern crate alloc;
extern crate kernel;

use core::fmt::Write;

use kernel::drivers::serial::CONSOLE;

/// Wrapper that lets `write!` drive the platform console.
struct SerialWriter;

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut serial = CONSOLE.lock();
        serial.send_buffer(s.as_bytes());
        Ok(())
    }
}

/// Print a line to the serial console.
#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {{
        let _ = core::fmt::write(&mut SerialWriter, format_args!($($arg)*));
    }};
}

/// Print a line to the serial console, followed by a newline.
#[macro_export]
macro_rules! kprintln {
    () => { $crate::kprint!("\n") };
    ($($arg:tt)*) => {{
        $crate::kprint!("{}\n", format_args!($($arg)*));
    }};
}

/// Halt the CPU forever.
#[inline]
pub fn halt() -> ! {
    loop {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack));
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("wfi", options(nomem, nostack));
        }
    }
}

/// Total usable RAM in bytes, as reported by whichever Multiboot loader booted
/// us. Returns `None` when the boot information block is missing or malformed.
#[cfg(target_arch = "x86_64")]
unsafe fn usable_memory_bytes(info: *const u8) -> Option<u64> {
    pvh_memory_bytes(info)
        .or_else(|| multiboot2_memory_bytes(info))
        .or_else(|| multiboot1_memory_bytes(info))
}

/// Highest number of usable ranges the frame allocator accepts.
#[cfg(target_arch = "x86_64")]
const MAX_USABLE_REGIONS: usize = 32;

/// Append the page-aligned part of `[addr, addr + size)` to `out`.
///
/// The bitmap only covers whole 4 KiB frames, so a partial frame at either end
/// is dropped; nothing above 4 GiB is usable because the boot identity map
/// stops there.
#[cfg(target_arch = "x86_64")]
fn push_usable_region(
    out: &mut [kernel::memory::MemoryRegion],
    count: usize,
    addr: u64,
    size: u64,
) -> usize {
    const PAGE: u64 = 4096;
    let start = addr.saturating_add(PAGE - 1) & !(PAGE - 1);
    let end = addr.saturating_add(size) & !(PAGE - 1);
    if end <= start || count >= out.len() || end > 0x1_0000_0000 {
        return count;
    }
    out[count] = kernel::memory::MemoryRegion::new(
        kernel::memory::PhysAddr::new(start),
        (end - start) as usize,
    );
    count + 1
}

/// Collect the usable physical ranges from whichever boot information block
/// the loader supplied (PVH, Multiboot 2 or Multiboot 1).
#[cfg(target_arch = "x86_64")]
unsafe fn collect_usable_regions(
    info: *const u8,
    out: &mut [kernel::memory::MemoryRegion],
) -> usize {
    const PVH_MAGIC: u32 = 0x336e_c578;
    const MB2_BOOTLOADER_MAGIC: u32 = 0x36d7_628d;

    if info.is_null() {
        return 0;
    }

    // PVH `hvm_start_info`.
    if info.align_offset(4) == 0 && core::ptr::read_unaligned(info as *const u32) == PVH_MAGIC {
        let memmap_paddr = core::ptr::read_unaligned(info.add(40) as *const u64) as usize;
        let entries = core::ptr::read_unaligned(info.add(48) as *const u32) as usize;
        if memmap_paddr == 0 || entries == 0 || entries > 4096 {
            return 0;
        }
        let mut count = 0;
        for i in 0..entries {
            // Entry: addr u64, size u64, type u32, reserved u32.
            let entry = (memmap_paddr + i * 24) as *const u8;
            let addr = core::ptr::read_unaligned(entry as *const u64);
            let size = core::ptr::read_unaligned(entry.add(8) as *const u64);
            let kind = core::ptr::read_unaligned(entry.add(16) as *const u32);
            if kind == 1 {
                count = push_usable_region(out, count, addr, size);
            }
        }
        return count;
    }

    // Multiboot 2.
    if info.align_offset(8) == 0
        && core::ptr::read_unaligned(info.add(4) as *const u32) == MB2_BOOTLOADER_MAGIC
    {
        let total_size = core::ptr::read_unaligned(info as *const u32) as usize;
        if total_size < 16 || total_size > 64 * 1024 * 1024 {
            return 0;
        }
        let mut count = 0;
        let mut offset = 8usize;
        while offset + 8 <= total_size {
            let tag = info.add(offset);
            let tag_type = core::ptr::read_unaligned(tag as *const u32);
            let tag_size = core::ptr::read_unaligned(tag.add(4) as *const u32) as usize;
            if tag_type == 0 || tag_size < 8 {
                break;
            }
            if tag_type == 6 && tag_size >= 16 {
                let entry_size = core::ptr::read_unaligned(tag.add(8) as *const u32) as usize;
                let entry_count = core::ptr::read_unaligned(tag.add(12) as *const u32) as usize;
                if entry_size >= 24 {
                    let mut entry = tag.add(16);
                    for _ in 0..entry_count {
                        if entry.add(entry_size) > tag.add(tag_size) {
                            break;
                        }
                        let addr = core::ptr::read_unaligned(entry as *const u64);
                        let len = core::ptr::read_unaligned(entry.add(8) as *const u64);
                        let kind = core::ptr::read_unaligned(entry.add(16) as *const u32);
                        if kind == 1 {
                            count = push_usable_region(out, count, addr, len);
                        }
                        entry = entry.add(entry_size);
                    }
                }
            }
            // Tags are padded to an 8-byte boundary.
            offset += (tag_size + 7) & !7;
        }
        return count;
    }

    // Multiboot 1.
    let flags = core::ptr::read_unaligned(info as *const u32);
    if flags == 0 || flags & !0x1ff != 0 {
        return 0;
    }
    if flags & (1 << 6) != 0 {
        let mmap_length = core::ptr::read_unaligned(info.add(44) as *const u32) as usize;
        let mmap_addr = core::ptr::read_unaligned(info.add(48) as *const u32) as usize;
        if mmap_length == 0 || mmap_addr == 0 || mmap_length > 1024 * 1024 {
            return 0;
        }
        let mut count = 0;
        let mut offset = 0usize;
        while offset + 4 <= mmap_length {
            let entry = mmap_addr as *const u8;
            let entry_size = core::ptr::read_unaligned(entry.add(offset) as *const u32) as usize;
            if entry_size < 20 || offset + 4 + entry_size > mmap_length {
                break;
            }
            // Entry layout: size u32, base u64, length u64, type u32.
            let base = core::ptr::read_unaligned(entry.add(offset + 4) as *const u64);
            let length = core::ptr::read_unaligned(entry.add(offset + 12) as *const u64);
            let kind = core::ptr::read_unaligned(entry.add(offset + 20) as *const u32);
            if kind == 1 {
                count = push_usable_region(out, count, base, length);
            }
            offset += 4 + entry_size;
        }
        return count;
    }
    if flags & 1 != 0 {
        // `mem_upper` counts KiB above the 1 MiB mark.
        let mem_upper = core::ptr::read_unaligned(info.add(8) as *const u32) as u64;
        return push_usable_region(out, 0, 0x10_0000, mem_upper * 1024);
    }
    0
}

/// Parse the memory map out of a PVH `hvm_start_info` structure.
///
/// PVH is how QEMU boots a 64-bit ELF kernel through `-kernel`.
#[cfg(target_arch = "x86_64")]
unsafe fn pvh_memory_bytes(info: *const u8) -> Option<u64> {
    const PVH_MAGIC: u32 = 0x336e_c578;
    const PVH_MEMORY_RAM: u32 = 1;

    if info.is_null() || info.align_offset(4) != 0 {
        return None;
    }
    if core::ptr::read_unaligned(info as *const u32) != PVH_MAGIC {
        return None;
    }

    // hvm_start_info: memmap_paddr at offset 40, memmap_entries at offset 48.
    let memmap_paddr = core::ptr::read_unaligned(info.add(40) as *const u64) as usize;
    let entries = core::ptr::read_unaligned(info.add(48) as *const u32) as usize;

    if memmap_paddr == 0 || entries == 0 || entries > 4096 {
        return None;
    }

    let mut usable: u64 = 0;
    for i in 0..entries {
        // Entry: addr u64, size u64, type u32, reserved u32.
        let entry = (memmap_paddr + i * 24) as *const u8;
        let size = core::ptr::read_unaligned(entry.add(8) as *const u64);
        let kind = core::ptr::read_unaligned(entry.add(16) as *const u32);
        if kind == PVH_MEMORY_RAM {
            usable = usable.saturating_add(size);
        }
    }

    Some(usable)
}

/// Parse the memory map out of a Multiboot 1 information block.
#[cfg(target_arch = "x86_64")]
unsafe fn multiboot1_memory_bytes(info: *const u8) -> Option<u64> {
    const MB1_FLAG_MEM: u32 = 1 << 0;
    const MB1_FLAG_MMAP: u32 = 1 << 6;
    const MB1_MEMORY_AVAILABLE: u32 = 1;

    if info.is_null() || info.align_offset(4) != 0 {
        return None;
    }

    let flags = core::ptr::read_unaligned(info as *const u32);
    if flags == 0 || flags & !0x1ff != 0 {
        // Not a Multiboot 1 block: every defined flag bit is within 0x1ff.
        return None;
    }

    if flags & MB1_FLAG_MMAP != 0 {
        let mmap_length = core::ptr::read_unaligned(info.add(44) as *const u32) as usize;
        let mmap_addr = core::ptr::read_unaligned(info.add(48) as *const u32) as usize;

        if mmap_length == 0 || mmap_addr == 0 || mmap_length > 1024 * 1024 {
            return None;
        }

        let mut usable: u64 = 0;
        let mut offset = 0usize;

        while offset + 4 <= mmap_length {
            let entry = mmap_addr as *const u8;
            let entry_size = core::ptr::read_unaligned(entry.add(offset) as *const u32) as usize;
            if entry_size < 20 || offset + 4 + entry_size > mmap_length {
                break;
            }

            // Entry layout: size u32, base u64, length u64, type u32.
            let base = core::ptr::read_unaligned(entry.add(offset + 4) as *const u64);
            let length = core::ptr::read_unaligned(entry.add(offset + 12) as *const u64);
            let kind = core::ptr::read_unaligned(entry.add(offset + 20) as *const u32);
            let _ = base;

            if kind == MB1_MEMORY_AVAILABLE {
                usable = usable.saturating_add(length);
            }

            offset += 4 + entry_size;
        }

        return Some(usable);
    }

    if flags & MB1_FLAG_MEM != 0 {
        // mem_upper counts KiB above the 1 MiB mark.
        let mem_upper = core::ptr::read_unaligned(info.add(8) as *const u32) as u64;
        return Some(mem_upper * 1024);
    }

    None
}

/// Parse the memory map out of a Multiboot 2 information block.
#[cfg(target_arch = "x86_64")]
unsafe fn multiboot2_memory_bytes(info: *const u8) -> Option<u64> {
    const MB2_BOOTLOADER_MAGIC: u32 = 0x36d7_628d;
    const MB2_TAG_MMAP: u32 = 6;
    const MB2_MEMORY_AVAILABLE: u32 = 1;

    if info.is_null() || info.align_offset(8) != 0 {
        return None;
    }

    let total_size = core::ptr::read_unaligned(info as *const u32) as usize;
    if total_size < 16 || total_size > 64 * 1024 * 1024 {
        return None;
    }
    if core::ptr::read_unaligned(info.add(4) as *const u32) != MB2_BOOTLOADER_MAGIC {
        return None;
    }

    let mut offset = 8usize;
    let mut usable: u64 = 0;

    while offset + 8 <= total_size {
        let tag = info.add(offset);
        let tag_type = core::ptr::read_unaligned(tag as *const u32);
        let tag_size = core::ptr::read_unaligned(tag.add(4) as *const u32) as usize;

        // Tag type 0 is the end marker.
        if tag_type == 0 || tag_size < 8 {
            break;
        }

        if tag_type == MB2_TAG_MMAP && tag_size >= 16 {
            let entry_size = core::ptr::read_unaligned(tag.add(8) as *const u32) as usize;
            let entry_count = core::ptr::read_unaligned(tag.add(12) as *const u32) as usize;

            if entry_size >= 24 {
                let mut entry = tag.add(16);
                for _ in 0..entry_count {
                    if entry.add(entry_size) > tag.add(tag_size) {
                        break;
                    }
                    let base = core::ptr::read_unaligned(entry as *const u64);
                    let len = core::ptr::read_unaligned(entry.add(8) as *const u64);
                    let kind = core::ptr::read_unaligned(entry.add(16) as *const u32);
                    if kind == MB2_MEMORY_AVAILABLE {
                        usable = usable.saturating_add(len);
                    }
                    let _ = base;
                    entry = entry.add(entry_size);
                }
            }
        }

        // Tags are padded to an 8-byte boundary.
        offset += (tag_size + 7) & !7;
    }

    Some(usable)
}

#[no_mangle]
pub extern "C" fn kmain(boot_info: *const u8) -> ! {
    // Console first: everything below reports through it.
    if CONSOLE.lock().init().is_err() {
        halt();
    }

    kprintln!();
    kprintln!("Devine kernel booting");

    #[cfg(target_arch = "x86_64")]
    {
        kprintln!("arch:      x86_64");
        let usable = unsafe { usable_memory_bytes(boot_info) };
        match usable {
            Some(bytes) => kprintln!("memory:    {} MiB usable", bytes / (1024 * 1024)),
            None => kprintln!("memory:    boot information missing or invalid"),
        }
    }

    #[cfg(target_arch = "aarch64")]
    {
        kprintln!("arch:      aarch64");
        if boot_info.is_null() {
            // QEMU's ELF `-kernel` loader starts the image directly and passes
            // no device tree; a real firmware would hand one over in x0.
            kprintln!("dtb:       none (started without firmware)");
        } else {
            kprintln!("dtb:       {:#x}", boot_info as usize);
        }
    }

    // Bring up the subsystems that the kernel core provides.
    kernel::arch::init();

    kprintln!("cpus:      {}", cpu_count());

    kernel::process::scheduler::init_scheduler();
    kernel::memory::heap::init_heap();

    // The frame allocator backs `mmap`. Its bitmap lives on the kernel heap, so
    // it can only be built once `init_heap` has run. Everything the boot path
    // already owns -- low memory, the kernel image, the heap, the boot page
    // tables and stack, the loaded programs and their stack/heap windows -- is
    // reserved so `mmap` can never hand it out.
    #[cfg(target_arch = "x86_64")]
    {
        let mut regions = [kernel::memory::MemoryRegion::new(
            kernel::memory::PhysAddr::new(0),
            0,
        ); MAX_USABLE_REGIONS];
        let count = unsafe { collect_usable_regions(boot_info, &mut regions) };
        if count == 0 {
            kprintln!("frames:    boot memory map unusable");
        } else {
            kernel::memory::frame_allocator::init_boot_allocator(&regions[..count], boot_info as u64);
            kprintln!("frames:    allocator ready");
        }
    }

    kprintln!("heap:      ready");

    // Exercise the allocator so a broken heap fails loudly at boot.
    {
        use alloc::vec::Vec;
        let mut probe: Vec<u32> = Vec::new();
        for i in 0..32 {
            probe.push(i);
        }
        kprintln!("alloc:     {} entries allocated", probe.len());
    }

    kprintln!("scheduler: ready");
    kprintln!("Devine kernel initialized successfully");

    // Hand control to userspace: /sbin/init forks and execs /bin/sh.
    #[cfg(target_arch = "x86_64")]
    {
        start_userspace();
    }

    halt()
}

/// Load `/sbin/init` and drop into ring 3.
///
/// This is the boot path's last step: from here the kernel only runs again in
/// response to syscalls and interrupts.
#[cfg(target_arch = "x86_64")]
fn start_userspace() -> ! {
    use kernel::process::loader::TargetArch;
    use kernel::userspace::{entry, launch};

    let image = match kernel::userspace::lookup("/sbin/init", TargetArch::X86_64) {
        Some(image) => image,
        None => {
            kprintln!("userspace: /sbin/init is missing");
            halt()
        }
    };

    // No timer preemption during the one-way transition into userspace.
    kernel::arch::x86_64::disable_interrupts();
    kprintln!("userspace: loading /sbin/init ({} bytes)", image.len());

    let user = match launch::prepare(image) {
        Ok(user) => user,
        Err(err) => {
            kprintln!("userspace: load failed: {}", err);
            halt()
        }
    };

    kprintln!("userspace: entering ring 3 at {:#x}", user.entry);

    // From here on ring 0 must not read or write a user page (SMAP) or execute
    // one (SMEP). Both bits are gated on CPUID so a CPU without them still
    // boots, and `set_smap_active` records whether SMAP really took: the copy
    // stubs only emit `stac`/`clac` when it did.
    let (smep, smap) = kernel::arch::x86_64::enable_smep_smap();
    kernel::syscall::usercopy::set_smap_active(smap);
    kprintln!(
        "userspace: smep {}",
        if smep { "live" } else { "absent" }
    );
    kprintln!(
        "userspace: smap {}",
        if smap { "live" } else { "absent" }
    );

    unsafe {
        entry::init();
        // From here on ring 3 runs in the init process's own tables: only its
        // own segments and windows are user accessible.
        kernel::process::activate_page_table(user.page_table);

        // Self-test. With this process's tables installed, its stack page is
        // user accessible, so a raw ring 0 load of it with AC clear is exactly
        // what SMAP exists to stop. The probe's own fixup entry turns the fault
        // into a return value, so a fault proves the pointer was never read,
        // and a plain 0 proves ring 0 walked a user page without the kernel
        // noticing -- the hole this slice closes.
        match kernel::syscall::usercopy::smap_probe(user.stack as usize) {
            1 => kprintln!(
                "userspace: ring 0 read of an unvalidated user page faulted (EFAULT)"
            ),
            0 => kprintln!("userspace: ring 0 read of an unvalidated user page did not fault"),
            _ => kprintln!("userspace: ring 0 read of an unvalidated user page skipped (no SMAP)"),
        }

        // That self-test only reaches the probe stub's fixup entry. The two
        // stubs every syscall buffer copy goes through have entries of their
        // own, and no ring 3 pointer can reach them: `validate_user_range`
        // rejects anything outside this process's windows, and every address
        // inside them is present in the low 4 GiB identity map. An address at
        // 1 TiB is neither -- only PML4 slot 0 exists in these tables -- so
        // each stub's single user access takes a real page fault, is looked up
        // in `USERCOPY_FIXUPS`, and resumes at the EFAULT return. Without the
        // entries this would panic in ring 0; with them, boot carries on and
        // the shell still comes up.
        let mut byte = [0u8; 1];
        const ABSENT: usize = 0x100_0000_0000;
        let source_faulted =
            kernel::syscall::usercopy::copy_from_user(&mut byte, ABSENT).is_err();
        kprintln!(
            "usercopy: unmapped source page {}",
            if source_faulted {
                "reported EFAULT through the copy fixup"
            } else {
                "was copied without faulting"
            }
        );
        let destination_faulted =
            kernel::syscall::usercopy::copy_to_user(ABSENT, &byte).is_err();
        kprintln!(
            "usercopy: unmapped destination page {}",
            if destination_faulted {
                "reported EFAULT through the copy fixup"
            } else {
                "was written without faulting"
            }
        );

        entry::enter_user(user.entry, user.stack);
    }
}

#[cfg(target_arch = "x86_64")]
fn cpu_count() -> u32 {
    kernel::x86_64::cpu::enumerate_cpus()
}

#[cfg(target_arch = "aarch64")]
fn cpu_count() -> u32 {
    1
}

// The panic handler lives in the library crate (`src/lib.rs`) so that both the
// kernel binary and library tests use a single definition.
