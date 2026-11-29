//! Ring-3 page permissions for the boot page tables.
//!
//! The boot stub identity-maps the first 4 GiB with 2 MiB huge pages in
//! `boot_pml4`/`boot_pdpt`/`boot_pd`. There is no separate user address space:
//! the image is copied to its linked virtual address and the covering entries
//! get the USER bit, which is all ring 3 needs to touch those pages.
//! Everything without the bit stays inaccessible from ring 3.
//!
//! Huge pages cannot express per-4 KiB permissions, but an ELF usually puts a
//! read-only code segment and a writable data segment inside one 2 MiB page.
//! `mark_user_pages` therefore splits a huge page into 4 KiB entries the first
//! time it is asked to apply flags finer than the huge page can hold.

use crate::memory::paging::PageFlags;
use core::arch::asm;
use core::sync::atomic::{AtomicUsize, Ordering};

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

/// Page tables handed out when a huge page is split. A fresh kernel never
/// needs more than a handful (one per 2 MiB window touched by a segment).
const MAX_SPLIT_TABLES: usize = 32;

#[repr(C, align(4096))]
struct SplitTable([u64; 512]);

static mut SPLIT_TABLES: [SplitTable; MAX_SPLIT_TABLES] =
    [const { SplitTable([0; 512]) }; MAX_SPLIT_TABLES];
static SPLIT_TABLES_USED: AtomicUsize = AtomicUsize::new(0);

/// Turn on `EFER.NXE` so the no-execute bit is architecturally defined.
///
/// `mark_user_pages` sets bit 63 of a page entry for non-executable segments.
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
fn read_cr3() -> u64 {
    let cr3: u64;
    unsafe { asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack)) }
    cr3
}

fn invlpg(addr: u64) {
    unsafe { asm!("invlpg [{}]", in(reg) addr, options(nostack, preserves_flags)) }
}

fn take_split_table() -> Result<*mut u64, &'static str> {
    let index = SPLIT_TABLES_USED.fetch_add(1, Ordering::SeqCst);
    if index >= MAX_SPLIT_TABLES {
        return Err("out of page tables for splitting a huge page");
    }
    let table = unsafe { &mut SPLIT_TABLES[index] };
    Ok(table.0.as_mut_ptr())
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

/// Set the USER bit on every 4 KiB page covering `[addr, addr + len)`.
///
/// Splits 2 MiB pages as needed so that execute and write permissions can be
/// applied at the granularity the ELF actually asked for.
pub fn mark_user_pages(addr: u64, len: usize, flags: PageFlags) -> Result<(), &'static str> {
    if len == 0 {
        return Ok(());
    }

    let start = addr & !0xFFF;
    let end = (addr + len as u64 + 0xFFF) & !0xFFF;
    if end > 0x1_0000_0000 {
        return Err("range outside the identity-mapped window");
    }

    let pml4_phys = read_cr3() & ADDR_MASK;
    // Identity mapping: the physical address is also the virtual address.
    let pml4 = pml4_phys as *mut u64;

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
            // Propagate USER down the levels so the walk is allowed.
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
            let mut entry = *pt.add(pt_idx) | USER;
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

/// Drop the USER bit on every 4 KiB page covering `[addr, addr + len)`.
///
/// Used by `munmap`: the kernel may still reach the frames, but ring 3 must not
/// once the run has gone back to the frame allocator and can be handed to
/// another process.
pub fn unmark_user_pages(addr: u64, len: usize) -> Result<(), &'static str> {
    if len == 0 {
        return Ok(());
    }

    let start = addr & !0xFFF;
    let end = (addr + len as u64 + 0xFFF) & !0xFFF;
    if end > 0x1_0000_0000 {
        return Err("range outside the identity-mapped window");
    }

    let pml4 = (read_cr3() & ADDR_MASK) as *mut u64;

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
                *pt.add(pt_idx) = (entry & !(USER | WRITABLE)) | NO_EXECUTE;
            }
        }

        invlpg(page);
        page += 0x1000;
    }

    Ok(())
}
