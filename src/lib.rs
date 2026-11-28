#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
extern crate alloc;

pub mod memory;
pub mod process;
pub mod arch;
pub mod syscall;
pub mod memfs;
pub mod security;
pub mod userspace;
pub mod hwinfo;
pub mod drivers;
#[cfg(target_arch = "x86_64")]
pub mod x86_64;
#[cfg(target_arch = "aarch64")]
pub mod arm64;

pub mod lib_core;

pub mod cpu;

#[cfg(not(test))]
use core::panic::PanicInfo;

/// Write bytes straight to the platform UART registers.
///
/// Used only when the console mutex is unavailable — the panic may have
/// happened while it was held, and `lock()` would deadlock inside the handler.
#[cfg(all(not(test), target_arch = "x86_64"))]
unsafe fn raw_console_write(bytes: &[u8]) {
    const COM1: u16 = 0x3F8;

    for &byte in bytes {
        // Poll the line status register until the transmit holding register is
        // empty (bit 5).
        loop {
            let lsr: u8;
            core::arch::asm!(
                "in al, dx",
                in("dx") COM1 + 5,
                out("al") lsr,
                options(nomem, nostack, preserves_flags)
            );
            if lsr & 0x20 != 0 {
                break;
            }
        }
        core::arch::asm!(
            "out dx, al",
            in("dx") COM1,
            in("al") byte,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// See [`raw_console_write`].
#[cfg(all(not(test), target_arch = "aarch64"))]
unsafe fn raw_console_write(bytes: &[u8]) {
    const PL011_DR: *mut u32 = 0x0900_0000 as *mut u32;
    const PL011_FR: *const u32 = 0x0900_0018 as *const u32;

    for &byte in bytes {
        // Wait while the transmit FIFO is full (FR bit 5).
        while core::ptr::read_volatile(PL011_FR) & (1 << 5) != 0 {}
        core::ptr::write_volatile(PL011_DR, byte as u32);
    }
}

/// Format panic output onto the serial console.
#[cfg(not(test))]
struct PanicWriter;

#[cfg(not(test))]
impl core::fmt::Write for PanicWriter {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        match crate::drivers::serial::CONSOLE.try_lock() {
            Some(mut console) => console.send_buffer(s.as_bytes()),
            // SAFETY: the only side effect is writing to the UART data and
            // status registers, which is safe to do from the panic path.
            None => unsafe { raw_console_write(s.as_bytes()) },
        }
        Ok(())
    }
}

/// Stop this CPU with interrupts disabled.
#[cfg(not(test))]
fn panic_halt() -> ! {
    loop {
        // SAFETY: `cli`/`msr daifset` only mask maskable interrupts; `hlt`/
        // `wfi` only suspend the CPU until one arrives.
        unsafe {
            #[cfg(target_arch = "x86_64")]
            core::arch::asm!("cli; hlt", options(nomem, nostack));
            #[cfg(target_arch = "aarch64")]
            core::arch::asm!("msr daifset, #0xf; wfi", options(nomem, nostack));
        }
    }
}

/// Report the panic on the serial console, then halt instead of spinning
/// silently so a crashed kernel is distinguishable from a hung one.
#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    use core::fmt::Write;

    let mut out = PanicWriter;
    let _ = write!(out, "\n*** KERNEL PANIC ***\n");
    let _ = writeln!(out, "{}", info);
    let _ = write!(out, "*** system halted ***\n");

    panic_halt()
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_basic() {
        assert_eq!(2 + 2, 4);
    }
}
