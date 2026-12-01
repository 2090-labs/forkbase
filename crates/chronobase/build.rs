//! Builds the dashboard's pages into the binary: every file of `dashboard/out` (the Next.js export, made by
//! `npm run build` in `dashboard/`) becomes an entry of `FILES` in `$OUT_DIR/dashboard.rs`. Without an export the
//! list is empty and `/dashboard` says how to build it. `CHRONOBASE_DASHBOARD_OUT` points elsewhere.

use std::path::{Path, PathBuf};

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            println!("cargo:rerun-if-changed={}", p.display());
            walk(root, &p, out);
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            println!("cargo:rerun-if-changed={}", p.display());
            out.push((rel, p));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=CHRONOBASE_DASHBOARD_OUT");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = std::env::var("CHRONOBASE_DASHBOARD_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest.join("../../dashboard/out"));
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    if root.is_dir() {
        let root = root.canonicalize().unwrap();
        walk(&root, &root, &mut files);
    }
    let mut src = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    for (rel, p) in &files {
        src.push_str(&format!(
            "    ({rel:?}, include_bytes!({:?})),\n",
            p.display().to_string()
        ));
    }
    src.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("dashboard.rs");
    std::fs::write(out, src).unwrap();
}
