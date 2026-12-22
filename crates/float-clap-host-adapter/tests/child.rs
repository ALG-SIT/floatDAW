//! External child adapter: load an actual cdylib, never a production plugin.
use float_clap_host_adapter::{child::*, scan_clap_binary};
use std::{
    alloc::{GlobalAlloc, Layout as AllocLayout, System},
    cell::Cell,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

// Count only this test thread, so parallel fixture loading cannot interfere.
thread_local! {static COUNTS:Cell<Option<(usize,usize)>>=const{Cell::new(None)};}
struct Audit;
// SAFETY: forward unmodified requests to System; TLS contains only counters.
unsafe impl GlobalAlloc for Audit {
    unsafe fn alloc(&self, l: AllocLayout) -> *mut u8 {
        COUNTS.with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a + 1, d)))
            }
        });
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: AllocLayout) {
        COUNTS.with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a, d + 1)))
            }
        });
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static AUDIT: Audit = Audit;
fn fixture() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let deps = exe.parent().unwrap();
        let dir = deps.join(format!("child-fixture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fixture.clap");
        // Use the adapter's already compiled ABI types rather than duplicating
        // layouts in test code. A target can contain older toolchain builds too.
        let mut libs: Vec<_> = std::fs::read_dir(deps)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("libclap_sys-")
                    && p.extension().is_some_and(|e| e == "rlib")
            })
            .collect();
        libs.sort_by_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
        let mut errors = String::new();
        for lib in libs {
            let out = Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2021", "--crate-type=cdylib", "--extern"])
                .arg(format!("clap_sys={}", lib.display()))
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/child.rs"
                ))
                .arg("-o")
                .arg(&path)
                .output()
                .unwrap();
            if out.status.success() {
                return path;
            }
            errors.push_str(&String::from_utf8_lossy(&out.stderr));
        }
        panic!("no usable clap_sys rlib in {}: {errors}", deps.display())
    })
}
fn open(id: &str) -> ChildClapInstance {
    ChildClapInstance::open(fixture(), id).unwrap()
}
fn activate(m: &mut ChildClapInstance) -> Stopped {
    m.activate(48000., 128, 2).unwrap()
}
fn start(s: Stopped) -> ChildClapProcessor {
    s.start().unwrap_or_else(|_| panic!("start failed"))
}
const ONE: [f32; 128] = [1.; 128];
#[test]
fn exact_id() {
    if std::env::var_os("FLOAT_TEST_EXACT_CHILD").is_none() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "exact_id", "--nocapture"])
            .env("FLOAT_TEST_EXACT_CHILD", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        let creates: Vec<_> = stderr
            .lines()
            .filter(|line| line.starts_with("fixture: create"))
            .collect();
        assert_eq!(creates, ["fixture: create test.delay"]);
        return;
    }
    assert_eq!(scan_clap_binary(fixture()).unwrap().descriptors.len(), 13);
    for (id, why) in [
        ("", "empty descriptor ID"),
        ("  ", "empty descriptor ID"),
        ("test.Gain", "descriptor ID not found"),
        ("absent", "descriptor ID not found"),
    ] {
        assert_eq!(ChildClapInstance::open(fixture(), id).err(), Some(why));
    }
    let mut m = open("test.delay");
    assert_eq!(m.save().unwrap(), [37]);
    assert!(m.load(&[0]).is_err());
    assert_eq!(m.save().unwrap(), [37]);
}
#[test]
fn synth_offsets() {
    let mut m = open("test.synth");
    let s = activate(&mut m);
    assert!(s.layout().inputs.is_empty());
    assert_eq!(s.layout().note_inputs[0].id, 42);
    let mut p = start(s);
    p.process(
        23,
        &[],
        &[
            Input::Note(3, 0, 0, 64, Some(1.)),
            Input::Note(17, 0, 0, 64, None),
        ],
    )
    .unwrap();
    for ch in 0..2 {
        let y = p.output(0, ch);
        assert_eq!(y[..3], [0.; 3]);
        assert_eq!(y[3..17], [0.5; 14]);
        assert_eq!(y[17..23], [0.; 6]);
    }
    p.process(1, &[], &[Input::Note(0, 0, 0, 60, Some(1.))])
        .unwrap();
    p.reset();
    p.process(1, &[], &[]).unwrap();
    assert_eq!(p.output(0, 0)[0], 0.);
    m.deactivate(p.stop()).unwrap();
}
#[test]
fn plain_gain() {
    let mut m = open("test.gain");
    let s = activate(&mut m);
    let params = &s.layout().params;
    let g = &params[0];
    assert_eq!((g.id, g.min, g.max, g.default), (7, -24., 24., 0.));
    assert!(g.automatable && !g.readonly && !g.stepped);
    assert!(params[1].readonly && params[1].stepped && !params[1].automatable);
    let mut p = start(s);
    for (id, value) in [(8, 1.), (7, 25.), (7, f64::NAN), (42, 0.)] {
        assert!(
            p.process(128, &[&ONE, &ONE], &[Input::Param(0, id, value)])
                .is_err()
        );
    }
    p.process(
        128,
        &[&ONE, &ONE],
        &[Input::Param(8, 7, -20.), Input::Param(64, 7, 20.)],
    )
    .unwrap();
    for ch in 0..2 {
        for (i, x) in p.output(0, ch).iter().enumerate() {
            let expected = if i < 8 {
                1.
            } else if i < 64 {
                0.1
            } else {
                10.
            };
            assert!((x - expected).abs() < 1e-5);
        }
    }
    m.deactivate(p.stop()).unwrap();
}
#[test]
fn delay_restart() {
    let mut m = open("test.delay");
    let mut impulse = [0.; 128];
    impulse[0] = 1.;
    for n in [37, 13] {
        let s = activate(&mut m);
        assert_eq!(s.layout().latency, n);
        assert!(m.take_requests().latency());
        let mut p = start(s);
        p.process(128, &[&impulse, &impulse], &[]).unwrap();
        for ch in 0..2 {
            let mut expected = [0.; 128];
            expected[n as usize] = 1.;
            assert_eq!(p.output(0, ch), expected);
        }
        let token = p.stop();
        if n == 37 {
            m.load(&[13]).unwrap();
            assert_eq!(m.save().unwrap(), [13]);
            let r = m.take_requests();
            assert!(r.restart() && r.process() && r.callback());
            m.callback();
            assert!(!m.take_requests().restart());
        }
        m.deactivate(token).unwrap();
    }
}
#[test]
fn stopped_roundtrip() {
    let mut m = open("test.aux");
    let s = activate(&mut m);
    assert_eq!(s.layout().inputs[1].channels, 1);
    let s = std::thread::spawn(move || {
        let mut p = start(s);
        p.process(8, &[&ONE, &ONE, &ONE], &[]).unwrap();
        assert_eq!(p.output(0, 0)[..8], [2.; 8]);
        p.reset();
        p.process(7, &[&ONE, &ONE], &[]).unwrap();
        assert_eq!(p.output(0, 1)[..7], [1.; 7]);
        p.stop()
    })
    .join()
    .unwrap();
    m.deactivate(s).unwrap();
    drop(m);
}
#[test]
fn abort_isolated() {
    if let Some(path) = std::env::var_os("FLOAT_TEST_CHILD_ABORT_FIXTURE") {
        let mut m = ChildClapInstance::open(Path::new(&path), "test.abort").unwrap();
        let mut p = start(activate(&mut m));
        p.process(8, &[&ONE, &ONE], &[]).unwrap();
        return;
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "abort_isolated", "--nocapture"])
        .env("FLOAT_TEST_CHILD_ABORT_FIXTURE", fixture())
        .current_dir(fixture().parent().unwrap())
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("fixture: abort in process"));
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(out.status.signal(), Some(6));
    }
    #[cfg(windows)]
    // Windows can report either CRT abort or a fail-fast exception.
    assert!(out.status.code().is_some_and(|code| code == 3 || code < 0));
    assert!(!out.status.success());
}
#[test]
fn missing_extensions() {
    let mut m = open("test.basic");
    let s = activate(&mut m);
    assert_eq!(s.layout().latency, 0);
    assert!(s.layout().params.is_empty());
    assert_eq!(m.save(), Err("state unavailable"));
    let mut p = start(s);
    p.process(128, &[&ONE, &ONE], &[]).unwrap();
    assert_eq!(p.output(0, 0), ONE);
    m.deactivate(p.stop()).unwrap();
}
#[test]
fn reject_layout() {
    for (id, why) in [
        ("test.midi", "no audio output"),
        ("test.wide", "only mono/stereo buses supported"),
        ("test.latemain", "invalid main bus or duplicate port"),
    ] {
        assert_eq!(open(id).activate(48000., 128, 2).err(), Some(why));
    }
}
#[test]
fn main_bus_optional() {
    let mut m = open("test.nomain");
    let s = activate(&mut m);
    assert!(!s.layout().inputs[0].main && s.layout().outputs[0].main);
    let mut p = start(s);
    p.process(128, &[&ONE, &ONE], &[]).unwrap();
    assert_eq!(p.output(0, 0), ONE);
    m.deactivate(p.stop()).unwrap();
}
#[test]
fn gestures_kept_unsupported_dropped() {
    let mut m = open("test.gesture");
    let mut p = start(activate(&mut m));
    for frames in [128, 1] {
        p.process(frames, &[&ONE, &ONE], &[]).unwrap();
        let types: Vec<u16> = p.events().iter().map(|e| e.header().type_id()).collect();
        assert_eq!(types, [7, 8]);
        assert_eq!(p.dropped(), 1);
        assert_eq!(p.output(0, 0)[..frames], ONE[..frames]);
    }
    m.deactivate(p.stop()).unwrap();
}
#[test]
fn steady_time_monotonic() {
    let mut m = open("test.clock");
    let mut p = start(activate(&mut m));
    let clock = |p: &mut ChildClapProcessor, frames| {
        p.process(frames, &[&ONE, &ONE], &[])
            .map(|_| p.output(0, 0)[0])
    };
    assert_eq!(clock(&mut p, 8), Ok(0.));
    let mut p = start(p.stop());
    assert_eq!(clock(&mut p, 5), Ok(8.));
    assert_eq!(clock(&mut p, 3), Err("process failed"));
    assert_eq!(clock(&mut p, 1), Ok(16.));
    m.deactivate(p.stop()).unwrap();
    let mut p = start(activate(&mut m));
    assert_eq!(clock(&mut p, 1), Ok(0.));
    m.deactivate(p.stop()).unwrap();
}
#[test]
fn bounded_process() {
    for id in ["test.gain", "test.flood"] {
        let mut m = open(id);
        let mut p = start(activate(&mut m));
        let events = [Input::Param(1, 7, 3.); 3];
        let flood = [Input::Note(0, 0, 0, 60, None)];
        COUNTS.with(|c| c.set(Some((0, 0))));
        let result = if id == "test.gain" {
            p.process(128, &[&ONE, &ONE], &events[..2])
        } else {
            p.process(7, &[&ONE, &ONE], &flood)
        };
        let overflow = p.process(5, &[&ONE, &ONE], &events);
        let counts = COUNTS.with(|c| c.take());
        assert_eq!(counts, Some((0, 0)));
        assert_eq!(overflow.err(), Some("input event overflow"));
        if id == "test.gain" {
            result.unwrap();
        } else {
            assert_eq!(result.err(), Some("output event overflow"));
        }
        m.deactivate(p.stop()).unwrap();
    }
}
