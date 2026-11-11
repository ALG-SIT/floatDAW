//! Small paced gain-child CPU sanity check (not a performance acceptance suite).
use float_plugin_sandbox::{SandboxGainChain, SandboxPrepareOptions};
use std::time::{Duration, Instant};

fn main() {
    let host = std::env::var_os("FLOAT_PLUGIN_HOST").expect("explicit same-tree host");
    let children: Vec<_> = (0..32)
        .map(|_| {
            SandboxGainChain::spawn_with_options(
                &host,
                0,
                SandboxPrepareOptions {
                    max_block_frames: 256,
                    ..SandboxPrepareOptions::default()
                },
            )
            .unwrap()
        })
        .collect();
    let start = Instant::now();
    let period = Duration::from_secs_f64(256.0 / 48_000.0);
    let mut blocks = 0;
    while start.elapsed() < Duration::from_secs(10) {
        for child in &children {
            child.process_block_rt(256);
        }
        blocks += 1;
        let deadline = start + period * blocks;
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    }
    println!(
        "children=32 frames=256 sample_rate=48000 blocks={blocks} elapsed={:?}",
        start.elapsed()
    );
    drop(children);
    #[cfg(unix)]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: valid out pointer; inspected only after successful getrusage.
        if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) } == 0 {
            // SAFETY: getrusage initialized the entire structure.
            let usage = unsafe { usage.assume_init() };
            println!(
                "children lifetime user={}.{:06}s sys={}.{:06}s voluntary={} involuntary={}",
                usage.ru_utime.tv_sec,
                usage.ru_utime.tv_usec,
                usage.ru_stime.tv_sec,
                usage.ru_stime.tv_usec,
                usage.ru_nvcsw,
                usage.ru_nivcsw
            );
        }
    }
}
