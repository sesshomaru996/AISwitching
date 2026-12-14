use std::{env, fs, path::PathBuf};

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "gnu" {
        // rust-mingw's self-contained lib dir omits libshlwapi.a, which eframe's
        // transitive dependency `webbrowser` links via `#[link(name = "shlwapi")]`.
        // GNU ld can link directly against an isolated copy of shlwapi.dll in OUT_DIR.
        if let Ok(out_dir) = env::var("OUT_DIR") {
            let system_root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
            let src = PathBuf::from(system_root).join("System32").join("shlwapi.dll");
            let dst = PathBuf::from(&out_dir).join("shlwapi.dll");
            if src.is_file() && (!dst.is_file()) {
                let _ = fs::copy(&src, &dst);
            }
            println!("cargo:rustc-link-search=native={out_dir}");
        }
    }
}
