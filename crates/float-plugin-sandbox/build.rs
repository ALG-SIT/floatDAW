//! Build script for the optional child-owned AppKit editor bridge.

fn main() {
    println!("cargo:rerun-if-changed=src/native_editor.mm");
    if cfg!(target_os = "macos") {
        cc::Build::new()
            .cpp(true)
            .flag_if_supported("-fobjc-arc")
            .file("src/native_editor.mm")
            .compile("float_native_editor");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
