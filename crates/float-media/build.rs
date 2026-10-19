//! Exposes Cargo's target triple to runtime sidecar resolution.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!(
        "cargo:rustc-env=FLOAT_MEDIA_TARGET_TRIPLE={}",
        std::env::var("TARGET").unwrap()
    );
}
