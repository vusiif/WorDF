//! Build script to compress the embedded TTF font at compile-time.
//! License: GPL-3.0-or-later

#[cfg(feature = "embedded-cjk-font")]
fn main() {
    use std::{env, fs, path::Path};

    let font_rel_path = "assets/fonts/LXGWWenKaiLite-Regular.ttf";
    println!("cargo:rerun-if-changed={}", font_rel_path);

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set by Cargo");
    let target_compressed = Path::new(&out_dir).join("lxgw_wenkai_lite.zst");

    let ttf_bytes = fs::read(font_rel_path)
        .unwrap_or_else(|e| panic!("Failed to read font asset at '{}': {}", font_rel_path, e));

    // Use ultra-compression level 22 to minimize the embedded font size.
    let compressed =
        zstd::encode_all(&ttf_bytes[..], 22).expect("Failed to compress font bytes with zstd");

    fs::write(&target_compressed, compressed).unwrap_or_else(|e| {
        panic!(
            "Failed to write compressed font to '{:?}': {}",
            target_compressed, e
        )
    });
}

#[cfg(not(feature = "embedded-cjk-font"))]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
