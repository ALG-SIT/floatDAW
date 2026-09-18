//! Builds the optional child-process VST3 C++ bridge when the SDK is present.

use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(float_vst3_sdk_bridge)");
    // These must be declared before the early returns below: a run that finds no
    // SDK emits no rerun-if-env-changed at all, so cargo kept the stub build even
    // after STEINBERG_VST3_SDK_DIR was set, and SDK-gated tests silently stayed
    // on the unavailable path.
    println!("cargo:rerun-if-env-changed=STEINBERG_VST3_SDK_DIR");
    println!("cargo:rerun-if-changed=src/bridge.cpp");

    let sdk = std::env::var_os("STEINBERG_VST3_SDK_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR")?);
            let path = manifest.join("../../external/vst3sdk");
            path.is_dir().then_some(path)
        });
    let Some(sdk) = sdk else {
        return;
    };
    if !sdk.join("pluginterfaces").is_dir() || !sdk.join("public.sdk").is_dir() {
        return;
    }

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .include(&sdk)
        .file("src/bridge.cpp")
        .file(sdk.join("pluginterfaces/base/coreiids.cpp"))
        .file(sdk.join("pluginterfaces/base/funknown.cpp"))
        .file(sdk.join("public.sdk/source/vst/vstinitiids.cpp"));
    if cfg!(target_os = "macos") {
        build.define("FLOAT_VST3_MACOS", None);
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    } else {
        build.define("FLOAT_VST3_POSIX", None);
        println!("cargo:rustc-link-lib=dl");
    }
    build.compile("float_vst3_bridge");
    println!("cargo:rustc-cfg=float_vst3_sdk_bridge");
}
