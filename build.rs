//! Locate the CEF binary distribution that cef-dll-sys downloaded under
//! $CEF_PATH, bake its path into the binary (CEF_DIR) and add it to the
//! runtime library search path (rpath), so `cargo run` works without
//! LD_LIBRARY_PATH or copying 1.6 GB of CEF files next to the executable.
use std::path::{Path, PathBuf};

fn find_libcef(dir: &Path, depth: u32) -> Option<PathBuf> {
    if dir.join("libcef.so").exists() {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    entries
        .into_iter()
        .rev()
        .filter(|p| p.is_dir())
        .find_map(|p| find_libcef(&p, depth - 1))
}

fn main() {
    println!("cargo::rerun-if-env-changed=CEF_PATH");
    let root = std::env::var("CEF_PATH").expect("CEF_PATH must be set (see .cargo/config.toml)");
    let dir = find_libcef(Path::new(&root), 3).expect("libcef.so not found under CEF_PATH");
    println!("cargo::rustc-env=CEF_DIR={}", dir.display());
    println!("cargo::rustc-link-arg=-Wl,-rpath,{}", dir.display());
}
