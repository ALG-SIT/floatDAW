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
    println!("cargo:rerun-if-changed=src/connection_proxy.h");
    println!("cargo:rerun-if-changed=src/connection_proxy_tests.cpp");

    // Build scripts run on the host, so `cfg!(target_os = ...)` would report the
    // host OS rather than the target cargo is building for.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    // The bridge has macOS (CFBundle), Windows MSVC (LoadLibraryExW) and POSIX
    // (dlopen) loader paths. Windows GNU toolchains are not supported by the
    // SDK's hosting sources, so they keep degrading to the stub.
    if target_os == "windows" && target_env != "msvc" {
        return;
    }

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
        .file("src/connection_proxy_tests.cpp")
        .file(sdk.join("pluginterfaces/base/coreiids.cpp"))
        .file(sdk.join("pluginterfaces/base/funknown.cpp"))
        .file(sdk.join("public.sdk/source/vst/vstinitiids.cpp"))
        .file(sdk.join("public.sdk/source/vst/hosting/hostclasses.cpp"))
        .file(sdk.join("public.sdk/source/vst/hosting/pluginterfacesupport.cpp"))
        .file(sdk.join("public.sdk/source/vst/utility/stringconvert.cpp"))
        .file(sdk.join("public.sdk/source/common/commoniids.cpp"))
        .file(sdk.join("public.sdk/source/common/commonstringconvert.cpp"));
    if target_os == "macos" {
        build.define("FLOAT_VST3_MACOS", None);
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    } else if target_os == "windows" {
        build
            .define("FLOAT_VST3_WINDOWS", None)
            .define("UNICODE", None)
            .define("_UNICODE", None)
            // The SDK's stringconvert.cpp still uses <codecvt>.
            .define("_SILENCE_CXX17_CODECVT_HEADER_DEPRECATION_WARNING", None)
            .define("_CRT_SECURE_NO_WARNINGS", None)
            .flag_if_supported("/utf-8");
        // FUID::generate (funknown.cpp) calls CoCreateGuid.
        println!("cargo:rustc-link-lib=ole32");
        println!("cargo:rustc-link-lib=user32");
    } else {
        build.define("FLOAT_VST3_POSIX", None);
        println!("cargo:rustc-link-lib=dl");
    }
    build.compile("float_vst3_bridge");
    println!("cargo:rustc-cfg=float_vst3_sdk_bridge");
}
