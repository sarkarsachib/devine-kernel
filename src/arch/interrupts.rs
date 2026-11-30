use crate::process::scheduler;

const PIT_FREQUENCY: u32 = 1193182;
const TIMER_HZ: u32 = 100;

pub fn init_timer() {
    let divisor = PIT_FREQUENCY / TIMER_HZ;
    
    unsafe {
        outb(0x43, 0x36);
        outb(0x40, (divisor & 0xFF) as u8);
        outb(0x40, ((divisor >> 8) & 0xFF) as u8);
    }
}

#[no_mangle]
pub extern "C" fn timer_interrupt_handler() {
    scheduler::tick();
    
    unsafe {
        outb(0x20, 0x20);
    }
    
    if let Some(_next_tid) = scheduler::schedule() {
        
    }
}

unsafe fn outb(port: u16, value: u8) {
    core::arch::asm!(
        "out dx, al",
        in("dx") port,
        in("al") value,
        options(nomem, nostack)
    );
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct InterruptStackFrame {
    pub instruction_pointer: u64,
    pub code_segment: u64,
    pub cpu_flags: u64,
    pub stack_pointer: u64,
    pub stack_segment: u64,
}

pub type InterruptHandler = extern "C" fn(&mut InterruptStackFrame);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    pub const fn missing() -> Self {
        IdtEntry {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    pub fn set_handler(&mut self, handler: u64) {
        self.offset_low = handler as u16;
        self.offset_mid = (handler >> 16) as u16;
        self.offset_high = (handler >> 32) as u32;
        self.selector = 0x08;
        self.type_attr = 0x8E;
        self.ist = 0;
        self.reserved = 0;
    }
}

#[repr(C, packed)]
pub struct IdtDescriptor {
    limit: u16,
    base: u64,
}

pub static mut IDT: [IdtEntry; 256] = [IdtEntry::missing(); 256];

pub fn init_idt() {
    unsafe {
        IDT[32].set_handler(timer_interrupt_wrapper as usize as u64);
        // The exceptions a buggy ring-3 program is most likely to hit.
        // Without these gates the CPU finds a not-present entry and a single
        // userspace fault triple-faults the machine.
        IDT[0].set_handler(exception_de_wrapper as usize as u64);
        IDT[6].set_handler(exception_ud_wrapper as usize as u64);
        IDT[13].set_handler(exception_gp_wrapper as usize as u64);
        IDT[14].set_handler(exception_pf_wrapper as usize as u64);
        
        let idt_descriptor = IdtDescriptor {
            limit: (core::mem::size_of::<[IdtEntry; 256]>() - 1) as u16,
            base: IDT.as_ptr() as u64,
        };
        
        core::arch::asm!(
            "lidt [{}]",
            in(reg) &idt_descriptor,
            options(readonly, nostack)
        );
    }
}

/// Assembly trampoline for IRQ0.
///
/// An interrupt gate entered from ring 0 leaves the interrupted CS/RFLAGS/RIP
/// on the stack, so the handler has to leave through `iretq`, not `ret`.
core::arch::global_asm!(
    r#"
    .section .text
    .global timer_interrupt_wrapper
    .type timer_interrupt_wrapper, @function
    .align 16
timer_interrupt_wrapper:
    push rax
    push rcx
    push rdx
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11

    // Keep the stack 16-byte aligned: the CPU pushed 5 qwords on entry, and
    // nine registers are pushed here.
    mov rbp, rsp
    and rsp, -16

    call timer_interrupt_handler

    mov rsp, rbp
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rax
    iretq
    .size timer_interrupt_wrapper, . - timer_interrupt_wrapper
"#
);

extern "C" {
    fn timer_interrupt_wrapper();
    fn exception_de_wrapper();
    fn exception_ud_wrapper();
    fn exception_gp_wrapper();
    fn exception_pf_wrapper();
}

/// Assembly trampolines for `#DE` (0), `#UD` (6), `#GP` (13) and `#PF` (14).
///
/// The CPU pushes an error code only for `#GP` and `#PF`, so each other stub
/// pushes a zero placeholder first: every exception then reaches
/// `exception_dispatch` with the same frame layout.
core::arch::global_asm!(
    r#"
    .section .text
    .intel_syntax noprefix

    .global exception_de_wrapper
    .type exception_de_wrapper, @function
    .align 16
exception_de_wrapper:
    // #DE supplies no error code; its vector number is 0 as well, so both the
    // error-code placeholder and the vector are zero.
    xor eax, eax
    push rax
    push rax
    jmp exception_common
    .size exception_de_wrapper, . - exception_de_wrapper

    .global exception_ud_wrapper
    .type exception_ud_wrapper, @function
    .align 16
exception_ud_wrapper:
    // #UD supplies no error code: push a zero so the frame stays uniform.
    xor eax, eax
    push rax
    mov eax, 6
    push rax
    jmp exception_common
    .size exception_ud_wrapper, . - exception_ud_wrapper

    .global exception_gp_wrapper
    .type exception_gp_wrapper, @function
    .align 16
exception_gp_wrapper:
    // The error code is already on the stack; the vector goes on top of it.
    mov eax, 13
    push rax
    jmp exception_common
    .size exception_gp_wrapper, . - exception_gp_wrapper

    .global exception_pf_wrapper
    .type exception_pf_wrapper, @function
    .align 16
exception_pf_wrapper:
    mov eax, 14
    push rax
    jmp exception_common
    .size exception_pf_wrapper, . - exception_pf_wrapper

// Stack on entry: [vector] [error] [rip] [cs] [rflags].
//
// A ring-3 fault finalizes its thread and switches to the next one, and a
// ring-0 fault panics, so the handler normally never returns. The one case it
// does return is a fault inside a user copy: the handler leaves the fixup
// address in rax, and this stub resumes there with every register the copy
// stub was using intact, so the stub reports the shortfall as EFAULT instead
// of taking the machine down.
exception_common:
    push rax
    push rcx
    push rdx
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    // rbp is callee saved: the interrupted code may be holding live data in it
    // (a Rust frame using rbp as a general register) and the fixup path below
    // returns to that code, so it has to come back unchanged.
    push rbp

    mov rbp, rsp
    lea rdi, [rsp + 80]             // &ExceptionFrame (ten saved registers)
    and rsp, -16                    // the call needs 16-byte alignment
    call exception_dispatch
    mov rsp, rbp

    test rax, rax                   // zero: no fixup, the handler went away
    jz .Lno_fixup
    mov [rsp + 96], rax             // frame.instruction_pointer
    pop rbp
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rax
    add rsp, 16                     // drop the vector and the error code
    iretq
.Lno_fixup:
    ud2
"#
);

/// The frame the stubs above hand to [`exception_dispatch`].
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ExceptionFrame {
    pub vector: u64,
    pub error_code: u64,
    pub instruction_pointer: u64,
    pub code_segment: u64,
    pub cpu_flags: u64,
    pub stack_pointer: u64,
    pub stack_segment: u64,
}

/// Wait status reported to the parent of a thread killed by an exception.
///
/// The low seven bits carry the signal number, the shape the libc `W*` macros
/// expect: `#UD` is SIGILL, `#GP` and `#PF` are SIGSEGV.
fn fault_signal(vector: u64) -> usize {
    match vector {
        0 => 8,  // SIGFPE
        6 => 4,  // SIGILL
        _ => 11, // SIGSEGV
    }
}

fn fault_name(vector: u64) -> &'static str {
    match vector {
        0 => "divide error",
        6 => "invalid opcode",
        13 => "general protection fault",
        14 => "page fault",
        _ => "exception",
    }
}

fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading CR2 has no side effects.
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) value, options(nostack, nomem, preserves_flags));
    }
    value
}

/// Decide what an exception means: a kernel bug, one bad userspace process, or
/// a user copy that hit an unmapped page.
///
/// A fault taken in ring 0 is a kernel bug, so it still panics loudly -- unless
/// it happened at an address in the user-copy fixup table, in which case the
/// fixup address is returned to the trampoline, which resumes there. A fault
/// taken in ring 3 kills only the faulting thread: it is finalized exactly as
/// if it had called `exit`, which releases its mappings and wakes its parent
/// with a signal-style status, and then the CPU goes to the next thread.
#[no_mangle]
pub extern "C" fn exception_dispatch(frame: &ExceptionFrame) -> u64 {
    use core::fmt::Write;

    let vector = frame.vector;

    if frame.code_segment & 3 != 3 {
        // A copy that faulted is not a kernel bug: the stub recorded where to
        // resume, so hand that back and let it return EFAULT.
        if let Some(fixup) = crate::syscall::usercopy::fixup_for(frame.instruction_pointer) {
            // Make the recovery observable: this is the path a syscall takes
            // when it copies through a page `munmap` revoked -- the range is
            // still tracked, so the range check let it through, and the copy
            // faults on a page table entry that is no longer present.
            let side = crate::syscall::usercopy::fixup_side(frame.instruction_pointer)
                .unwrap_or("user");
            let mut console = crate::drivers::serial::CONSOLE.lock();
            console.send_buffer(b"usercopy: fixup recovered a ring 0 fault on the ");
            console.send_buffer(side.as_bytes());
            console.send_buffer(b" page\n");
            drop(console);
            return fixup;
        }
        match vector {
            14 => panic!(
                "kernel page fault at {:#x} (error {:#x}, cr2 {:#x})",
                frame.instruction_pointer,
                frame.error_code,
                read_cr2()
            ),
            _ => panic!(
                "kernel {} at {:#x} (error {:#x})",
                fault_name(vector),
                frame.instruction_pointer,
                frame.error_code
            ),
        }
    }

    let tid = scheduler::current_thread()
        .unwrap_or_else(|| panic!("{} from ring 3 with no current thread", fault_name(vector)));
    let thread = crate::process::thread::get_thread(tid)
        .unwrap_or_else(|| panic!("{} from a thread missing from the table", fault_name(vector)));

    struct Log;
    impl core::fmt::Write for Log {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            crate::drivers::serial::CONSOLE
                .lock()
                .send_buffer(s.as_bytes());
            Ok(())
        }
    }

    let mut log = Log;
    if vector == 14 {
        let _ = writeln!(
            log,
            "kernel: killing pid {} (tid {}): page fault at {:#x} (error {:#x}, cr2 {:#x})",
            thread.process_id.0,
            tid.0,
            frame.instruction_pointer,
            frame.error_code,
            read_cr2()
        );
    } else {
        let _ = writeln!(
            log,
            "kernel: killing pid {} (tid {}): {} at {:#x} (error {:#x})",
            thread.process_id.0,
            tid.0,
            fault_name(vector),
            frame.instruction_pointer,
            frame.error_code
        );
    }

    crate::syscall::finalize_thread(tid, thread, fault_signal(vector));
    crate::userspace::switch::switch_after_exit()
}
