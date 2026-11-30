//! Per-process page tables.
//!
//! Every `AddressSpace` is rooted at its own PML4, built by
//! [`new_address_space`]. Each one identity-maps the first 4 GiB with 2 MiB
//! pages, supervisor-only, so the kernel keeps reaching every frame whatever
//! CR3 happens to be loaded. The USER bit is then set only inside the owner's
//! own segments, stack and heap windows and its `mmap` regions, which is what
//! makes another process's memory unreachable from ring 3 even though its
//! address stays identity-mapped.
//!
//! Huge pages cannot express per-4 KiB permissions, but an ELF usually puts a
//! read-only code segment and a writable data segment inside one 2 MiB page.
//! [`mark_user_pages_in`] therefore splits a huge page into 4 KiB entries the
//! first time it is asked to apply flags finer than the huge page can hold. The
//! split tables come from the frame allocator and go back to it when the
//! address space is destroyed.

use crate::memory::frame_allocator::{allocate_frame, deallocate_frame, Frame};
use crate::memory::paging::PageFlags;
use crate::memory::PhysAddr;
use alloc::vec::Vec;
use core::arch::asm;
use spin::Mutex;

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const WRITE_THROUGH: u64 = 1 << 3;
const NO_CACHE: u64 = 1 << 4;
const ACCESSED: u64 = 1 << 5;
const DIRTY: u64 = 1 << 6;
const HUGE_PAGE: u64 = 1 << 7;
const GLOBAL: u64 = 1 << 8;
const NO_EXECUTE: u64 = 1 << 63;

const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Frames one address space starts with: the PML4, the PDPT that it points at
/// and the four page directories behind that PDPT (4 x 1 GiB = 4 GiB).
const TABLES_PER_SPACE: usize = 6;
const DIRECTORIES: usize = 4;
const HUGE_PAGE_SIZE: u64 = 0x20_0000;

fn frame_at(address: u64) -> Frame {
    Frame {
        start_address: PhysAddr::new(address),
    }
}

/// Build a page table for a new process and return its PML4 frame address.
///
/// The identity map is supervisor-only: a page the owner never asked for stays
/// present (the kernel needs every frame) but ring 3 cannot touch it.
pub fn new_address_space() -> Option<u64> {
    let mut frames = [0u64; TABLES_PER_SPACE];
    let mut taken = 0;
    while taken < TABLES_PER_SPACE {
        match allocate_frame() {
            Some(frame) => {
                frames[taken] = frame.start_address.0;
                taken += 1;
            }
            None => {
                for address in &frames[..taken] {
                    deallocate_frame(frame_at(*address));
                }
                return None;
            }
        }
    }

    let pml4 = frames[0];
    let pdpt = frames[1];
    unsafe {
        let pml4_table = pml4 as *mut u64;
        let pdpt_table = pdpt as *mut u64;
        core::ptr::write_bytes(pml4_table, 0, 512);
        core::ptr::write_bytes(pdpt_table, 0, 512);
        *pml4_table = pdpt | PRESENT | WRITABLE;

        for index in 0..DIRECTORIES {
            let directory = frames[2 + index];
            let entries = directory as *mut u64;
            core::ptr::write_bytes(entries, 0, 512);
            *pdpt_table.add(index) = directory | PRESENT | WRITABLE;
            for entry in 0..512u64 {
                let physical = index as u64 * 0x4000_0000 + entry * HUGE_PAGE_SIZE;
                *entries.add(entry as usize) = physical | PRESENT | WRITABLE | HUGE_PAGE;
            }
        }
    }

    Some(pml4)
}

/// Give an address space's tables back to the frame allocator.
///
/// Walks the four page directories so the 4 KiB split tables `mark_user_pages_in`
/// allocated are released too; without that a process that ever touched a
/// segment would leak one frame per split page.
pub fn destroy_address_space(pml4: u64) {
    let pml4 = pml4 & ADDR_MASK;
    if pml4 == 0 {
        return;
    }

    unsafe {
        let pml4_table = pml4 as *mut u64;
        let pml4_entry = *pml4_table;
        if pml4_entry & PRESENT == 0 {
            return;
        }

        let pdpt = (pml4_entry & ADDR_MASK) as *mut u64;
        for index in 0..DIRECTORIES {
            let pdpt_entry = *pdpt.add(index);
            if pdpt_entry & PRESENT == 0 || pdpt_entry & HUGE_PAGE != 0 {
                continue;
            }
            let directory = (pdpt_entry & ADDR_MASK) as *mut u64;
            for entry in 0..512 {
                let pde = *directory.add(entry);
                if pde & PRESENT != 0 && pde & HUGE_PAGE == 0 {
                    deallocate_frame(frame_at(pde & ADDR_MASK));
                }
            }
            deallocate_frame(frame_at(pdpt_entry & ADDR_MASK));
        }
        deallocate_frame(frame_at(pml4_entry & ADDR_MASK));
        deallocate_frame(frame_at(pml4));
    }
}

/// Page tables of processes that have exited, waiting for a CR3 that no longer
/// points at them.
static DEFERRED_RELEASE: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// Queue `page_table_phys` for release. The frames must not go back to the
/// allocator while CR3 still points at them, and a process is destroyed before
/// the switch away from its last thread.
pub fn defer_release(page_table_phys: u64) {
    if page_table_phys & ADDR_MASK != 0 {
        DEFERRED_RELEASE.lock().push(page_table_phys & ADDR_MASK);
    }
}

fn release_deferred(current: u64) {
    let pending = {
        let mut queue = DEFERRED_RELEASE.lock();
        core::mem::take(&mut *queue)
    };
    for pml4 in pending {
        if pml4 != current {
            destroy_address_space(pml4);
        }
    }
}

/// Load `page_table_phys` into CR3 and release the tables of dead processes.
///
/// A disabled or zero table leaves the current one in place: the aarch64 build
/// and the host tests have no page tables to switch.
pub fn activate(page_table_phys: u64) {
    let pml4 = page_table_phys & ADDR_MASK;
    if pml4 == 0 {
        return;
    }
    if crate::arch::x86_64::read_cr3() & ADDR_MASK != pml4 {
        crate::arch::x86_64::write_cr3(pml4);
    }
    release_deferred(pml4);
}

/// Turn on `EFER.NXE` so the no-execute bit is architecturally defined.
///
/// `mark_user_pages_in` sets bit 63 of a page entry for non-executable pages.
/// With `EFER.NXE` clear that bit is reserved and every access to such a page
/// faults with a reserved-bit violation instead.
pub fn enable_nx() {
    const EFER: u32 = 0xC000_0080;
    const NXE: u64 = 1 << 11;
    let low: u32;
    let high: u32;
    unsafe {
        asm!("rdmsr", in("ecx") EFER, out("eax") low, out("edx") high, options(nostack));
        let mut value = ((high as u64) << 32) | low as u64;
        if value & NXE == 0 {
            value |= NXE;
            asm!("wrmsr", in("ecx") EFER, in("eax") value as u32,
                 in("edx") (value >> 32) as u32, options(nostack));
        }
    }
}

fn invlpg(addr: u64) {
    unsafe { asm!("invlpg [{}]", in(reg) addr, options(nostack, preserves_flags)) }
}

fn take_split_table() -> Result<*mut u64, &'static str> {
    let frame = allocate_frame().ok_or("out of frames for a page table")?;
    let table = frame.start_address.0 as *mut u64;
    unsafe { core::ptr::write_bytes(table, 0, 512) };
    Ok(table)
}

/// Map the 2 MiB page behind `pde` with 4 KiB entries and return the new table.
fn split_huge_page(pde: u64) -> Result<*mut u64, &'static str> {
    let table = take_split_table()?;
    let base = pde & ADDR_MASK;
    // Everything a 4 KiB entry can carry except the huge-page and NX bits:
    // NX is applied per entry so a mixed code/data window works.
    let leaf_flags = pde & (PRESENT | WRITABLE | USER | WRITE_THROUGH | NO_CACHE | ACCESSED | DIRTY | GLOBAL);
    unsafe {
        for i in 0..512u64 {
            *table.add(i as usize) = (base + i * 0x1000) | leaf_flags;
        }
    }
    Ok(table)
}

/// Set the USER bit on every 4 KiB page of `pml4` covering `[addr, addr + len)`.
///
/// Splits 2 MiB pages as needed so that execute and write permissions can be
/// applied at the granularity the ELF actually asked for.
pub fn mark_user_pages_in(
    pml4: u64,
    addr: u64,
    len: usize,
    flags: PageFlags,
) -> Result<(), &'static str> {
    if len == 0 {
        return Ok(());
    }

    let start = addr & !0xFFF;
    let end = (addr + len as u64 + 0xFFF) & !0xFFF;
    if end > 0x1_0000_0000 {
        return Err("range outside the identity-mapped window");
    }

    let pml4 = pml4 & ADDR_MASK;
    if pml4 == 0 {
        return Err("no page table");
    }
    // Identity mapping: the physical address is also the virtual address.
    let pml4 = pml4 as *mut u64;

    let mut page = start;
    while page < end {
        let pml4_idx = ((page >> 39) & 0x1FF) as usize;
        let pdpt_idx = ((page >> 30) & 0x1FF) as usize;
        let pd_idx = ((page >> 21) & 0x1FF) as usize;
        let pt_idx = ((page >> 12) & 0x1FF) as usize;

        unsafe {
            let pml4e = *pml4.add(pml4_idx);
            if pml4e & PRESENT == 0 {
                return Err("PML4 entry not present");
            }
            // Propagate USER down the levels so the walk is allowed. These
            // entries belong to this address space alone.
            *pml4.add(pml4_idx) = pml4e | USER;

            let pdpt = (pml4e & ADDR_MASK) as *mut u64;
            let pdpte = *pdpt.add(pdpt_idx);
            if pdpte & PRESENT == 0 {
                return Err("PDPT entry not present");
            }
            if pdpte & HUGE_PAGE != 0 {
                return Err("unexpected 1 GiB page");
            }
            *pdpt.add(pdpt_idx) = pdpte | USER;

            let pd = (pdpte & ADDR_MASK) as *mut u64;
            let mut pde = *pd.add(pd_idx);
            if pde & PRESENT == 0 {
                return Err("PD entry not present");
            }

            if pde & HUGE_PAGE != 0 {
                let table = split_huge_page(pde)?;
                // Point the PDE at the new table: present/writable/user kept,
                // NX dropped because it is now decided per 4 KiB entry.
                pde = (table as u64)
                    | USER
                    | (pde & (PRESENT | WRITABLE | WRITE_THROUGH | NO_CACHE | ACCESSED));
                *pd.add(pd_idx) = pde;
            }

            let pt = (pde & ADDR_MASK) as *mut u64;
            // PRESENT is set here, not inherited: `munmap` clears it while the
            // range stays tracked, so the frames of a revoked mapping can come
            // back through the allocator with their leaf still not present.
            let mut entry = *pt.add(pt_idx) | USER | PRESENT;
            // Writability is decided by the caller, not inherited from a
            // previous mapping of the same frames: a run returned by `munmap`
            // can be handed out again read-only.
            if flags.contains(PageFlags::WRITABLE) {
                entry |= WRITABLE;
            } else {
                entry &= !WRITABLE;
            }
            if flags.contains(PageFlags::NO_EXECUTE) {
                entry |= NO_EXECUTE;
            } else {
                entry &= !NO_EXECUTE;
            }
            *pt.add(pt_idx) = entry;
        }

        invlpg(page);
        page += 0x1000;
    }

    Ok(())
}

/// Drop the USER bit on every 4 KiB page of `pml4` covering `[addr, addr + len)`.
///
/// Used when a mapping's frames go back to the allocator (process exit, image
/// replacement): ring 0 still reaches those frames through the identity map, so
/// the leaf has to stay present, but ring 3 must not.
pub fn unmark_user_pages_in(pml4: u64, addr: u64, len: usize) -> Result<(), &'static str> {
    clear_user_pages(pml4, addr, len, false)
}

/// Drop the PRESENT and USER bits on every 4 KiB page of `pml4` covering
/// `[addr, addr + len)`.
///
/// Used by `munmap`. Clearing USER alone leaves the frames reachable from ring
/// 0, so a syscall handed a revoked address would copy through it as if it were
/// still mapped; clearing PRESENT makes that copy fault instead. The range
/// stays recorded in the process's mapping list, so `validate_user_range` still
/// accepts the address and the fault is the one the user-copy fixup recovers.
/// The frames stay reserved while the process lives, so a leaf that is not
/// present in the live address space is never handed to another owner.
pub fn revoke_user_pages_in(pml4: u64, addr: u64, len: usize) -> Result<(), &'static str> {
    clear_user_pages(pml4, addr, len, true)
}

fn clear_user_pages(
    pml4: u64,
    addr: u64,
    len: usize,
    drop_present: bool,
) -> Result<(), &'static str> {
    if len == 0 {
        return Ok(());
    }

    let start = addr & !0xFFF;
    let end = (addr + len as u64 + 0xFFF) & !0xFFF;
    if end > 0x1_0000_0000 {
        return Err("range outside the identity-mapped window");
    }

    let pml4 = pml4 & ADDR_MASK;
    if pml4 == 0 {
        return Ok(());
    }
    let pml4 = pml4 as *mut u64;

    let mut page = start;
    while page < end {
        let pml4_idx = ((page >> 39) & 0x1FF) as usize;
        let pdpt_idx = ((page >> 30) & 0x1FF) as usize;
        let pd_idx = ((page >> 21) & 0x1FF) as usize;
        let pt_idx = ((page >> 12) & 0x1FF) as usize;

        unsafe {
            let pml4e = *pml4.add(pml4_idx);
            if pml4e & PRESENT == 0 {
                return Err("PML4 entry not present");
            }
            let pdpt = (pml4e & ADDR_MASK) as *mut u64;
            let pdpte = *pdpt.add(pdpt_idx);
            if pdpte & PRESENT == 0 || pdpte & HUGE_PAGE != 0 {
                // Never marked user, so nothing to revoke.
                page += 0x1000;
                continue;
            }
            let pd = (pdpte & ADDR_MASK) as *mut u64;
            let pde = *pd.add(pd_idx);
            if pde & PRESENT == 0 || pde & HUGE_PAGE != 0 {
                // A huge page here was never split for a user mapping.
                page += 0x1000;
                continue;
            }
            let pt = (pde & ADDR_MASK) as *mut u64;
            let entry = *pt.add(pt_idx);
            if entry & PRESENT != 0 {
                // PRESENT goes with USER on a revoke: a not-present entry
                // faults in ring 0 too, which is what lets a validated copy
                // reach its fixup.
                let keep = if drop_present {
                    !(PRESENT | USER | WRITABLE)
                } else {
                    !(USER | WRITABLE)
                };
                *pt.add(pt_idx) = (entry & keep) | NO_EXECUTE;
            }
        }

        invlpg(page);
        page += 0x1000;
    }

    Ok(())
}
