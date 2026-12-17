//! Windows Graphics Capture and HWND-local input. Never captures the desktop or
//! sends global input. Every handle must belong to this child's GUI thread.
use super::{NativeEditorError, platform::DpiScope};
use crate::PluginEditorInput;
use image::{
    ImageEncoder, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use std::{
    ffi::c_void,
    path::Path,
    time::{Duration, Instant},
};
use windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{HMODULE, HWND, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Dxgi::IDXGIDevice,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
        },
    },
    core::Interface,
};
use windows_sys::Win32::{
    Foundation::{HWND as RawWindow, POINT, RECT as RawRect},
    Graphics::Gdi::{ClientToScreen, MapWindowPoints},
    System::{
        LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
            LoadLibraryExW,
        },
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::{
        HiDpi::LogicalToPhysicalPointForPerMonitorDPI,
        Input::KeyboardAndMouse::{GetFocus, SetFocus},
        WindowsAndMessaging::*,
    },
};

fn failed() -> NativeEditorError {
    NativeEditorError::OperationFailed
}
fn owned(hwnd: RawWindow) -> bool {
    let mut pid = 0;
    // SAFETY: local output pointer; stale HWNDs fail the identity/visibility checks.
    unsafe {
        !hwnd.is_null()
            && IsWindow(hwnd) != 0
            && IsWindowVisible(hwnd) != 0
            && GetWindowThreadProcessId(hwnd, &mut pid) == GetCurrentThreadId()
            && pid == GetCurrentProcessId()
    }
}

struct Apartment(bool, std::marker::PhantomData<std::rc::Rc<()>>);
impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        retain_capture_module()?;
        // SAFETY: initialize only the calling thread. An existing STA is valid
        // for this free-threaded capture pool; never uninitialize that apartment.
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self(true, std::marker::PhantomData)),
            Err(error) if error.code().0 == 0x80010106u32 as i32 => {
                Ok(Self(false, std::marker::PhantomData))
            }
            Err(error) => Err(error),
        }
    }
}

fn retain_capture_module() -> windows::core::Result<()> {
    static RETAINED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *RETAINED.get_or_init(|| {
        let name = windows::core::w!("GraphicsCapture.dll").as_ptr();
        // SAFETY: fixed system DLL, system32-only search, once per child process.
        // WGC can still execute asynchronous cleanup after Close/RoUninitialize.
        // Keep its code mapped until process exit (Win32CaptureSample issue #99),
        // while continuing to release every session, frame, texture and apartment.
        unsafe {
            let loaded = LoadLibraryExW(name, std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if loaded.is_null() {
                return false;
            }
            let mut pinned = std::ptr::null_mut();
            let success = GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN, name, &mut pinned) != 0;
            windows_sys::Win32::Foundation::FreeLibrary(loaded);
            success
        }
    }) {
        Ok(())
    } else {
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x80004005u32 as i32,
        )))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances our successful initialize on this same non-Send scope.
            unsafe {
                RoUninitialize();
            }
        }
    }
}

pub(super) fn supported() -> bool {
    let Ok(_apartment) = Apartment::enter() else {
        return false;
    };
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
        && windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().is_ok()
}

struct Capture {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
}
impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
struct Frame(windows::Graphics::Capture::Direct3D11CaptureFrame);
impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

fn capture_bounds(size: windows::Graphics::SizeInt32, visible: RECT, full: RECT) -> Option<RECT> {
    [visible, full]
        .into_iter()
        .find(|rect| rect.right - rect.left == size.Width && rect.bottom - rect.top == size.Height)
}

struct Mapped<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
}
impl Drop for Mapped<'_> {
    fn drop(&mut self) {
        // SAFETY: created only after successful Map; texture/context remain alive.
        unsafe {
            self.context.Unmap(self.texture, 0);
        }
    }
}

/// Physical client rectangle, independent of per-monitor/bitmap-scaled hosting.
fn client_rect(hwnd: RawWindow) -> Option<RECT> {
    let _dpi = DpiScope::for_window(hwnd);
    let mut rect = RawRect::default();
    // SAFETY: our live HWND, own GUI thread and initialized local outputs.
    unsafe {
        if GetClientRect(hwnd, &mut rect) == 0 || rect.right <= 0 || rect.bottom <= 0 {
            return None;
        }
        let mut first = POINT { x: 0, y: 0 };
        let mut last = POINT {
            x: rect.right,
            y: rect.bottom,
        };
        if ClientToScreen(hwnd, &mut first) == 0
            || ClientToScreen(hwnd, &mut last) == 0
            || LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut first) == 0
            || LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut last) == 0
        {
            return None;
        }
        Some(RECT {
            left: first.x,
            top: first.y,
            right: last.x,
            bottom: last.y,
        })
    }
}

pub(super) fn snapshot(raw: *mut c_void, path: &Path) -> Result<(u32, u32), NativeEditorError> {
    if !owned(raw) {
        return Err(failed());
    }
    capture(raw, path).map_err(|_| failed())
}
fn capture(raw: RawWindow, path: &Path) -> Result<(u32, u32), Box<dyn std::error::Error>> {
    let _apartment = Apartment::enter()?;
    let hwnd = HWND(raw);
    let client =
        client_rect(super::platform::vendor_handle(raw)).ok_or("invalid client rectangle")?;
    let mut outer = RECT::default();
    // SAFETY: only this child's retained HWND and exact-sized output structure.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut outer as *mut _ as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )?;
    }
    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: HWND is owned by this process/thread; no caller-supplied window IDs.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
    let size = item.Size()?;
    let mut full = RawRect::default();
    {
        let _dpi = DpiScope::for_mode(super::EditorDpiMode::PerMonitor);
        // SAFETY: own HWND, local output, PMv2 gives physical outer bounds.
        if unsafe { GetWindowRect(raw, &mut full) } == 0 {
            return Err("invalid outer rectangle".into());
        }
    }
    let full = RECT {
        left: full.left,
        top: full.top,
        right: full.right,
        bottom: full.bottom,
    };
    // WGC/OS versions can include invisible resize borders. Select the origin
    // that matches actual capture dimensions instead of assuming title insets.
    let outer = capture_bounds(size, outer, full).ok_or("capture geometry changed")?;
    if size.Width <= 0
        || size.Height <= 0
        || i64::from(size.Width) * i64::from(size.Height) > 16_000_000
    {
        return Err("capture too large".into());
    }
    let (mut device, mut context) = (None, None);
    // SAFETY: output Options are valid, SDK version and BGRA mode are fixed.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device = device.ok_or("no D3D11 device")?;
    let context = context.ok_or("no D3D11 context")?;
    let dxgi: IDXGIDevice = device.cast()?;
    // SAFETY: typed live DXGI device, retained until session/frame teardown.
    let direct: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &direct,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )?;
    let session = pool.CreateCaptureSession(&item)?;
    // Cursor suppression is an optional newer session interface. Windows 1903
    // still captures this owned window when that interface is unavailable.
    let _ = session.SetIsCursorCaptureEnabled(false);
    let capture = Capture { session, pool };
    capture.session.StartCapture()?;
    let deadline = Instant::now() + Duration::from_millis(1500);
    let frame = loop {
        if let Ok(frame) = capture.pool.TryGetNextFrame() {
            break Frame(frame);
        }
        if Instant::now() >= deadline {
            return Err("capture timed out".into());
        }
        // Keep the vendor GUI responsive while WGC produces the first GPU frame.
        // SAFETY: owned GUI thread, the existing bounded native message pump.
        unsafe {
            super::platform::pump();
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if frame.0.ContentSize()? != size {
        return Err("window resized".into());
    }
    let surface = frame.0.Surface()?;
    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
    // SAFETY: typed captured D3D11 surface; no untrusted interface pointers.
    let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: valid texture and initialized descriptor output.
    unsafe {
        texture.GetDesc(&mut desc);
    }
    if desc.Format != windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM
        || desc.Width == 0
        || desc.Height == 0
        || u64::from(desc.Width) * u64::from(desc.Height) > 16_000_000
    {
        return Err("invalid texture size".into());
    }
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.MiscFlags = 0;
    let mut staging = None;
    // SAFETY: same texture dimensions/format, initialized staging output.
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
    }
    let staging = staging.ok_or("no staging texture")?;
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: resource types/dimensions match; mapping is read-only and balanced.
    unsafe {
        context.CopyResource(&staging, &texture);
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
    }
    let _mapped = Mapped {
        context: &context,
        texture: &staging,
    };
    let (left, top) = (client.left - outer.left, client.top - outer.top);
    let (width, height) = (client.right - client.left, client.bottom - client.top);
    if left < 0
        || top < 0
        || width <= 0
        || height <= 0
        || left as u32 + width as u32 > desc.Width
        || top as u32 + height as u32 > desc.Height
        || mapped.pData.is_null()
        || mapped.RowPitch < desc.Width * 4
        || u64::from(mapped.RowPitch) * u64::from(desc.Height) > 256_000_000
    {
        return Err("invalid mapped crop".into());
    }
    let mut rgba = RgbaImage::new(width as u32, height as u32);
    for y in 0..height as u32 {
        // SAFETY: crop and row pitch checked against live mapped texture; each
        // row stays inside its documented allocation. Guard unmaps on every exit.
        let row = unsafe {
            std::slice::from_raw_parts(
                (mapped.pData as *const u8).add(
                    (top as usize + y as usize) * mapped.RowPitch as usize + left as usize * 4,
                ),
                width as usize * 4,
            )
        };
        for (x, pixel) in row.chunks_exact(4).enumerate() {
            rgba.put_pixel(
                x as u32,
                y,
                image::Rgba([pixel[2], pixel[1], pixel[0], 255]),
            );
        }
    }
    let ratio = (1280.0 / f64::from(width.max(height))).min(1.0);
    let (width, height) = (
        (f64::from(width) * ratio).floor().max(1.0) as u32,
        (f64::from(height) * ratio).floor().max(1.0) as u32,
    );
    let rgba = image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Triangle);
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Best, FilterType::Adaptive)
        .write_image(
            rgba.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )?;
    if png.len() > 512 * 1024 {
        return Err("image exceeded limit".into());
    }
    std::fs::write(path, png)?;
    Ok((width, height))
}

fn point_target(hwnd: RawWindow, x: f64, y: f64) -> Option<(RawWindow, POINT)> {
    let mut rect = RawRect::default();
    // SAFETY: caller checked ownership, finite normalized coordinates, DPI scope.
    if unsafe { GetClientRect(hwnd, &mut rect) } == 0 || rect.right <= 0 || rect.bottom <= 0 {
        return None;
    }
    let mut point = POINT {
        x: (x * f64::from(rect.right)).floor() as i32,
        y: (y * f64::from(rect.bottom)).floor() as i32,
    };
    let mut target = hwnd;
    for _ in 0..32 {
        // SAFETY: fixed owned parent, initialized local client point.
        let child = unsafe {
            ChildWindowFromPointEx(
                target,
                point,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            )
        };
        if child.is_null() || child == target {
            break;
        }
        if !owned(child) {
            return None;
        }
        // SAFETY: both HWNDs belong to this GUI thread, one local point.
        unsafe {
            MapWindowPoints(target, child, &mut point, 1);
        }
        target = child;
    }
    Some((target, point))
}
fn packed(point: POINT) -> isize {
    ((point.x as u16 as u32) | ((point.y as u16 as u32) << 16)) as isize
}
struct MouseUp(RawWindow, POINT);
impl Drop for MouseUp {
    fn drop(&mut self) {
        // SAFETY: gesture target is retained on our GUI thread through this scope.
        unsafe {
            SendMessageW(self.0, WM_LBUTTONUP, 0, packed(self.1));
        }
    }
}
pub(super) fn input(raw: *mut c_void, input: &PluginEditorInput) -> Result<(), NativeEditorError> {
    if !owned(raw) || !input.is_valid() {
        return Err(failed());
    }
    let _dpi = DpiScope::for_window(raw);
    match input {
        PluginEditorInput::Click { x, y } | PluginEditorInput::Drag { x, y, .. } => {
            let (target, start) = point_target(raw, *x, *y).ok_or_else(failed)?;
            let mut end = start;
            if let PluginEditorInput::Drag { to_x, to_y, .. } = input {
                let mut rect = RawRect::default();
                // SAFETY: own retained window and valid output.
                if unsafe { GetClientRect(raw, &mut rect) } == 0 {
                    return Err(failed());
                }
                end = POINT {
                    x: (to_x * f64::from(rect.right)).floor() as i32,
                    y: (to_y * f64::from(rect.bottom)).floor() as i32,
                };
                // SAFETY: maps from parent content to the original gesture target.
                unsafe {
                    MapWindowPoints(raw, target, &mut end, 1);
                }
            }
            let _up = MouseUp(target, end);
            // SAFETY: all messages target only an owned child HWND. No SendInput,
            // global cursor movement, OS shortcuts or cross-process focus.
            unsafe {
                SetFocus(target);
                SendMessageW(target, WM_MOUSEMOVE, 0, packed(start));
                SendMessageW(target, WM_LBUTTONDOWN, 1, packed(start));
            }
            if matches!(input, PluginEditorInput::Drag { .. }) {
                for step in 1..=8 {
                    let point = POINT {
                        x: start.x + (end.x - start.x) * step / 8,
                        y: start.y + (end.y - start.y) * step / 8,
                    };
                    unsafe {
                        SendMessageW(target, WM_MOUSEMOVE, 1, packed(point));
                    }
                }
            }
        }
        PluginEditorInput::TypeText { text } => {
            let target = unsafe { GetFocus() };
            if !owned(target) || (target != raw && unsafe { IsChild(raw, target) } == 0) {
                return Err(failed());
            }
            // SAFETY: bounded UTF-16 text sent to own focused descendant only.
            for character in text.encode_utf16() {
                unsafe {
                    SendMessageW(target, WM_CHAR, usize::from(character), 1);
                }
            }
        }
        PluginEditorInput::KeyPress { key } => {
            let target = unsafe { GetFocus() };
            if !owned(target) || (target != raw && unsafe { IsChild(raw, target) } == 0) {
                return Err(failed());
            }
            let code = match key.as_str() {
                "enter" => 0x0d,
                "escape" => 0x1b,
                "tab" => 0x09,
                "backspace" => 0x08,
                "left" => 0x25,
                "up" => 0x26,
                "right" => 0x27,
                "down" => 0x28,
                _ => return Err(failed()),
            };
            // SAFETY: one allowlisted navigation key, own focused HWND only.
            unsafe {
                SendMessageW(target, WM_KEYDOWN, code, 1);
                SendMessageW(
                    target,
                    WM_KEYUP,
                    code,
                    ((1u32 << 30) | (1u32 << 31) | 1) as isize,
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_origin_tracks_visible_or_full_window_bounds() {
        let visible = RECT {
            left: 8,
            top: 0,
            right: 392,
            bottom: 292,
        };
        let full = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let size = windows::Graphics::SizeInt32 {
            Width: 384,
            Height: 292,
        };
        assert_eq!(capture_bounds(size, visible, full).unwrap().left, 8);
        let size = windows::Graphics::SizeInt32 {
            Width: 400,
            Height: 300,
        };
        assert_eq!(capture_bounds(size, visible, full).unwrap().left, 0);
        assert!(
            capture_bounds(
                windows::Graphics::SizeInt32 {
                    Width: 1,
                    Height: 1
                },
                visible,
                full
            )
            .is_none()
        );
    }
    fn fixture_editor() -> super::super::NativeEditor {
        let content = super::super::NativeEditor::create_content(320, 200).unwrap();
        let editor = super::super::NativeEditor::open_hidden_with_callbacks(
            content,
            320,
            200,
            "Float scoped input fixture",
            false,
            std::ptr::null_mut(),
            None,
            None,
            None,
        )
        .unwrap();
        editor.show().unwrap();
        editor
    }
    #[test]
    fn input_is_local_unicode_capable_and_rejects_foreign_focus() {
        let editor = fixture_editor();
        let hwnd = editor.raw;
        let class: Vec<u16> = "EDIT\0".encode_utf16().collect();
        // SAFETY: fixed class, own parent, GUI thread; editor drop destroys child.
        let edit = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                20,
                20,
                260,
                100,
                hwnd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!edit.is_null());
        input(hwnd, &PluginEditorInput::Click { x: 0.25, y: 0.25 }).unwrap();
        assert_eq!(unsafe { GetFocus() }, edit);
        input(
            hwnd,
            &PluginEditorInput::TypeText {
                text: "音色 🎹".into(),
            },
        )
        .unwrap();
        let mut text = [0u16; 64];
        let length = unsafe { GetWindowTextW(edit, text.as_mut_ptr(), text.len() as i32) };
        assert_eq!(
            String::from_utf16(&text[..length as usize]).unwrap(),
            "音色 🎹"
        );
        assert!(input(hwnd, &PluginEditorInput::Click { x: 1.0, y: 0.5 }).is_err());
        assert!(
            input(
                hwnd,
                &PluginEditorInput::KeyPress {
                    key: "cmd+q".into()
                }
            )
            .is_err()
        );
        let other = fixture_editor();
        unsafe {
            SetFocus(other.raw);
        }
        assert!(
            input(
                hwnd,
                &PluginEditorInput::TypeText {
                    text: "must not reach other window".into()
                }
            )
            .is_err()
        );
        assert!(snapshot(std::ptr::null_mut(), Path::new("unused.png")).is_err());
    }
    #[test]
    #[ignore = "requires an interactive Windows desktop and a D3D11 capture device"]
    fn windows_graphics_capture_produces_only_client_pixels() {
        let editor = fixture_editor();
        let path =
            std::env::temp_dir().join(format!("float-wgc-test-{}.png", uuid::Uuid::new_v4()));
        let (width, height) = snapshot(editor.raw, &path).unwrap();
        let png = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (width, height));
        let client = client_rect(editor.raw).unwrap();
        let ratio = (1280.0
            / f64::from((client.right - client.left).max(client.bottom - client.top)))
        .min(1.0);
        assert_eq!(
            width,
            (f64::from(client.right - client.left) * ratio)
                .floor()
                .max(1.0) as u32
        );
        assert_eq!(
            height,
            (f64::from(client.bottom - client.top) * ratio)
                .floor()
                .max(1.0) as u32
        );
        assert!(png.len() <= 512 * 1024);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and a D3D11 capture device"]
    fn repeated_capture_releases_resources_without_unloading_async_code() {
        let editor = fixture_editor();
        let path =
            std::env::temp_dir().join(format!("float-wgc-repeat-{}.png", uuid::Uuid::new_v4()));
        // Each call initializes and releases its own COM scope, frame pool and
        // D3D resources. The first teardown crashed in the real Windows fixture.
        for _ in 0..12 {
            assert!(supported());
            snapshot(editor.raw, &path).unwrap();
        }
        std::fs::remove_file(path).unwrap();
    }
}
