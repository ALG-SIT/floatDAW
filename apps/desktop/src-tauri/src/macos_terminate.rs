//! AppKit Dock/OS termination guard; Tao only implements applicationWillTerminate:.
#![allow(unsafe_code)]

use crate::{CloseInProgress, DesktopRuntime, begin_close};
use objc2::{
    ffi,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};
use objc2_app_kit::NSApplication;
use objc2_foundation::MainThreadMarker;
use std::sync::{Arc, OnceLock, atomic::Ordering};
use tauri::Manager;

static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

// AppKit calls this on the main thread. NSUInteger is usize on supported macOS.
// No Rust panic may unwind through AppKit; failure conservatively cancels quit.
unsafe extern "C-unwind" fn should_terminate(
    _: *mut AnyObject,
    _: Sel,
    _: *mut AnyObject,
) -> usize {
    std::panic::catch_unwind(|| {
        let Some(app) = APP.get() else { return 0 };
        if MainThreadMarker::new().is_none() {
            return 0;
        }
        if app.try_state::<Arc<DesktopRuntime>>().is_none() {
            return 1;
        }
        if app
            .state::<Arc<CloseInProgress>>()
            .approved
            .load(Ordering::Acquire)
        {
            return 1;
        }
        begin_close(app.clone());
        0 // NSTerminateCancel: the approved flow exits explicitly later.
    })
    .unwrap_or(0)
}

fn add_guard(class: &AnyClass) -> Result<(), &'static str> {
    let selector = sel!(applicationShouldTerminate:);
    // Includes inherited methods: never shadow or replace another implementation.
    if class.instance_method(selector).is_some() {
        return Err("applicationShouldTerminate already exists");
    }
    // SAFETY: selector ABI is NSUInteger(id, SEL, id) on 64-bit macOS; class
    // is a live Objective-C class, and class_addMethod refuses replacement.
    let imp: Imp = unsafe {
        std::mem::transmute(
            should_terminate
                as unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize,
        )
    };
    let added = unsafe {
        ffi::class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            selector,
            imp,
            c"Q@:@".as_ptr(),
        )
    };
    if added.as_bool() {
        Ok(())
    } else {
        Err("failed to register applicationShouldTerminate")
    }
}

pub(crate) fn install(app: &tauri::AppHandle) -> Result<(), &'static str> {
    let mtm = MainThreadMarker::new().ok_or("termination guard must install on main thread")?;
    let ns_app = NSApplication::sharedApplication(mtm);
    let delegate = ns_app.delegate().ok_or("missing application delegate")?;
    // SAFETY: the retained protocol object is a live Objective-C object.
    let object = unsafe { &*(objc2::rc::Retained::as_ptr(&delegate) as *const AnyObject) };
    APP.set(app.clone())
        .map_err(|_| "termination guard already installed")?;
    add_guard(object.class())?;
    // AppKit caches optional delegate methods; reassign the same retained delegate
    // so the new selector is discovered without changing Tao's delegate identity.
    ns_app.setDelegate(None);
    ns_app.setDelegate(Some(&delegate));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::ClassBuilder;
    #[test]
    fn registers_selector_and_refuses_replacement() {
        let class = ClassBuilder::new(c"FloatTerminateGuardTest", objc2::class!(NSObject))
            .unwrap()
            .register();
        assert!(
            class
                .instance_method(sel!(applicationShouldTerminate:))
                .is_none()
        );
        assert!(add_guard(class).is_ok());
        assert!(
            class
                .instance_method(sel!(applicationShouldTerminate:))
                .is_some()
        );
        assert!(add_guard(class).is_err());
    }
}
