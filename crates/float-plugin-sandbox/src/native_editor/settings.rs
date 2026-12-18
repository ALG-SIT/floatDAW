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
    ready: Cell<u8>,
    painted: Cell<u8>,
    anchor: Cell<Option<(i32, i32)>>,
    height: Cell<i32>,
    restore: Cell<bool>,
    pending: RefCell<Option<BarRequest>>,
}

pub(super) struct Strip {
    web: WebView,
    popup: WebView,
    shown: Cell<Option<(i32, i32, i32, i32)>>,
    events: Rc<Events>,
    size: Cell<(i32, i32)>,
}

fn menu_rect((x, y): (i32, i32), width: i32, height: i32, measured: i32) -> (i32, i32, i32, i32) {
    let w = width.clamp(1, 232);
    let y = y.clamp(0, HEIGHT);
    (
        x.clamp(0, (width - w).max(0)),
        y,
        w,
        measured.clamp(1, 360).min((height - y).max(1)),
    )
}

fn bounds((x, y, width, height): (i32, i32, i32, i32)) -> wry::Rect {
    wry::Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(width, height).into(),
    }
}

impl Strip {
    pub(super) fn expanded(&self) -> bool {
        self.events.anchor.get().is_some() || self.shown.get().is_some()
    }

    fn new(
        parent: RawWindowHandle,
        width: i32,
        projection: &EditorBar,
    ) -> Result<Self, NativeEditorError> {
        let events = Rc::new(Events::default());
        events.height.set(160);
        // SAFETY: mount_bar supplies a live content NSView or HWND, only on
        // its owner thread. NativeEditor drops the strip before its parent.
        let handle = unsafe { WindowHandle::borrow_raw(parent) };
        let size = (width, HEIGHT);
        let build = |popup: bool| {
            let queue = events.clone();
            let bit = if popup { 2 } else { 1 };
            #[cfg(windows)]
            let mut context =
                wry::WebContext::new(Some(std::env::temp_dir().join("FloatDAW-Editor-WebView2")));
            #[cfg(windows)]
            let builder = {
                use wry::WebViewBuilderExtWindows;
                WebViewBuilder::new_with_web_context(&mut context)
                    .with_browser_accelerator_keys(false)
            };
            #[cfg(target_os = "macos")]
            let builder = WebViewBuilder::new();
            builder
                .with_html(include_str!("settings.html"))
                .with_initialization_script(if popup {
                    "window.isSettingsPopup=true;"
                } else {
                    "window.isSettingsPopup=false;"
                })
                .with_visible(!popup)
                .with_bounds(bounds(if popup {
                    (0, 0, 232, 160)
                } else {
                    (0, 0, width, HEIGHT)
                }))
                .with_incognito(true)
                .with_devtools(false)
                .with_focused(false)
                .with_hotkeys_zoom(false)
                .with_navigation_handler(|url| url == "about:blank")
                .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                .with_ipc_handler(move |message| match message.body().as_str() {
                    "ready" => queue.ready.set(queue.ready.get() | bit),
                    "painted" => queue.painted.set(queue.painted.get() | bit),
                    "collapse" | "dismiss" => {
                        if queue.anchor.take().is_some() {
                            queue.restore.set(message.body() == "collapse");
                        }
                    }
                    text if !popup && text.starts_with("popup:") => {
                        if let Some((x, y)) = text[6..].split_once(':')
                            && let (Ok(x), Ok(y)) = (x.parse(), y.parse())
                        {
                            queue.anchor.set(Some((x, y)));
                        }
                    }
                    text if popup && text.starts_with("height:") => {
                        if let Ok(height) = text[7..].parse() {
                            queue.height.set(height);
                        }
                    }
                    text if queue.pending.borrow().is_none() => {
                        queue.pending.replace(BarRequest::parse(text).ok());
                    }
                    _ => {}
                })
                .build_as_child(&handle)
                .map_err(|_| FAILED)
        };
        let web = build(false)?;
        let popup = build(true)?;
        let strip = Self {
            web,
            popup,
            shown: Cell::new(None),
            events,
            size: Cell::new(size),
        };
        // Do not expose an empty strip when WebKit/WebView2 cannot start.
        let deadline = Instant::now() + Duration::from_secs(5);
        let wait = |flag: &Cell<u8>| {
            while flag.get() != 3 {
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
            self.events.anchor.set(None);
            self.events.restore.set(false);
            self.hide_menu();
            self.events.pending.take();
        }
        let data = serde_json::to_string(projection).map_err(|_| FAILED)?;
        let script = format!("window.projectSettings({data},{reset});");
        self.web.evaluate_script(&script).map_err(|_| FAILED)?;
        self.popup.evaluate_script(&script).map_err(|_| FAILED)
    }

    fn hide_menu(&self) {
        if self.shown.take().is_some() {
            let _ = self.popup.set_visible(false);
            let restore = self.events.restore.take();
            if restore {
                let _ = self.web.focus();
            }
            let _ = self
                .web
                .evaluate_script(&format!("window.menuClosed({restore})"));
        }
    }

    fn layout(&self, width: i32, height: i32, outside: bool) {
        let size = (width, HEIGHT);
        if self.size.get() != size && self.web.set_bounds(bounds((0, 0, width, HEIGHT))).is_ok() {
            self.size.set(size);
            self.events.anchor.set(None);
        }
        if outside {
            self.events.anchor.set(None);
            self.events.restore.set(false);
        }
        let Some(anchor) = self.events.anchor.get() else {
            return self.hide_menu();
        };
        let rect = menu_rect(anchor, width, height, self.events.height.get());
        if self.shown.get() == Some(rect) {
            return;
        }
        let opening = self.shown.replace(Some(rect)).is_none();
        let result = self.popup.set_bounds(bounds(rect)).and_then(|_| {
            if opening {
                self.popup.set_visible(true)?;
                self.popup.focus()?;
                self.popup.evaluate_script("window.openMenu()")?;
            }
            Ok(())
        });
        if result.is_err() {
            self.events.anchor.set(None);
            self.hide_menu();
        }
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
            #[cfg(target_os = "macos")]
            // SAFETY: 所有スレッド上で生存中の窓のクリック記録だけを読み出す。
            let outside = unsafe { platform::float_native_editor_take_vendor_click(self.raw) } != 0;
            #[cfg(windows)]
            let outside = platform::take_vendor_click(self.raw);
            strip.layout(width, height, outside);
        }
    }

    pub(crate) fn sync_bar(
        &self,
        projection: &EditorBar,
        reset: bool,
    ) -> Result<(), NativeEditorError> {
        self.bar.as_ref().ok_or(FAILED)?.sync(projection, reset)
    }

    pub(crate) fn bar_command(editor: Option<&Self>, action: &str, arg: &str) -> String {
        if action == "editor_bar_poll" {
            return editor
                .and_then(|editor| editor.bar.as_ref())
                .and_then(|strip| strip.events.pending.take())
                .and_then(|request| serde_json::to_string(&request).ok())
                .unwrap_or_else(|| "idle".to_owned());
        }
        if let Some(editor) = editor
            && let Ok(projection) = serde_json::from_str(arg)
            && editor.sync_bar(&projection, false).is_ok()
        {
            "ok".to_owned()
        } else {
            "error no_editor".to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_follows_trigger_and_clips_to_client_area() {
        assert_eq!(menu_rect((54, 40), 780, 580, 180), (54, 40, 232, 180));
        assert_eq!(menu_rect((54, 40), 280, 180, 500), (48, 40, 232, 140));
        assert_eq!(menu_rect((42, 40), 190, 800, 600), (0, 40, 190, 360));
    }

    #[test]
    fn absent_editor_has_no_bar_or_pending_request() {
        assert_eq!(
            NativeEditor::bar_command(None, "editor_bar_poll", ""),
            "idle"
        );
        assert_eq!(
            NativeEditor::bar_command(None, "editor_bar_sync", "{}"),
            "error no_editor"
        );
    }
}
