//! Build script for the optional child-owned AppKit editor bridge.

fn main() {
    println!("cargo:rerun-if-changed=src/native_editor.mm");
    // Build scripts are compiled for the host, so `cfg!(target_os = ...)` reports
    // the host OS. Use the target cargo is actually building for.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .cpp(true)
            .flag_if_supported("-fobjc-arc")
            .file("src/native_editor.mm")
            .compile("float_native_editor");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
    }
}
