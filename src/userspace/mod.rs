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
    let entry = PROGRAMS.iter().find(|entry| entry.path == path)?;
    if entry.image.is_empty() {
        None
    } else {
        Some(entry.image)
    }
}

#[cfg(target_arch = "x86_64")]
pub mod switch;
