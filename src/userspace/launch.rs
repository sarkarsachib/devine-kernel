//! Entering ring 3 / EL0.
//!
//! The boot page tables identity-map the first 4 GiB, so an image is copied
//! straight into its linked virtual addresses and the same addresses are valid
//! in the page tables. Only the pages the ELF asked for are marked user
//! accessible; everything else stays kernel-only.

use crate::memory::VirtAddr;
use crate::process::loader::{self, TargetArch};

pub struct UserEntry {
    pub entry: u64,
    pub stack: u64,
}

/// Load `image` as the init process and adopt its first thread.
pub fn prepare(image: &[u8]) -> Result<UserEntry, &'static str> {
    let arch = if cfg!(target_arch = "aarch64") {
        TargetArch::AArch64
    } else {
        TargetArch::X86_64
    };

    let security = crate::security::SecurityContext::as_user(0).with_capabilities(
        crate::security::CAP_CONSOLE_IO
            | crate::security::CAP_PROC_MANAGE
            | crate::security::CAP_VM_MANAGE,
    );
    let fds = crate::process::FileDescriptorTable::new();
    let frame = crate::memory::frame_allocator::Frame {
        start_address: crate::memory::PhysAddr(0),
    };

    let pid = crate::process::create_process(
        alloc::string::String::from("init"),
        frame,
        security,
        fds,
    )
    .ok_or("cannot create the init process")?;

    let loaded = {
        let mut table = crate::process::PROCESS_TABLE.lock();
        let process = table.get_process_mut(pid).ok_or("init process vanished")?;
        loader::exec_into_process(process, image, arch, &["/sbin/init"], &["TERM=vt100"])
            .map_err(|_| "ELF load failed")?
    };

    let sp = VirtAddr::new(loaded.stack.user_sp.0);
    let tid = crate::process::create_thread(
        pid,
        crate::process::Priority::Normal,
        VirtAddr::new(loaded.entry_point.0),
        sp,
        Some(sp),
    )
    .ok_or("cannot create the init thread")?;
    crate::process::scheduler::set_current_thread(tid);

    Ok(UserEntry {
        entry: loaded.entry_point.0,
        stack: sp.0,
    })
}
