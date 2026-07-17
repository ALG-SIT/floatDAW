//! Platform webview scheduling tuning (macOS).
//!
//! UIRUN-01 background: macOS suspends a WKWebView's WebContent process when the
//! window is inactive/occluded, which froze Float DAW's projection pipeline. The
//! *production* mitigation is `window.backgroundThrottling: "disabled"` in
//! `tauri.conf.json` (public API) PLUS the frontend re-sync coordinator, which
//! reconciles against the authoritative backend revision on resume even if the
//! OS suspended WebContent. This module holds two macOS-native helpers that are
//! **not** part of the default production path:
//!
//! - [`keep_webcontent_alive`]: a private WKPreferences KVC key, gated behind the
//!   default-off `experimental-webcontent-keepalive` feature (unproven; private
//!   API — see report §private-api).
//! - [`activate_app`]: foregrounds the whole app; only invoked when the test
//!   harness sets `FLOAT_TEST_ACTIVATE`, never in ordinary product launches.
//!
//! `unsafe` is confined to this module (objc2 message sends); the crate lint is
//! `deny(unsafe_code)` and this module opts in locally.
#![allow(unsafe_code)]

/// Disables visibility-based WebContent process suppression for the window.
///
/// # Safety / scope
/// - **Private WebKit KVC key** (`pageVisibilityBasedProcessSuppressionEnabled`).
///   Not a public API; behaviour may change across OS versions and could affect
///   App Store review / notarization. Compiled ONLY under the default-off
///   `experimental-webcontent-keepalive` feature.
/// - Calling thread: runs inside `with_webview` (main UI thread).
/// - Object lifetime: `wk`, its configuration and preferences are borrowed for
///   the duration of the closure only; nothing is retained.
/// - OS: macOS only. Failure mode: silent no-op (KVC on an unknown key is
///   swallowed; the value simply has no effect on OSes that dropped the key).
#[cfg(all(target_os = "macos", feature = "experimental-webcontent-keepalive"))]
pub fn keep_webcontent_alive(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|webview| unsafe {
        use objc2_foundation::{NSNumber, NSObjectNSKeyValueCoding, NSString};
        use objc2_web_kit::WKWebView;

        let wk: &WKWebView = &*webview.inner().cast::<WKWebView>();
        let preferences = wk.configuration().preferences();
        let disabled = NSNumber::numberWithBool(false);
        preferences.setValue_forKey(
            Some(&disabled),
            &NSString::from_str("pageVisibilityBasedProcessSuppressionEnabled"),
        );
    });
}

/// No-op when the experimental feature is off or off-platform.
#[cfg(not(all(target_os = "macos", feature = "experimental-webcontent-keepalive")))]
#[allow(dead_code)]
pub fn keep_webcontent_alive(_window: &tauri::WebviewWindow) {}

/// Brings the whole application process to the foreground on launch.
///
/// UIRUN-01 root cause: when Float DAW is launched without being made the
/// active application (e.g. spawned from a terminal, a test runner, or behind
/// another window), macOS keeps the WKWebView's WebContent process suspended
/// until the window first receives a user interaction. That freezes the
/// projection pipeline, so the engine keeps committing commands while the
/// screen shows stale state — exactly the reported symptom, including the
/// "black window until first click". Activating the app makes the window key
/// in the active app, which resumes WebContent immediately.
#[cfg(target_os = "macos")]
pub fn activate_app() {
    use objc2_app_kit::NSApplication;
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// No-op on platforms without NSApplication.
#[cfg(not(target_os = "macos"))]
pub fn activate_app() {}
