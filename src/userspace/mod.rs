//! Prebuilt userspace images, embedded in the kernel.
//!
//! `userspace/build.sh` links every program as a static, non-PIE executable at
//! 4 MiB, so the kernel can copy the load segments into a fresh address space
//! and enter ring 3 directly.

use crate::process::loader::TargetArch;

pub mod launch;
pub mod entry;

struct UserspaceEntry {
    path: &'static str,
    image: &'static [u8],
}

#[cfg(target_arch = "x86_64")]
mod images {
    pub static INIT: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/init.elf");
    pub static SH: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/shell.elf");
    pub static CAT: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/cat.elf");
    pub static LS: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/ls.elf");
    pub static STRESS: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/stress.elf");
    pub static PTRCHECK: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/ptrcheck.elf");
    pub static MMAPCHECK: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/mmapcheck.elf");
    pub static FAULTCHECK: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/faultcheck.elf");
    pub static ISOCHECK: &[u8] = include_bytes!("../../userspace/prebuilt/x86_64/isocheck.elf");
}

#[cfg(target_arch = "aarch64")]
mod images {
    pub static INIT: &[u8] = include_bytes!("../../userspace/prebuilt/arm64/init.elf");
    pub static SH: &[u8] = include_bytes!("../../userspace/prebuilt/arm64/shell.elf");
    pub static CAT: &[u8] = include_bytes!("../../userspace/prebuilt/arm64/cat.elf");
    pub static LS: &[u8] = include_bytes!("../../userspace/prebuilt/arm64/ls.elf");
    pub static STRESS: &[u8] = include_bytes!("../../userspace/prebuilt/arm64/stress.elf");
}

static PROGRAMS: &[UserspaceEntry] = &[
    UserspaceEntry { path: "/sbin/init", image: images::INIT },
    UserspaceEntry { path: "/bin/sh", image: images::SH },
    UserspaceEntry { path: "/bin/cat", image: images::CAT },
    UserspaceEntry { path: "/bin/ls", image: images::LS },
    UserspaceEntry { path: "/usr/bin/stress", image: images::STRESS },
];

pub fn lookup(path: &str, _arch: TargetArch) -> Option<&'static [u8]> {
    // The pointer-validation probe exists only for x86_64: the aarch64
    // userspace needs a cross toolchain this tree does not have.
    #[cfg(target_arch = "x86_64")]
    if path == "/usr/bin/ptrcheck" {
        return if images::PTRCHECK.is_empty() {
            None
        } else {
            Some(images::PTRCHECK)
        };
    }
    // Same reason: the mmap probe only exists for x86_64.
    #[cfg(target_arch = "x86_64")]
    if path == "/usr/bin/mmapcheck" {
        return if images::MMAPCHECK.is_empty() {
            None
        } else {
            Some(images::MMAPCHECK)
        };
    }
    // Same reason: the fault-containment probe only exists for x86_64.
    #[cfg(target_arch = "x86_64")]
    if path == "/usr/bin/faultcheck" {
        return if images::FAULTCHECK.is_empty() {
            None
        } else {
            Some(images::FAULTCHECK)
        };
    }
    // Same reason: the stack-isolation probe only exists for x86_64.
    #[cfg(target_arch = "x86_64")]
    if path == "/usr/bin/isocheck" {
        return if images::ISOCHECK.is_empty() {
            None
        } else {
            Some(images::ISOCHECK)
        };
    }

    let entry = PROGRAMS.iter().find(|entry| entry.path == path)?;
    if entry.image.is_empty() {
        None
    } else {
        Some(entry.image)
    }
}

#[cfg(target_arch = "x86_64")]
pub mod switch;
