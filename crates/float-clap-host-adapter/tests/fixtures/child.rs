//! Isolated test cdylib. Not part of any shipping Cargo target.
//! Safety: callbacks below are called only by the adapter under CLAP's ABI:
//! host lives through destroy, process buffers/events through the call, output
//! structs are writable, and tests park audio before touching instance data.
use clap_sys::{
    entry::*,
    events::*,
    ext::{audio_ports::*, latency::*, note_ports::*, params::*, render::*, state::*},
    factory::plugin_factory::*,
    host::*,
    plugin::*,
    process::*,
    stream::*,
    version::*,
};
use std::{
    ffi::{CStr, c_char, c_void},
    ptr::{addr_of, null},
};
const fn descriptor(id: &'static CStr) -> clap_plugin_descriptor {
    clap_plugin_descriptor {
        clap_version: CLAP_VERSION,
        id: id.as_ptr(),
        name: id.as_ptr(),
        vendor: null(),
        url: null(),
        manual_url: null(),
        support_url: null(),
        version: null(),
        description: null(),
        features: null(),
    }
}
// Engine builds need a non-unity default without sending parameter edits.
static SHORT_RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RESTARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const LOG: Option<&str> = option_env!("FLOAT_TEST_CLAP_LOG");
const DEFAULT_DB: f64 = if LOG.is_some() { -6.0 } else { 0.0 };
const SYNTH_FEATURES: [*const c_char; 2] = [c"instrument".as_ptr(), null()];
static IDS: [clap_plugin_descriptor; 25] = [
    descriptor(c"test.gain"),
    descriptor(c"test.delay"),
    clap_plugin_descriptor {
        features: SYNTH_FEATURES.as_ptr(),
        ..descriptor(c"test.synth")
    },
    descriptor(c"test.basic"),
    descriptor(c"test.abort"),
    descriptor(c"test.midi"),
    descriptor(c"test.wide"),
    descriptor(c"test.aux"),
    descriptor(c"test.flood"),
    descriptor(c"test.nomain"),
    descriptor(c"test.latemain"),
    descriptor(c"test.gesture"),
    descriptor(c"test.clock"),
    descriptor(c"test.hang"),
    descriptor(c"test.slow"),
    descriptor(c"test.mainq"),
    descriptor(c"test.park"),
    descriptor(c"test.restart"),
    descriptor(c"test.badports"),
    descriptor(c"test.initial"),
    descriptor(c"test.renderabort"),
    descriptor(c"test.renderhang"),
    descriptor(c"test.reject"),
    descriptor(c"test.savehang"),
    descriptor(c"test.busy"),
];
/// Set by work that `test.mainq` posts from the audio thread to the main queue.
static MAIN_RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "macos")]
mod main_queue {
    use std::{ffi::c_void, sync::atomic::Ordering};
    #[repr(C)]
    pub struct Queue([u8; 0]);
    extern "C" {
        pub static _dispatch_main_q: Queue;
        pub fn dispatch_async_f(
            q: *const Queue,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }
    pub extern "C" fn ran(_: *mut c_void) {
        super::MAIN_RAN.store(true, Ordering::Release)
    }
}
struct Data {
    abort: bool,
    host: *const clap_host,
    offline: bool,
    starts: u32,
    stops: u32,
    /// f64 bits. Main reads the value while audio writes it.
    db: std::sync::atomic::AtomicU64,
    wide: Option<[std::sync::atomic::AtomicU64; 300]>,
    voice: f32,
    count_voices: bool,
    tail: u32,
    delay: usize,
    pending: u8,
    ring: [[f32; 64]; 2],
    pos: usize,
}
// SAFETY: create installs exactly one Data per plugin. Main and audio do not
// call this at the same time; destroy reclaims both allocations once.
unsafe fn data<'a>(p: *const clap_plugin) -> &'a mut Data {
    &mut *(*p).plugin_data.cast::<Data>()
}
// SAFETY: as above. Only the atomic field is borrowed, so main may read the
// gain while audio holds the rest of Data.
unsafe fn db<'a>(p: *const clap_plugin) -> &'a std::sync::atomic::AtomicU64 {
    &*addr_of!((*(*p).plugin_data.cast::<Data>()).db)
}
unsafe fn gain(p: *const clap_plugin) -> f64 {
    f64::from_bits(db(p).load(std::sync::atomic::Ordering::Relaxed))
}
unsafe fn id(p: *const clap_plugin) -> &'static CStr {
    CStr::from_ptr((*(*p).desc).id)
}
unsafe extern "C" fn create(
    _: *const clap_plugin_factory,
    host: *const clap_host,
    name: *const c_char,
) -> *const clap_plugin {
    let Some(desc) = IDS
        .iter()
        .find(|d| CStr::from_ptr(d.id) == CStr::from_ptr(name))
    else {
        return null();
    };
    eprintln!("fixture: create {}", CStr::from_ptr(name).to_string_lossy());
    let mut abort = true;
    if let Some(root) = LOG {
        use std::io::Write;
        let id = CStr::from_ptr(name).to_str().unwrap();
        if id == "test.busy" {
            if let Some(path) = std::env::args_os().skip_while(|s| s != "--audio-shm").nth(1) {
                let record = std::path::Path::new(root).join(format!("{}.shm", std::process::id()));
                std::fs::write(record, path.to_string_lossy().as_bytes()).unwrap();
            }
        }
        let log = std::path::Path::new(root).join(format!("{id}.pid"));
        // Only the first incarnation crashes; explicit retry restores sound.
        abort = !log.exists();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(log)
            .unwrap();
        // One write per line: children started together share this file.
        file.write_all(format!("{}\n", std::process::id()).as_bytes())
            .unwrap();
        if id == "test.gain" && marker("fail-mixed-start") {
            std::process::exit(42);
        }
    }
    let d = Data {
        abort,
        host,
        offline: false,
        starts: 0,
        stops: 0,
        db: std::sync::atomic::AtomicU64::new(DEFAULT_DB.to_bits()),
        wide: marker("mixed-budget").then(|| std::array::from_fn(|_| {
            std::sync::atomic::AtomicU64::new(0)
        })),
        voice: 0.,
        count_voices: marker("count-voices"),
        tail: 0,
        delay: 0,
        pending: 37,
        ring: [[0.; 64]; 2],
        pos: 0,
    };
    Box::into_raw(Box::new(clap_plugin {
        desc,
        plugin_data: Box::into_raw(Box::new(d)).cast(),
        init: Some(ok),
        destroy: Some(destroy),
        activate: Some(activate),
        deactivate: Some(deactivate),
        start_processing: Some(ok),
        stop_processing: Some(noop),
        reset: Some(reset),
        process: Some(process),
        get_extension: Some(extension),
        on_main_thread: Some(noop),
    }))
}
unsafe extern "C" fn destroy(p: *const clap_plugin) {
    let plugin = Box::from_raw(p.cast_mut());
    drop(Box::from_raw(plugin.plugin_data.cast::<Data>()));
}
unsafe extern "C" fn ok(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn noop(_: *const clap_plugin) {}
unsafe extern "C" fn reset(p: *const clap_plugin) {
    let d = data(p);
    if let Some(root) = LOG.map(std::path::Path::new) {
        if root.join("hold-reset").exists() {
            std::fs::write(root.join("reset-entered"), []).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while root.join("hold-reset").exists() && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
    d.ring = [[0.; 64]; 2];
    d.pos = 0;
    d.voice = 0.;
    d.tail = 0;
    // A reset before the first process loses the staged preset. Warmup
    // alone must not substitute for committing it before the export reset.
    if id(p) == c"test.synth" && d.pending == 42 {
        d.pending = 37;
    }
}
unsafe extern "C" fn deactivate(p: *const clap_plugin) {
    data(p).stops += 1;
}
unsafe extern "C" fn activate(p: *const clap_plugin, _: f64, _: u32, _: u32) -> bool {
    if id(p) == c"test.slow" && !data(p).offline {
        std::thread::sleep(std::time::Duration::from_secs(10));
    }
    if id(p) == c"test.delay" && marker("hold-activate") {
        std::fs::write(std::path::Path::new(LOG.unwrap()).join("activating"), []).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while marker("hold-activate") && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    reset(p);
    let d = data(p);
    d.starts += 1;

    if id(p) == c"test.busy" && d.starts > 1 {
        if d.pending == 19 {
            loop {
                std::thread::park();
            }
        }
        if d.pending == 21 {
            SHORT_RESTART.store(true, std::sync::atomic::Ordering::Release);
            std::thread::sleep(std::time::Duration::from_millis(480));
        } else if let Some(root) = LOG {
            let root = std::path::Path::new(root);
            std::fs::write(root.join("restarting"), []).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !root.join("resume").exists() && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1300));
        }
    }
    if id(p) == c"test.initial" && d.starts == 1 {
        d.pending = 13;
        (*d.host).request_restart.unwrap()(d.host);
    }
    d.delay = d.pending.into();
    if matches!(id(p).to_bytes(), b"test.delay" | b"test.restart") {
        let h = d.host;
        let ext =
            (*h).get_extension.unwrap()(h, CLAP_EXT_LATENCY.as_ptr()).cast::<clap_host_latency>();
        if !ext.is_null() {
            (*ext).changed.unwrap()(h)
        }
    }
    true
}
unsafe extern "C" fn latency(p: *const clap_plugin) -> u32 {
    data(p).delay as u32
}
unsafe extern "C" fn save(p: *const clap_plugin, s: *const clap_ostream) -> bool {
    if let Some(root) = LOG.map(std::path::Path::new) {
        std::fs::write(root.join("saved"), std::process::id().to_string()).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while root.join("hold-save").exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    if id(p) == c"test.savehang" {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    if id(p) == c"test.park" && !quiet() {
        return false;
    }
    if id(p) == c"test.gain" {
        if LOG.is_some_and(|dir|std::path::Path::new(dir).join("fail-save").exists()){return false;}
        let bytes = gain(p).to_le_bytes();
        if (*s).write.unwrap()(s, bytes.as_ptr().cast(), 8) != 8 {
            return false;
        }
        return data(p).wide.as_ref().is_none_or(|wide| wide.iter().all(|value| {
            let bytes = value.load(std::sync::atomic::Ordering::Relaxed).to_le_bytes();
            (*s).write.unwrap()(s, bytes.as_ptr().cast(), 8) == 8
        }));
    }
    (*s).write.unwrap()(s, addr_of!(data(p).pending).cast(), 1) == 1
}
unsafe extern "C" fn load(p: *const clap_plugin, s: *const clap_istream) -> bool {
    if id(p) == c"test.park" {
        return quiet();
    }
    if id(p) == c"test.gain" {
        if marker("reject-mixed-load") { return false; }
        if marker("touch-during-mixed-load") {
            let path = std::path::Path::new(LOG.unwrap()).join("fixture.clap");
            let mut options = std::fs::OpenOptions::new();
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.access_mode(0x100);
            }
            #[cfg(not(windows))]
            options.write(true);
            options.open(path).unwrap().set_modified(
                std::time::SystemTime::now() + std::time::Duration::from_secs(120),
            ).unwrap();
        }
        let mut bytes = [0u8; 8];
        if (*s).read.unwrap()(s, bytes.as_mut_ptr().cast(), 8) != 8 {
            return false;
        }
        let db = f64::from_le_bytes(bytes);
        if !(-24.0..=24.0).contains(&db) {
            return false;
        }
        self::db(p).store(db.to_bits(), std::sync::atomic::Ordering::Relaxed);
        if let Some(wide) = &data(p).wide {
            for (i, value) in wide.iter().enumerate() {
                let n = (*s).read.unwrap()(s, bytes.as_mut_ptr().cast(), 8);
                if i == 0 && n == 0 { break; } // Seed blobs can contain just the primary gain.
                if n != 8 { return false; }
                value.store(u64::from_le_bytes(bytes), std::sync::atomic::Ordering::Relaxed);
            }
        }
        return true;
    }
    let mut n = 0u8;
    if (*s).read.unwrap()(s, (&mut n as *mut u8).cast(), 1) != 1 || !(1..=64).contains(&n) {
        return false;
    }
    let d = data(p);
    d.pending = n;
    if id(p) == c"test.synth" {
        return true;
    }
    if id(p) == c"test.busy" {
        // Apply the new preset on the first audio block, not inside load.
        d.db.store((-6f64).to_bits(), std::sync::atomic::Ordering::Relaxed);
        return true;
    }
    let h = d.host;
    (*h).request_restart.unwrap()(h);
    (*h).request_process.unwrap()(h);
    (*h).request_callback.unwrap()(h);
    true
}
unsafe extern "C" fn audio_count(p: *const clap_plugin, input: bool) -> u32 {
    match id(p).to_bytes() {
        b"test.midi" => 0,
        b"test.synth" if input => 0,
        b"test.aux" | b"test.latemain" if input => 2,
        _ => 1,
    }
}
unsafe extern "C" fn audio_get(
    p: *const clap_plugin,
    i: u32,
    input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    if i >= audio_count(p, input) {
        return false;
    }
    info.write(clap_audio_port_info {
        id: i,
        name: [0; 256],
        flags: match (id(p).to_bytes(), input) {
            (b"test.nomain", true) => 0,
            (b"test.latemain", true) if i == 1 => CLAP_AUDIO_PORT_IS_MAIN,
            (b"test.latemain", true) => 0,
            _ if i == 0 => CLAP_AUDIO_PORT_IS_MAIN,
            _ => 0,
        },
        channel_count: if id(p) == c"test.wide" || (id(p) == c"test.badports" && data(p).stops > 0)
        {
            6
        } else if i == 1 {
            1
        } else {
            2
        },
        port_type: null(),
        in_place_pair: u32::MAX,
    });
    true
}
unsafe extern "C" fn note_count(_: *const clap_plugin, input: bool) -> u32 {
    input.into()
}
unsafe extern "C" fn note_get(
    p: *const clap_plugin,
    i: u32,
    input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    if i != 0 || !input {
        return false;
    }
    info.write(clap_note_port_info {
        id: 42,
        name: [0; 256],
        supported_dialects: CLAP_NOTE_DIALECT_CLAP
            | if id(p) == c"test.gain" {
                CLAP_NOTE_DIALECT_MIDI
            } else {
                0
            },
        preferred_dialect: CLAP_NOTE_DIALECT_CLAP,
    });
    true
}
fn parameter_count() -> u32 {
    if marker("mixed-budget") {
        300
    } else if marker("many") {
        260
    } else {
        3
    }
}
unsafe extern "C" fn param_count(_: *const clap_plugin) -> u32 {
    parameter_count()
}
unsafe extern "C" fn param_get(_: *const clap_plugin, i: u32, info: *mut clap_param_info) -> bool {
    if i >= parameter_count() {
        return false;
    }
    // SAFETY: all fields are C numbers, byte arrays or nullable cookie.
    let mut x: clap_param_info = std::mem::zeroed();
    x.id = 7 + i;
    x.default_value = DEFAULT_DB;
    x.min_value = -24.;
    x.max_value = 24.;
    x.flags = match i {
        0 if RESTARTED.load(std::sync::atomic::Ordering::Acquire) => 0,
        0 => CLAP_PARAM_IS_AUTOMATABLE,
        1 => CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_STEPPED,
        2 if LOG.is_some() => CLAP_PARAM_IS_STEPPED,
        _ => CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
    };
    x.name[0] = if i == 0 { 71 } else { 77 };
    info.write(x);
    true
}
unsafe extern "C" fn extension(p: *const clap_plugin, name: *const c_char) -> *const c_void {
    match (CStr::from_ptr(name).to_bytes(), id(p).to_bytes()) {
        (b"clap.audio-ports", _) => addr_of!(AUDIO).cast(),
        (b"clap.note-ports", b"test.synth" | b"test.midi" | b"test.flood" | b"test.gain") => {
            addr_of!(NOTES).cast()
        }
        (b"clap.render", b"test.gain") if marker("render") => addr_of!(RENDER).cast(),
        (b"clap.state", b"test.synth") if marker("preset") => addr_of!(STATE).cast(),
        (b"clap.params", b"test.synth") if marker("synth-param") => addr_of!(PARAMS).cast(),
        (b"clap.params", b"test.gain" | b"test.busy") => addr_of!(PARAMS).cast(),
        (b"clap.latency", b"test.delay" | b"test.restart" | b"test.initial") => {
            addr_of!(LATENCY).cast()
        }
        (
            b"clap.render",
            b"test.slow" | b"test.renderabort" | b"test.renderhang" | b"test.reject",
        ) => addr_of!(RENDER).cast(),
        (
            b"clap.state",
            b"test.delay" | b"test.gain" | b"test.park" | b"test.savehang" | b"test.busy",
        ) => addr_of!(STATE).cast(),
        _ => null(),
    }
}
// One test.park instance per child. Independent atomic probe, no Data borrow across sleep.
static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn quiet() -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    let before = CALLS.load(SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(750));
    CALLS.load(SeqCst) == before
}
unsafe extern "C" fn value(p: *const clap_plugin, key: u32, out: *mut f64) -> bool {
    if key == 7 && SHORT_RESTART.load(std::sync::atomic::Ordering::Acquire) {
        std::thread::sleep(std::time::Duration::from_millis(510));
    }
    if key == 9 && marker("abort-value") { std::process::abort(); }
    if key == 9 && marker("reject-value") {
        return false;
    }
    if id(p) == c"test.busy" && key == 9 {
        loop {
            std::thread::park();
        }
    }
    if id(p) == c"test.busy" && key == 8 {
        // How many blocks audio processed while main was inside this call.
        use std::sync::atomic::Ordering::SeqCst;
        let before = CALLS.load(SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(100));
        out.write(f64::from(CALLS.load(SeqCst) - before));
        return true;
    }
    let wide = &*addr_of!((*(*p).plugin_data.cast::<Data>()).wide);
    if let Some(value) = wide.as_ref().and_then(|wide| {
        (key > 8).then(|| wide.get((key - 7) as usize)).flatten()
    }) {
        out.write(f64::from_bits(value.load(std::sync::atomic::Ordering::Relaxed)));
        return true;
    }
    // SAFETY: the host supplies one writable f64. Audio may be running.
    out.write(match key {
        7 | 9..=266 => gain(p),
        8 => 1.,
        _ => return false,
    });
    true
}
unsafe extern "C" fn render(p: *const clap_plugin, mode: clap_plugin_render_mode) -> bool {
    match id(p).to_bytes() {
        b"test.renderabort" => std::process::abort(),
        b"test.renderhang" => loop {
            std::thread::park()
        },
        b"test.reject" => false,
        _ => {
            if id(p) == c"test.gain" {
                if data(p).starts != 0 || mode != CLAP_RENDER_OFFLINE || marker("reject") {
                    return false;
                }
                std::fs::write(
                    std::path::Path::new(LOG.unwrap()).join("offline"),
                    std::process::id().to_string(),
                )
                .unwrap();
            }
            data(p).offline = mode == CLAP_RENDER_OFFLINE;
            true
        }
    }
}
fn marker(name: &str) -> bool {
    LOG.is_some_and(|root| std::path::Path::new(root).join(name).exists())
}
extern "C" fn hard(_: *const clap_plugin) -> bool {
    marker("hard")
}
static RENDER: clap_plugin_render = clap_plugin_render {
    has_hard_realtime_requirement: Some(hard),
    set: Some(render),
};
static AUDIO: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(audio_count),
    get: Some(audio_get),
};
static NOTES: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(note_count),
    get: Some(note_get),
};
static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(param_count),
    get_info: Some(param_get),
    get_value: Some(value),
    value_to_text: None,
    text_to_value: None,
    flush: None,
};
static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency) };
static STATE: clap_plugin_state = clap_plugin_state {
    save: Some(save),
    load: Some(load),
};
unsafe extern "C" fn process(
    p: *const clap_plugin,
    block: *const clap_process,
) -> clap_process_status {
    let kind = id(p).to_bytes();
    let b = &*block;
    if b.audio_inputs_count != audio_count(p, true) || b.audio_outputs_count != 1 {
        return CLAP_PROCESS_ERROR;
    }
    #[cfg(target_os = "macos")]
    if kind == b"test.mainq" && b.steady_time == 0 {
        // SAFETY: the main queue is a process-wide static and `ran` takes no context.
        main_queue::dispatch_async_f(
            addr_of!(main_queue::_dispatch_main_q),
            std::ptr::null_mut(),
            main_queue::ran,
        );
    }
    if LOG.is_some() && kind == b"test.basic" && b.frames_count == 127 {
        std::thread::sleep(std::time::Duration::from_millis(180));
    }
    if kind == b"test.hang" || (kind == b"test.gain" && !data(p).offline && marker("live-hang")) {
        loop {
            std::thread::park();
        }
    }
    if kind == b"test.abort" && data(p).abort {
        eprintln!("fixture: abort in process");
        std::process::abort()
    }
    if kind == b"test.gesture" {
        // Begin and end fill the test capacity of two. The SysEx between them
        // must be refused without turning into an overflow.
        let header = |type_, size: usize| clap_event_header {
            size: size as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_,
            flags: 0,
        };
        let gesture = |type_| clap_event_param_gesture {
            header: header(type_, std::mem::size_of::<clap_event_param_gesture>()),
            param_id: 7,
        };
        let begin = gesture(CLAP_EVENT_PARAM_GESTURE_BEGIN);
        let end = gesture(CLAP_EVENT_PARAM_GESTURE_END);
        let sysex = clap_event_midi_sysex {
            header: header(
                CLAP_EVENT_MIDI_SYSEX,
                std::mem::size_of::<clap_event_midi_sysex>(),
            ),
            port_index: 0,
            buffer: null(),
            size: 0,
        };
        let push = (*b.out_events).try_push.unwrap();
        let accepted = [
            push(b.out_events, &begin.header),
            push(b.out_events, &sysex.header),
            push(b.out_events, &end.header),
        ];
        if accepted != [true, false, true] {
            return CLAP_PROCESS_ERROR;
        }
    }
    let d = data(p);
    if matches!(kind, b"test.park" | b"test.busy") {
        CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    if kind == b"test.gain" && d.starts > 1 && marker("hold-activate") {
        std::fs::write(std::path::Path::new(LOG.unwrap()).join("after-restart"), []).unwrap();
    }
    if kind == b"test.synth" && d.pending == 42 {
        d.delay = 42;
    }
    if d.offline
        && kind == b"test.gain"
        && d.starts == 1
        && marker("lose-lane")
        && !RESTARTED.swap(true, std::sync::atomic::Ordering::AcqRel)
    {
        (*d.host).request_restart.unwrap()(d.host);
    }
    if kind == b"test.busy" && d.pending == 42 {
        d.db.store((-9f64).to_bits(), std::sync::atomic::Ordering::Relaxed);
        d.pending = 37;
    }
    // A loaded preset (61) or a short live block requests a slow restart.
    if ((kind == b"test.busy" && (d.pending == 61 || matches!(b.frames_count, 17 | 19 | 21)))
        || (LOG.is_some() && kind == b"test.gain" && b.frames_count == 23))
        && d.starts == 1
    {
        if kind == b"test.gain" {
            RESTARTED.store(true, std::sync::atomic::Ordering::Release);
        }
        d.pending = b.frames_count as u8;
        (*d.host).request_restart.unwrap()(d.host);
    }
    // A short control block triggers a real request_restart without state I/O.
    if (matches!(kind, b"test.restart" | b"test.badports")
        || (LOG.is_some() && kind == b"test.delay" && b.frames_count == 17))
        && d.pending == 37
    {
        d.pending = 13;
        (*d.host).request_restart.unwrap()(d.host);
    }
    if kind == b"test.slow" {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let events = &*b.in_events;
    let mut index = 0;
    for frame in 0..b.frames_count as usize {
        while index < events.size.unwrap()(events) {
            let event = events.get.unwrap()(events, index);
            if (*event).time as usize != frame {
                break;
            }
            index += 1;
            match (*event).type_ {
                CLAP_EVENT_PARAM_VALUE => {
                    let event = &*event.cast::<clap_event_param_value>();
                    let cell = match &d.wide {
                        Some(wide) if event.param_id > 8 => &wide[(event.param_id - 7) as usize],
                        _ => &d.db,
                    };
                    cell.store(event.value.to_bits(), std::sync::atomic::Ordering::Relaxed);
                }
                // Expose duplicate attacks and a release tail that only reset can cut short.
                CLAP_EVENT_NOTE_ON if d.count_voices => d.voice += 0.5,
                CLAP_EVENT_NOTE_OFF if d.count_voices && d.voice > 0. => {
                    d.voice -= 0.5;
                    d.tail = 64;
                }
                CLAP_EVENT_NOTE_ON => d.voice = 0.5,
                CLAP_EVENT_NOTE_OFF => d.voice = 0.,
                _ => (),
            }
            if kind == b"test.flood" {
                for _ in 0..3 {
                    (*b.out_events).try_push.unwrap()(b.out_events, event);
                }
            }
        }
        // SAFETY: accepted layouts have a stereo main output and, except for synth,
        // stereo input; the aux fixture adds one mono input. Access only this frame.
        for ch in 0..2 {
            let x = if kind == b"test.synth" {
                if d.delay == 42 {
                    d.voice * 0.5
                } else {
                    d.voice
                }
            } else {
                *(*(*b.audio_inputs).data32.add(ch)).add(frame)
            };
            // Leave the restart pump time to run before the last musical block.
            if d.offline && frame == 0 && ch == 0 && x != 0. && marker("lose-in-audio") {
                if !RESTARTED.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    (*d.host).request_restart.unwrap()(d.host);
                }
                if d.starts == 1 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                } else if !marker("restarted-in-audio") {
                    std::fs::write(
                        std::path::Path::new(LOG.unwrap()).join("restarted-in-audio"),
                        [],
                    )
                    .unwrap();
                }
            }
            if d.offline && frame == 0 && ch == 0 && x != 0. && marker("fault") {
                std::fs::write(std::path::Path::new(LOG.unwrap()).join("in-audio"), []).unwrap();
                if marker("crash") {
                    std::process::abort();
                }
                while marker("fault") {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            let y = match kind {
                b"test.slow" => x + d.offline as u8 as f32,
                b"test.restart" | b"test.initial" => (10 * d.starts + d.stops) as f32,
                b"test.abort" if LOG.is_some() => -x,
                b"test.synth" => {
                    let db = f64::from_bits(d.db.load(std::sync::atomic::Ordering::Relaxed));
                    let x = if d.tail > 0 { x + 0.125 } else { x };
                    x * 10f32.powf((db - DEFAULT_DB) as f32 / 20.)
                }
                b"test.gain" => {
                    let db = f64::from_bits(d.db.load(std::sync::atomic::Ordering::Relaxed));
                    let trim = d.wide.as_ref().map_or(0., |wide| {
                        f64::from_bits(wide[2].load(std::sync::atomic::Ordering::Relaxed))
                    });
                    x * 10f32.powf((db + trim) as f32 / 20.)
                }
                b"test.delay" => std::mem::replace(&mut d.ring[ch][d.pos], x),
                b"test.aux" => x + *(*(*b.audio_inputs.add(1)).data32).add(frame),
                b"test.clock" => b.steady_time as f32,
                b"test.mainq" => MAIN_RAN.load(std::sync::atomic::Ordering::Acquire) as u8 as f32,
                _ => x,
            };
            *(*(*b.audio_outputs).data32.add(ch)).add(frame) = y;
        }
        d.tail = d.tail.saturating_sub(1);
        d.pos = (d.pos + 1) % d.delay;
    }
    if kind == b"test.clock" && b.frames_count == 3 {
        return CLAP_PROCESS_ERROR;
    }
    CLAP_PROCESS_CONTINUE
}
unsafe extern "C" fn count(_: *const clap_plugin_factory) -> u32 {
    IDS.len() as u32
}
unsafe extern "C" fn at(_: *const clap_plugin_factory, i: u32) -> *const clap_plugin_descriptor {
    IDS.get(i as usize).map_or(null(), |d| d)
}
static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(count),
    get_plugin_descriptor: Some(at),
    create_plugin: Some(create),
};
unsafe extern "C" fn factory(name: *const c_char) -> *const c_void {
    if CStr::from_ptr(name) == CLAP_PLUGIN_FACTORY_ID {
        addr_of!(FACTORY).cast()
    } else {
        null()
    }
}
unsafe extern "C" fn init(_: *const c_char) -> bool {
    true
}
unsafe extern "C" fn deinit() {}
#[no_mangle]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(init),
    deinit: Some(deinit),
    get_factory: Some(factory),
};
