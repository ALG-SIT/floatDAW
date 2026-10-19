//! Compiles the vendored LAME 3.100 encoder (`vendor/lame-3.100`) with `cc`.
//!
//! LAME's autotools build is not used: the encoder sources compile with one
//! hand-written `config.h` on every platform Float DAW supports.

use std::path::Path;

const SOURCES: &[&str] = &[
    "VbrTag.c",
    "bitstream.c",
    "encoder.c",
    "fft.c",
    "gain_analysis.c",
    "id3tag.c",
    "lame.c",
    "newmdct.c",
    "presets.c",
    "psymodel.c",
    "quantize.c",
    "quantize_pvt.c",
    "reservoir.c",
    "set_get.c",
    "tables.c",
    "takehiro.c",
    "util.c",
    "vbrquantize.c",
    "version.c",
];

fn main() {
    let lame = Path::new("vendor/lame-3.100");
    let library = lame.join("libmp3lame");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=csrc/config.h");
    println!("cargo:rerun-if-changed={}", lame.display());

    let mut build = cc::Build::new();
    build
        .include("csrc")
        .include(lame.join("include"))
        .include(&library)
        .define("HAVE_CONFIG_H", None)
        .warnings(false)
        .extra_warnings(false);
    for source in SOURCES {
        build.file(library.join(source));
    }
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if arch == "x86" || arch == "x86_64" {
        // SSE quantization helpers; LAME selects them at run time from CPU features.
        build
            .define("HAVE_XMMINTRIN_H", None)
            .include(library.join("vector"))
            .file(library.join("vector/xmm_quantize_sub.c"));
    }
    build.compile("mp3lame");
}
