use super::{PhysAddr, MemoryRegion, PAGE_SIZE};
use spin::Mutex;

#[cfg(not(test))]
use alloc::vec::Vec;

#[cfg(test)]
extern crate std;
#[cfg(test)]
use std::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub start_address: PhysAddr,
}

impl Frame {
    pub fn containing_address(address: PhysAddr) -> Frame {
        Frame {
            start_address: PhysAddr(address.0 & !((PAGE_SIZE as u64) - 1)),
        }
    }

    pub fn range_inclusive(start: Frame, end: Frame) -> FrameIter {
        FrameIter { start, end }
    }
}

pub struct FrameIter {
    start: Frame,
    end: Frame,
}

impl Iterator for FrameIter {
    type Item = Frame;

    fn next(&mut self) -> Option<Frame> {
        if self.start.start_address <= self.end.start_address {
            let frame = self.start;
            self.start.start_address.0 += PAGE_SIZE as u64;
            Some(frame)
        } else {
            None
        }
    }
}

pub trait FrameAllocator {
    fn allocate_frame(&mut self) -> Option<Frame>;
    fn deallocate_frame(&mut self, frame: Frame);
}

pub struct BitmapFrameAllocator {
    memory_regions: Vec<MemoryRegion>,
    bitmap: Vec<u64>,
    next_free: usize,
}

impl BitmapFrameAllocator {
    pub fn new() -> Self {
        Self {
            memory_regions: Vec::new(),
            bitmap: Vec::new(),
            next_free: 0,
        }
    }

    pub fn init(&mut self, regions: &[MemoryRegion]) {
        self.memory_regions.clear();
        for region in regions {
            self.memory_regions.push(*region);
        }

        let total_frames = regions.iter().map(|r| r.size / PAGE_SIZE).sum::<usize>();
        let bitmap_size = (total_frames + 63) / 64;
        
        self.bitmap.clear();
        self.bitmap.resize(bitmap_size, !0u64);
        self.next_free = 0;
    }

    /// Mark the frames covering `[start, start + size)` used.
    pub fn reserve_range(&mut self, start: PhysAddr, size: usize) {
        let end = start.0.saturating_add(size as u64);
        let mut addr = start.0 & !((PAGE_SIZE as u64) - 1);
        while addr < end {
            let frame = Frame::containing_address(PhysAddr(addr));
            if let Some(index) = self.frame_to_bit_index(frame) {
                self.bitmap[index / 64] &= !(1u64 << (index % 64));
            }
            addr += PAGE_SIZE as u64;
        }
    }

    /// Allocate `count` consecutive frames.
    ///
    /// `mmap` needs a run rather than single frames: the kernel identity-maps
    /// memory, so a contiguous run of frames is also a contiguous run of user
    /// addresses.
    pub fn allocate_contiguous(&mut self, count: usize) -> Option<Frame> {
        if count == 0 {
            return None;
        }

        let mut offset = 0usize;
        for region in &self.memory_regions {
            let region_frames = region.size / PAGE_SIZE;
            let mut run_start = 0usize;
            let mut run_len = 0usize;

            for index in 0..region_frames {
                let global = offset + index;
                let free = self.bitmap[global / 64] & (1u64 << (global % 64)) != 0;
                if !free {
                    run_len = 0;
                    continue;
                }
                if run_len == 0 {
                    run_start = index;
                }
                run_len += 1;
                if run_len == count {
                    for taken in run_start..run_start + count {
                        let global = offset + taken;
                        self.bitmap[global / 64] &= !(1u64 << (global % 64));
                    }
                    let start = PhysAddr(region.start.0 + (run_start * PAGE_SIZE) as u64);
                    return Some(Frame {
                        start_address: start,
                    });
                }
            }

            offset += region_frames;
        }

        None
    }

    /// Reserve exactly the frames starting at `start`.
    ///
    /// A fixed `mmap` address can only work when the frames behind it are
    /// free, because the identity map forces a mapping to live at the physical
    /// address of its frames.
    pub fn reserve_contiguous_at(&mut self, start: PhysAddr, count: usize) -> Option<Frame> {
        if count == 0 || start.0 % PAGE_SIZE as u64 != 0 {
            return None;
        }

        let mut taken = Vec::new();
        for i in 0..count {
            let frame = Frame {
                start_address: PhysAddr(start.0 + (i * PAGE_SIZE) as u64),
            };
            match self.frame_to_bit_index(frame) {
                Some(index) if self.bitmap[index / 64] & (1u64 << (index % 64)) != 0 => {
                    taken.push(index);
                }
                _ => return None,
            }
        }

        for index in taken {
            self.bitmap[index / 64] &= !(1u64 << (index % 64));
        }
        Some(Frame {
            start_address: start,
        })
    }

    fn frame_to_bit_index(&self, frame: Frame) -> Option<usize> {
        let mut offset = 0;
        for region in &self.memory_regions {
            if frame.start_address >= region.start && frame.start_address < region.end() {
                let region_offset = (frame.start_address.0 - region.start.0) as usize / PAGE_SIZE;
                return Some(offset + region_offset);
            }
            offset += region.size / PAGE_SIZE;
        }
        None
    }

    fn bit_index_to_frame(&self, index: usize) -> Option<Frame> {
        let mut offset = 0;
        for region in &self.memory_regions {
            let region_frames = region.size / PAGE_SIZE;
            if index < offset + region_frames {
                let region_offset = index - offset;
                let addr = region.start.0 + (region_offset * PAGE_SIZE) as u64;
                return Some(Frame {
                    start_address: PhysAddr(addr),
                });
            }
            offset += region_frames;
        }
        None
    }
}

impl FrameAllocator for BitmapFrameAllocator {
    fn allocate_frame(&mut self) -> Option<Frame> {
        let total_bits = self.bitmap.len() * 64;
        
        for i in 0..total_bits {
            let idx = (self.next_free + i) % total_bits;
            let word_idx = idx / 64;
            let bit_idx = idx % 64;
            
            if self.bitmap[word_idx] & (1u64 << bit_idx) != 0 {
                self.bitmap[word_idx] &= !(1u64 << bit_idx);
                self.next_free = (idx + 1) % total_bits;
                return self.bit_index_to_frame(idx);
            }
        }
        
        None
    }

    fn deallocate_frame(&mut self, frame: Frame) {
        if let Some(idx) = self.frame_to_bit_index(frame) {
            let word_idx = idx / 64;
            let bit_idx = idx % 64;
            self.bitmap[word_idx] |= 1u64 << bit_idx;
        }
    }
}

pub static FRAME_ALLOCATOR: Mutex<Option<BitmapFrameAllocator>> = Mutex::new(None);

pub fn init_frame_allocator(regions: &[MemoryRegion]) {
    let mut allocator = BitmapFrameAllocator::new();
    allocator.init(regions);
    *FRAME_ALLOCATOR.lock() = Some(allocator);
}

pub fn allocate_frame() -> Option<Frame> {
    FRAME_ALLOCATOR.lock().as_mut()?.allocate_frame()
}

/// Allocate `count` consecutive frames, or `None` when no run is free.
pub fn allocate_contiguous_frames(count: usize) -> Option<Frame> {
    FRAME_ALLOCATOR.lock().as_mut()?.allocate_contiguous(count)
}

/// Reserve the frames starting at `start`.
pub fn reserve_contiguous_at(start: PhysAddr, count: usize) -> Option<Frame> {
    FRAME_ALLOCATOR.lock().as_mut()?.reserve_contiguous_at(start, count)
}

/// Mark the frames covering `[start, start + size)` used.
pub fn reserve_frames(start: PhysAddr, size: usize) {
    if let Some(allocator) = FRAME_ALLOCATOR.lock().as_mut() {
        allocator.reserve_range(start, size);
    }
}

/// Initialise the allocator from the boot memory map and mark everything the
/// boot path already owns as used.
///
/// Without the reservations the bitmap starts with every frame free, so the
/// first `mmap` would hand out the kernel image, the page tables or a loaded
/// program.
#[cfg(target_arch = "x86_64")]
pub fn init_boot_allocator(regions: &[MemoryRegion], boot_info: u64) {
    /// The kernel copies its embedded programs to their link addresses and
    /// hands every process a stack and heap window; all of it sits below this
    /// address (see `userspace/apps/Makefile` and `process::loader`).
    const USER_WINDOW_END: u64 = 0x0200_0000;

    extern "C" {
        static __kernel_end: u8;
    }

    init_frame_allocator(regions);

    // The kernel image owns everything up to `__kernel_end`, which already
    // includes the heap, the boot page tables and the boot stack (all in
    // `.bss`).
    let kernel_end = unsafe { core::ptr::addr_of!(__kernel_end) as u64 };
    let reserved_end = if kernel_end > USER_WINDOW_END {
        kernel_end
    } else {
        USER_WINDOW_END
    };
    reserve_frames(PhysAddr(0), reserved_end as usize);

    // The boot information block the loader wrote is still in use.
    if boot_info != 0 {
        reserve_frames(PhysAddr(boot_info & !0xfff), PAGE_SIZE);
    }
}

pub fn deallocate_frame(frame: Frame) {
    if let Some(ref mut allocator) = *FRAME_ALLOCATOR.lock() {
        allocator.deallocate_frame(frame);
    }
}

/// Return `count` consecutive frames starting at `start` to the allocator.
///
/// The inverse of `allocate_contiguous_frames` / `reserve_contiguous_at`, used
/// by `munmap` and by the rollback path of a failed `mmap`.
pub fn deallocate_frames(start: PhysAddr, count: usize) {
    for i in 0..count {
        deallocate_frame(Frame {
            start_address: PhysAddr(start.0 + (i * PAGE_SIZE) as u64),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_frame_allocation() {
        let regions = [MemoryRegion::new(PhysAddr::new(0x100000), 0x100000)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions);

        let frame1 = allocator.allocate_frame();
        assert!(frame1.is_some());

        let frame2 = allocator.allocate_frame();
        assert!(frame2.is_some());
        assert_ne!(frame1, frame2);

        allocator.deallocate_frame(frame1.unwrap());
        let frame3 = allocator.allocate_frame();
        assert!(frame3.is_some());
    }
}
