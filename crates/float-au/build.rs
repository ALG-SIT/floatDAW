//! Build script for the optional AUv2 Cocoa editor bridge.

fn main() {
    println!("cargo:rerun-if-changed=src/cocoa_view.mm");
    if cfg!(target_os = "macos") {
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
