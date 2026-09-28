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
        pub fn float_native_editor_close(window: *mut c_void);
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
        let title = title.replace(['\0', '\n', '\r'], " ");
        let title =
            std::ffi::CString::new(title).map_err(|_| NativeEditorError::OperationFailed)?;
        let raw = unsafe {
            platform::float_native_editor_open(content, width.max(1), height.max(1), title.as_ptr())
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
}

#[cfg(target_os = "macos")]
impl Drop for NativeEditor {
    fn drop(&mut self) {
        unsafe { platform::float_native_editor_close(self.raw) }
    }
}
