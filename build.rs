use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/aiswitching.ico");
    if env::var("TARGET").unwrap().starts_with("x86_64-pc-windows") {
        let obj = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("branding.obj");
        fs::write(&obj, resource_object()).unwrap();
        println!("cargo:rustc-link-arg={}", obj.display());
    }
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

// Win32 version blocks: lengths are bytes except for UTF-16 string values.
fn align(buf: &mut Vec<u8>) {
    buf.resize(buf.len().next_multiple_of(4), 0);
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn block(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    let len = if text { value.len() / 2 } else { value.len() };
    b.extend((len as u16).to_le_bytes());
    b.extend((text as u16).to_le_bytes());
    b.extend(wide(key));
    align(&mut b);
    b.extend(value);
    for child in children {
        align(&mut b);
        b.extend(child);
    }
    let size = u16::try_from(b.len()).unwrap();
    b[..2].copy_from_slice(&size.to_le_bytes());
    b
}

fn version_info() -> Vec<u8> {
    let major: u16 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap();
    let minor: u16 = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap();
    let patch: u16 = env!("CARGO_PKG_VERSION_PATCH").parse().unwrap();
    let hi = (major as u32) << 16 | minor as u32;
    let lo = (patch as u32) << 16;
    let fixed: Vec<_> = [0xfeef04bd, 0x10000, hi, lo, hi, lo, 0x3f, 0, 0x40004, 1, 0, 0, 0]
        .into_iter().flat_map(u32::to_le_bytes).collect();
    let strings = [
        ("ProductName", "AISwitching"),
        ("FileDescription", "AISwitching — Quản lý tài khoản CLI"),
        ("CompanyName", "AISwitching"),
        ("LegalCopyright", "AISwitching"),
        ("FileVersion", env!("CARGO_PKG_VERSION")),
        ("ProductVersion", env!("CARGO_PKG_VERSION")),
    ].map(|(k, v)| block(k, true, &wide(v), &[]));
    let table = block("040904B0", true, &[], &strings);
    let translation = block("Translation", false, &[9, 4, 0xb0, 4], &[]);
    block("VS_VERSION_INFO", false, &fixed, &[
        block("StringFileInfo", true, &[], &[table]),
        block("VarFileInfo", true, &[], &[translation]),
    ])
}

fn put(buf: &mut [u8], offset: usize, n: u32) {
    buf[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
}

// IMAGE_RESOURCE_DIRECTORY followed by sorted integer ID entries.
fn directory(buf: &mut Vec<u8>, count: usize) -> usize {
    let start = buf.len();
    buf.resize(start + 16 + count * 8, 0);
    put(buf, start + 12, (count as u32) << 16);
    start
}

fn entry(buf: &mut [u8], dir: usize, index: usize, id: u32, offset: usize, subdir: bool) {
    let at = dir + 16 + index * 8;
    put(buf, at, id);
    put(buf, at + 4, offset as u32 | ((subdir as u32) << 31));
}

fn resource_object() -> Vec<u8> {
    let ico = include_bytes!("assets/icon/aiswitching.ico");
    assert_eq!(&ico[..4], &[0, 0, 1, 0]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut group = ico[..6].to_vec();
    let mut icons = Vec::new();
    for (i, e) in ico[6..6 + 16 * count].chunks_exact(16).enumerate() {
        let size = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(e[12..16].try_into().unwrap()) as usize;
        icons.push(&ico[offset..offset + size]);
        group.extend(&e[..12]);
        group.extend(((i + 1) as u16).to_le_bytes());
    }
    let version = version_info();
    let types = [(3, icons), (14, vec![group.as_slice()]), (16, vec![version.as_slice()])];
    let mut data = Vec::new();
    let mut leaves = Vec::new();
    let root = directory(&mut data, types.len());
    for (i, (kind, items)) in types.into_iter().enumerate() {
        let names = directory(&mut data, items.len());
        entry(&mut data, root, i, kind, names, true);
        for (j, bytes) in items.into_iter().enumerate() {
            let lang = directory(&mut data, 1);
            entry(&mut data, names, j, j as u32 + 1, lang, true);
            let leaf = data.len();
            data.resize(leaf + 16, 0);
            entry(&mut data, lang, 0, 0x409, leaf, false);
            leaves.push((leaf, bytes));
        }
    }
    let mut reloc = Vec::new();
    for (leaf, bytes) in leaves {
        let start = data.len();
        put(&mut data, leaf, start as u32);
        put(&mut data, leaf + 4, bytes.len() as u32);
        data.extend(bytes);
        align(&mut data);
        // IMAGE_REL_AMD64_ADDR32NB: linker adds .rsrc RVA (symbol index 0).
        reloc.extend((leaf as u32).to_le_bytes());
        reloc.extend(0u32.to_le_bytes());
        reloc.extend(3u16.to_le_bytes());
    }

    // COFF file header + one read-only, DWORD-aligned initialized data section.
    let mut obj = vec![0; 60];
    put(&mut obj, 0, 0x0001_8664);
    put(&mut obj, 8, 60 + (data.len() + reloc.len()) as u32);
    put(&mut obj, 12, 1);
    obj[20..25].copy_from_slice(b".rsrc");
    put(&mut obj, 36, data.len() as u32);
    put(&mut obj, 40, 60);
    put(&mut obj, 44, 60 + data.len() as u32);
    put(&mut obj, 52, (reloc.len() / 10) as u32);
    put(&mut obj, 56, 0x4030_0040);
    obj.extend(data);
    obj.extend(reloc);
    obj.extend(b".rsrc\0\0\0\0\0\0\0\x01\0\0\0\x03\0"); // static symbol, section 1
    obj.extend(4u32.to_le_bytes()); // empty string table
    obj
}
