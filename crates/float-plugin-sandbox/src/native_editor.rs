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
            show: c_int,
        ) -> *mut c_void;
        pub fn float_native_editor_show(window: *mut c_void) -> c_int;
        pub fn float_native_editor_hide(window: *mut c_void) -> c_int;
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
        Self::open_with_resize_callback_visibility(
            content,
            width,
            height,
            title,
            resize_context,
            resize_callback,
            true,
        )
    }

    /// Creates a window-backed parent view without presenting the window.
    /// Attach the plug-in view to its content before calling [`Self::show`].
    #[cfg(target_os = "macos")]
    pub fn open_hidden_with_resize_callback(
        content: *mut c_void,
        width: i32,
        height: i32,
        title: &str,
        resize_context: *mut c_void,
        resize_callback: Option<unsafe extern "C" fn(*mut c_void, i32, i32) -> i32>,
    ) -> Result<Self, NativeEditorError> {
        Self::open_with_resize_callback_visibility(
            content,
            width,
            height,
            title,
            resize_context,
            resize_callback,
            false,
        )
    }

    #[cfg(target_os = "macos")]
    fn open_with_resize_callback_visibility(
        content: *mut c_void,
        width: i32,
        height: i32,
        title: &str,
        resize_context: *mut c_void,
        resize_callback: Option<unsafe extern "C" fn(*mut c_void, i32, i32) -> i32>,
        show: bool,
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
                i32::from(show),
            )
        };
        (!raw.is_null())
            .then_some(Self { raw })
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Presents a window previously created by `open_hidden_with_resize_callback`.
    #[cfg(target_os = "macos")]
    pub fn show(&self) -> Result<(), NativeEditorError> {
        (unsafe { platform::float_native_editor_show(self.raw) } != 0)
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Hides the window while retaining its attached plug-in view for reuse.
    #[cfg(target_os = "macos")]
    pub fn hide(&self) -> Result<(), NativeEditorError> {
        (unsafe { platform::float_native_editor_hide(self.raw) } != 0)
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Returns the opaque window handle for a child-thread-only host callback.
    #[cfg(target_os = "macos")]
    pub fn raw_handle(&self) -> *mut c_void {
        self.raw
    }

    /// Resizes a child-owned window from a VST3 frame callback.
    ///
    /// Calls from non-AppKit threads are rejected before the handle is read.
    #[cfg(target_os = "macos")]
    pub fn resize_raw(raw: *mut c_void, width: i32, height: i32) -> bool {
        unsafe { platform::float_native_editor_resize(raw, width.max(1), height.max(1)) != 0 }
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

    /// Rejects presentation on platforms without child-owned native windows.
    #[cfg(not(target_os = "macos"))]
    pub fn show(&self) -> Result<(), NativeEditorError> {
        Err(NativeEditorError::OperationFailed)
    }

    /// Rejects hiding on platforms without child-owned native windows.
    #[cfg(not(target_os = "macos"))]
    pub fn hide(&self) -> Result<(), NativeEditorError> {
        Err(NativeEditorError::OperationFailed)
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

    /// Dispatches pending Win32 messages for windows owned by the child's main thread.
    ///
    /// The plug-in component is created on this thread, so vendor message-only
    /// windows and `SetTimer` callbacks live here. Native Instruments' Massive X
    /// and Kontakt finish initialising their engines through those messages;
    /// without a pump they process audio but never respond to notes.
    #[cfg(windows)]
    pub fn pump_main_run_loop() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
        };
        // Bounded so a plug-in that posts continuously cannot starve the
        // protocol loop; the remainder is serviced on the next iteration.
        for _ in 0..64 {
            // SAFETY: MSG is plain data that PeekMessageW fully initialises
            // when it returns nonzero; it is only read in that case. A null
            // HWND selects all windows and thread messages of this thread.
            unsafe {
                let mut message: MSG = std::mem::zeroed();
                if PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                    return;
                }
                if message.message == WM_QUIT {
                    return;
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    /// Has no main run loop to service on this platform.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn pump_main_run_loop() {}

    /// Blocks for at most `timeout` or until a Win32 message (posted, input or
    /// a cross-thread `SendMessage`) arrives for this thread, then pumps.
    ///
    /// The child main loop used to sleep in `recv_timeout(10 ms)` between
    /// commands. A plug-in worker that `SendMessage`s a main-thread window is
    /// blocked until the receiving thread retrieves messages, so each such call
    /// cost up to 10 ms and Massive X took ~25 s to start sounding.
    #[cfg(windows)]
    pub fn wait_for_main_thread_messages(timeout: std::time::Duration) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT,
        };
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: zero handles with a null array is valid; the call only
        // waits on this thread's message queue for at most `millis`.
        unsafe {
            MsgWaitForMultipleObjectsEx(
                0,
                std::ptr::null(),
                millis,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
        }
        Self::pump_main_run_loop();
    }

    /// Terminates the child without running atexit handlers or static destructors.
    #[cfg(target_os = "macos")]
    pub fn fast_exit(code: i32) -> ! {
        unsafe { platform::float_native_fast_exit(code) }
    }

    /// Terminates the child without `DLL_PROCESS_DETACH` or CRT teardown.
    ///
    /// `ExitProcess` (and therefore `std::process::exit`) still runs every
    /// loaded DLL's detach handler; Native Instruments' Massive X asserts in
    /// its bundled ZeroMQ there once Winsock is gone. `TerminateProcess` on
    /// the current process is the Windows equivalent of macOS `_exit`.
    #[cfg(windows)]
    pub fn fast_exit(code: i32) -> ! {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: GetCurrentProcess returns a pseudo-handle that is always
        // valid for the calling process, and TerminateProcess on it does not
        // return when it succeeds. Exit codes are reinterpreted as u32 the
        // same way the C runtime does.
        unsafe {
            TerminateProcess(GetCurrentProcess(), code as u32);
        }
        std::process::exit(code)
    }

    /// Terminates the child; platforms without vendor-destructor hazards use
    /// the ordinary exit path.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn fast_exit(code: i32) -> ! {
        std::process::exit(code)
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod unsupported_platform_tests {
    use super::{NativeEditor, NativeEditorError};

    #[test]
    fn native_window_operations_reject_without_platform_support() {
        let editor = NativeEditor {};
        assert_eq!(editor.status(), None);
        assert_eq!(editor.show(), Err(NativeEditorError::OperationFailed));
        assert_eq!(editor.hide(), Err(NativeEditorError::OperationFailed));
        assert_eq!(editor.focus(), Err(NativeEditorError::OperationFailed));
        assert_eq!(
            editor.resize(640, 480),
            Err(NativeEditorError::OperationFailed)
        );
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
