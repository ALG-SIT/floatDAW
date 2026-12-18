//! Child-owned native editor window host.

#[cfg(any(
    all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
    all(windows, feature = "vst3-child")
))]
mod settings;
#[cfg(any(
    windows,
    all(target_os = "macos", any(feature = "vst3-child", feature = "au-child"))
))]
const SETTINGS_HEIGHT: i32 = 80;
#[cfg(windows)]
mod windows_computer;

#[cfg(any(target_os = "macos", windows))]
use std::ffi::c_void;

/// Coordinate and scaling contract selected independently for each Windows view.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorDpiMode {
    /// The plug-in acknowledged content scaling; VST3 dimensions are physical pixels.
    PerMonitor,
    /// Windows stretches a 96-DPI view; VST3 dimensions are logical pixels.
    BitmapScaled,
}

#[cfg(windows)]
impl EditorDpiMode {
    /// Selects native scaling only after an explicit VST3 acknowledgement.
    pub fn from_scale_acknowledgement(accepted: bool) -> Self {
        if accepted {
            Self::PerMonitor
        } else {
            Self::BitmapScaled
        }
    }

    /// Scale of plug-in content inside its own coordinate system.
    pub fn content_scale(self, dpi: u32) -> f32 {
        match self {
            Self::PerMonitor => dpi.max(96) as f32 / 96.0,
            Self::BitmapScaled => 1.0,
        }
    }

    /// Converts a VST3 dimension to the physical-pixel editor protocol.
    pub fn view_to_physical(self, dimension: i32, dpi: u32) -> i32 {
        match self {
            Self::PerMonitor => dimension.max(1),
            Self::BitmapScaled => scale_dimension(dimension, dpi.max(96), 96),
        }
    }

    /// Converts a physical-pixel resize request to the view's coordinate system.
    pub fn physical_to_view(self, dimension: i32, dpi: u32) -> i32 {
        match self {
            Self::PerMonitor => dimension.max(1),
            Self::BitmapScaled => scale_dimension(dimension, 96, dpi.max(96)),
        }
    }
}

#[cfg(windows)]
fn scale_dimension(dimension: i32, numerator: u32, denominator: u32) -> i32 {
    ((i64::from(dimension.max(1)) * i64::from(numerator) + i64::from(denominator) / 2)
        / i64::from(denominator))
    .clamp(1, i64::from(i32::MAX)) as i32
}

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
        #[cfg(feature = "au-child")]
        pub fn float_native_editor_retain_au_view(view: *mut c_void) -> *mut c_void;
        #[cfg(any(feature = "vst3-child", feature = "au-child"))]
        pub fn float_native_editor_take_vendor_click(window: *mut c_void) -> c_int;
        #[cfg(any(feature = "vst3-child", feature = "au-child"))]
        pub fn float_native_editor_mount_bar(window: *mut c_void, height: c_int) -> *mut c_void;
        pub fn float_native_editor_show(window: *mut c_void) -> c_int;
        pub fn float_native_editor_hide(window: *mut c_void) -> c_int;
        pub fn float_native_editor_is_open(
            window: *mut c_void,
            width: *mut c_int,
            height: *mut c_int,
        ) -> c_int;
        pub fn float_native_editor_focus(window: *mut c_void) -> c_int;
        #[cfg(test)]
        pub fn float_native_place_frame(
            width: f64,
            height: f64,
            screens: *const f64,
            screen_count: c_int,
            host: *const f64,
            saved: *const f64,
            out_x: *mut f64,
            out_y: *mut f64,
        ) -> c_int;
        pub fn float_native_editor_computer_supported() -> c_int;
        pub fn float_native_editor_snapshot(
            window: *mut c_void,
            path: *const c_char,
            width: *mut c_int,
            height: *mut c_int,
        ) -> c_int;
        pub fn float_native_editor_input(
            window: *mut c_void,
            action: c_int,
            x: f64,
            y: f64,
            to_x: f64,
            to_y: f64,
            text: *const c_char,
        ) -> c_int;
        pub fn float_native_editor_resize(
            window: *mut c_void,
            width: c_int,
            height: c_int,
        ) -> c_int;
        pub fn float_native_editor_pump();
        pub fn float_native_take_transport_toggles(max: u64) -> u64;
        #[cfg(feature = "native-test-support")]
        pub fn float_native_test_inject_space(
            window: *mut c_void,
            key_up: c_int,
            repeat: c_int,
            flags: u64,
        ) -> c_int;
        pub fn float_native_main_run_loop_pump();
        pub fn float_native_fast_exit(code: c_int) -> !;
        pub fn float_native_editor_close(window: *mut c_void);
        pub fn float_native_prepare_appkit();
        /// Registers the editor stacking policy and the NSWorkspace activation observer.
        pub fn float_native_editor_configure_stacking(
            host_pid: c_int,
            policy: Option<extern "C" fn(c_int, c_int, c_int, c_int) -> c_int>,
        );
        pub fn float_native_appkit_activation_policy() -> c_int;
    }
}

#[cfg(windows)]
mod platform {
    use super::EditorDpiMode;
    use std::ffi::{c_int, c_void};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows_sys::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
        DPI_HOSTING_BEHAVIOR, DPI_HOSTING_BEHAVIOR_INVALID, DPI_HOSTING_BEHAVIOR_MIXED,
        GetDpiForWindow, GetWindowDpiAwarenessContext, LogicalToPhysicalPointForPerMonitorDPI,
        SetProcessDpiAwarenessContext, SetThreadDpiAwarenessContext, SetThreadDpiHostingBehavior,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW,
        DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE,
        GWL_STYLE, GWLP_USERDATA, GetClientRect, GetForegroundWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IsWindow,
        IsWindowVisible, LoadCursorW, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SIZE_MINIMIZED,
        SW_HIDE, SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
        TranslateMessage, WINEVENT_OUTOFCONTEXT, WM_CLOSE, WM_DPICHANGED, WM_NCCREATE,
        WM_NCDESTROY, WM_SIZE, WM_SIZING, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT,
        WMSZ_LEFT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WNDCLASSW, WS_EX_APPWINDOW,
        WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_THICKFRAME,
    };

    pub type ResizeCallback = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
    pub type ConstrainCallback = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int;
    pub type ScaleCallback = unsafe extern "C" fn(*mut c_void, f32) -> c_int;

    /// Restores both thread settings on every exit, including errors and unwinding.
    /// The Rc marker prevents restoration from another thread.
    pub struct DpiScope {
        previous: DPI_AWARENESS_CONTEXT,
        hosting: DPI_HOSTING_BEHAVIOR,
        _thread: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl DpiScope {
        fn enter(context: DPI_AWARENESS_CONTEXT, mixed: bool) -> Self {
            // SAFETY: predefined or live HWND contexts are valid; these APIs affect
            // only the calling GUI thread. Drop restores the returned values.
            let previous = unsafe { SetThreadDpiAwarenessContext(context) };
            let hosting = if mixed {
                unsafe { SetThreadDpiHostingBehavior(DPI_HOSTING_BEHAVIOR_MIXED) }
            } else {
                DPI_HOSTING_BEHAVIOR_INVALID
            };
            Self {
                previous,
                hosting,
                _thread: std::marker::PhantomData,
            }
        }

        /// Enters the selected mode while creating a mixed-hosting window.
        pub fn for_mode(mode: EditorDpiMode) -> Self {
            let context = match mode {
                EditorDpiMode::PerMonitor => DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                EditorDpiMode::BitmapScaled => DPI_AWARENESS_CONTEXT_UNAWARE,
            };
            Self::enter(context, true)
        }

        /// Enters a retained window's coordinate system without changing hosting behavior.
        pub fn for_window(hwnd: HWND) -> Self {
            // SAFETY: callers retain the child-owned HWND through this scope.
            Self::enter(unsafe { GetWindowDpiAwarenessContext(hwnd) }, false)
        }
    }

    impl Drop for DpiScope {
        fn drop(&mut self) {
            // SAFETY: the guard cannot cross threads and restores only values
            // returned by the matching Win32 setters on this same thread.
            unsafe {
                if self.hosting != DPI_HOSTING_BEHAVIOR_INVALID {
                    SetThreadDpiHostingBehavior(self.hosting);
                }
                if !self.previous.is_null() {
                    SetThreadDpiAwarenessContext(self.previous);
                }
            }
        }
    }

    struct WindowState {
        vendor: HWND,
        mode: EditorDpiMode,
        resize_context: *mut c_void,
        resize_callback: Option<ResizeCallback>,
        constrain_callback: Option<ConstrainCallback>,
        scale_callback: Option<ScaleCallback>,
        close_requested: bool,
        frame_resize_serial: u64,
    }

    fn window_mode(hwnd: HWND) -> EditorDpiMode {
        // SAFETY: HWND belongs to this child and is retained for the operation.
        if unsafe {
            AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(hwnd),
                DPI_AWARENESS_CONTEXT_UNAWARE,
            )
        } != 0
        {
            EditorDpiMode::BitmapScaled
        } else {
            EditorDpiMode::PerMonitor
        }
    }

    fn physical_dpi(hwnd: HWND) -> u32 {
        if window_mode(hwnd) == EditorDpiMode::PerMonitor {
            return unsafe { GetDpiForWindow(hwnd) }.max(96);
        }
        let _dpi = DpiScope::for_window(hwnd);
        let mut rect = RECT::default();
        // SAFETY: live child HWND and a local logical-coordinate output.
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return 96;
        }
        // The transform rejects points outside the window. Use a segment inside
        // its bounds, not the screen origin (which fails for a moved window).
        let step = (rect.right - rect.left - 1).clamp(1, 96);
        let mut origin = POINT {
            x: rect.left,
            y: rect.top,
        };
        let mut unit = POINT {
            x: rect.left + step,
            y: rect.top,
        };
        // SAFETY: our HWND is live and the points are local in/out values. This
        // transform follows the HWND, independent of process/thread awareness.
        // GetDpiForMonitor instead returns 96 for an unaware process, even when
        // its current thread is PMv2, and cannot supply the bitmap stretch here.
        if unsafe { LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut origin) } == 0
            || unsafe { LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut unit) } == 0
        {
            return 96;
        }
        ((i64::from(unit.x - origin.x) * 96 + i64::from(step) / 2) / i64::from(step)).max(96) as u32
    }

    // ---- Editor stacking ---------------------------------------------------
    // The editor lives in this sandbox process, so it cannot be an owned window of
    // the DAW main window: cross-process ownership attaches the input queues and a
    // hung plug-in could freeze the host UI. Instead the editors are topmost while
    // the host (or this process, or a sibling sandbox of the host) is the foreground
    // application, and normal otherwise. See `editor_stacking`.

    /// HWNDs (as integers) of editor windows owned by this process's GUI thread.
    static EDITOR_WINDOWS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
    static STACKING_HOOK: AtomicIsize = AtomicIsize::new(0);
    static FLOATING: AtomicBool = AtomicBool::new(false);

    fn register_editor(hwnd: HWND) {
        if let Ok(mut windows) = EDITOR_WINDOWS.lock() {
            windows.push(hwnd as isize);
        }
    }

    fn unregister_editor(hwnd: HWND) {
        if let Ok(mut windows) = EDITOR_WINDOWS.lock() {
            windows.retain(|entry| *entry != hwnd as isize);
        }
    }

    /// Parent process id from a Toolhelp snapshot; `None` when unavailable.
    fn parent_process_id(pid: u32) -> Option<u32> {
        // SAFETY: the snapshot handle is closed on every path and `entry` is a
        // correctly sized, initialised PROCESSENTRY32W.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot.is_null() || snapshot as isize == -1 {
                return None;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut parent = None;
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more {
                if entry.th32ProcessID == pid {
                    parent = Some(entry.th32ParentProcessID);
                    break;
                }
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
            parent
        }
    }

    /// Whether editors should float given the current foreground window.
    fn foreground_wants_floating(foreground: HWND) -> bool {
        if foreground.is_null() {
            return FLOATING.load(Ordering::Relaxed);
        }
        let mut foreground_pid = 0u32;
        // SAFETY: `foreground_pid` is a valid out pointer; stale HWNDs yield 0.
        unsafe { GetWindowThreadProcessId(foreground, &mut foreground_pid) };
        let own = unsafe { GetCurrentProcessId() };
        let host = crate::editor_stacking::host_pid_from_env();
        // The parent lookup is only needed for unrelated, non-host processes.
        let parent = (host.is_some() && foreground_pid != 0 && foreground_pid != own)
            .then(|| parent_process_id(foreground_pid))
            .flatten();
        crate::editor_stacking::should_float(host, own, foreground_pid, parent)
    }

    /// Re-levels one window without activating, moving or resizing it.
    fn apply_stacking(hwnd: HWND, floating: bool, foreground: HWND) {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 || !on_owner_thread(hwnd) {
            return;
        }
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        let topmost = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST != 0;
        if floating {
            if !topmost {
                unsafe { SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags) };
            }
        } else if topmost {
            unsafe { SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags) };
            // HWND_NOTOPMOST would leave the window above the newly active
            // application. Tuck it directly behind that window, unless that window
            // is itself topmost (inserting after it would make this one topmost).
            let foreground_topmost = !foreground.is_null()
                && unsafe { GetWindowLongPtrW(foreground, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST
                    != 0;
            if !foreground.is_null() && !foreground_topmost {
                unsafe { SetWindowPos(hwnd, foreground, 0, 0, 0, 0, flags) };
            }
        }
    }

    fn refresh_stacking(foreground: HWND) {
        let floating = foreground_wants_floating(foreground);
        FLOATING.store(floating, Ordering::Relaxed);
        let windows = EDITOR_WINDOWS
            .lock()
            .map(|windows| windows.clone())
            .unwrap_or_default();
        for hwnd in windows {
            apply_stacking(hwnd as HWND, floating, foreground);
        }
    }

    unsafe extern "system" fn foreground_event(
        _hook: HWINEVENTHOOK,
        _event: u32,
        hwnd: HWND,
        _object: i32,
        _child: i32,
        _thread: u32,
        _time: u32,
    ) {
        // Delivered on the installing (GUI) thread from its message pump.
        refresh_stacking(hwnd);
    }

    /// Installs the foreground hook once, on the calling GUI thread, which must pump
    /// messages (the child's editor loop does). Failure only disables floating.
    fn install_stacking_hook() {
        if STACKING_HOOK.load(Ordering::Acquire) != 0
            || crate::editor_stacking::host_pid_from_env().is_none()
        {
            return;
        }
        // SAFETY: out-of-context hook with no module; the callback has the required
        // WINEVENTPROC signature and is never unhooked (process lifetime).
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                null_mut(),
                Some(foreground_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        STACKING_HOOK.store(hook as isize, Ordering::Release);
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

    // This function is called only with the retained *outer* editor HWND on
    // its owner thread. Copy the handle before making any re-entrant OS call.
    pub(super) fn vendor_handle(hwnd: HWND) -> HWND {
        // SAFETY: only our own WNDCLASS uses this WindowState in GWLP_USERDATA.
        unsafe { state(hwnd) }
            .map(|s| s.vendor)
            .filter(|v| !v.is_null())
            .unwrap_or(hwnd)
    }

    fn strip_height(hwnd: HWND) -> i32 {
        if vendor_handle(hwnd) == hwnd {
            return 0;
        }
        // SAFETY: same retained HWND; unaware editors get 96 DPI, not monitor pixels.
        super::scale_dimension(
            super::SETTINGS_HEIGHT,
            unsafe { GetDpiForWindow(hwnd) }.max(96),
            96,
        )
    }

    #[cfg(feature = "vst3-child")]
    pub(super) fn mount_bar(hwnd: HWND, width: i32, height: i32) -> Option<HWND> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
        };
        // SAFETY: this is the hidden window on its creating thread. The system
        // static control is owned/destroyed by that HWND. Callbacks must not run
        // until VST3 attached; never retain a borrow across SetWindowPos.
        unsafe {
            let vendor = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                width,
                height,
                hwnd,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if vendor.is_null() {
                return None;
            }
            let state_before = state(hwnd)?;
            state_before.vendor = vendor;
            let callback = state_before.resize_callback.take();
            let sized = resize_client(hwnd, width, height);
            state(hwnd)?.resize_callback = callback;
            sized.then_some(vendor)
        }
    }

    #[cfg(feature = "vst3-child")]
    pub(super) fn bar_dimensions(hwnd: HWND) -> Option<(i32, i32)> {
        let mut rect = RECT::default();
        // SAFETY: the editor retains its outer HWND and the RECT is writable.
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        (unsafe { GetClientRect(hwnd, &mut rect) } != 0).then(|| {
            (
                super::scale_dimension(rect.right, 96, dpi),
                super::scale_dimension(rect.bottom, 96, dpi),
            )
        })
    }

    fn client_outer_size(hwnd: HWND, width: i32, height: i32) -> Option<(i32, i32)> {
        let _dpi = DpiScope::for_window(hwnd);
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width.max(0),
            bottom: height.max(0).checked_add(strip_height(hwnd))?,
        };
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let adjusted =
            unsafe { AdjustWindowRectExForDpi(&mut rect, style, 0, WS_EX_APPWINDOW, dpi) };
        (adjusted != 0).then_some((rect.right - rect.left, rect.bottom - rect.top))
    }

    fn resize_client(hwnd: HWND, width: i32, height: i32) -> bool {
        let _dpi = DpiScope::for_window(hwnd);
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
        let context = state.resize_context;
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
        if unsafe { callback(context, &mut width, &mut height) } == 0 {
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
                let width = (lparam as u32 & 0xffff) as i32;
                let y = strip_height(hwnd);
                let height = ((lparam as u32 >> 16) & 0xffff) as i32 - y;
                if width > 0 && height > 0 {
                    if y != 0 {
                        // SAFETY: retained child in the very same window. Preserve WebView z-order.
                        unsafe {
                            SetWindowPos(
                                vendor_handle(hwnd),
                                null_mut(),
                                0,
                                y,
                                width,
                                height,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            )
                        };
                    }
                    if let Some(state) = unsafe { state(hwnd) }
                        && let Some(callback) = state.resize_callback
                    {
                        let _ = unsafe { callback(state.resize_context, width, height) };
                    }
                }
                return 0;
            }
            WM_DPICHANGED => {
                // Unaware HWNDs are stretched by Windows and do not normally
                // receive this message. Never feed physical suggested bounds or
                // monitor scaling back into their 96-DPI VST3 view.
                if unsafe { state(hwnd) }
                    .is_some_and(|state| state.mode == EditorDpiMode::BitmapScaled)
                {
                    return 0;
                }
                let scale_callback = unsafe { state(hwnd) }.and_then(|state| {
                    state
                        .scale_callback
                        .map(|callback| (callback, state.resize_context, state.frame_resize_serial))
                });
                let mut resized_by_view = false;
                if let Some((callback, context, serial)) = scale_callback {
                    let dpi = (wparam as u32 & 0xffff).max(96);
                    let _ =
                        unsafe { callback(context, EditorDpiMode::PerMonitor.content_scale(dpi)) };
                    resized_by_view = unsafe { state(hwnd) }
                        .is_some_and(|state| state.frame_resize_serial != serial);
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
                            SWP_NOZORDER
                                | SWP_NOACTIVATE
                                | if resized_by_view {
                                    windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                                } else {
                                    0
                                },
                        )
                    };
                }
                return 0;
            }
            WM_NCDESTROY => {
                unregister_editor(hwnd);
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
            // This runs at child entry before vendor DLLs/graphics workers load.
            // Keep their process-default context unaware: on the tested NVIDIA
            // OpenGL path, a PMv2 process with an unaware HWND renders only the
            // unscaled lower-left viewport. Our GUI thread and supported views
            // still use PMv2; legacy views use scoped unaware hosting.
            // SAFETY: predefined contexts affect only our child and GUI thread.
            let _ = unsafe {
                SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };
        });
    }

    pub unsafe fn create_content(width: c_int, height: c_int, mode: EditorDpiMode) -> *mut c_void {
        prepare_platform();
        let _dpi = DpiScope::for_mode(mode);
        if !register_window_class() {
            return null_mut();
        }
        let state = Box::new(WindowState {
            vendor: null_mut(),
            mode,
            resize_context: null_mut(),
            resize_callback: None,
            constrain_callback: None,
            scale_callback: None,
            close_requested: false,
            frame_resize_serial: 0,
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
        register_editor(hwnd);
        install_stacking_hook();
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
        let _dpi = DpiScope::for_window(hwnd);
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
        let _dpi = DpiScope::for_window(hwnd);
        if let Some(state) = unsafe { state(hwnd) } {
            state.close_requested = false;
        }
        // Level first, from the actual foreground window, so the editor is already
        // topmost when it appears above the DAW.
        refresh_stacking(unsafe { GetForegroundWindow() });
        unsafe { ShowWindow(hwnd, SW_SHOW) };
        unsafe { BringWindowToTop(hwnd) };
        unsafe { SetForegroundWindow(hwnd) };
        1
    }

    pub unsafe fn hide_window(hwnd: HWND) -> c_int {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return 0;
        }
        let _dpi = DpiScope::for_window(hwnd);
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
        let _dpi = DpiScope::for_window(hwnd);
        let mut rect = RECT::default();
        if unsafe { GetClientRect(vendor_handle(hwnd), &mut rect) } == 0 {
            return 0;
        }
        if let Some(width) = unsafe { width.as_mut() } {
            *width = window_mode(hwnd).view_to_physical(rect.right - rect.left, physical_dpi(hwnd));
        }
        if let Some(height) = unsafe { height.as_mut() } {
            *height =
                window_mode(hwnd).view_to_physical(rect.bottom - rect.top, physical_dpi(hwnd));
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
        let resized = resize_client(hwnd, width.max(1), height.max(1));
        if resized && let Some(state) = unsafe { state(hwnd) } {
            state.frame_resize_serial = state.frame_resize_serial.wrapping_add(1);
        }
        i32::from(resized)
    }

    pub unsafe fn resize_window_constrained(hwnd: HWND, width: c_int, height: c_int) -> c_int {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 || !on_owner_thread(hwnd) {
            return 0;
        }
        let _dpi = DpiScope::for_window(hwnd);
        let mode = window_mode(hwnd);
        let dpi = physical_dpi(hwnd);
        let (mut width, mut height) = (
            mode.physical_to_view(width, dpi),
            mode.physical_to_view(height, dpi),
        );
        if let Some(state) = unsafe { state(hwnd) }
            && let Some(callback) = state.constrain_callback
            && unsafe { callback(state.resize_context, &mut width, &mut height) } == 0
        {
            return 0;
        }
        i32::from(resize_client(hwnd, width, height))
    }

    pub fn scale_factor(hwnd: HWND) -> f32 {
        window_mode(hwnd).content_scale(unsafe { GetDpiForWindow(hwnd) })
    }

    #[cfg(feature = "vst3-child")]
    fn is_user_input_message(message: u32, buttons: usize) -> bool {
        // WM_KEYDOWN/SYSKEYDOWN; mouse down/double-click; pointer down.
        matches!(
            message,
            0x100 | 0x104 | 0x201 | 0x203 | 0x204 | 0x206 | 0x207 | 0x209 | 0x20b | 0x20d | 0x246
        ) || message == 0x200 && buttons & (1 | 2 | 16 | 32 | 64) != 0
    }

    // 非フォーカス型の純正ノブでもクリックを検出する。メッセージ自体は通常どおり渡す。
    #[cfg(feature = "vst3-child")]
    thread_local! { static MOUSE_TARGET: std::cell::Cell<HWND> = const { std::cell::Cell::new(null_mut()) }; }

    #[cfg(feature = "vst3-child")]
    pub(super) fn take_vendor_click(hwnd: HWND) -> bool {
        let target = MOUSE_TARGET.replace(null_mut());
        let vendor = vendor_handle(hwnd);
        // SAFETY: 所有スレッド上の窓ハンドルの親子判定のみ。破棄済みの入力先はIsChildが拒否する。
        !target.is_null()
            && (target == vendor
                || unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsChild(vendor, target) }
                    != 0)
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
            #[cfg(feature = "vst3-child")]
            if matches!(message.message, 0x201 | 0x204 | 0x207 | 0x20b | 0x246) {
                MOUSE_TARGET.set(message.hwnd);
            }
            unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
    }

    pub unsafe fn close(hwnd: HWND) {
        if !hwnd.is_null() && unsafe { IsWindow(hwnd) } != 0 && on_owner_thread(hwnd) {
            let _dpi = DpiScope::for_window(hwnd);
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
    #[cfg(any(
        all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
        all(windows, feature = "vst3-child")
    ))]
    bar: Option<settings::Strip>,
    #[cfg(any(target_os = "macos", windows))]
    raw: *mut c_void,
}

impl NativeEditor {
    /// Reports whether the OS has the scoped capture and input backend.
    pub fn computer_use_supported() -> bool {
        #[cfg(target_os = "macos")]
        {
            // SAFETY: this function only checks OS availability, owns no state,
            // and accepts no pointers. It can be called outside the child thread.
            unsafe { platform::float_native_editor_computer_supported() != 0 }
        }
        #[cfg(windows)]
        {
            windows_computer::supported()
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            false
        }
    }

    /// Captures this window's content to a generated PNG path on the child main thread.
    pub fn snapshot(&self, path: &std::path::Path) -> Result<(u32, u32), NativeEditorError> {
        #[cfg(any(
            all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
            all(windows, feature = "vst3-child")
        ))]
        if self.bar.as_ref().is_some_and(settings::Strip::expanded) {
            return Err(NativeEditorError::OperationFailed);
        }
        #[cfg(target_os = "macos")]
        {
            let path = std::ffi::CString::new(path.to_string_lossy().as_bytes())
                .map_err(|_| NativeEditorError::OperationFailed)?;
            let (mut width, mut height) = (0, 0);
            // SAFETY: self.raw is this live editor's retained NSWindow; path and
            // output pointers remain valid for this main-thread, synchronous call.
            let captured = unsafe {
                platform::float_native_editor_snapshot(
                    self.raw,
                    path.as_ptr(),
                    &mut width,
                    &mut height,
                )
            };
            if captured != 0 && width > 0 && height > 0 {
                return Ok((width as u32, height as u32));
            }
        }
        #[cfg(windows)]
        {
            windows_computer::snapshot(self.raw, path)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        let _ = path;
        #[cfg(not(windows))]
        Err(NativeEditorError::OperationFailed)
    }

    /// Dispatches only validated content-local inputs; unsupported platforms fail closed.
    pub fn input(&self, input: &crate::PluginEditorInput) -> Result<(), NativeEditorError> {
        #[cfg(any(
            all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
            all(windows, feature = "vst3-child")
        ))]
        if self.bar.as_ref().is_some_and(settings::Strip::expanded) {
            return Err(NativeEditorError::OperationFailed);
        }
        if !input.is_valid() {
            return Err(NativeEditorError::OperationFailed);
        }
        #[cfg(target_os = "macos")]
        {
            use crate::PluginEditorInput::*;
            let (action, x, y, to_x, to_y, text) = match input {
                Click { x, y } => (0, *x, *y, 0.0, 0.0, ""),
                Drag { x, y, to_x, to_y } => (1, *x, *y, *to_x, *to_y, ""),
                TypeText { text } => (2, 0.0, 0.0, 0.0, 0.0, text.as_str()),
                KeyPress { key } => (3, 0.0, 0.0, 0.0, 0.0, key.as_str()),
            };
            let text =
                std::ffi::CString::new(text).map_err(|_| NativeEditorError::OperationFailed)?;
            // SAFETY: raw is owned by this editor, the input has bounded finite
            // coordinates and text, and AppKit enforces main-thread ownership.
            if unsafe {
                platform::float_native_editor_input(
                    self.raw,
                    action,
                    x,
                    y,
                    to_x,
                    to_y,
                    text.as_ptr(),
                )
            } != 0
            {
                return Ok(());
            }
        }
        #[cfg(windows)]
        {
            windows_computer::input(platform::vendor_handle(self.raw), input)
        }
        #[cfg(not(windows))]
        Err(NativeEditorError::OperationFailed)
    }

    /// Initializes AppKit and hides the helper process from the Dock before vendor code loads.
    #[cfg(target_os = "macos")]
    pub fn prepare_appkit() {
        unsafe { platform::float_native_prepare_appkit() }
        // SAFETY: called on the child's main (AppKit) thread; the policy is a plain
        // `extern "C"` function without captured state and the call is idempotent.
        unsafe {
            platform::float_native_editor_configure_stacking(
                crate::editor_stacking::host_pid_from_env()
                    .and_then(|pid| i32::try_from(pid).ok())
                    .unwrap_or(0),
                Some(crate::editor_stacking::should_float_c),
            );
        }
    }

    /// Enables PMv2 on the child GUI thread with an unaware graphics-worker default.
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
        Self::create_content_with_dpi_mode(width, height, EditorDpiMode::PerMonitor)
    }

    /// Creates a hidden HWND with the view's scaling contract, restoring the thread context.
    #[cfg(windows)]
    pub fn create_content_with_dpi_mode(
        width: i32,
        height: i32,
        mode: EditorDpiMode,
    ) -> Result<*mut c_void, NativeEditorError> {
        // SAFETY: creation runs on the child GUI thread and retains no caller pointers.
        let content = unsafe { platform::create_content(width.max(1), height.max(1), mode) };
        (!content.is_null())
            .then_some(content)
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Destroys an unattached hidden content window when negotiation chooses another mode.
    #[cfg(windows)]
    pub fn destroy_content(raw: *mut c_void) {
        // SAFETY: close validates the HWND and rejects non-owner threads.
        unsafe { platform::close(raw.cast()) };
    }

    /// Uses a live child window's coordinate system until the returned GUI-thread guard drops.
    #[cfg(windows)]
    pub fn dpi_scope_raw(raw: *mut c_void) -> platform::DpiScope {
        platform::DpiScope::for_window(raw.cast())
    }

    /// AUが所有するビューを借り、窓用の参照だけを既存の生成経路に渡す。
    #[cfg(all(target_os = "macos", feature = "au-child"))]
    pub(crate) fn open_au(
        view: &float_au::AuView,
        width: i32,
        height: i32,
        title: &str,
        bar: Option<&crate::EditorBar>,
    ) -> Result<Self, NativeEditorError> {
        // SAFETY: 子のメインスレッドで生存中のAuViewを借用する。窓生成側が成功・失敗ともに追加の参照を一度だけ消費する。
        let content =
            unsafe { platform::float_native_editor_retain_au_view(view.as_native_view()) };
        let mut editor = Self::open_hidden_with_resize_callback(
            content,
            width,
            height,
            title,
            std::ptr::null_mut(),
            None,
        )?;
        editor.mount_bar(content, width, height, bar)?;
        editor.show()?;
        Ok(editor)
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
            .then_some(Self {
                raw,
                #[cfg(any(feature = "vst3-child", feature = "au-child"))]
                bar: None,
            })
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
            .then_some(Self {
                raw,
                #[cfg(feature = "vst3-child")]
                bar: None,
            })
            .ok_or(NativeEditorError::OperationFailed)
    }

    /// Presents a window previously created by `open_hidden_with_resize_callback`.
    #[cfg(any(target_os = "macos", windows))]
    pub fn show(&self) -> Result<(), NativeEditorError> {
        #[cfg(target_os = "macos")]
        let shown = unsafe { platform::float_native_editor_show(self.raw) } != 0;
        #[cfg(windows)]
        let shown = unsafe { platform::show_window(self.raw.cast()) } != 0;
        #[cfg(any(
            all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
            all(windows, feature = "vst3-child")
        ))]
        if shown {
            self.layout_bar();
        }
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

    /// Resizes a child-owned window from a VST3 frame callback in view coordinates.
    /// Bitmap-hosted Windows views supply 96-DPI logical pixels here.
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
    /// Windows reports physical pixels for either DPI mode; macOS reports points.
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

    /// Resizes the editor window (Windows physical pixels, macOS points).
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

    /// Space presses captured by the native editor windows (macOS), at most `max`; the rest stay queued.
    #[cfg(any(
        all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
        all(windows, feature = "vst3-child")
    ))]
    pub fn take_transport_toggles(max: u32) -> u32 {
        #[cfg(target_os = "macos")]
        {
            // SAFETY: the counter is a process-local atomic exchange with no pointer arguments.
            u32::try_from(unsafe { platform::float_native_take_transport_toggles(u64::from(max)) })
                .unwrap_or(max)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = max;
            0
        }
    }

    /// Test support: injects a Space key event into this editor window (see the `.mm` note).
    #[cfg(all(feature = "native-test-support", target_os = "macos"))]
    pub fn inject_space_for_test(&self, key_up: bool, repeat: bool, flags: u64) -> bool {
        // SAFETY: `self.raw` is a live editor window owned by this thread.
        unsafe {
            platform::float_native_test_inject_space(self.raw, key_up.into(), repeat.into(), flags)
                != 0
        }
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
    use super::{EditorDpiMode, NativeEditor};
    use std::ffi::c_void;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW, WM_CLOSE};

    #[derive(Default)]
    struct ResizeProbe {
        calls: usize,
        width: i32,
        height: i32,
        window: Option<*mut c_void>,
        scale: f32,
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

    unsafe extern "C" fn scale_and_resize(context: *mut c_void, scale: f32) -> i32 {
        // SAFETY: the test retains this probe and its HWND until after editor drop.
        let probe = unsafe { &mut *context.cast::<ResizeProbe>() };
        probe.scale = scale;
        let window = probe.window.expect("test installed its window");
        i32::from(NativeEditor::resize_raw(window, 700, 500))
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn integrated_strip_keeps_view_size_and_same_parent_on_windows() {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetParent;
        let raw = NativeEditor::create_content_with_dpi_mode(320, 200, EditorDpiMode::BitmapScaled)
            .unwrap();
        let mut probe = Box::<ResizeProbe>::default();
        let editor = NativeEditor::open_hidden_with_callbacks(
            raw,
            320,
            200,
            "Float strip layout",
            true,
            (&mut *probe as *mut ResizeProbe).cast(),
            Some(record_resize),
            None,
            None,
        )
        .unwrap();
        let _dpi = super::platform::DpiScope::for_window(raw);
        let vendor = super::platform::mount_bar(raw, 320, 200).unwrap();
        // SAFETY: the hidden editor retains both handles through these checks.
        assert_eq!(unsafe { GetParent(vendor) }, raw);
        assert_eq!(super::platform::vendor_handle(raw), vendor);
        assert_eq!(super::platform::bar_dimensions(raw), Some((320, 280)));
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN};
        // SAFETY: 所有スレッドで生存中の子窓にポインタを含まないクリックを送る。
        assert_ne!(unsafe { PostMessageW(vendor, WM_LBUTTONDOWN, 0, 0) }, 0);
        NativeEditor::pump_events();
        assert!(super::platform::take_vendor_click(raw));
        assert!(!super::platform::take_vendor_click(raw));
        assert_eq!(probe.calls, 0, "must not call onSize before attached");
        assert!(NativeEditor::resize_raw(raw, 440, 260));
        assert_eq!((probe.width, probe.height), (440, 260));
        assert_eq!(super::platform::bar_dimensions(raw), Some((440, 340)));
        drop(editor);
        // SAFETY: IsWindow accepts a destroyed handle.
        assert_eq!(unsafe { IsWindow(vendor) }, 0);
    }

    #[test]
    fn dpi_change_preserves_synchronous_view_resize_over_suggested_bounds() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_DPICHANGED};
        let content = NativeEditor::create_content(320, 200).unwrap();
        let mut probe = Box::new(ResizeProbe {
            window: Some(content),
            ..ResizeProbe::default()
        });
        let editor = NativeEditor::open_hidden_with_callbacks(
            content,
            320,
            200,
            "Float native DPI change mock",
            true,
            (&mut *probe as *mut ResizeProbe).cast(),
            Some(record_resize),
            None,
            Some(scale_and_resize),
        )
        .unwrap();
        editor.show().unwrap();
        let suggested = RECT {
            left: 40,
            top: 40,
            right: 140,
            bottom: 140,
        };
        // SAFETY: synchronous message to our live HWND with a retained local RECT.
        unsafe {
            SendMessageW(
                content.cast(),
                WM_DPICHANGED,
                144 | (144 << 16),
                (&suggested as *const RECT) as isize,
            )
        };
        assert_eq!(probe.scale, 1.5);
        assert_eq!((probe.width, probe.height), (700, 500));
        assert_eq!(editor.status(), Some((700, 500)));
        drop(editor);
    }

    #[test]
    fn dpi_mode_requires_explicit_content_scale_acknowledgement() {
        assert_eq!(
            EditorDpiMode::from_scale_acknowledgement(true),
            EditorDpiMode::PerMonitor
        );
        assert_eq!(
            EditorDpiMode::from_scale_acknowledgement(false),
            EditorDpiMode::BitmapScaled
        );
        for dpi in [96, 120, 144, 192, 288] {
            assert_eq!(
                EditorDpiMode::PerMonitor.content_scale(dpi),
                dpi as f32 / 96.0
            );
            assert_eq!(EditorDpiMode::BitmapScaled.content_scale(dpi), 1.0);
        }
    }

    #[test]
    fn dpi_size_conversions_round_once_without_double_scaling_or_overflow() {
        let native = EditorDpiMode::PerMonitor;
        let bitmap = EditorDpiMode::BitmapScaled;
        for dpi in [96, 120, 144, 192, 288] {
            for dimension in [1, 201, 320, 553, 1130, 16384] {
                assert_eq!(native.view_to_physical(dimension, dpi), dimension);
                assert_eq!(native.physical_to_view(dimension, dpi), dimension);
                let physical = bitmap.view_to_physical(dimension, dpi);
                assert_eq!(bitmap.physical_to_view(physical, dpi), dimension);
            }
        }
        assert_eq!(bitmap.view_to_physical(1130, 144), 1695);
        assert_eq!(bitmap.view_to_physical(553, 144), 830);
        assert_eq!(bitmap.view_to_physical(1130, 192), 2260);
        assert_eq!(bitmap.physical_to_view(830, 144), 553);
        assert_eq!(bitmap.view_to_physical(i32::MAX, u32::MAX), i32::MAX);
        assert_eq!(bitmap.physical_to_view(-1, 0), 1);
    }

    #[test]
    fn bitmap_window_preserves_view_units_and_restores_thread_context() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_UNAWARE,
            DPI_HOSTING_BEHAVIOR_MIXED, GetThreadDpiAwarenessContext, GetThreadDpiHostingBehavior,
            GetWindowDpiAwarenessContext, GetWindowDpiHostingBehavior,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_DPICHANGED};

        NativeEditor::prepare_appkit();
        let initial_context = unsafe { GetThreadDpiAwarenessContext() };
        let initial_hosting = unsafe { GetThreadDpiHostingBehavior() };
        let content =
            NativeEditor::create_content_with_dpi_mode(320, 200, EditorDpiMode::BitmapScaled)
                .unwrap();
        assert_ne!(
            unsafe {
                AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), initial_context)
            },
            0
        );
        assert_eq!(unsafe { GetThreadDpiHostingBehavior() }, initial_hosting);
        assert_ne!(
            unsafe {
                AreDpiAwarenessContextsEqual(
                    GetWindowDpiAwarenessContext(content.cast()),
                    DPI_AWARENESS_CONTEXT_UNAWARE,
                )
            },
            0
        );
        assert_eq!(
            unsafe { GetWindowDpiHostingBehavior(content.cast()) },
            DPI_HOSTING_BEHAVIOR_MIXED
        );
        let mut probe = Box::<ResizeProbe>::default();
        let editor = NativeEditor::open_hidden_with_callbacks(
            content,
            320,
            200,
            "Float bitmap DPI mock",
            true,
            (&mut *probe as *mut ResizeProbe).cast(),
            Some(record_resize),
            Some(constrain_even),
            None,
        )
        .unwrap();
        editor.show().unwrap();
        let physical = editor.status().unwrap();
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
            let _dpi = super::platform::DpiScope::for_mode(EditorDpiMode::PerMonitor);
            let mut actual = RECT::default();
            // SAFETY: live mock HWND and a local RECT output.
            assert_ne!(unsafe { GetClientRect(content.cast(), &mut actual) }, 0);
            assert_eq!(physical, (actual.right, actual.bottom));
        }
        editor.resize(physical.0, physical.1).unwrap();
        assert_eq!((probe.width, probe.height), (320, 200));
        assert_eq!(editor.status(), Some(physical));
        let dpi = (physical.0 as u32 * 96) / 320;
        let mode = EditorDpiMode::BitmapScaled;
        editor
            .resize(
                mode.view_to_physical(481, dpi),
                mode.view_to_physical(301, dpi),
            )
            .unwrap();
        assert_eq!((probe.width, probe.height), (480, 300));
        assert_eq!(
            editor.status(),
            Some((
                mode.view_to_physical(480, dpi),
                mode.view_to_physical(300, dpi)
            ))
        );
        // VST3 resizeView dimensions stay logical even when called from PMv2.
        assert!(NativeEditor::resize_raw(content, 640, 400));
        assert_eq!((probe.width, probe.height), (640, 400));
        let resized = editor.status();
        let suggested = RECT {
            left: 0,
            top: 0,
            right: 100,
            bottom: 100,
        };
        // SAFETY: synchronous message to our live HWND, with a valid RECT local.
        unsafe {
            SendMessageW(
                content.cast(),
                WM_DPICHANGED,
                144 | (144 << 16),
                (&suggested as *const RECT) as isize,
            )
        };
        assert_eq!(editor.status(), resized);
        editor.hide().unwrap();
        editor.show().unwrap();
        assert_eq!(editor.status(), resized);
        drop(editor);
        assert_ne!(
            unsafe {
                AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), initial_context)
            },
            0
        );
        assert_eq!(unsafe { GetThreadDpiHostingBehavior() }, initial_hosting);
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
    #[cfg(target_os = "macos")]
    #[test]
    fn placement_uses_screen_geometry_not_the_bottom_left_origin() {
        // Primary 1440x900 (visible y 0..875) and a second display to its right and above, in AppKit
        // global coordinates. Rects are (x, y, w, h).
        let screens = [0.0, 0.0, 1440.0, 875.0, 1440.0, 200.0, 1920.0, 1055.0];
        let place = |w: f64, h: f64, host: Option<[f64; 4]>, saved: Option<[f64; 4]>| {
            let (mut x, mut y) = (0.0, 0.0);
            let ok = unsafe {
                super::platform::float_native_place_frame(
                    w,
                    h,
                    screens.as_ptr(),
                    2,
                    host.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()),
                    saved.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()),
                    &mut x,
                    &mut y,
                )
            };
            assert_eq!(ok, 1);
            (x, y)
        };
        // No host, no memory: centered on the main screen (not 0,0).
        assert_eq!(place(800.0, 600.0, None, None), (320.0, 137.5));
        // Host on the second display: centered over the host window on that display.
        assert_eq!(
            place(800.0, 600.0, Some([1800.0, 400.0, 1000.0, 700.0]), None),
            (1900.0, 450.0)
        );
        // A host window hanging off the right edge keeps the editor on that display.
        assert_eq!(
            place(800.0, 600.0, Some([2600.0, 300.0, 760.0, 700.0]), None),
            (2560.0, 350.0)
        );
        // Reopening keeps the user's position exactly while it is still on screen.
        assert_eq!(
            place(
                800.0,
                600.0,
                Some([0.0, 0.0, 1000.0, 700.0]),
                Some([2000.0, 500.0, 800.0, 600.0])
            ),
            (2000.0, 500.0)
        );
        // A remembered position on a display that was unplugged is pulled into the nearest screen.
        assert_eq!(
            place(800.0, 600.0, None, Some([5000.0, 400.0, 800.0, 600.0])),
            (2560.0, 400.0)
        );
        // A window taller than the visible frame keeps its title bar reachable (top aligned).
        assert_eq!(place(800.0, 1000.0, None, None), (320.0, -125.0));
        assert_eq!(
            place(500.0, 400.0, Some([-300.0, 100.0, 600.0, 500.0]), None).0,
            0.0
        );
    }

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
        #[cfg(any(
            all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
            all(windows, feature = "vst3-child")
        ))]
        drop(self.bar.take());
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
