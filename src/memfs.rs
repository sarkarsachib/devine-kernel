//! A small in-memory filesystem.
//!
//! This is what sits behind `open`, `read`, `getdents` and `stat`. It is a
//! fixed tree built on first use: no writes, no allocation on behalf of
//! userspace, and no link to the on-disk Ext2 code (`src/fs/`), which is not
//! part of the kernel image yet.

#[cfg(not(test))]
use alloc::{string::String, vec::Vec};
#[cfg(test)]
use std::{string::String, vec::Vec};

use spin::Mutex;

pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;

pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;

const DIR_MODE: u32 = S_IFDIR | 0o755;
const EXEC_MODE: u32 = S_IFREG | 0o755;
const FILE_MODE: u32 = S_IFREG | 0o644;

struct Node {
    name: String,
    parent: usize,
    children: Vec<usize>,
    data: Vec<u8>,
    mode: u32,
}

impl Node {
    fn is_dir(&self) -> bool {
        self.mode & S_IFDIR == S_IFDIR
    }
}

pub struct FileStat {
    pub ino: u64,
    pub mode: u32,
    pub size: u64,
    pub nlink: u32,
}

pub struct DirEntry {
    pub ino: u64,
    pub name: String,
    pub entry_type: u8,
}

struct MemFs {
    nodes: Vec<Node>,
}

impl MemFs {
    fn new() -> Self {
        let mut fs = MemFs {
            nodes: Vec::new(),
        };
        fs.nodes.push(Node {
            name: String::from("/"),
            parent: 0,
            children: Vec::new(),
            data: Vec::new(),
            mode: DIR_MODE,
        });

        for dir in ["bin", "sbin", "usr", "etc"] {
            let _ = fs.add_dir(0, dir);
        }

        let usr = fs.lookup("/usr").unwrap_or(0);
        let _ = fs.add_dir(usr, "bin");

        let bin = fs.lookup("/bin").unwrap_or(0);
        let sbin = fs.lookup("/sbin").unwrap_or(0);
        let usr_bin = fs.lookup("/usr/bin").unwrap_or(0);
        let etc = fs.lookup("/etc").unwrap_or(0);

        // The programs themselves live in the kernel's embedded initramfs; these
        // entries are placeholders so the tree lists the same paths the shell
        // can exec, and `cat` tells the truth about where the bytes are.
        let _ = fs.add_file(
            bin,
            "sh",
            EXEC_MODE,
            "sh: embedded initramfs image, loaded by the kernel ELF loader\n",
        );
        let _ = fs.add_file(
            bin,
            "cat",
            EXEC_MODE,
            "cat: embedded initramfs image, loaded by the kernel ELF loader\n",
        );
        let _ = fs.add_file(
            bin,
            "ls",
            EXEC_MODE,
            "ls: embedded initramfs image, loaded by the kernel ELF loader\n",
        );
        let _ = fs.add_file(
            sbin,
            "init",
            EXEC_MODE,
            "init: embedded initramfs image, loaded by the kernel ELF loader\n",
        );
        let _ = fs.add_file(
            usr_bin,
            "stress",
            EXEC_MODE,
            "stress: embedded initramfs image, loaded by the kernel ELF loader\n",
        );
        #[cfg(target_arch = "x86_64")]
        let _ = fs.add_file(
            usr_bin,
            "ptrcheck",
            EXEC_MODE,
            "ptrcheck: embedded initramfs image, loaded by the kernel ELF loader\n",
        );

        let _ = fs.add_file(
            etc,
            "motd",
            FILE_MODE,
            "Welcome to Devine OS.\n\nThis is a tiny x86_64 kernel with a ring-3 userspace.\nTry: ls /, ls /bin, cat /etc/motd, stress\n",
        );
        let _ = fs.add_file(etc, "hostname", FILE_MODE, "devine\n");

        fs
    }

    fn add_dir(&mut self, parent: usize, name: &str) -> usize {
        let index = self.nodes.len();
        self.nodes.push(Node {
            name: String::from(name),
            parent,
            children: Vec::new(),
            data: Vec::new(),
            mode: DIR_MODE,
        });
        self.nodes[parent].children.push(index);
        index
    }

    fn add_file(&mut self, parent: usize, name: &str, mode: u32, contents: &str) -> usize {
        let index = self.nodes.len();
        self.nodes.push(Node {
            name: String::from(name),
            parent,
            children: Vec::new(),
            data: Vec::from(contents.as_bytes()),
            mode,
        });
        self.nodes[parent].children.push(index);
        index
    }

    /// Absolute paths walk from the root; relative paths do too, because there
    /// is no per-process working directory yet.
    fn lookup(&self, path: &str) -> Option<usize> {
        let mut current = 0usize;
        for part in path.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                current = self.nodes[current].parent;
                continue;
            }
            if !self.nodes[current].is_dir() {
                return None;
            }
            let child = self.nodes[current]
                .children
                .iter()
                .copied()
                .find(|&child| self.nodes[child].name == part)?;
            current = child;
        }
        Some(current)
    }
}

static MEMFS: Mutex<Option<MemFs>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&MemFs) -> R) -> R {
    let mut guard = MEMFS.lock();
    if guard.is_none() {
        *guard = Some(MemFs::new());
    }
    f(guard.as_ref().expect("memfs initialised"))
}

fn node_index(ino: u64) -> Option<usize> {
    if ino == 0 {
        None
    } else {
        Some((ino - 1) as usize)
    }
}

/// Resolve a path, returning `(ino, mode, is_dir)`.
pub fn resolve(path: &str) -> Option<(u64, u32, bool)> {
    with(|fs| {
        let index = fs.lookup(path)?;
        let node = &fs.nodes[index];
        Some(((index + 1) as u64, node.mode, node.is_dir()))
    })
}

pub fn read(ino: u64, offset: usize, dst: &mut [u8]) -> usize {
    let Some(index) = node_index(ino) else {
        return 0;
    };
    with(|fs| {
        let node = &fs.nodes[index];
        if offset >= node.data.len() {
            return 0;
        }
        let end = (offset + dst.len()).min(node.data.len());
        let chunk = &node.data[offset..end];
        dst[..chunk.len()].copy_from_slice(chunk);
        chunk.len()
    })
}

pub fn stat(path: &str) -> Option<FileStat> {
    with(|fs| {
        let index = fs.lookup(path)?;
        let node = &fs.nodes[index];
        Some(FileStat {
            ino: (index + 1) as u64,
            mode: node.mode,
            size: node.data.len() as u64,
            nlink: 1,
        })
    })
}

/// Enumerate a directory by index: 0 is `.`, 1 is `..`, then children in
/// creation order. Returns `None` past the last entry.
pub fn dir_entry(ino: u64, index: usize) -> Option<DirEntry> {
    let node = node_index(ino)?;
    with(|fs| {
        let node_ref = fs.nodes.get(node)?;
        if !node_ref.is_dir() {
            return None;
        }
        match index {
            0 => Some(DirEntry {
                ino: (node + 1) as u64,
                name: String::from("."),
                entry_type: DT_DIR,
            }),
            1 => {
                let parent = node_ref.parent;
                Some(DirEntry {
                    ino: (parent + 1) as u64,
                    name: String::from(".."),
                    entry_type: DT_DIR,
                })
            }
            _ => {
                let child = *node_ref.children.get(index - 2)?;
                let child_node = &fs.nodes[child];
                Some(DirEntry {
                    ino: (child + 1) as u64,
                    name: child_node.name.clone(),
                    entry_type: if child_node.is_dir() { DT_DIR } else { DT_REG },
                })
            }
        }
    })
}
