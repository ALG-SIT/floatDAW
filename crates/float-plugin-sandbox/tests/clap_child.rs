//! CLAP admission and audio through the actual helper binary.
use float_plugin_sandbox::*;
const HOST: &str = env!("CARGO_BIN_EXE_float-plugin-host");
#[cfg(not(feature = "clap-child"))]
#[test]
fn disabled_host_rejects_clap() {
    let e = SandboxGainChain::spawn_clap(
        HOST,
        "unused.clap",
        "test.gain",
        SandboxPrepareOptions::default(),
    )
    .err()
    .unwrap();
    assert!(e.to_string().contains("clap-child disabled"), "{e}");
}
/// The shipped helper is built with default features. Dropping one of them
/// would silently remove that format from the product.
#[test]
fn default_features_keep_every_child() {
    assert!(
        include_str!("../Cargo.toml")
            .contains(r#"default = ["vst3-child", "au-child", "clap-child"]"#)
    );
}
#[cfg(feature = "clap-child")]
#[path = "../../float-clap-host-adapter/tests/fixtures/support.rs"]
mod support;
#[cfg(feature = "clap-child")]
mod active {
    use super::*;
    use std::time::{Duration, Instant};
    fn options() -> SandboxPrepareOptions {
        SandboxPrepareOptions {
            max_block_frames: 64,
            startup_timeout: Duration::from_secs(5),
            ..Default::default()
        }
    }
    fn start(id: &str) -> SandboxGainChain {
        SandboxGainChain::spawn_clap(HOST, support::fixture(), id, options()).unwrap()
    }
    fn block(c: &SandboxGainChain, n: usize, x: &[f32; 64]) -> (SandboxBusBlock, [f32; 64]) {
        let mut l = [0.; 64];
        let mut r = [0.; 64];
        let inputs = [SandboxInputBus {
            index: 0,
            channels: 2,
            left: Some(x),
            right: Some(x),
        }];
        let mut outputs = [SandboxOutputBus {
            index: 0,
            channels: 2,
            left: &mut l,
            right: &mut r,
        }];
        let b = c.process_buses_offline_block(
            n,
            &inputs[..c.input_bus_descriptors().len()],
            &mut outputs,
        );
        assert_eq!(l, r);
        (b, l)
    }
    fn set(c: &SandboxGainChain, v: f64) {
        assert!(c.push_parameter_event(SandboxParameterEvent {
            parameter_id: 7,
            value: v,
            sample_offset: 0
        }));
        block(c, 64, &[1.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        assert_eq!(c.read_parameter(7).unwrap(), v);
    }
    #[test]
    fn rearm_after_discontinuity() {
        for id in ["test.gain", "test.synth"] {
            let c = start(id);
            if c.is_instrument() {
                assert!(c.push_note_event(SandboxNoteEvent {
                    channel: 0,
                    sample_offset: 0,
                    key: 60,
                    velocity: 100,
                    note_on: true
                }));
            }
            let buses = [SandboxBusBuffer::new(0, 2, 64)];
            c.process_bus_buffers_rt_block_with_context(
                64,
                &buses[..c.input_bus_descriptors().len()],
                &[SandboxBusBuffer::new(0, 2, 64)],
                c.prepare_block_context(64, 0, 1, 42).unwrap(),
            );
            flush_audio_wakes();
            c.rebase_offline_render_after_warmup().unwrap();
            block(&c, 64, &[0.; 64]);
            let deadline = Instant::now() + Duration::from_secs(2);
            while !c.has_input_gap() {
                assert!(Instant::now() < deadline, "no discontinuity: {id}");
                std::thread::sleep(Duration::from_millis(1));
            }
            c.rearm_input_gap_for_capture(|| {}, || true).unwrap();
            assert!(!c.has_input_gap());
            assert!(c.editor_capture_token().is_some());
            c.rebase_offline_render_after_warmup().unwrap();
            block(&c, 64, &[1.; 64]);
            let (result, output) = block(&c, 64, &[1.; 64]);
            assert!(result.ready);
            assert_eq!(output, [if id == "test.gain" { 1. } else { 0. }; 64]);
        }
    }
    #[test]
    fn no_main_without_notes_is_not_an_instrument() {
        assert!(
            SandboxGainChain::spawn_clap(HOST, support::fixture(), "test.nomain", options())
                .is_err()
        );
    }
    #[test]
    fn state_roundtrip() {
        let c = start("test.gain");
        set(&c, -20.);
        let data = c.save_state().unwrap();
        assert_eq!(
            data,
            c.save_state_for_edit(Instant::now() + Duration::from_secs(3))
                .unwrap()
        );
        set(&c, 6.);
        for child in [&c, &start("test.gain")] {
            child.load_state(&data).unwrap();
            // A host load is not a vendor edit. The reply is the cue to read again.
            assert!(child.drain_editor_events(2).events.is_empty());
            assert!(!child.may_have_vendor_edits());
            assert_eq!(child.read_parameter(7).unwrap(), -20.);
            block(child, 64, &[1.; 64]);
            let (b, x) = block(child, 64, &[1.; 64]);
            assert!(b.ready && x.iter().all(|y| (*y - 0.1).abs() < 1e-6));
            assert!(
                child
                    .load_state(&[255])
                    .unwrap_err()
                    .to_string()
                    .contains("rejected")
            );
            assert_eq!(child.poll_health(), PluginHealth::Available);
        }
        let basic = start("test.basic");
        assert!(matches!(
            basic.save_state(),
            Err(float_plugin_sandbox::SandboxError::NoClapState)
        ));
        assert!(
            basic
                .load_state(&data)
                .unwrap_err()
                .to_string()
                .contains("state unavailable")
        );
    }
    /// Reading a value must not park the worker, or every read drops audio.
    #[test]
    fn value_read_keeps_audio_running() {
        let c = start("test.busy");
        block(&c, 64, &[1.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        std::thread::scope(|scope| {
            // The fixture counts the blocks processed during this one read.
            let read = scope.spawn(|| c.read_parameter(8).unwrap());
            while !read.is_finished() {
                block(&c, 64, &[1.; 64]);
            }
            assert!(read.join().unwrap() > 0., "audio stopped during the read");
        });
        assert_eq!(c.poll_health(), PluginHealth::Available);
    }
    #[test]
    fn state_parks_worker() {
        let c = start("test.park");
        block(&c, 64, &[1.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        for save in [true, false] {
            let started = Instant::now();
            std::thread::scope(|scope| {
                let op = scope.spawn(|| {
                    if save {
                        assert_eq!(c.save_state().unwrap(), [37])
                    } else {
                        c.load_state(&[37]).unwrap()
                    }
                });
                std::thread::sleep(Duration::from_millis(100));
                submit(&c);
                let now = Instant::now();
                while !op.is_finished() {
                    assert_eq!(c.poll_health(), PluginHealth::Available);
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(now.elapsed() > SANDBOX_HEARTBEAT_DEADLINE);
                op.join().unwrap();
                eprintln!("save={save} duration={:?}", started.elapsed());
            });
            let (b, x) = block(&c, 64, &[1.; 64]);
            assert!(b.ready);
            // The one packet queued during the pause and the next packet
            // both arrive intact: no missing samples at this bounded load.
            assert_eq!(x, [1.; 64]);
            let (b, x) = block(&c, 64, &[1.; 64]);
            assert!(b.ready);
            assert_eq!(x, [1.; 64]);
        }
    }
    #[test]
    fn reset_clock_and_tail() {
        for id in ["test.clock", "test.delay"] {
            let c = start(id);
            block(&c, 16, &[1.; 64]);
            let (_, x) = block(&c, 16, &[1.; 64]);
            assert_eq!(x[0], 0.);
            c.reset_for_offline_render().unwrap();
            block(&c, 64, &[0.; 64]);
            let (b, x) = block(&c, 64, &[0.; 64]);
            assert!(b.ready);
            assert_eq!(x, [0.; 64]);
            if id == "test.clock" {
                assert_eq!(block(&c, 64, &[0.; 64]).1, [64.; 64]);
            }
        }
    }
    #[test]
    fn restart_delay() {
        let c = start("test.delay");
        let pid = c.editor_process().unwrap().0;
        block(&c, 64, &[0.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        c.load_state(&[13]).unwrap();
        assert_eq!(c.raw_latency_samples(), 13);
        assert_eq!(c.dynamic_latency_samples(), 77);
        let mut impulse = [0.; 64];
        impulse[0] = 1.;
        block(&c, 64, &impulse);
        let (b, x) = block(&c, 64, &[0.; 64]);
        assert!(b.ready);
        assert_eq!(
            x.iter()
                .enumerate()
                .filter(|(_, v)| **v != 0.)
                .collect::<Vec<_>>(),
            [(13, &1.)]
        );
        assert_eq!(pid, c.editor_process().unwrap().0);
        assert_eq!(c.save_state().unwrap(), [13]);
    }
    fn live_restart(n: usize) -> SandboxGainChain {
        let c = start("test.busy");
        let buses = [SandboxBusBuffer::new(0, 2, 64)];
        c.process_bus_buffers_rt_block(n, &buses, &[SandboxBusBuffer::new(0, 2, 64)]);
        flush_audio_wakes();
        c.rebase_offline_render_after_warmup().unwrap();
        c
    }
    #[test]
    fn offline_reset_waits_for_clap_restart() {
        check_restart_control(false);
    }
    #[test]
    fn post_load_override_read_waits_for_clap_restart() {
        check_restart_control(true);
    }
    fn check_restart_control(read: bool) {
        let dir = support::fixture()
            .parent()
            .unwrap()
            .join(if read { "read" } else { "reset" });
        std::fs::create_dir_all(&dir).unwrap();
        let resume = dir.join("resume");
        let _ = std::fs::remove_file(&resume);
        let plugin = support::build_fixture::build(&dir, true);
        let c = SandboxGainChain::spawn_clap(HOST, plugin, "test.busy", options()).unwrap();
        c.load_state(&[13]).unwrap();
        block(&c, 64, &[0.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        assert!(c.push_parameter_event(SandboxParameterEvent {
            parameter_id: 7,
            value: -3.,
            sample_offset: 0
        }));
        block(&c, 17, &[0.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        let start = Instant::now();
        while !c.clap_restart_paused_for_test() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        std::thread::scope(|scope| {
            let response = scope.spawn(|| {
                if read {
                    assert_eq!(c.read_parameter(7).unwrap(), -3.);
                } else {
                    c.reset_for_offline_render().unwrap();
                }
            });
            while !c.waiting_for_clap_restart_for_test() {
                assert!(!response.is_finished() && start.elapsed() < Duration::from_secs(5));
                std::thread::yield_now();
            }
            // Hold the acknowledged pause beyond the ordinary control deadline.
            std::thread::sleep(Duration::from_secs(1));
            std::fs::write(resume, []).unwrap();
            response.join().unwrap();
        });
        assert_eq!(c.poll_health(), PluginHealth::Available);
    }
    fn send_epoch(c: &SandboxGainChain, epoch: u64) {
        c.push_transport_info(SandboxTransportInfo {
            timeline_epoch: epoch,
            ..Default::default()
        });
        let context = c.prepare_block_context(64, 1, 0, 0).unwrap();
        c.process_bus_buffers_rt_block_with_context(
            64,
            &[SandboxBusBuffer::new(0, 2, 64)],
            &[SandboxBusBuffer::new(0, 2, 64)],
            context,
        );
        flush_audio_wakes();
    }
    #[test]
    fn clap_quiesce_waits_for_epoch_reset() {
        let dir = support::fixture().parent().unwrap().join("epoch-reset");
        std::fs::create_dir_all(&dir).unwrap();
        let hold = dir.join("hold-reset");
        let _ = std::fs::remove_file(&hold);
        let _ = std::fs::remove_file(dir.join("reset-entered"));
        let plugin = support::build_fixture::build(&dir, true);
        let c = SandboxGainChain::spawn_clap(HOST, plugin, "test.gain", options()).unwrap();
        block(&c, 64, &[0.; 64]);
        std::fs::write(&hold, []).unwrap();
        send_epoch(&c, 1);
        let start = Instant::now();
        while !dir.join("reset-entered").exists() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        c.begin_activation_quiesce();
        let status = c.poll_activation_quiesce_preserving_output();
        std::fs::remove_file(hold).unwrap();
        assert_eq!(status, SandboxActivationQuiesceStatus::Pending);
        while c.poll_activation_quiesce_preserving_output() != SandboxActivationQuiesceStatus::Ready
        {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
    }
    #[test]
    fn retired_manual_clap_value_blocks_capture_until_replacement() {
        let c = start("test.gain");
        block(&c, 64, &[0.; 64]);
        assert!(c.automation_epoch_is_ready(0));
        // Bypass the engine's epoch check: this manual value is deliberately
        // attached to the packet the worker must retire rather than render.
        assert!(c.push_parameter_event(SandboxParameterEvent {
            parameter_id: 7,
            value: -12.,
            sample_offset: 0,
        }));
        let send = || send_epoch(&c, 1);
        send();
        let start_time = Instant::now();
        while !c.automation_epoch_is_ready(1) {
            assert!(start_time.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        assert!(matches!(
            c.save_state(),
            Err(SandboxError::RetiredParameterControls { .. })
        ));
        c.begin_activation_quiesce();
        assert_eq!(
            c.poll_activation_quiesce_preserving_output(),
            SandboxActivationQuiesceStatus::Pending
        );
        c.resume_activation_quiesce();
        send();
        c.rebase_offline_render_after_warmup().unwrap();
        assert!(matches!(
            c.save_state(),
            Err(SandboxError::RetiredParameterControls { .. })
        ));
        assert!(start("test.gain").save_state().is_ok());
    }
    #[test]
    fn capture_rearm_keeps_its_own_deadline() {
        let c = start("test.busy");
        block(&c, 64, &[0.; 64]);
        // A skipped sample creates a real InputGap on the restart packet.
        let mut context = c.prepare_block_context(19, 0, 0, 0).unwrap();
        context.render_start += 1;
        context.delivery_render_start += 1;
        let buses = [SandboxBusBuffer::new(0, 2, 64)];
        c.process_bus_buffers_rt_block_with_context(
            19,
            &buses,
            &[SandboxBusBuffer::new(0, 2, 64)],
            context,
        );
        flush_audio_wakes();
        let start = Instant::now();
        c.set_hang_deadline(Duration::from_secs(5));
        while !c.has_input_gap() || !c.clap_restart_paused_for_test() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        let result = c.rearm_input_gap_for_capture(|| {}, || true);
        eprintln!("rearm {result:?} {:?}", start.elapsed());
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(c.poll_health(), PluginHealth::Crashed);
    }
    #[test]
    fn control_wait_after_load() {
        let c = start("test.busy");
        block(&c, 64, &[0.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        c.load_state(&[61]).unwrap();
        block(&c, 64, &[0.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        assert_eq!(c.read_parameter(7).unwrap(), -6.);
        assert_eq!(c.poll_health(), PluginHealth::Available);
    }
    #[test]
    fn control_wait_pause_ends_before_normal_deadline() {
        let c = live_restart(21);
        assert_eq!(c.read_parameter(7).unwrap(), 0.);
        assert_eq!(c.poll_health(), PluginHealth::Available);
    }
    #[test]
    fn control_wait_live_restart() {
        let c = live_restart(17);
        assert_eq!(c.read_parameter(7).unwrap(), 0.);
        assert_eq!(c.poll_health(), PluginHealth::Available);
    }
    #[test]
    fn control_wait_stalled_main() {
        let c = start("test.busy");
        c.set_hang_deadline(Duration::from_secs(4));
        let t = Instant::now();
        assert!(matches!(c.read_parameter(9), Err(SandboxError::Unhealthy)));
        assert!((Duration::from_millis(700)..Duration::from_secs(3)).contains(&t.elapsed()));
        assert_eq!(c.poll_health(), PluginHealth::Crashed);
    }
    #[test]
    fn control_wait_stalled_restart() {
        let c = live_restart(19);
        c.set_hang_deadline(Duration::from_millis(1500));
        let t = Instant::now();
        assert!(matches!(c.read_parameter(7), Err(SandboxError::Unhealthy)));
        assert!((Duration::from_millis(1450)..Duration::from_secs(4)).contains(&t.elapsed()));
        assert_eq!(c.poll_health(), PluginHealth::Crashed);
    }
    #[test]
    fn restart_before_ready() {
        let c = start("test.initial");
        assert_eq!(c.raw_latency_samples(), 13);
        block(&c, 64, &[0.; 64]);
        let (b, x) = block(&c, 64, &[0.; 64]);
        assert!(b.ready);
        assert_eq!(x, [21.; 64]);
    }
    #[test]
    fn restart_from_audio() {
        let c = start("test.restart");
        let pid = c.editor_process().unwrap().0;
        submit(&c);
        let now = Instant::now();
        while c.raw_latency_samples() != 13 {
            assert!(now.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        }
        block(&c, 64, &[0.; 64]);
        let (b, x) = block(&c, 64, &[0.; 64]);
        assert!(b.ready);
        assert_eq!(x, [21.; 64]);
        assert_eq!(pid, c.editor_process().unwrap().0);
        let bad = start("test.badports");
        submit(&bad);
        await_health(&bad, PluginHealth::Crashed);
    }
    #[test]
    fn offline_mode() {
        let spawn = |id: &str| {
            SandboxGainChain::spawn_clap(
                HOST,
                support::fixture(),
                id,
                SandboxPrepareOptions {
                    offline_rendering: true,
                    startup_timeout: if id == "test.renderhang" {
                        Duration::from_millis(500)
                    } else {
                        options().startup_timeout
                    },
                    ..options()
                },
            )
        };
        assert_eq!(
            spawn("test.basic").unwrap().offline_rendering_enabled(),
            Some(false)
        );
        let c = spawn("test.slow").unwrap();
        assert_eq!(c.offline_rendering_enabled(), Some(true));
        block(&c, 64, &[1.; 64]);
        c.rebase_offline_render_after_warmup().unwrap();
        c.reset_for_offline_render().unwrap();
        for i in 0..6 {
            let (b, x) = block(&c, 64, &[i as f32; 64]);
            if i > 0 {
                assert!(b.ready);
                assert_eq!(x, [i as f32; 64]);
            }
        }
        assert!(
            spawn("test.renderabort")
                .err()
                .unwrap()
                .is_child_startup_exit()
        );
        assert!(
            spawn("test.renderhang")
                .err()
                .unwrap()
                .to_string()
                .contains("timed out")
        );
        assert!(
            spawn("test.reject")
                .err()
                .unwrap()
                .to_string()
                .contains("offline mode rejected")
        );
    }
    fn note(c: &SandboxGainChain, time: u32, on: bool) {
        assert!(c.push_midi_event(SandboxMidiEvent {
            sample_offset: time,
            data: [if on { 144 } else { 128 }, 60, 100]
        }));
    }
    #[test]
    fn gain_plain_short_tail() {
        let c = start("test.gain");
        assert_eq!(c.plugin_parameters().len(), 3);
        let event = |parameter_id, value| SandboxParameterEvent {
            sample_offset: 5,
            parameter_id,
            value,
        };
        for bad in [
            event(10, 0.),
            // Read-only, although the value is a step inside its range.
            event(8, 1.),
            event(7, f64::NAN),
            event(7, f64::INFINITY),
            event(7, -25.),
            event(7, 25.),
        ] {
            assert!(!c.push_parameter_event(bad));
        }
        assert!(c.push_parameter_event(event(7, -20.)));
        block(&c, 31, &[1.; 64]);
        let (b, x) = block(&c, 7, &[0.5; 64]);
        assert!(b.ready);
        assert_eq!(b.output_frames, 31);
        assert_eq!(&x[..5], &[1.; 5]);
        assert!(x[5..31].iter().all(|v| (v - 0.1).abs() < 1e-6));
        let (b, x) = block(&c, 64, &[0.; 64]);
        assert!(b.ready);
        assert_eq!(b.output_frames, 7);
        assert!(x[..7].iter().all(|v| (v - 0.05).abs() < 1e-6));
    }
    #[test]
    fn stepped_value_takes_nearest_step() {
        let c = start("test.gain");
        assert!(c.push_parameter_event(SandboxParameterEvent {
            sample_offset: 5,
            parameter_id: 9,
            value: -19.6,
        }));
        block(&c, 31, &[1.; 64]);
        let (b, x) = block(&c, 31, &[1.; 64]);
        assert!(b.ready, "{:?}", c.poll_health());
        assert_eq!(&x[..5], &[1.; 5]);
        assert!(x[5..31].iter().all(|v| (v - 0.1).abs() < 1e-6));
        assert_eq!(c.read_parameter(9).unwrap(), -20.);
        assert_eq!(c.read_parameter(8).unwrap(), 1.);
        assert!(matches!(
            c.read_parameter(42),
            Err(SandboxError::UnknownParameter(_))
        ));
        assert_eq!(c.poll_health(), PluginHealth::Available);
    }
    #[test]
    fn synth_offsets_and_order() {
        let c = start("test.synth");
        assert!(c.accepts_midi() && c.is_instrument());
        note(&c, 3, true);
        note(&c, 3, false);
        note(&c, 3, true);
        note(&c, 9, false);
        block(&c, 13, &[0.; 64]);
        let (b, x) = block(&c, 5, &[0.; 64]);
        assert!(b.ready);
        assert_eq!(
            x[..13],
            [0., 0., 0., 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0., 0., 0., 0.]
        );
    }
    #[test]
    fn delay_plus_one_transfer() {
        let c = start("test.delay");
        assert_eq!(c.raw_latency_samples(), 37);
        assert_eq!(c.dynamic_latency_samples(), 101);
        let mut x = [0.; 64];
        x[0] = 1.;
        let (_, first) = block(&c, 64, &x);
        let (b, second) = block(&c, 64, &[0.; 64]);
        assert!(b.ready);
        let hits: Vec<_> = first
            .iter()
            .chain(&second)
            .enumerate()
            .filter(|(_, v)| **v != 0.)
            .collect();
        assert_eq!(hits, [(101, &1.)]);
    }
    #[test]
    fn rejects_invalid_or_late_ready() {
        for (id, reason) in [
            ("absent", "descriptor ID not found"),
            ("", "empty descriptor ID"),
            ("test.wide", "mono/stereo"),
            ("test.midi", "no audio output"),
            ("test.slow", "timed out"),
        ] {
            let mut o = options();
            if id == "test.slow" {
                o.startup_timeout = Duration::from_millis(200);
            }
            let e = SandboxGainChain::spawn_clap(HOST, support::fixture(), id, o)
                .err()
                .unwrap();
            assert!(e.to_string().contains(reason), "{id}: {e}");
        }
    }
    fn submit(c: &SandboxGainChain) {
        let x = [1.; 64];
        let mut l = [0.; 64];
        let mut r = [0.; 64];
        let now = Instant::now();
        c.process_buses_rt(
            64,
            &[SandboxInputBus {
                index: 0,
                channels: 2,
                left: Some(&x),
                right: Some(&x),
            }],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut l,
                right: &mut r,
            }],
        );
        flush_audio_wakes();
        // 15 blocks at 48 kHz/64, far below the 500 ms watchdog.
        assert!(now.elapsed() < Duration::from_millis(20));
    }
    fn await_health(c: &SandboxGainChain, status: PluginHealth) {
        // Windows keeps a crashed process alive until error reporting finishes,
        // which took 4.7 s on a run that missed the 5 s limit.
        let limit = Duration::from_secs(if cfg!(windows) { 30 } else { 5 });
        let now = Instant::now();
        while c.poll_health() != status {
            assert!(now.elapsed() < limit, "{:?}", c.health());
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[test]
    fn crash_is_isolated() {
        // Capture the fixture's abort marker in an isolated harness, without
        // redirecting stderr of unrelated tests running in parallel.
        if std::env::var_os("FLOAT_TEST_CLAP_ABORT").is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "active::crash_is_isolated", "--nocapture"])
                .env("FLOAT_TEST_CLAP_ABORT", "1")
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&result.stderr);
            assert!(
                result.status.success()
                    && log.contains("fixture: abort in process")
                    && !log.contains("process failed"),
                "{log}"
            );
            return;
        }
        let good = start("test.gain");
        let pid = good.editor_process().unwrap().0;
        block(&good, 64, &[0.25; 64]);
        let before = block(&good, 64, &[0.25; 64]);
        assert!(before.0.ready);
        assert_eq!(before.1, [0.25; 64]);
        let bad = start("test.abort");
        submit(&bad);
        await_health(&bad, PluginHealth::Crashed);
        assert_eq!(good.editor_process().unwrap().0, pid);
        assert_eq!(before, block(&good, 64, &[0.25; 64]));
    }
    #[test]
    fn hang_bypasses_without_waiting() {
        let c = start("test.hang");
        submit(&c);
        std::thread::sleep(Duration::from_millis(40));
        submit(&c);
        await_health(&c, PluginHealth::BypassedUnhealthy);
    }
    /// Vendors post work from the audio thread to the main queue and expect it
    /// to run with no editor open.
    #[cfg(target_os = "macos")]
    #[test]
    fn child_main_runs_posted_work() {
        let c = start("test.mainq");
        let now = Instant::now();
        loop {
            let (b, x) = block(&c, 64, &[0.; 64]);
            if b.ready && x[0] == 1. {
                break;
            }
            assert!(
                now.elapsed() < Duration::from_secs(2),
                "main queue never ran"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// Starts `id` in a copy of this test process, lets `stall` leave the helper
    /// stuck in vendor code, kills that parent and waits for the helper to exit.
    #[cfg(unix)]
    fn exits_after_parent_dies(test: &str, id: &str, stall: fn(&SandboxGainChain)) {
        if std::env::var_os("FLOAT_TEST_CLAP_ORPHAN").is_some() {
            let c = start(id);
            std::thread::scope(|scope| {
                scope.spawn(|| stall(&c));
                std::thread::sleep(Duration::from_millis(200));
                println!("child {} ", c.editor_process().unwrap().0);
                std::process::abort();
            });
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("active::{test}")])
            .arg("--nocapture")
            .env("FLOAT_TEST_CLAP_ORPHAN", "1")
            // The helper inherits stderr. A surviving helper would hold a pipe
            // open and turn this failure into a hang.
            .stderr(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(!out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        let pid = stdout
            .split("child ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_else(|| panic!("no child PID in {stdout}"))
            .to_owned();
        // Where nothing reaps orphans (some containers), an exited helper
        // stays a zombie and still answers signal 0.
        let exited = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit(')')
                    .next()
                    .is_some_and(|state| state.trim_start().starts_with('Z'))
            })
        };
        let alive = || {
            !exited()
                && std::process::Command::new("kill")
                    .args(["-0", &pid])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap()
                    .success()
        };
        let now = Instant::now();
        while alive() {
            if now.elapsed() >= Duration::from_secs(5) {
                let _ = std::process::Command::new("kill")
                    .args(["-9", &pid])
                    .status();
                panic!("child {pid} outlived its parent");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// A worker stuck in vendor code must not keep the helper alive once the
    /// parent is gone.
    #[cfg(unix)]
    #[test]
    fn hung_child_exits_after_parent_dies() {
        exits_after_parent_dies("hung_child_exits_after_parent_dies", "test.hang", submit);
    }
    /// Nor may main stuck in vendor code, such as a modal dialog opened while
    /// saving or loading a state.
    #[cfg(unix)]
    #[test]
    fn child_stuck_in_save_exits_after_parent_dies() {
        exits_after_parent_dies(
            "child_stuck_in_save_exits_after_parent_dies",
            "test.savehang",
            |c| {
                let _ = c.save_state();
            },
        );
    }
    #[test]
    fn process_failure_discards_output() {
        let c = start("test.clock");
        block(&c, 3, &[0.; 64]);
        await_health(&c, PluginHealth::Crashed);
        let (b, x) = block(&c, 64, &[1.; 64]);
        assert!(!b.ready);
        assert_eq!(x, [0.; 64]);
    }
    #[test]
    fn output_overflow_fails_block() {
        let c = start("test.flood");
        for _ in 0..180 {
            note(&c, 0, true);
        }
        submit(&c);
        await_health(&c, PluginHealth::Crashed);
    }
}
