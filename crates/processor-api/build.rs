//! Bakes the inputs of the dynamic-library ABI fingerprint (`dylib::abi_fingerprint`)
//! into the crate: the compiler, the target and a hash of this crate's own source.
//! A plugin library and the host agree only when all three match, because Rust has
//! no stable ABI: trait objects and structs cross the boundary as rustc laid them out.
use std::path::Path;

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *hash ^= u64::from(*b);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

fn main() {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let version = std::process::Command::new(rustc)
        .arg("-V")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|| "rustc-unknown".into());
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("processor-api src")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    for file in &files {
        fnv(&mut hash, file.file_name().unwrap().as_encoded_bytes());
        fnv(&mut hash, &std::fs::read(file).expect("read processor-api source"));
    }
    fnv(&mut hash, env!("CARGO_PKG_VERSION").as_bytes());
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-env-changed=RUSTC");
    println!("cargo:rustc-env=ABNER_API_RUSTC={version}");
    println!("cargo:rustc-env=ABNER_API_TARGET={}", std::env::var("TARGET").unwrap_or_default());
    println!("cargo:rustc-env=ABNER_API_SOURCE={hash:016x}");
}
