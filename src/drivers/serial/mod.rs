//! Serial driver module exports
//!
//! UART driver implementations for different platforms.

pub mod uart16550;
pub mod pl011;

pub use self::uart16550::{
    Uart16550, UartConfig, Parity, FlowControl, FifoTrigger, UartError, UartStats, 
    RingBuffer, MAX_BAUD, DEFAULT_BAUD
};
pub use self::pl011::{Pl011Uart, Pl011Config};

/// Platform serial port type used by the TTY layer.
#[cfg(target_arch = "aarch64")]
pub type SerialPort = Pl011Uart;
/// Platform serial port type used by the TTY layer.
#[cfg(not(target_arch = "aarch64"))]
pub type SerialPort = Uart16550;

pub use self::uart16550::SERIAL1;

/// The platform's boot console.
///
/// x86_64 uses the 16550 at the legacy COM1 port; aarch64 (QEMU `virt`)
/// exposes a PL011 MMIO UART at 0x0900_0000.
#[cfg(target_arch = "x86_64")]
pub static CONSOLE: &spin::Mutex<Uart16550> = &SERIAL1;

/// The platform's boot console.
#[cfg(target_arch = "aarch64")]
pub static CONSOLE: &spin::Mutex<Pl011Uart> = &PL011_CONSOLE;

/// PL011 UART backing the aarch64 console (QEMU `virt` machine).
#[cfg(target_arch = "aarch64")]
pub static PL011_CONSOLE: spin::Mutex<Pl011Uart> = spin::Mutex::new(Pl011Uart::new(0x0900_0000));
