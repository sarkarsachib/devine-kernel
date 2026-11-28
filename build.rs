//! Link the kernel against the right linker script for the target architecture.

use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let target = env::var("TARGET").unwrap_or_default();

    let script = if target.starts_with("aarch64") {
        "linker/aarch64.ld"
    } else {
        "linker/x86_64.ld"
    };

    let script_path = manifest_dir.join(script);
    println!("cargo:rustc-link-arg=-T{}", script_path.display());
    println!("cargo:rerun-if-changed={}", script_path.display());
    println!("cargo:rerun-if-changed=build.rs");
}
