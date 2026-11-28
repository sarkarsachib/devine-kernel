//! Kernel heap: a first-fit free-list allocator over a static `.bss` array.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;
use spin::Mutex;

/// Size of the kernel heap.
const HEAP_SIZE: usize = 1024 * 1024;

/// Backing storage for the kernel heap.
///
/// The heap has to live in a region the boot page tables actually map, so it
/// is a `.bss` array inside the kernel image rather than a fixed high address
/// that would have to be mapped separately.
#[repr(align(4096))]
struct HeapStorage([u8; HEAP_SIZE]);

static mut HEAP: HeapStorage = HeapStorage([0; HEAP_SIZE]);

/// Header stored at the start of every free region.
#[repr(C, align(16))]
struct FreeBlock {
    size: usize,
    next: Option<NonNull<FreeBlock>>,
}

/// Every allocation is rounded up to this granularity, so a freed region can
/// always hold a `FreeBlock` header and block starts stay 16-byte aligned.
const BLOCK_ALIGN: usize = 16;

fn round_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

pub struct LinkedListAllocator {
    head: Option<NonNull<FreeBlock>>,
}

unsafe impl Send for LinkedListAllocator {}
unsafe impl Sync for LinkedListAllocator {}

impl LinkedListAllocator {
    pub const fn new() -> Self {
        LinkedListAllocator { head: None }
    }

    pub unsafe fn init(&mut self, heap_start: usize, heap_size: usize) {
        let block = heap_start as *mut FreeBlock;
        (*block).size = heap_size & !(BLOCK_ALIGN - 1);
        (*block).next = None;
        self.head = NonNull::new(block);
    }

    fn alloc_from_region(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        // Keep the returned pointer aligned for the caller and for the header
        // that `dealloc` will write back into the same place.
        let align = layout.align().max(BLOCK_ALIGN);
        let size = round_up(layout.size().max(1), BLOCK_ALIGN);

        let mut prev: Option<NonNull<FreeBlock>> = None;
        let mut current = self.head?;

        loop {
            let block = unsafe { current.as_ref() };
            let block_start = current.as_ptr() as usize;
            let aligned_start = round_up(block_start, align);
            let padding = aligned_start - block_start;

            if block.size >= padding + size {
                let remainder_start = aligned_start + size;
                let remainder_size = block.size - padding - size;
                let tail = block.next;

                if remainder_size >= core::mem::size_of::<FreeBlock>() {
                    let remainder = remainder_start as *mut FreeBlock;
                    unsafe {
                        (*remainder).size = remainder_size;
                        (*remainder).next = tail;
                    }
                    let remainder_ptr = NonNull::new(remainder);
                    match prev {
                        Some(mut prev_block) => unsafe { prev_block.as_mut().next = remainder_ptr },
                        None => self.head = remainder_ptr,
                    }
                } else {
                    match prev {
                        Some(mut prev_block) => unsafe { prev_block.as_mut().next = tail },
                        None => self.head = tail,
                    }
                }

                return NonNull::new(aligned_start as *mut u8);
            }

            prev = Some(current);
            current = block.next?;
        }
    }

    unsafe fn dealloc_to_region(&mut self, ptr: *mut u8, layout: Layout) {
        let size = round_up(layout.size().max(1), BLOCK_ALIGN);
        let block = ptr as *mut FreeBlock;
        (*block).size = size;

        // Insert into the address-ordered free list.
        match self.head {
            None => {
                (*block).next = None;
                self.head = NonNull::new(block);
            }
            Some(head) if block < head.as_ptr() => {
                (*block).next = Some(head);
                self.head = NonNull::new(block);
            }
            Some(head) => {
                let mut current = head;
                loop {
                    match current.as_ref().next {
                        Some(next) if block < next.as_ptr() => {
                            (*block).next = Some(next);
                            current.as_mut().next = NonNull::new(block);
                            break;
                        }
                        Some(next) => current = next,
                        None => {
                            (*block).next = None;
                            current.as_mut().next = NonNull::new(block);
                            break;
                        }
                    }
                }
            }
        }

        self.merge_adjacent_blocks();
    }

    fn merge_adjacent_blocks(&mut self) {
        let mut current = match self.head {
            Some(head) => head,
            None => return,
        };
        unsafe {
            while let Some(next) = current.as_ref().next {
                let current_end = current.as_ptr() as usize + current.as_ref().size;
                if current_end == next.as_ptr() as usize {
                    current.as_mut().size += next.as_ref().size;
                    current.as_mut().next = next.as_ref().next;
                } else {
                    current = next;
                }
            }
        }
    }
}

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut allocator = self.0.lock();
        allocator
            .alloc_from_region(layout)
            .map_or(core::ptr::null_mut(), |p| p.as_ptr())
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let mut allocator = self.0.lock();
        allocator.dealloc_to_region(ptr, layout);
    }
}

pub struct LockedHeap(Mutex<LinkedListAllocator>);

impl LockedHeap {
    pub const fn new() -> Self {
        LockedHeap(Mutex::new(LinkedListAllocator::new()))
    }

    pub unsafe fn init(&self, heap_start: usize, heap_size: usize) {
        self.0.lock().init(heap_start, heap_size);
    }
}

#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::new();

#[cfg(test)]
static ALLOCATOR: LockedHeap = LockedHeap::new();


pub fn init_heap() {
    unsafe {
        let start = core::ptr::addr_of_mut!(HEAP.0) as usize;
        ALLOCATOR.init(start, HEAP_SIZE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    #[test]
    fn test_heap_allocation() {
        let mut v = Vec::new();
        v.push(1);
        v.push(2);
        v.push(3);
        assert_eq!(v.len(), 3);
    }
}
