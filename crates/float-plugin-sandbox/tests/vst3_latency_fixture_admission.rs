//! Production VST3 READY admission against a child that reports and applies
//! more latency than the deterministic gain tenant can (4113 > 4096 samples).
//!
//! The child is the `vst3_latency_fixture_child` example, which `cargo test
//! --features vst3-latency-fixture` builds beside this test. It is a protocol
//! fixture, not an SDK plug-in.

use std::path::{Path, PathBuf};
use std::time::Duration;

use float_plugin_sandbox::{
    SANDBOX_TRANSPORT_LATENCY_BLOCKS, SandboxGainChain, VST3_LATENCY_FIXTURE_MANIFEST,
};

const RAW_LATENCY: u32 = 4113;
const BLOCK_FRAMES: usize = 128;

fn fixture_host() -> PathBuf {
    if let Some(path) = std::env::var_os("FLOAT_VST3_LATENCY_FIXTURE_HOST") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().unwrap();
    let profile = exe.parent().and_then(Path::parent).unwrap();
    let path = profile.join(format!(
        "examples/vst3_latency_fixture_child{}",
        std::env::consts::EXE_SUFFIX
    ));
    assert!(
        path.is_file(),
        "latency fixture child missing at {}; build it with `cargo build -p float-plugin-sandbox --features vst3-latency-fixture --example vst3_latency_fixture_child`",
        path.display()
    );
    path
}

fn fixture_bundle(latency: u32) -> tempfile_dir::Dir {
    let dir = tempfile_dir::Dir::new(&format!("latency-{latency}.vst3"));
    std::fs::write(
        dir.path().join(VST3_LATENCY_FIXTURE_MANIFEST),
        latency.to_string(),
    )
    .unwrap();
    dir
}

mod tempfile_dir {
    use std::path::{Path, PathBuf};

    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("float-latency-fixture-{}", uuid::Uuid::new_v4()))
                .join(name);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            if let Some(parent) = self.0.parent() {
                let _ = std::fs::remove_dir_all(parent);
            }
        }
    }
}

#[test]
fn vst3_ready_admission_keeps_a_raw_4113_sample_latency_exact() {
    let bundle = fixture_bundle(RAW_LATENCY);
    let chain = SandboxGainChain::spawn_vst3(fixture_host(), bundle.path(), None).unwrap();
    assert!(chain.is_cross_process());

    // Physical behavior of the child, independent of admission bookkeeping:
    // a distinct left/right impulse leaves the child exactly RAW_LATENCY
    // samples later, plus the one-block transport latency.
    let blocks = (RAW_LATENCY as usize / BLOCK_FRAMES) + 4;
    let mut rendered = Vec::with_capacity(blocks * BLOCK_FRAMES * 2);
    let mut input = vec![0.0_f32; BLOCK_FRAMES * 2];
    let mut output = vec![0.0_f32; BLOCK_FRAMES * 2];
    for block in 0..blocks {
        input.fill(0.0);
        if block == 0 {
            input[0] = 1.0;
            input[1] = -0.5;
        }
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        rendered.extend_from_slice(&output);
        std::thread::sleep(Duration::from_millis(10));
    }
    let frames = rendered.as_chunks::<2>().0;
    let expected = RAW_LATENCY as usize + BLOCK_FRAMES;
    assert!(frames.len() > expected);
    // Every frame is checked: one stereo impulse at the expected frame and
    // exact silence on both channels everywhere else.
    for (index, frame) in frames.iter().enumerate() {
        let want = if index == expected {
            [1.0, -0.5]
        } else {
            [0.0, 0.0]
        };
        assert_eq!(*frame, want, "frame {index}");
    }
    assert_eq!(chain.underrun_count(), 0);

    // Production admission of the READY value.
    assert_eq!(chain.raw_latency_samples(), RAW_LATENCY);
    assert!(
        !chain.is_latency_clamped(),
        "a 4113-sample READY latency must be admitted exactly, not clamped"
    );
    let transport = SANDBOX_TRANSPORT_LATENCY_BLOCKS * chain.block_frames() as u32;
    assert_eq!(chain.dynamic_latency_samples(), RAW_LATENCY + transport);
    assert_eq!(chain.latency_samples(), RAW_LATENCY + transport);
    // The fixture child invokes the production publication helper with the
    // same raw value, after the physical 4113-sample delay was checked.
    chain.fixture_renotify_latency().unwrap();
    assert_eq!(chain.raw_latency_samples(), RAW_LATENCY);
    assert!(!chain.is_latency_clamped());
    assert_eq!(chain.dynamic_latency_samples(), RAW_LATENCY + transport);
    assert_eq!(chain.latency_samples(), RAW_LATENCY + transport);
    // Audio after the same-value notification still has the physical delay.
    rendered.clear();
    for block in 0..blocks {
        input.fill(0.0);
        if block == 0 {
            input[0] = 1.0;
            input[1] = -0.5;
        }
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        rendered.extend_from_slice(&output);
        std::thread::sleep(Duration::from_millis(10));
    }
    for (index, frame) in rendered.as_chunks::<2>().0.iter().enumerate() {
        let want = if index == expected {
            [1.0, -0.5]
        } else {
            [0.0, 0.0]
        };
        assert_eq!(*frame, want, "after notification frame {index}");
    }
    assert_eq!(chain.underrun_count(), 0);
}
