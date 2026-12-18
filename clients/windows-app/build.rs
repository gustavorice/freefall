//! Packs the brain's Python source into the Windows app (`freefall-app`), so
//! one .exe is all a person downloads: the app unpacks it on first use
//! (`freefall-app-core`'s `brain.rs` reads this format). Other targets get an
//! empty pack.

use std::fs;
use std::path::{Path, PathBuf};

fn files(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if path.is_dir() {
            if name != "__pycache__" {
                files(&path, &format!("{rel}/{name}"), out);
            }
        } else if !name.ends_with(".pyc") {
            out.push((format!("{rel}/{name}"), path));
        }
    }
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let source = root.join("src/freefall");
    let pyproject = root.join("pyproject.toml");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", pyproject.display());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("brain.pack");
    let mut pack = Vec::new();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && source.is_dir() {
        let mut list = vec![("pyproject.toml".to_string(), pyproject)];
        files(&source, "src/freefall", &mut list);
        list.sort();
        pack.extend_from_slice(b"FFPK1\n");
        for (name, path) in list {
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            pack.extend_from_slice(format!("{name}\n{}\n", bytes.len()).as_bytes());
            pack.extend_from_slice(&bytes);
        }
    }
    fs::write(&out, pack).unwrap();
}
