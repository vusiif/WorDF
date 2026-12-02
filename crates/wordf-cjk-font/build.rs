//! Build script to compress the embedded TTF font at compile-time.
//! License: GPL-3.0-or-later

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set by Cargo");
    let font_path = Path::new(&manifest_dir)
        .join("..")
        .join("..")
        .join("assets")
        .join("fonts")
        .join("LXGWWenKaiLite-Regular.ttf");

    println!("cargo:rerun-if-changed={}", font_path.display());

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set by Cargo");
    let target_compressed = Path::new(&out_dir).join("lxgw_wenkai_lite.zst");

    let ttf_bytes = fs::read(&font_path).unwrap_or_else(|e| {
        panic!(
            "Failed to read font asset at '{}': {}",
            font_path.display(),
            e
        )
    });

    // Use ultra-compression level 22 to maximize embedded size reduction
    let compressed =
        zstd::encode_all(&ttf_bytes[..], 22).expect("Failed to compress font bytes with zstd");

    fs::write(&target_compressed, compressed).unwrap_or_else(|e| {
        panic!(
            "Failed to write compressed font to '{:?}': {}",
            target_compressed, e
        )
    });
}
