//! Entering ring 3 / EL0.
//!
//! Every address space identity-maps the first 4 GiB, so an image is copied
//! straight into its linked virtual addresses and the same addresses are valid
//! in the new process's own tables. Only the pages the ELF asked for are marked
//! user accessible there; everything else stays kernel-only. The returned
//! `UserEntry` carries the PML4 so the caller can load it before entering.

use crate::memory::VirtAddr;
use crate::process::loader::{self, TargetArch};

pub struct UserEntry {
    pub entry: u64,
    pub stack: u64,
    /// Physical address of the init process's PML4.
    pub page_table: u64,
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
    let frame =
        crate::process::new_page_table_frame().ok_or("cannot allocate the init page table")?;
    let page_table = frame.start_address.0;

    let pid = crate::process::create_process(
        alloc::string::String::from("init"),
        frame,
        security,
        fds,
    )
    .ok_or("cannot create the init process")?;

    let (entry, user_sp) = {
        let mut table = crate::process::PROCESS_TABLE.lock();
        let process = table.get_process_mut(pid).ok_or("init process vanished")?;
        loader::exec_into_process(process, image, arch, &["/sbin/init"], &["TERM=vt100"])
            .map_err(|_| "ELF load failed")?
    };

    let sp = VirtAddr::new(user_sp.0);
    let tid = crate::process::create_thread(
        pid,
        crate::process::Priority::Normal,
        VirtAddr::new(entry.0),
        sp,
        Some(sp),
    )
    .ok_or("cannot create the init thread")?;
    crate::process::scheduler::set_current_thread(tid);

    Ok(UserEntry {
        entry: entry.0,
        stack: sp.0,
        page_table,
    })
}
