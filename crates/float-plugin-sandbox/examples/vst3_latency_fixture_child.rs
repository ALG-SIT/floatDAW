//! Test-only stand-in for `float-plugin-host` in the VST3 tenant role.
//!
//! Point `FLOAT_PLUGIN_HOST` at this binary and use a directory containing
//! `float-vst3-latency-fixture.txt` as the VST3 bundle. The production parent
//! admission (`SandboxGainChain::spawn_vst3_with_options`) then receives the
//! raw latency from READY, and the child delays stereo audio by exactly that
//! many samples. It loads no VST3 SDK code and never ships in the app.

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 6
        || args[0] != "--tenant"
        || !((args[1] == "vst3:bundle" && args[4] == "--vst3-bundle")
            || (args[1] == "au:audio-component-effect" && args[4] == "--au-id"))
        || args[2] != "--audio-shm"
    {
        std::process::exit(2);
    }
    let Some(max_block_frames) =
        option_value(&args, "--max-block").and_then(|value| value.parse::<usize>().ok())
    else {
        std::process::exit(2);
    };
    if float_plugin_sandbox::validate_ipc_v2_startup(
        option_value(&args, "--ipc-v2-handshake"),
        max_block_frames,
    )
    .is_err()
    {
        std::process::exit(2);
    }
    // Test-only identity for pausing this tenant, never unrelated plug-ins.
    std::fs::write(
        std::path::Path::new(&args[5]).join("child.pid"),
        std::process::id().to_string(),
    )
    .expect("fixture pid receipt");
    float_plugin_sandbox::exit_plugin_child(float_plugin_sandbox::run_vst3_latency_fixture_child(
        &args[3],
        &args[5],
        max_block_frames,
    ));
}
