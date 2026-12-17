//! UI-thread only. Both the WebView and IPlugView are children of the same
//! native window, in the process that already owns the controller/processor.
use super::{NativeEditor, NativeEditorError, platform};
use crate::{BarRequest, EditorBar};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    rc::Rc,
    time::{Duration, Instant},
};
use wry::{
    WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

use super::SETTINGS_HEIGHT as HEIGHT;
const FAILED: NativeEditorError = NativeEditorError::OperationFailed;

#[derive(Default)]
struct Events {
    ready: Cell<bool>,
    painted: Cell<bool>,
    expanded: Cell<bool>,
    pending: RefCell<Option<BarRequest>>,
}

pub(super) struct Strip {
    web: WebView,
    events: Rc<Events>,
    size: Cell<(i32, i32)>,
}

fn bounds((width, height): (i32, i32)) -> wry::Rect {
    wry::Rect {
        position: LogicalPosition::new(0, 0).into(),
        size: LogicalSize::new(width, height).into(),
    }
}

impl Strip {
    pub(super) fn expanded(&self) -> bool {
        self.events.expanded.get()
    }

    fn new(
        parent: RawWindowHandle,
        width: i32,
        projection: &EditorBar,
    ) -> Result<Self, NativeEditorError> {
        let events = Rc::new(Events::default());
        let queue = events.clone();
        // SAFETY: mount_bar supplies a live content NSView or HWND, only on
        // its owner thread. NativeEditor drops the strip before its parent.
        let handle = unsafe { WindowHandle::borrow_raw(parent) };
        let size = (width, HEIGHT);
        #[cfg(windows)]
        let mut context =
            wry::WebContext::new(Some(std::env::temp_dir().join("FloatDAW-Editor-WebView2")));
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            WebViewBuilder::new_with_web_context(&mut context).with_browser_accelerator_keys(false)
        };
        #[cfg(target_os = "macos")]
        let builder = WebViewBuilder::new();
        let web = builder
            .with_html(include_str!("settings.html"))
            .with_bounds(bounds(size))
            .with_incognito(true)
            .with_devtools(false)
            .with_focused(false)
            .with_hotkeys_zoom(false)
            .with_navigation_handler(|url| url == "about:blank")
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_ipc_handler(move |message| match message.body().as_str() {
                "ready" => queue.ready.set(true),
                "painted" => queue.painted.set(true),
                "expand" => queue.expanded.set(true),
                "collapse" => queue.expanded.set(false),
                text if queue.pending.borrow().is_none() => {
                    queue.pending.replace(BarRequest::parse(text).ok());
                }
                _ => {}
            })
            .build_as_child(&handle)
            .map_err(|_| FAILED)?;
        let strip = Self {
            web,
            events,
            size: Cell::new(size),
        };
        // Do not expose an empty strip when WebKit/WebView2 cannot start.
        let deadline = Instant::now() + Duration::from_secs(5);
        let wait = |flag: &Cell<bool>| {
            while !flag.get() {
                if Instant::now() >= deadline {
                    return Err(FAILED);
                }
                NativeEditor::pump_main_run_loop();
                NativeEditor::pump_events();
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(())
        };
        wait(&strip.events.ready)?;
        strip.sync(projection, true)?;
        wait(&strip.events.painted)?;
        Ok(strip)
    }

    fn sync(&self, projection: &EditorBar, reset: bool) -> Result<(), NativeEditorError> {
        if reset {
            self.events.expanded.set(false);
            self.events.pending.take();
        }
        let data = serde_json::to_string(projection).map_err(|_| FAILED)?;
        self.web
            .evaluate_script(&format!("window.projectSettings({data},{reset});"))
            .map_err(|_| FAILED)
    }
}

impl NativeEditor {
    pub(crate) fn mount_bar(
        &mut self,
        content: *mut c_void,
        width: i32,
        height: i32,
        projection: Option<&EditorBar>,
    ) -> Result<*mut c_void, NativeEditorError> {
        let Some(projection) = projection else {
            return Ok(content);
        };
        #[cfg(target_os = "macos")]
        let (parent, vendor) = {
            let _ = height;
            // SAFETY: retained hidden NSWindow on the main thread, pre-attach.
            let root = unsafe { platform::float_native_editor_mount_bar(self.raw, HEIGHT) };
            (
                RawWindowHandle::AppKit(raw_window_handle::AppKitWindowHandle::new(
                    std::ptr::NonNull::new(root).ok_or(FAILED)?,
                )),
                content,
            )
        };
        #[cfg(windows)]
        let _dpi = platform::DpiScope::for_window(self.raw);
        #[cfg(windows)]
        let (parent, vendor, width) = {
            let vendor = platform::mount_bar(self.raw, width, height).ok_or(FAILED)?;
            let hwnd = std::num::NonZeroIsize::new(self.raw as isize).ok_or(FAILED)?;
            (
                RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(hwnd)),
                vendor,
                platform::bar_dimensions(self.raw).ok_or(FAILED)?.0,
            )
        };
        self.bar = Some(Strip::new(parent, width, projection)?);
        Ok(vendor)
    }

    pub(crate) fn layout_bar(&self) {
        let Some(strip) = &self.bar else {
            return;
        };
        #[cfg(windows)]
        let _dpi = platform::DpiScope::for_window(self.raw);
        #[cfg(windows)]
        let dimensions = platform::bar_dimensions(self.raw);
        #[cfg(target_os = "macos")]
        let dimensions = self.status().map(|(w, h)| (w, h + HEIGHT));
        if let Some((width, height)) = dimensions {
            let size = (
                width,
                if strip.expanded() {
                    height.min(440)
                } else {
                    HEIGHT
                },
            );
            if strip.size.get() != size && strip.web.set_bounds(bounds(size)).is_ok() {
                strip.size.set(size);
            }
        }
    }

    pub(crate) fn sync_bar(
        &self,
        projection: &EditorBar,
        reset: bool,
    ) -> Result<(), NativeEditorError> {
        self.bar.as_ref().ok_or(FAILED)?.sync(projection, reset)
    }

    pub(crate) fn poll_bar(&self) -> Option<BarRequest> {
        self.bar.as_ref()?.events.pending.take()
    }
}
