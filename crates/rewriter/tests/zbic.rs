// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A module with ZBIC segments is read with libzbicdec, built here from `third_party/zstd-zbic`. One test: the library's name is the process's.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use rewriter::{build_uncompressed_nso, load_module};

/// `packer/tests/test_nso.py` `synthetic(24000, 3)`: what `zbic_synthetic.zbic` holds.
fn synthetic() -> Vec<u8> {
    const WORDS: [&str; 13] = [
        "the", "zbic", "frame", "table", "count", "segment", "module", "banana", "native", "x",
        "qq", "lorem", "ipsum",
    ];
    let (mut x, mut out) = (3u64, Vec::new());
    while out.len() < 24000 {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.extend(WORDS[(x >> 33) as usize % WORDS.len()].bytes());
        out.push(if (x >> 20) & 7 != 0 { b' ' } else { b'\n' });
        if (x >> 13) & 31 == 0 {
            out.push((x >> 40) as u8);
        }
    }
    out.truncate(24000);
    out
}

/// The module with `stream` as its compressed text of `size` bytes.
fn compressed(plain: &[u8], text: usize, stream: &[u8], size: u32) -> Vec<u8> {
    let mut d = plain[..0x100].to_vec();
    d.extend(stream);
    d.extend(&plain[0x100 + text..]);
    let word = |d: &mut Vec<u8>, at: usize, v: u32| d[at..at + 4].copy_from_slice(&v.to_le_bytes());
    word(&mut d, 0x0c, 0b111001 | 1 << 7);
    word(&mut d, 0x18, size);
    word(&mut d, 0x60, stream.len() as u32);
    for at in [0x20, 0x30] {
        let fo = u32::from_le_bytes(plain[at..at + 4].try_into().unwrap());
        word(&mut d, at, fo - text as u32 + stream.len() as u32);
    }
    d
}

fn error(d: &[u8]) -> String {
    load_module(d, "main")
        .expect_err("a module that must not load")
        .to_string()
}

#[test]
fn a_zbic_segment_is_read_and_a_damaged_one_refused() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stream = std::fs::read(root.join("packer/tests/zbic_synthetic.zbic")).unwrap();
    let text = synthetic();
    let plain = build_uncompressed_nso(&text, &[7; 0x40], &[9; 0x20], 0, [1; 32]);
    let good = compressed(&plain, text.len(), &stream, text.len() as u32);

    // SAFETY: the one test of this process, and no other thread.
    unsafe { std::env::remove_var(rewriter::zbic::LIB_ENV) };
    assert!(
        error(&good).contains("needs libzbicdec (DM_ZBIC_LIB="),
        "{}",
        error(&good)
    );
    // SAFETY: as above.
    unsafe { std::env::set_var(rewriter::zbic::LIB_ENV, "/nonexistent/libzbicdec.so") };
    assert!(
        error(&good).contains("/nonexistent/libzbicdec.so does not load"),
        "{}",
        error(&good)
    );

    let dir = std::env::temp_dir().join(format!("pn-zbic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lib = dir.join("libzbicdec.so");
    let built = Command::new("sh")
        .arg(root.join("third_party/zstd-zbic/build.sh"))
        .arg(&lib)
        .status()
        .unwrap();
    assert!(built.success(), "libzbicdec does not build");
    // SAFETY: as above.
    unsafe { std::env::set_var(rewriter::zbic::LIB_ENV, &lib) };

    let module = load_module(&good, "main").unwrap();
    assert!(module.image == load_module(&plain, "main").unwrap().image);

    for at in [5, 40, stream.len() / 2, stream.len() - 3] {
        let mut bad = good.clone();
        bad[0x100 + at] ^= 0x5a;
        assert!(
            error(&bad).contains("text segment"),
            "{at}: {}",
            error(&bad)
        );
    }
    let shorter = compressed(&plain, text.len(), &stream, text.len() as u32 - 0x10);
    assert!(
        error(&shorter).contains("more than the"),
        "{}",
        error(&shorter)
    );
    let longer = compressed(&plain, text.len(), &stream, text.len() as u32 + 0x10);
    assert!(
        error(&longer).contains("ZBIC decompresses to 0x5dc0 bytes"),
        "{}",
        error(&longer)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
