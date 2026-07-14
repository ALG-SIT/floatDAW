//! Child-process-only Steinberg VST3 SDK adapter boundary.
//!
//! This crate owns the VST3 C++ ABI/unsafe boundary. It is intended to be used
//! by `float-plugin-host`; the main audio engine must not link or load VST3
//! bundles directly.

#![deny(missing_docs)]

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Environment variable pointing at a local Steinberg VST3 SDK checkout.
pub const VST3_SDK_DIR_ENV: &str = "STEINBERG_VST3_SDK_DIR";
/// Environment variable pointing at a CMake build directory containing examples.
pub const VST3_SDK_BUILD_DIR_ENV: &str = "STEINBERG_VST3_SDK_BUILD_DIR";
/// Environment variable overriding the built AGain bundle path.
pub const FLOAT_VST3_AGAIN_BUNDLE_ENV: &str = "FLOAT_VST3_AGAIN_BUNDLE";
/// Environment variable overriding the built ADelay bundle path.
pub const FLOAT_VST3_ADELAY_BUNDLE_ENV: &str = "FLOAT_VST3_ADELAY_BUNDLE";
/// Environment variable that turns SDK-gated test skips into failures.
pub const FLOAT_REQUIRE_VST3_SDK_ENV: &str = "FLOAT_REQUIRE_VST3_SDK";

/// Minimal SDK discovery result used by the child process before loading VST3s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vst3Sdk {
    root: PathBuf,
}

impl Vst3Sdk {
    /// Discovers the SDK from [`VST3_SDK_DIR_ENV`].
    pub fn discover() -> Result<Self, Vst3Error> {
        let root = std::env::var_os(VST3_SDK_DIR_ENV).ok_or(Vst3Error::SdkUnavailable {
            reason: "STEINBERG_VST3_SDK_DIR is not set".to_owned(),
        })?;
        Self::from_root(root)
    }

    /// Creates an SDK handle from an explicit checkout root.
    pub fn from_root(root: impl Into<PathBuf>) -> Result<Self, Vst3Error> {
        let root = root.into();
        let public_sdk = root.join("public.sdk");
        let pluginterfaces = root.join("pluginterfaces");
        if !public_sdk.is_dir() || !pluginterfaces.is_dir() {
            return Err(Vst3Error::SdkUnavailable {
                reason: format!(
                    "{} does not look like a Steinberg VST3 SDK checkout",
                    root.display()
                ),
            });
        }
        Ok(Self { root })
    }

    /// Returns the SDK checkout root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the conventional AGain example bundle path under an SDK build dir.
    pub fn again_bundle(build_dir: impl AsRef<Path>) -> PathBuf {
        build_dir.as_ref().join("VST3/AGain.vst3")
    }

    /// Returns the conventional ADelay example bundle path under an SDK build dir.
    pub fn adelay_bundle(build_dir: impl AsRef<Path>) -> PathBuf {
        build_dir.as_ref().join("VST3/ADelay.vst3")
    }
}

/// Returns the configured AGain bundle path if present.
pub fn discover_again_bundle() -> Option<PathBuf> {
    std::env::var_os(FLOAT_VST3_AGAIN_BUNDLE_ENV)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(VST3_SDK_BUILD_DIR_ENV).map(Vst3Sdk::again_bundle))
        .or_else(|| {
            let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;
            let again = manifest.join("../../target/vst3sdk-xcode/VST3/Release/again.vst3");
            again.exists().then_some(again)
        })
}

/// Returns the configured ADelay bundle path if present.
pub fn discover_adelay_bundle() -> Option<PathBuf> {
    std::env::var_os(FLOAT_VST3_ADELAY_BUNDLE_ENV)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(VST3_SDK_BUILD_DIR_ENV).map(Vst3Sdk::adelay_bundle))
        .or_else(|| {
            let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;
            let adelay = manifest.join("../../target/vst3sdk-xcode/VST3/Release/adelay.vst3");
            adelay.exists().then_some(adelay)
        })
}

/// Returns the conventional HostChecker bundle path if an SDK build dir is configured.
pub fn discover_hostchecker_bundle() -> Option<PathBuf> {
    std::env::var_os("FLOAT_VST3_HOSTCHECKER_BUNDLE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(VST3_SDK_BUILD_DIR_ENV)
                .map(|dir| PathBuf::from(dir).join("VST3/Release/host-checker.vst3"))
        })
        .or_else(|| {
            let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;
            let checker =
                manifest.join("../../target/vst3sdk-xcode/VST3/Release/host-checker.vst3");
            checker.exists().then_some(checker)
        })
}

/// Returns a discovered SDK example bundle or skips/fails with an explicit reason.
///
/// When [`FLOAT_REQUIRE_VST3_SDK_ENV`] is set, missing SDK material is a hard
/// failure so CI cannot hide SDK coverage gaps behind green skips.
pub fn sdk_bundle_or_skip(name: &str, bundle: Option<PathBuf>) -> Option<PathBuf> {
    match bundle {
        Some(bundle) if bundle.exists() => {
            eprintln!(
                "running SDK-backed VST3 coverage for {name}: {}",
                bundle.display()
            );
            Some(bundle)
        }
        Some(bundle) => {
            let message = format!(
                "SDK-backed VST3 coverage for {name} requires bundle at {}, but it does not exist",
                bundle.display()
            );
            if std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_some() {
                panic!("{message}; unset {FLOAT_REQUIRE_VST3_SDK_ENV} to allow an explicit skip");
            }
            eprintln!("skipping {message}");
            None
        }
        None => {
            let message = "SDK-backed VST3 coverage requires STEINBERG_VST3_SDK_DIR/STEINBERG_VST3_SDK_BUILD_DIR or FLOAT_VST3_*_BUNDLE; ADR-0029 auto-detects target/vst3sdk-xcode/VST3/Release/*.vst3";
            if std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_some() {
                panic!("{message}; unset {FLOAT_REQUIRE_VST3_SDK_ENV} to allow an explicit skip");
            }
            eprintln!("skipping SDK-backed VST3 coverage for {name}: {message}");
            None
        }
    }
}

/// SDK-backed VST3 processor handle.
pub struct Vst3Processor {
    raw: *mut ffi::FloatVst3Handle,
}

impl Vst3Processor {
    /// Loads a VST3 bundle and activates the first audio component.
    pub fn load(
        bundle_path: impl AsRef<Path>,
        sample_rate: f64,
        max_samples_per_block: i32,
        restart_flags: *mut u32,
    ) -> Result<Self, Vst3Error> {
        ffi::create(
            bundle_path.as_ref(),
            sample_rate,
            max_samples_per_block,
            restart_flags,
        )
        .map(|raw| Self { raw })
    }

    /// Returns the plugin-reported processing latency.
    pub fn latency_samples(&self) -> u32 {
        ffi::latency_samples(self.raw)
    }

    /// Restarts the component by cycling its active state (e.g. to update latency).
    pub fn restart_component(&mut self) {
        ffi::restart_component(self.raw);
    }

    /// Sets a normalized VST3 parameter value.
    pub fn set_parameter_normalized(
        &mut self,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        ffi::set_parameter_normalized(self.raw, parameter_id, value)
    }

    /// Clears any accumulated parameter changes.
    pub fn clear_parameter_changes(&mut self) {
        ffi::clear_parameter_changes(self.raw);
    }

    /// Accumulates one parameter change for the next processing block.
    pub fn add_parameter_change(&mut self, parameter_id: u32, sample_offset: i32, value: f64) {
        ffi::add_parameter_change(self.raw, parameter_id, sample_offset, value);
    }

    /// Clears MIDI note events accumulated for the next processing block.
    pub fn clear_note_events(&mut self) {
        ffi::clear_note_events(self.raw);
    }

    /// Accumulates one sample-accurate MIDI note event for the next processing block.
    pub fn add_note_event(
        &mut self,
        sample_offset: i32,
        key: u8,
        velocity: u8,
        note_on: bool,
    ) -> bool {
        self.add_midi_event(
            sample_offset,
            if note_on { 0x90 } else { 0x80 },
            key,
            if note_on { velocity } else { 0 },
        )
    }

    /// Accumulates one sample-accurate raw MIDI channel event for the next block.
    pub fn add_midi_event(&mut self, sample_offset: i32, status: u8, data1: u8, data2: u8) -> bool {
        ffi::add_midi_event(self.raw, sample_offset, status, data1, data2)
    }

    /// Returns the number of parameters.
    pub fn parameter_count(&self) -> i32 {
        ffi::get_parameter_count(self.raw)
    }

    /// Returns parameter metadata at the given index.
    pub fn parameter_info(&self, index: i32) -> Option<ffi::FloatVst3ParameterInfo> {
        ffi::get_parameter_info(self.raw, index)
    }

    /// Converts a plain parameter value to a normalized value.
    pub fn plain_to_normalized(&self, parameter_id: u32, plain: f64) -> f64 {
        ffi::plain_to_normalized(self.raw, parameter_id, plain)
    }

    /// Converts a normalized parameter value to a plain value.
    pub fn normalized_to_plain(&self, parameter_id: u32, normalized: f64) -> f64 {
        ffi::normalized_to_plain(self.raw, parameter_id, normalized)
    }

    /// Processes one stereo block.
    pub fn process(
        &mut self,
        input_left: &[f32],
        input_right: &[f32],
        output_left: &mut [f32],
        output_right: &mut [f32],
    ) -> Result<(), Vst3Error> {
        let frames = input_left
            .len()
            .min(input_right.len())
            .min(output_left.len())
            .min(output_right.len());
        ffi::process(
            self.raw,
            &input_left[..frames],
            &input_right[..frames],
            &mut output_left[..frames],
            &mut output_right[..frames],
        )
    }

    /// Captures the component state bytes via `IComponent::getState`.
    pub fn state(&self) -> Result<Vec<u8>, Vst3Error> {
        ffi::get_state(self.raw)
    }

    /// Restores component state bytes via `IComponent::setState`.
    pub fn set_state(&mut self, state: &[u8]) -> Result<(), Vst3Error> {
        ffi::set_state(self.raw, state)
    }

    /// Creates the editor view for the plug-in if supported.
    pub fn create_view(&self) -> Option<Vst3View> {
        let raw_view = ffi::create_view(self.raw);
        if raw_view.is_null() {
            None
        } else {
            Some(Vst3View { raw: raw_view })
        }
    }
}

/// VST3 plug-in editor view handle.
pub struct Vst3View {
    raw: *mut std::ffi::c_void,
}

impl Vst3View {
    /// Creates a view wrapper from a raw pointer.
    pub fn from_raw(raw: *mut std::ffi::c_void) -> Self {
        Self { raw }
    }

    /// Returns the raw view pointer.
    pub fn as_raw(&self) -> *mut std::ffi::c_void {
        self.raw
    }

    /// Gets the current size of the view.
    pub fn size(&self) -> Result<(i32, i32), Vst3Error> {
        let mut width = 0;
        let mut height = 0;
        // SAFETY: raw is a valid IPlugView and pointers are to local variables.
        let ok = unsafe { ffi::float_vst3_view_get_size(self.raw, &mut width, &mut height) };
        if ok == 1 {
            Ok((width, height))
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to get view size".to_owned(),
            })
        }
    }

    /// Notifies the view of a size change.
    pub fn on_size(&self, width: i32, height: i32) -> Result<(), Vst3Error> {
        // SAFETY: raw is a valid IPlugView.
        let ok = unsafe { ffi::float_vst3_view_on_size(self.raw, width, height) };
        if ok == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to resize view".to_owned(),
            })
        }
    }

    /// Attaches the view to an opaque native parent window handle.
    pub fn attached(&self, parent_handle: usize, platform_type: &str) -> Result<(), Vst3Error> {
        let c_platform = std::ffi::CString::new(platform_type).map_err(|_| Vst3Error::Runtime {
            reason: "platform type contained NUL".to_owned(),
        })?;
        // SAFETY: raw is a valid IPlugView, parent can be null or a window handle, c_platform is valid.
        let ok = unsafe {
            ffi::float_vst3_view_attached(
                self.raw,
                parent_handle as *mut std::ffi::c_void,
                c_platform.as_ptr(),
            )
        };
        if ok == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to attach view".to_owned(),
            })
        }
    }

    /// Detaches the view from its parent window.
    pub fn removed(&self) -> Result<(), Vst3Error> {
        // SAFETY: raw is a valid IPlugView.
        let ok = unsafe { ffi::float_vst3_view_removed(self.raw) };
        if ok == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to remove view".to_owned(),
            })
        }
    }
}

impl Drop for Vst3View {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: raw was returned by float_vst3_view_create and is owned by this wrapper.
            unsafe { ffi::float_vst3_view_destroy(self.raw) };
        }
    }
}

impl Drop for Vst3Processor {
    fn drop(&mut self) {
        ffi::destroy(self.raw);
    }
}

/// VST3 adapter errors surfaced as unavailable/degraded graph warnings.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum Vst3Error {
    /// The SDK checkout or built example plug-in is not available.
    #[error("VST3 SDK unavailable: {reason}")]
    SdkUnavailable {
        /// Human-readable reason suitable for non-RT logs.
        reason: String,
    },
    /// Runtime loading or ABI invocation failed.
    #[error("VST3 runtime failed: {reason}")]
    Runtime {
        /// Human-readable failure reason.
        reason: String,
    },
}

#[cfg(float_vst3_sdk_bridge)]
mod ffi {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_double, c_int, c_uchar, c_uint, c_void};
    use std::path::Path;
    use std::ptr;

    use super::Vst3Error;

    #[repr(C)]
    pub struct FloatVst3Handle {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct FloatVst3StateBytes {
        ptr: *mut c_uchar,
        len: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct FloatVst3ParameterInfo {
        pub id: u32,
        pub name: [c_char; 128],
        pub title: [c_char; 128],
        pub units: [c_char; 128],
        pub step_count: c_int,
        pub default_value: c_double,
        pub flags: c_int,
    }

    unsafe extern "C" {
        fn float_vst3_create(
            bundle_path: *const c_char,
            sample_rate: c_double,
            max_block: c_int,
            restart_flags: *mut u32,
            error: *mut c_char,
            error_len: usize,
        ) -> *mut FloatVst3Handle;
        fn float_vst3_destroy(handle: *mut FloatVst3Handle);
        fn float_vst3_latency_samples(handle: *mut FloatVst3Handle) -> c_uint;
        fn float_vst3_restart_component(handle: *mut FloatVst3Handle) -> c_int;
        fn float_vst3_set_param(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            normalized: c_double,
        ) -> c_int;
        fn float_vst3_clear_parameter_changes(handle: *mut FloatVst3Handle);
        fn float_vst3_add_parameter_change(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            sample_offset: c_int,
            value: c_double,
        );
        fn float_vst3_clear_note_events(handle: *mut FloatVst3Handle);
        fn float_vst3_add_midi_event(
            handle: *mut FloatVst3Handle,
            sample_offset: c_int,
            status: c_uchar,
            data1: c_uchar,
            data2: c_uchar,
        ) -> c_int;
        #[cfg(test)]
        fn float_vst3_decode_midi_controller(
            status: c_uchar,
            data1: c_uchar,
            data2: c_uchar,
            controller: *mut i16,
            normalized: *mut c_double,
        ) -> c_int;
        fn float_vst3_get_parameter_count(handle: *mut FloatVst3Handle) -> c_int;
        fn float_vst3_get_parameter_info(
            handle: *mut FloatVst3Handle,
            index: c_int,
            info: *mut FloatVst3ParameterInfo,
        ) -> c_int;
        fn float_vst3_plain_to_normalized(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            plain: c_double,
        ) -> c_double;
        fn float_vst3_normalized_to_plain(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            normalized: c_double,
        ) -> c_double;
        fn float_vst3_process(
            handle: *mut FloatVst3Handle,
            in_l: *const f32,
            in_r: *const f32,
            out_l: *mut f32,
            out_r: *mut f32,
            frames: c_int,
        ) -> c_int;
        fn float_vst3_get_state(handle: *mut FloatVst3Handle) -> FloatVst3StateBytes;
        fn float_vst3_set_state(
            handle: *mut FloatVst3Handle,
            bytes: *const c_uchar,
            len: usize,
        ) -> c_int;
        fn float_vst3_free_bytes(ptr: *mut c_uchar);
        pub fn float_vst3_view_create(handle: *mut FloatVst3Handle) -> *mut c_void;
        pub fn float_vst3_view_destroy(view: *mut c_void);
        pub fn float_vst3_view_get_size(
            view: *mut c_void,
            width: *mut c_int,
            height: *mut c_int,
        ) -> c_int;
        pub fn float_vst3_view_on_size(view: *mut c_void, width: c_int, height: c_int) -> c_int;
        pub fn float_vst3_view_attached(
            view: *mut c_void,
            parent: *mut c_void,
            platform_type: *const c_char,
        ) -> c_int;
        pub fn float_vst3_view_removed(view: *mut c_void) -> c_int;
    }

    pub fn create(
        path: &Path,
        sample_rate: f64,
        max_block: i32,
        restart_flags: *mut u32,
    ) -> Result<*mut FloatVst3Handle, Vst3Error> {
        let path =
            CString::new(path.to_string_lossy().as_bytes()).map_err(|_| Vst3Error::Runtime {
                reason: "bundle path contained NUL".to_owned(),
            })?;
        let mut error = vec![0_i8; 1024];
        // SAFETY: C ABI receives a NUL-terminated path and a valid error buffer.
        let raw = unsafe {
            float_vst3_create(
                path.as_ptr(),
                sample_rate,
                max_block,
                restart_flags,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if raw.is_null() {
            let reason = unsafe { CStr::from_ptr(error.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            Err(Vst3Error::Runtime { reason })
        } else {
            Ok(raw)
        }
    }

    pub fn destroy(raw: *mut FloatVst3Handle) {
        if !raw.is_null() {
            // SAFETY: raw was returned by float_vst3_create and is owned by this wrapper.
            unsafe { float_vst3_destroy(raw) };
        }
    }

    pub fn latency_samples(raw: *mut FloatVst3Handle) -> u32 {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        unsafe { float_vst3_latency_samples(raw) }
    }

    pub fn restart_component(raw: *mut FloatVst3Handle) {
        if !raw.is_null() {
            unsafe { float_vst3_restart_component(raw) };
        }
    }

    pub fn clear_parameter_changes(raw: *mut FloatVst3Handle) {
        if !raw.is_null() {
            unsafe { float_vst3_clear_parameter_changes(raw) };
        }
    }

    pub fn add_parameter_change(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        sample_offset: i32,
        value: f64,
    ) {
        if !raw.is_null() {
            unsafe { float_vst3_add_parameter_change(raw, parameter_id, sample_offset, value) };
        }
    }

    pub fn clear_note_events(raw: *mut FloatVst3Handle) {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        unsafe { float_vst3_clear_note_events(raw) }
    }

    pub fn add_midi_event(
        raw: *mut FloatVst3Handle,
        sample_offset: i32,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> bool {
        // SAFETY: raw is live and the bridge copies this value into fixed storage.
        unsafe { float_vst3_add_midi_event(raw, sample_offset, status, data1, data2) != 0 }
    }

    #[cfg(test)]
    pub fn decode_midi_controller(status: u8, data1: u8, data2: u8) -> Option<(i16, f64)> {
        let mut controller = 0_i16;
        let mut normalized = 0.0_f64;
        // SAFETY: both output pointers reference live stack values for this call.
        let decoded = unsafe {
            float_vst3_decode_midi_controller(
                status,
                data1,
                data2,
                &mut controller,
                &mut normalized,
            )
        };
        (decoded != 0).then_some((controller, normalized))
    }

    pub fn get_parameter_count(raw: *mut FloatVst3Handle) -> i32 {
        if raw.is_null() {
            0
        } else {
            unsafe { float_vst3_get_parameter_count(raw) }
        }
    }

    pub fn get_parameter_info(
        raw: *mut FloatVst3Handle,
        index: i32,
    ) -> Option<FloatVst3ParameterInfo> {
        if raw.is_null() {
            return None;
        }
        let mut info = std::mem::MaybeUninit::<FloatVst3ParameterInfo>::uninit();
        let res = unsafe { float_vst3_get_parameter_info(raw, index, info.as_mut_ptr()) };
        if res == 1 {
            Some(unsafe { info.assume_init() })
        } else {
            None
        }
    }

    pub fn plain_to_normalized(raw: *mut FloatVst3Handle, parameter_id: u32, plain: f64) -> f64 {
        if raw.is_null() {
            plain
        } else {
            unsafe { float_vst3_plain_to_normalized(raw, parameter_id, plain) }
        }
    }

    pub fn normalized_to_plain(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        normalized: f64,
    ) -> f64 {
        if raw.is_null() {
            normalized
        } else {
            unsafe { float_vst3_normalized_to_plain(raw, parameter_id, normalized) }
        }
    }

    pub fn set_parameter_normalized(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        if unsafe { float_vst3_set_param(raw, parameter_id, value) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "set parameter failed".to_owned(),
            })
        }
    }

    pub fn process(
        raw: *mut FloatVst3Handle,
        input_left: &[f32],
        input_right: &[f32],
        output_left: &mut [f32],
        output_right: &mut [f32],
    ) -> Result<(), Vst3Error> {
        let frames = i32::try_from(input_left.len()).map_err(|_| Vst3Error::Runtime {
            reason: "block too large".to_owned(),
        })?;
        // SAFETY: slices are at least frames long and non-overlap requirements are owned by caller.
        if unsafe {
            float_vst3_process(
                raw,
                input_left.as_ptr(),
                input_right.as_ptr(),
                output_left.as_mut_ptr(),
                output_right.as_mut_ptr(),
                frames,
            )
        } == 1
        {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "process failed".to_owned(),
            })
        }
    }

    pub fn get_state(raw: *mut FloatVst3Handle) -> Result<Vec<u8>, Vst3Error> {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        let bytes = unsafe { float_vst3_get_state(raw) };
        if bytes.ptr.is_null() && bytes.len != 0 {
            return Err(Vst3Error::Runtime {
                reason: "getState allocation failed".to_owned(),
            });
        }
        let state = if bytes.len == 0 {
            Vec::new()
        } else {
            // SAFETY: the bridge returns an owned allocation with len bytes.
            unsafe { std::slice::from_raw_parts(bytes.ptr.cast::<u8>(), bytes.len) }.to_vec()
        };
        if !bytes.ptr.is_null() {
            // SAFETY: pointer was allocated by bridge and must be released through bridge.
            unsafe { float_vst3_free_bytes(bytes.ptr) };
        }
        Ok(state)
    }

    pub fn set_state(raw: *mut FloatVst3Handle, state: &[u8]) -> Result<(), Vst3Error> {
        let ptr = if state.is_empty() {
            ptr::null::<c_void>().cast::<c_uchar>()
        } else {
            state.as_ptr()
        };
        // SAFETY: state pointer is valid for len bytes for the duration of the call.
        if unsafe { float_vst3_set_state(raw, ptr, state.len()) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "setState failed".to_owned(),
            })
        }
    }

    pub fn create_view(raw: *mut FloatVst3Handle) -> *mut std::ffi::c_void {
        if raw.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { float_vst3_view_create(raw) }
        }
    }
}

#[cfg(not(float_vst3_sdk_bridge))]
mod ffi {
    use std::path::Path;

    use super::Vst3Error;

    pub enum FloatVst3Handle {}

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct FloatVst3ParameterInfo {
        pub id: u32,
        pub name: [std::os::raw::c_char; 128],
        pub title: [std::os::raw::c_char; 128],
        pub units: [std::os::raw::c_char; 128],
        pub step_count: std::os::raw::c_int,
        pub default_value: std::os::raw::c_double,
        pub flags: std::os::raw::c_int,
    }

    pub fn create(
        _path: &Path,
        _sample_rate: f64,
        _max_block: i32,
        _restart_flags: *mut u32,
    ) -> Result<*mut FloatVst3Handle, Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn destroy(_raw: *mut FloatVst3Handle) {}

    pub fn latency_samples(_raw: *mut FloatVst3Handle) -> u32 {
        0
    }

    pub fn restart_component(_raw: *mut FloatVst3Handle) {}

    pub fn set_parameter_normalized(
        _raw: *mut FloatVst3Handle,
        _parameter_id: u32,
        _value: f64,
    ) -> Result<(), Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn clear_parameter_changes(_raw: *mut FloatVst3Handle) {}
    pub fn add_parameter_change(
        _raw: *mut FloatVst3Handle,
        _parameter_id: u32,
        _sample_offset: i32,
        _value: f64,
    ) {
    }
    pub fn clear_note_events(_raw: *mut FloatVst3Handle) {}
    pub fn add_midi_event(
        _raw: *mut FloatVst3Handle,
        _sample_offset: i32,
        _status: u8,
        _data1: u8,
        _data2: u8,
    ) -> bool {
        false
    }
    #[cfg(test)]
    pub fn decode_midi_controller(status: u8, data1: u8, data2: u8) -> Option<(i16, f64)> {
        match status & 0xf0 {
            0xb0 => Some((i16::from(data1 & 0x7f), f64::from(data2 & 0x7f) / 127.0)),
            0xd0 => Some((128, f64::from(data1 & 0x7f) / 127.0)),
            0xe0 => Some((
                129,
                f64::from(u16::from(data1 & 0x7f) | (u16::from(data2 & 0x7f) << 7)) / 16_383.0,
            )),
            _ => None,
        }
    }
    pub fn get_parameter_count(_raw: *mut FloatVst3Handle) -> i32 {
        0
    }
    pub fn get_parameter_info(
        _raw: *mut FloatVst3Handle,
        _index: i32,
    ) -> Option<FloatVst3ParameterInfo> {
        None
    }
    pub fn plain_to_normalized(_raw: *mut FloatVst3Handle, _parameter_id: u32, plain: f64) -> f64 {
        plain
    }
    pub fn normalized_to_plain(
        _raw: *mut FloatVst3Handle,
        _parameter_id: u32,
        normalized: f64,
    ) -> f64 {
        normalized
    }

    pub fn process(
        _raw: *mut FloatVst3Handle,
        _input_left: &[f32],
        _input_right: &[f32],
        _output_left: &mut [f32],
        _output_right: &mut [f32],
    ) -> Result<(), Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn get_state(_raw: *mut FloatVst3Handle) -> Result<Vec<u8>, Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn set_state(_raw: *mut FloatVst3Handle, _state: &[u8]) -> Result<(), Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn create_view(_raw: *mut FloatVst3Handle) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }

    pub unsafe fn float_vst3_view_destroy(_view: *mut std::ffi::c_void) {}
    pub unsafe fn float_vst3_view_get_size(
        _view: *mut std::ffi::c_void,
        _width: *mut std::os::raw::c_int,
        _height: *mut std::os::raw::c_int,
    ) -> std::os::raw::c_int {
        0
    }
    pub unsafe fn float_vst3_view_on_size(
        _view: *mut std::ffi::c_void,
        _width: std::os::raw::c_int,
        _height: std::os::raw::c_int,
    ) -> std::os::raw::c_int {
        0
    }
    pub unsafe fn float_vst3_view_attached(
        _view: *mut std::ffi::c_void,
        _parent: *mut std::ffi::c_void,
        _platform_type: *const std::os::raw::c_char,
    ) -> std::os::raw::c_int {
        0
    }
    pub unsafe fn float_vst3_view_removed(_view: *mut std::ffi::c_void) -> std::os::raw::c_int {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_sdk_directory() {
        let temp = tempfile::tempdir().unwrap();
        let error = Vst3Sdk::from_root(temp.path()).unwrap_err();
        assert!(matches!(error, Vst3Error::SdkUnavailable { .. }));
    }

    #[test]
    fn pitch_bend_and_cc_decode_to_vst3_midi_mapping_parameters() {
        let (pitch_controller, pitch_value) =
            ffi::decode_midi_controller(0xE0, 0x7f, 0x7f).unwrap();
        assert_eq!(pitch_controller, 129);
        assert_eq!(pitch_value, 1.0);

        let (cc_controller, cc_value) = ffi::decode_midi_controller(0xB0, 64, 127).unwrap();
        assert_eq!(cc_controller, 64);
        assert_eq!(cc_value, 1.0);

        let (pressure_controller, pressure_value) =
            ffi::decode_midi_controller(0xD0, 99, 0).unwrap();
        assert_eq!(pressure_controller, 128);
        assert!((pressure_value - 99.0 / 127.0).abs() < f64::EPSILON);
    }

    #[test]
    fn sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured() {
        let Some(bundle) = sdk_bundle_or_skip("AGain", discover_again_bundle()) else {
            return;
        };
        let mut first = Vst3Processor::load(&bundle, 48_000.0, 128, std::ptr::null_mut()).unwrap();
        first.set_parameter_normalized(0, 0.25).unwrap();
        let input = [0.5_f32; 128];
        let mut first_left = [0.0_f32; 128];
        let mut first_right = [0.0_f32; 128];
        first
            .process(&input, &input, &mut first_left, &mut first_right)
            .unwrap();
        assert!(
            first_left
                .iter()
                .all(|sample| (*sample - 0.125).abs() < 1.0e-6)
        );

        let state = first.state().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let state_ref = float_persist::store_plugin_state(temp.path(), &state).unwrap();
        let loaded = float_persist::load_plugin_state(temp.path(), &state_ref).unwrap();
        assert_eq!(loaded, state);

        let mut second = Vst3Processor::load(&bundle, 48_000.0, 128, std::ptr::null_mut()).unwrap();
        second.set_state(&loaded).unwrap();
        let mut second_left = [0.0_f32; 128];
        let mut second_right = [0.0_f32; 128];
        second
            .process(&input, &input, &mut second_left, &mut second_right)
            .unwrap();
        assert_eq!(first_left, second_left);
        assert_eq!(first_right, second_right);
    }

    #[test]
    fn sdk_latency_query_uses_real_get_latency_samples_when_bundle_is_configured() {
        let Some(hostchecker) = sdk_bundle_or_skip("host-checker", discover_hostchecker_bundle())
        else {
            return;
        };
        let processor =
            Vst3Processor::load(&hostchecker, 48_000.0, 128, std::ptr::null_mut()).unwrap();
        assert_eq!(processor.latency_samples(), 0);

        if let Some(adelay) = sdk_bundle_or_skip("ADelay", discover_adelay_bundle()) {
            let adelay = Vst3Processor::load(&adelay, 48_000.0, 128, std::ptr::null_mut()).unwrap();
            assert_eq!(adelay.latency_samples(), 0);
        }
    }
}
