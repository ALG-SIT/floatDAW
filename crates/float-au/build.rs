//! Build script for the optional AUv2 Cocoa editor bridge.

fn main() {
    println!("cargo:rerun-if-changed=src/cocoa_view.mm");
    // `cfg!(target_os = ...)` in a build script reports the HOST, not the crate's
    // target. Cross-compiling from macOS (e.g. `--target x86_64-pc-windows-msvc`)
    // would otherwise try to compile Objective-C++ for Windows.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .cpp(true)
            .flag_if_supported("-fobjc-arc")
            .file("src/cocoa_view.mm")
            .compile("float_au_cocoa_view");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=AudioToolbox");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
