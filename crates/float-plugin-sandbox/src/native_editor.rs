//! Child-owned native editor window host.

#[cfg(target_os = "macos")]
use std::ffi::c_void;

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{c_char, c_int, c_void};

    unsafe extern "C" {
        pub fn float_native_editor_create_content(width: c_int, height: c_int) -> *mut c_void;
        pub fn float_native_editor_open(
            content: *mut c_void,
            width: c_int,
            height: c_int,
            title: *const c_char,
            resize_context: *mut c_void,
            resize_callback: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int>,
        ) -> *mut c_void;
        pub fn float_native_editor_release_content(content: *mut c_void);
        pub fn float_native_editor_is_open(
            window: *mut c_void,
            width: *mut c_int,
            height: *mut c_int,
        ) -> c_int;
        pub fn float_native_editor_focus(window: *mut c_void) -> c_int;
        pub fn float_native_editor_resize(
            window: *mut c_void,
            width: c_int,
            height: c_int,
        ) -> c_int;
        pub fn float_native_editor_pump();
        pub fn float_native_main_run_loop_pump();
        pub fn float_native_fast_exit(code: c_int) -> !;
        pub fn float_native_editor_close(window: *mut c_void);
        pub fn float_native_prepare_appkit();
        pub fn float_native_appkit_activation_policy() -> c_int;
    }
}

/// Errors from the native editor bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeEditorError {
    /// The requested operation was rejected by AppKit.
    OperationFailed,
}

/// Child-owned native editor window.
pub struct NativeEditor {
    #[cfg(target_os = "macos")]
    raw: *mut c_void,
}

impl NativeEditor {
    /// Initializes AppKit and hides the helper process from the Dock before vendor code loads.
    #[cfg(target_os = "macos")]
    pub fn prepare_appkit() {
        unsafe { platform::float_native_prepare_appkit() }
    }

    /// Reasserts the Dock-free policy after vendor code may have changed it.
    #[cfg(target_os = "macos")]
    pub fn maintain_accessory_policy() {
        unsafe { platform::float_native_prepare_appkit() }
    }

    /// Returns this process's NSApplication activation policy for diagnostics and tests.
    #[cfg(target_os = "macos")]
    pub fn activation_policy() -> Option<i32> {
        Some(unsafe { platform::float_native_appkit_activation_policy() })
    }

    /// No AppKit activation policy exists on non-macOS child processes.
    #[cfg(not(target_os = "macos"))]
    pub fn prepare_appkit() {}

    /// No AppKit activation policy exists on non-macOS child processes.
    #[cfg(not(target_os = "macos"))]
    pub fn maintain_accessory_policy() {}

    /// Returns `None` when the process has no AppKit activation policy.
    #[cfg(not(target_os = "macos"))]
    pub fn activation_policy() -> Option<i32> {
        None
    }

    /// Creates an AppKit content view that remains owned by the child.
    #[cfg(target_os = "macos")]
    pub fn create_content(width: i32, height: i32) -> Result<*mut c_void, NativeEditorError> {
        let content =
            unsafe { platform::float_native_editor_create_content(width.max(1), height.max(1)) };
        (!content.is_null())
            .then_some(content)
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Releases a content view when opening its window failed.
    #[cfg(target_os = "macos")]
    pub fn release_content(content: *mut c_void) {
        unsafe { platform::float_native_editor_release_content(content) }
    }

    /// Opens an AppKit window around a plug-in-provided content view.
    #[cfg(target_os = "macos")]
    pub fn open(
        content: *mut c_void,
        width: i32,
        height: i32,
        title: &str,
    ) -> Result<Self, NativeEditorError> {
        Self::open_with_resize_callback(content, width, height, title, std::ptr::null_mut(), None)
    }

    /// Opens a window and forwards user-driven size changes to the plug-in view.
    #[cfg(target_os = "macos")]
    pub fn open_with_resize_callback(
        content: *mut c_void,
        width: i32,
        height: i32,
        title: &str,
        resize_context: *mut c_void,
        resize_callback: Option<unsafe extern "C" fn(*mut c_void, i32, i32) -> i32>,
    ) -> Result<Self, NativeEditorError> {
        let title = title.replace(['\0', '\n', '\r'], " ");
        let title =
            std::ffi::CString::new(title).map_err(|_| NativeEditorError::OperationFailed)?;
        let raw = unsafe {
            platform::float_native_editor_open(
                content,
                width.max(1),
                height.max(1),
                title.as_ptr(),
                resize_context,
                resize_callback,
            )
        };
        (!raw.is_null())
            .then_some(Self { raw })
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Returns an editor window's current size when it is visible.
    #[cfg(target_os = "macos")]
    pub fn status(&self) -> Option<(i32, i32)> {
        let mut width = 0;
        let mut height = 0;
        let open =
            unsafe { platform::float_native_editor_is_open(self.raw, &mut width, &mut height) };
        (open != 0).then_some((width, height))
    }

    /// Focuses the editor window.
    #[cfg(target_os = "macos")]
    pub fn focus(&self) -> Result<(), NativeEditorError> {
        (unsafe { platform::float_native_editor_focus(self.raw) } != 0)
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Resizes the editor window.
    #[cfg(target_os = "macos")]
    pub fn resize(&self, width: i32, height: i32) -> Result<(), NativeEditorError> {
        (unsafe { platform::float_native_editor_resize(self.raw, width, height) } != 0)
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Services AppKit events for one bounded iteration.
    #[cfg(target_os = "macos")]
    pub fn pump_events() {
        unsafe { platform::float_native_editor_pump() }
    }
    /// Reports no open editor on platforms without child-owned native windows.
    #[cfg(not(target_os = "macos"))]
    pub fn status(&self) -> Option<(i32, i32)> {
        let _ = self;
        None
    }

    /// Rejects focus on platforms without child-owned native windows.
    #[cfg(not(target_os = "macos"))]
    pub fn focus(&self) -> Result<(), NativeEditorError> {
        let _ = self;
        Err(NativeEditorError::OperationFailed)
    }

    /// Rejects resize on platforms without child-owned native windows.
    #[cfg(not(target_os = "macos"))]
    pub fn resize(&self, width: i32, height: i32) -> Result<(), NativeEditorError> {
        let _ = (self, width, height);
        Err(NativeEditorError::OperationFailed)
    }

    /// Has no native event loop to service on this platform.
    #[cfg(not(target_os = "macos"))]
    pub fn pump_events() {}

    /// Runs the child's main run loop once without touching `NSApplication`.
    ///
    /// Used while the main thread waits for a plug-in worker, so main-queue
    /// work that the plug-in dispatches from that worker can complete instead
    /// of deadlocking until the request times out.
    #[cfg(target_os = "macos")]
    pub fn pump_main_run_loop() {
        unsafe { platform::float_native_main_run_loop_pump() }
    }

    /// Has no main run loop to service on this platform.
    #[cfg(not(target_os = "macos"))]
    pub fn pump_main_run_loop() {}

    /// Terminates the child without running atexit handlers or static destructors.
    #[cfg(target_os = "macos")]
    pub fn fast_exit(code: i32) -> ! {
        unsafe { platform::float_native_fast_exit(code) }
    }

    /// Terminates the child; platforms without the macOS vendor-destructor
    /// hazards use the ordinary exit path.
    #[cfg(not(target_os = "macos"))]
    pub fn fast_exit(code: i32) -> ! {
        std::process::exit(code)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::NativeEditor;

    #[test]
    fn prepare_appkit_selects_accessory_policy() {
        NativeEditor::prepare_appkit();
        assert_eq!(NativeEditor::activation_policy(), Some(1));
    }
}

#[cfg(target_os = "macos")]
impl Drop for NativeEditor {
    fn drop(&mut self) {
        unsafe { platform::float_native_editor_close(self.raw) }
    }
}
