//! Child-owned native editor window host.

#[cfg(any(target_os = "macos", windows))]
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

#[cfg(windows)]
mod platform {
    use std::ffi::{c_int, c_void};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
        SetProcessDpiAwarenessContext,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW,
        DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_STYLE, GWLP_USERDATA, GetClientRect,
        GetWindowLongPtrW, GetWindowThreadProcessId, IDC_ARROW, IsWindow, IsWindowVisible,
        LoadCursorW, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SIZE_MINIMIZED, SW_HIDE,
        SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WM_CLOSE,
        WM_DPICHANGED, WM_NCCREATE, WM_NCDESTROY, WM_SIZE, WM_SIZING, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT,
        WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WNDCLASSW,
        WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_THICKFRAME,
    };

    pub type ResizeCallback = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
    pub type ConstrainCallback = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int;
    pub type ScaleCallback = unsafe extern "C" fn(*mut c_void, f32) -> c_int;

    struct WindowState {
        resize_context: *mut c_void,
        resize_callback: Option<ResizeCallback>,
        constrain_callback: Option<ConstrainCallback>,
        scale_callback: Option<ScaleCallback>,
        close_requested: bool,
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn class_name() -> &'static [u16] {
        static NAME: OnceLock<Vec<u16>> = OnceLock::new();
        NAME.get_or_init(|| wide("FloatNativeEditorWindow"))
    }

    fn window_style(resizable: bool) -> u32 {
        if resizable {
            WS_OVERLAPPEDWINDOW
        } else {
            WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX)
        }
    }

    unsafe fn state(hwnd: HWND) -> Option<&'static mut WindowState> {
        let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
        unsafe { raw.as_mut() }
    }

    fn client_outer_size(hwnd: HWND, width: i32, height: i32) -> Option<(i32, i32)> {
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width.max(0),
            bottom: height.max(0),
        };
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let adjusted =
            unsafe { AdjustWindowRectExForDpi(&mut rect, style, 0, WS_EX_APPWINDOW, dpi) };
        (adjusted != 0).then_some((rect.right - rect.left, rect.bottom - rect.top))
    }

    fn resize_client(hwnd: HWND, width: i32, height: i32) -> bool {
        let Some((outer_width, outer_height)) =
            client_outer_size(hwnd, width.max(1), height.max(1))
        else {
            return false;
        };
        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                outer_width,
                outer_height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            ) != 0
        }
    }

    unsafe fn constrain_sizing(hwnd: HWND, edge: WPARAM, proposed: *mut RECT) {
        let Some(state) = (unsafe { state(hwnd) }) else {
            return;
        };
        let Some(callback) = state.constrain_callback else {
            return;
        };
        let Some(rect) = (unsafe { proposed.as_mut() }) else {
            return;
        };
        let Some((border_width, border_height)) = client_outer_size(hwnd, 0, 0) else {
            return;
        };
        let mut width = (rect.right - rect.left - border_width).max(1);
        let mut height = (rect.bottom - rect.top - border_height).max(1);
        if unsafe { callback(state.resize_context, &mut width, &mut height) } == 0 {
            return;
        }
        let Some((outer_width, outer_height)) = client_outer_size(hwnd, width, height) else {
            return;
        };
        match edge as u32 {
            WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT => rect.left = rect.right - outer_width,
            _ => rect.right = rect.left + outer_width,
        }
        match edge as u32 {
            WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT => rect.top = rect.bottom - outer_height,
            WMSZ_BOTTOM | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT => {
                rect.bottom = rect.top + outer_height;
            }
            _ => rect.bottom = rect.top + outer_height,
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_NCCREATE {
            let create = lparam as *const CREATESTRUCTW;
            if !create.is_null() {
                let state = unsafe { (*create).lpCreateParams } as *mut WindowState;
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize) };
            }
        }
        match message {
            WM_CLOSE => {
                if let Some(state) = unsafe { state(hwnd) } {
                    state.close_requested = true;
                }
                return 0;
            }
            WM_SIZING => {
                unsafe { constrain_sizing(hwnd, wparam, lparam as *mut RECT) };
                return 1;
            }
            WM_SIZE if wparam as u32 != SIZE_MINIMIZED => {
                if let Some(state) = unsafe { state(hwnd) }
                    && let Some(callback) = state.resize_callback
                {
                    let width = (lparam as u32 & 0xffff) as i32;
                    let height = ((lparam as u32 >> 16) & 0xffff) as i32;
                    if width > 0 && height > 0 {
                        let _ = unsafe { callback(state.resize_context, width, height) };
                    }
                }
                return 0;
            }
            WM_DPICHANGED => {
                if let Some(state) = unsafe { state(hwnd) }
                    && let Some(callback) = state.scale_callback
                {
                    let dpi = (wparam as u32 & 0xffff).max(96);
                    let _ = unsafe { callback(state.resize_context, dpi as f32 / 96.0) };
                }
                let suggested = lparam as *const RECT;
                if let Some(rect) = unsafe { suggested.as_ref() } {
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            rect.left,
                            rect.top,
                            rect.right - rect.left,
                            rect.bottom - rect.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        )
                    };
                }
                return 0;
            }
            WM_NCDESTROY => {
                let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                if !raw.is_null() {
                    drop(unsafe { Box::from_raw(raw) });
                }
            }
            _ => {}
        }
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    fn register_window_class() -> bool {
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        *REGISTERED.get_or_init(|| {
            let instance = unsafe { GetModuleHandleW(null()) };
            if instance.is_null() {
                return false;
            }
            let class = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: null_mut(),
                hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_name().as_ptr(),
            };
            unsafe { RegisterClassW(&class) != 0 }
        })
    }

    pub fn prepare_platform() {
        static PREPARED: OnceLock<()> = OnceLock::new();
        PREPARED.get_or_init(|| {
            // This runs at float-plugin-host entry before any vendor DLL is loaded.
            let _ = unsafe {
                SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };
        });
    }

    pub unsafe fn create_content(width: c_int, height: c_int) -> *mut c_void {
        prepare_platform();
        if !register_window_class() {
            return null_mut();
        }
        let state = Box::new(WindowState {
            resize_context: null_mut(),
            resize_callback: None,
            constrain_callback: None,
            scale_callback: None,
            close_requested: false,
        });
        let state = Box::into_raw(state);
        let instance = unsafe { GetModuleHandleW(null()) };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                class_name().as_ptr(),
                wide("Float Plug-in").as_ptr(),
                window_style(true),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                width.max(1),
                height.max(1),
                null_mut(),
                null_mut(),
                instance,
                state.cast(),
            )
        };
        if hwnd.is_null() {
            drop(unsafe { Box::from_raw(state) });
            return null_mut();
        }
        let _ = resize_client(hwnd, width, height);
        hwnd.cast()
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn open(
        content: *mut c_void,
        width: c_int,
        height: c_int,
        title: &str,
        resize_context: *mut c_void,
        resize_callback: Option<ResizeCallback>,
        constrain_callback: Option<ConstrainCallback>,
        scale_callback: Option<ScaleCallback>,
        resizable: bool,
        show: bool,
    ) -> *mut c_void {
        let hwnd = content as HWND;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return null_mut();
        }
        let Some(window_state) = (unsafe { state(hwnd) }) else {
            return null_mut();
        };
        window_state.close_requested = false;
        let style = window_style(resizable);
        unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize) };
        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            )
        };
        let title = wide(title);
        if unsafe { SetWindowTextW(hwnd, title.as_ptr()) } == 0
            || !resize_client(hwnd, width, height)
        {
            unsafe { close(hwnd) };
            return null_mut();
        }
        let Some(state) = (unsafe { state(hwnd) }) else {
            unsafe { close(hwnd) };
            return null_mut();
        };
        // Install plug-in callbacks only after the HWND has its final initial
        // client size. The view is attached immediately after this returns.
        state.resize_context = resize_context;
        state.resize_callback = resize_callback;
        state.constrain_callback = constrain_callback;
        state.scale_callback = scale_callback;
        if show && unsafe { show_window(hwnd) } == 0 {
            unsafe { close(hwnd) };
            return null_mut();
        }
        hwnd.cast()
    }

    pub unsafe fn show_window(hwnd: HWND) -> c_int {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return 0;
        }
        if let Some(state) = unsafe { state(hwnd) } {
            state.close_requested = false;
        }
        unsafe { ShowWindow(hwnd, SW_SHOW) };
        unsafe { BringWindowToTop(hwnd) };
        unsafe { SetForegroundWindow(hwnd) };
        1
    }

    pub unsafe fn hide_window(hwnd: HWND) -> c_int {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return 0;
        }
        if let Some(state) = unsafe { state(hwnd) } {
            state.close_requested = false;
        }
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        1
    }

    pub unsafe fn is_open(hwnd: HWND, width: *mut c_int, height: *mut c_int) -> c_int {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return 0;
        }
        let mut rect = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut rect) } == 0 {
            return 0;
        }
        if let Some(width) = unsafe { width.as_mut() } {
            *width = rect.right - rect.left;
        }
        if let Some(height) = unsafe { height.as_mut() } {
            *height = rect.bottom - rect.top;
        }
        let close_requested = unsafe { state(hwnd) }.is_some_and(|state| state.close_requested);
        i32::from(unsafe { IsWindowVisible(hwnd) } != 0 && !close_requested)
    }

    pub unsafe fn focus_window(hwnd: HWND) -> c_int {
        unsafe { show_window(hwnd) }
    }

    fn on_owner_thread(hwnd: HWND) -> bool {
        unsafe { GetWindowThreadProcessId(hwnd, null_mut()) == GetCurrentThreadId() }
    }

    pub unsafe fn resize_window(hwnd: HWND, width: c_int, height: c_int) -> c_int {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 || !on_owner_thread(hwnd) {
            return 0;
        }
        i32::from(resize_client(hwnd, width.max(1), height.max(1)))
    }

    pub unsafe fn resize_window_constrained(hwnd: HWND, width: c_int, height: c_int) -> c_int {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 || !on_owner_thread(hwnd) {
            return 0;
        }
        let (mut width, mut height) = (width.max(1), height.max(1));
        if let Some(state) = unsafe { state(hwnd) }
            && let Some(callback) = state.constrain_callback
            && unsafe { callback(state.resize_context, &mut width, &mut height) } == 0
        {
            return 0;
        }
        i32::from(resize_client(hwnd, width, height))
    }

    pub fn scale_factor(hwnd: HWND) -> f32 {
        unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
    }

    #[cfg(feature = "vst3-child")]
    fn is_user_input_message(message: u32, buttons: usize) -> bool {
        // WM_KEYDOWN/SYSKEYDOWN; mouse down/double-click; pointer down.
        matches!(
            message,
            0x100 | 0x104 | 0x201 | 0x203 | 0x204 | 0x206 | 0x207 | 0x209 | 0x20b | 0x20d | 0x246
        ) || message == 0x200 && buttons & (1 | 2 | 16 | 32 | 64) != 0
    }

    pub unsafe fn pump() {
        let mut message = MSG::default();
        for _ in 0..256 {
            if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } == 0 {
                break;
            }
            #[cfg(feature = "vst3-child")]
            let _input_scope = is_user_input_message(message.message, message.wParam)
                .then(float_vst3::Vst3EditorInputScope::enter);
            unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
    }

    pub unsafe fn close(hwnd: HWND) {
        if !hwnd.is_null() && unsafe { IsWindow(hwnd) } != 0 && on_owner_thread(hwnd) {
            unsafe { DestroyWindow(hwnd) };
        }
    }
}

/// Errors from the native editor bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeEditorError {
    /// The requested operation was rejected by the native window system.
    OperationFailed,
}

/// Child-owned native editor window.
pub struct NativeEditor {
    #[cfg(any(target_os = "macos", windows))]
    raw: *mut c_void,
}

impl NativeEditor {
    /// Initializes AppKit and hides the helper process from the Dock before vendor code loads.
    #[cfg(target_os = "macos")]
    pub fn prepare_appkit() {
        unsafe { platform::float_native_prepare_appkit() }
    }

    /// Enables per-monitor-v2 DPI handling before a vendor DLL is loaded.
    #[cfg(windows)]
    pub fn prepare_appkit() {
        platform::prepare_platform();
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
    #[cfg(not(any(target_os = "macos", windows)))]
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

    /// Creates a hidden child-owned Win32 top-level window for a plug-in view.
    #[cfg(windows)]
    pub fn create_content(width: i32, height: i32) -> Result<*mut c_void, NativeEditorError> {
        let content = unsafe { platform::create_content(width.max(1), height.max(1)) };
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

    /// Creates a Win32 window and installs resize, constraint, and DPI callbacks.
    #[cfg(windows)]
    #[allow(clippy::too_many_arguments)]
    pub fn open_hidden_with_callbacks(
        content: *mut c_void,
        width: i32,
        height: i32,
        title: &str,
        resizable: bool,
        resize_context: *mut c_void,
        resize_callback: Option<platform::ResizeCallback>,
        constrain_callback: Option<platform::ConstrainCallback>,
        scale_callback: Option<platform::ScaleCallback>,
    ) -> Result<Self, NativeEditorError> {
        let title = title.replace(['\0', '\n', '\r'], " ");
        let raw = unsafe {
            platform::open(
                content,
                width.max(1),
                height.max(1),
                &title,
                resize_context,
                resize_callback,
                constrain_callback,
                scale_callback,
                resizable,
                false,
            )
        };
        (!raw.is_null())
            .then_some(Self { raw })
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Presents a window previously created by `open_hidden_with_resize_callback`.
    #[cfg(any(target_os = "macos", windows))]
    pub fn show(&self) -> Result<(), NativeEditorError> {
        #[cfg(target_os = "macos")]
        let shown = unsafe { platform::float_native_editor_show(self.raw) } != 0;
        #[cfg(windows)]
        let shown = unsafe { platform::show_window(self.raw.cast()) } != 0;
        shown
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Hides the window while retaining its attached plug-in view for reuse.
    #[cfg(any(target_os = "macos", windows))]
    pub fn hide(&self) -> Result<(), NativeEditorError> {
        #[cfg(target_os = "macos")]
        let hidden = unsafe { platform::float_native_editor_hide(self.raw) } != 0;
        #[cfg(windows)]
        let hidden = unsafe { platform::hide_window(self.raw.cast()) } != 0;
        hidden
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Returns the opaque window handle for a child-thread-only host callback.
    #[cfg(any(target_os = "macos", windows))]
    pub fn raw_handle(&self) -> *mut c_void {
        self.raw
    }

    /// Resizes a child-owned window from a VST3 frame callback.
    ///
    /// Calls from non-AppKit threads are rejected before the handle is read.
    #[cfg(any(target_os = "macos", windows))]
    pub fn resize_raw(raw: *mut c_void, width: i32, height: i32) -> bool {
        #[cfg(target_os = "macos")]
        let resized =
            unsafe { platform::float_native_editor_resize(raw, width.max(1), height.max(1)) != 0 };
        #[cfg(windows)]
        let resized =
            unsafe { platform::resize_window(raw.cast(), width.max(1), height.max(1)) != 0 };
        resized
    }

    /// Returns a raw HWND's DPI scale for the VST3 attachment path.
    #[cfg(windows)]
    pub fn scale_factor_raw(raw: *mut c_void) -> f32 {
        platform::scale_factor(raw.cast())
    }

    /// Returns an editor window's current size when it is visible.
    #[cfg(any(target_os = "macos", windows))]
    pub fn status(&self) -> Option<(i32, i32)> {
        let mut width = 0;
        let mut height = 0;
        #[cfg(target_os = "macos")]
        let open =
            unsafe { platform::float_native_editor_is_open(self.raw, &mut width, &mut height) };
        #[cfg(windows)]
        let open = unsafe { platform::is_open(self.raw.cast(), &mut width, &mut height) };
        (open != 0).then_some((width, height))
    }

    /// Focuses the editor window.
    #[cfg(any(target_os = "macos", windows))]
    pub fn focus(&self) -> Result<(), NativeEditorError> {
        #[cfg(target_os = "macos")]
        let focused = unsafe { platform::float_native_editor_focus(self.raw) } != 0;
        #[cfg(windows)]
        let focused = unsafe { platform::focus_window(self.raw.cast()) } != 0;
        focused
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Resizes the editor window.
    #[cfg(any(target_os = "macos", windows))]
    pub fn resize(&self, width: i32, height: i32) -> Result<(), NativeEditorError> {
        #[cfg(target_os = "macos")]
        let resized = Self::resize_raw(self.raw, width, height);
        #[cfg(windows)]
        let resized = unsafe {
            platform::resize_window_constrained(self.raw.cast(), width.max(1), height.max(1)) != 0
        };
        resized
            .then_some(())
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Services AppKit events for one bounded iteration.
    #[cfg(any(target_os = "macos", windows))]
    pub fn pump_events() {
        #[cfg(target_os = "macos")]
        unsafe {
            platform::float_native_editor_pump()
        }
        #[cfg(windows)]
        unsafe {
            platform::pump()
        }
    }
    /// Reports no open editor on platforms without child-owned native windows.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn status(&self) -> Option<(i32, i32)> {
        let _ = self;
        None
    }

    /// Rejects presentation on platforms without child-owned native windows.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn show(&self) -> Result<(), NativeEditorError> {
        Err(NativeEditorError::OperationFailed)
    }

    /// Rejects hiding on platforms without child-owned native windows.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn hide(&self) -> Result<(), NativeEditorError> {
        Err(NativeEditorError::OperationFailed)
    }

    /// Rejects focus on platforms without child-owned native windows.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn focus(&self) -> Result<(), NativeEditorError> {
        let _ = self;
        Err(NativeEditorError::OperationFailed)
    }

    /// Rejects resize on platforms without child-owned native windows.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn resize(&self, width: i32, height: i32) -> Result<(), NativeEditorError> {
        let _ = (self, width, height);
        Err(NativeEditorError::OperationFailed)
    }

    /// Has no native event loop to service on this platform.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn pump_events() {}

    /// Runs the child's main run loop once without touching `NSApplication`.
    ///
    /// Used while the main thread waits for a plug-in worker, so main-queue
    /// work that the plug-in dispatches from that worker can complete instead
    /// of deadlocking until the request times out. On Windows this dispatches
    /// the thread's Win32 messages: the component is created on this thread, so
    /// vendor message-only windows and `SetTimer` callbacks live here, and
    /// Native Instruments' Massive X never answered notes without a pump.
    #[cfg(any(target_os = "macos", windows))]
    pub fn pump_main_run_loop() {
        #[cfg(target_os = "macos")]
        unsafe {
            platform::float_native_main_run_loop_pump()
        }
        #[cfg(windows)]
        unsafe {
            platform::pump()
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

#[cfg(all(test, not(any(target_os = "macos", windows))))]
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

#[cfg(all(test, windows))]
mod windows_tests {
    use super::NativeEditor;
    use std::ffi::c_void;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW, WM_CLOSE};

    #[derive(Default)]
    struct ResizeProbe {
        calls: usize,
        width: i32,
        height: i32,
    }

    unsafe extern "C" fn record_resize(context: *mut c_void, width: i32, height: i32) -> i32 {
        let Some(probe) = (unsafe { context.cast::<ResizeProbe>().as_mut() }) else {
            return 0;
        };
        probe.calls += 1;
        probe.width = width;
        probe.height = height;
        1
    }

    unsafe extern "C" fn constrain_even(
        _context: *mut c_void,
        width: *mut i32,
        height: *mut i32,
    ) -> i32 {
        let (Some(width), Some(height)) = (unsafe { width.as_mut() }, unsafe { height.as_mut() })
        else {
            return 0;
        };
        *width -= *width % 2;
        *height -= *height % 2;
        1
    }

    #[test]
    fn native_window_mock_lifecycle() {
        NativeEditor::prepare_appkit();
        let content = NativeEditor::create_content(320, 200).expect("create native content");
        let mut probe = Box::<ResizeProbe>::default();
        let editor = NativeEditor::open_hidden_with_callbacks(
            content,
            320,
            200,
            "Float native editor mock",
            true,
            (&mut *probe as *mut ResizeProbe).cast(),
            Some(record_resize),
            Some(constrain_even),
            None,
        )
        .expect("open hidden native editor");
        let hwnd = editor.raw_handle();
        assert_ne!(unsafe { IsWindow(hwnd.cast()) }, 0);
        assert_eq!(editor.status(), None);

        editor.show().expect("show native editor");
        NativeEditor::pump_events();
        assert_eq!(editor.status(), Some((320, 200)));
        editor.resize(481, 301).expect("resize native editor");
        NativeEditor::pump_events();
        assert_eq!(editor.status(), Some((480, 300)));
        assert!(probe.calls > 0);
        assert_eq!((probe.width, probe.height), (480, 300));
        editor.hide().expect("hide native editor");
        assert_eq!(editor.status(), None);

        editor.show().expect("re-show native editor");
        assert_ne!(unsafe { PostMessageW(hwnd.cast(), WM_CLOSE, 0, 0) }, 0);
        NativeEditor::pump_events();
        assert_eq!(editor.status(), None);
        assert_ne!(unsafe { IsWindow(hwnd.cast()) }, 0);
        drop(editor);
        assert_eq!(unsafe { IsWindow(hwnd.cast()) }, 0);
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

#[cfg(any(target_os = "macos", windows))]
impl Drop for NativeEditor {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        unsafe {
            platform::float_native_editor_close(self.raw)
        }
        #[cfg(windows)]
        unsafe {
            platform::close(self.raw.cast())
        }
    }
}
