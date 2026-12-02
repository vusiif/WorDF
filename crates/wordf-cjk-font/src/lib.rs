//! Compile-time zstd-compressed embedded CJK font payload for WorDF.
//! License: GPL-3.0-or-later

pub const COMPRESSED_FONT_PAYLOAD: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/lxgw_wenkai_lite.zst"));
