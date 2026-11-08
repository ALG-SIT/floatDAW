use super::*;
use std::time::{Duration, Instant};

fn no_alloc(action: impl FnOnce()) {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(action);
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "callback allocated or freed"
    );
}

fn fixture(bypass: bool) -> (Project, PlaybackMedia) {
    let (base, media, _, _, _) = production_fixture(bypass);
    let master = base.mixer().master_track().unwrap();
    let mut master_track = base.tracks()[3].clone();
    if bypass {
        let mut value = serde_json::to_value(&master_track).unwrap();
        value["chain"][0]["enabled"] = false.into();
        master_track = serde_json::from_value(value).unwrap();
    }
    // Master deliberately precedes Audio: worker job indexes are not graph indexes.
    let tracks = std::iter::once(master_track)
        .chain(base.tracks()[..2].iter().cloned())
        .collect();
    (
        Project::new(
            base.meta().clone(),
            tracks,
            MixerState::with_sends(Some(master), vec![]),
            base.pool().to_vec(),
        )
        .unwrap(),
        media,
    )
}

fn many_fixture(count: usize) -> (Project, PlaybackMedia) {
    let (base, media) = fixture(false);
    let mut tracks = vec![base.tracks()[0].clone()];
    for index in 0..count {
        let source = &base.tracks()[1 + index % 2];
        let id = TrackId::from_uuid(uuid::Uuid::from_u128(0xc000 + index as u128));
        let mut clip = serde_json::to_value(&source.clips()[0]).unwrap();
        clip["id"] = serde_json::to_value(ClipId::from_uuid(id.as_uuid())).unwrap();
        let mut eq = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xd000 + index as u128)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.eq".into(),
            },
            "Worker EQ",
            0,
        );
        eq.set_param("low_gain_db".into(), 6.0);
        let mut chain = vec![eq];
        if index == 0 {
            chain.extend(source.chain().iter().cloned());
        }
        tracks.push(Track::from_parts(
            id,
            TrackKind::Audio,
            format!("Audio {index}"),
            vec![serde_json::from_value(clip).unwrap()],
            chain,
            vec![],
            TrackMixState::default(),
        ));
    }
    (
        Project::new(
            base.meta().clone(),
            tracks,
            base.mixer().clone(),
            base.pool().to_vec(),
        )
        .unwrap(),
        media,
    )
}

fn service(project: Project, media: PlaybackMedia, dir: &std::path::Path) -> EngineService {
    EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir,
        vec![],
    )
    .unwrap()
}

/// Callback budget of `explicit_pool`: a 50 ms absolute adoption window.
const EXPLICIT_CALLBACK_NS: u64 = 100_000_000;
const EXPLICIT_RESERVE_NS: u64 = 50_000_000;

fn explicit_pool(service: &mut EngineService) -> RtProcessor {
    service
        .take_rt_processor_with_worker_pool(
            WorkerPoolConfig::new(2, 4096, 256, 100_000_000)
                .with_callback_budget(
                    EXPLICIT_CALLBACK_NS,
                    EXPLICIT_RESERVE_NS,
                    crate::BudgetProvenance::Configured,
                )
                .unwrap(),
        )
        .unwrap()
}

/// Renders a block that must complete on the workers, then waits until every worker
/// has visited it.
///
/// Such a block is a precondition, not a deadline contract. The callback wakes only the
/// first worker and each woken worker wakes the next, so a host stall of the callback or
/// of that first worker (cold thread start, preemption, VM steal) longer than the 50 ms
/// adoption window turns a worker-only block into a serial render or a late fallback with
/// no worker renders at all. The window is widened for this one block and restored for
/// the caller's deadline-sensitive blocks, which then start with every worker running.
fn process_settled_worker_block(rt: &mut RtProcessor, output: &mut [f32]) {
    let budget = |callback_ns, reserve_ns| {
        crate::worker_pool::CallbackBudget::new(
            callback_ns,
            reserve_ns,
            crate::BudgetProvenance::Configured,
        )
        .unwrap()
    };
    rt.set_worker_pool_callback_budget_for_test(budget(20_000_000_000, 10_000_000_000));
    rt.process(output);
    rt.set_worker_pool_callback_budget_for_test(budget(EXPLICIT_CALLBACK_NS, EXPLICIT_RESERVE_NS));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rt.workers_claimed_for_test() {
        assert!(
            Instant::now() < deadline,
            "a worker never visited the settled block"
        );
        std::thread::yield_now();
    }
}

#[test]
fn music_multicore_public_master_pcm_and_worker_execution() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    for bypass in [false, true] {
        let (project, media) = fixture(bypass);
        let mut service = service(project, media, dir.path());
        let expected = service.render_current(0, 1024).unwrap().samples;
        service.transport().play();
        let mut rt = explicit_pool(&mut service);
        // Worker-only completion proves the source renders happen on worker threads.
        rt.set_worker_pool_rt_participation_for_test(false);
        let mut actual = vec![0.0; 2048];
        no_alloc(|| process_settled_worker_block(&mut rt, &mut actual));
        assert_ne!(
            rt.worker_submission_watermark_for_test(),
            0,
            "Master graph must actually submit worker jobs"
        );
        assert_eq!(rt.worker_rendered_track_count(), 2);
        assert_eq!(rt.xrun_count(), 0);
        assert_eq!(actual, expected);
        assert!(actual[..384 * 2].iter().all(|v| *v == 0.0));
        assert_eq!(&actual[384 * 2..384 * 2 + 2], &[0.5, -0.25]);
    }
}

#[test]
fn music_multicore_default_service_path_renders_on_workers() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = many_fixture(8);
    let mut service = service(project, media, dir.path());
    let expected = service.render_current(0, 1024).unwrap().samples;
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    no_alloc(|| rt.process(&mut actual));
    // Workers and the callback thread share the tracks; every track renders once.
    assert_eq!(
        rt.worker_rendered_track_count() + rt.rt_rendered_track_count(),
        8
    );
    assert_ne!(rt.worker_submission_watermark_for_test(), 0);
    assert_eq!(rt.xrun_count(), 0);
    assert_eq!(actual, expected);
}

#[test]
fn music_multicore_held_workers_keep_default_pool_serial_equal_without_xruns() {
    // A worker that never reaches its claims must not cost a single block: the
    // callback thread renders the unclaimed tracks and PCM stays bit-identical.
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = many_fixture(8);
    let mut parallel = service(project.clone(), media.clone(), dir.path());
    let mut serial = service(project, media, dir.path());
    parallel.transport().play();
    serial.transport().play();
    let mut rt = parallel.take_rt_processor().unwrap();
    let mut reference = serial
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(0, 1, 1, 0))
        .unwrap();
    rt.hold_worker_pool_for_test(true);
    let mut actual = [0.0; 1024];
    let mut expected = [0.0; 1024];
    for block in 0..12 {
        no_alloc(|| {
            rt.process(&mut actual);
            reference.process(&mut expected);
        });
        assert_eq!(actual, expected, "block {block}");
    }
    assert_eq!(rt.xrun_count(), 0);
    assert_eq!(rt.worker_rendered_track_count(), 0);
    assert_eq!(rt.rt_rendered_track_count(), 12 * 8);
    rt.hold_worker_pool_for_test(false);
    for block in 12..24 {
        no_alloc(|| {
            rt.process(&mut actual);
            reference.process(&mut expected);
        });
        assert_eq!(actual, expected, "block {block}");
    }
    assert_eq!(rt.xrun_count(), 0);
    assert_eq!(
        rt.worker_rendered_track_count() + rt.rt_rendered_track_count(),
        24 * 8
    );
}

#[test]
fn music_multicore_adoption_matches_serial_callback() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = many_fixture(8);
    let mut parallel = service(project.clone(), media.clone(), dir.path());
    let mut serial = service(project, media, dir.path());
    parallel.transport().play();
    serial.transport().play();
    let mut rt = explicit_pool(&mut parallel);
    // Failed admission is the existing public, deliberately serial fallback.
    let mut reference = serial
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(0, 1, 1, 0))
        .unwrap();
    let mut actual = [0.0; 256];
    let mut expected = [0.0; 256];
    for block in 0..10 {
        if block == 2 || block == 4 {
            for service in [&mut parallel, &mut serial] {
                music_bypass_edit(
                    service,
                    InstanceId::from_uuid(uuid::Uuid::from_u128(0xd000)),
                    block == 4,
                );
            }
        }
        no_alloc(|| {
            rt.process(&mut actual);
            reference.process(&mut expected);
        });
        assert_eq!(actual, expected, "block {block}");
        assert_eq!(
            rt.active_generation_for_test(),
            reference.active_generation_for_test()
        );
    }
    assert_eq!(
        rt.worker_rendered_track_count() + rt.rt_rendered_track_count(),
        80
    );
    assert_eq!(rt.xrun_count(), 0);
}

#[test]
fn music_multicore_deadline_inflight_does_not_replay_processors_and_recovers() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = many_fixture(8);
    let mut service = service(project, media, dir.path());
    service.transport().play();
    let mut rt = explicit_pool(&mut service);
    // Worker-only mode keeps in-flight worker jobs deterministic for this contract.
    rt.set_worker_pool_rt_participation_for_test(false);
    let mut actual = [0.0; 1024];
    process_settled_worker_block(&mut rt, &mut actual);
    let previous = actual;
    assert_eq!(rt.worker_rendered_track_count(), 8);
    assert_eq!(rt.xrun_count(), 0);
    rt.hold_worker_pool_for_test(true);
    rt.set_worker_pool_deadline_spin_limit_for_test(usize::MAX);
    let missed_at = Instant::now();
    no_alloc(|| rt.process(&mut actual));
    assert!(
        missed_at.elapsed() >= Duration::from_millis(50),
        "exercise the absolute wall-clock deadline, not a poll-count miss"
    );
    assert_eq!(actual, previous);
    let watermark = rt.worker_submission_watermark_for_test();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !rt.workers_claimed_for_test() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let generation = rt.active_generation_for_test();
    music_bypass_edit(
        &mut service,
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xd000)),
        false,
    );
    no_alloc(|| rt.process(&mut actual));
    assert_eq!(actual, [0.0; 1024]);
    assert_eq!(rt.worker_rendered_track_count(), 8);
    assert_eq!(
        rt.active_generation_for_test(),
        generation,
        "shared state cannot be adopted under an in-flight worker"
    );
    assert_eq!(rt.worker_submission_watermark_for_test(), watermark);
    rt.hold_worker_pool_for_test(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !rt.worker_job_quiescent_for_test() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    rt.set_worker_pool_deadline_spin_limit_for_test(100_000_000);
    // Publication replaced current before the held workers acquired their graph.
    // The generation gate cancels that old job rather than processing candidate state.
    assert_eq!(rt.worker_rendered_track_count(), 8);
    no_alloc(|| process_settled_worker_block(&mut rt, &mut actual));
    assert_eq!(rt.worker_rendered_track_count(), 16);
    assert_eq!(rt.xrun_count(), 1); // Adoption quiescence is silence, not a second submitted worker xrun.
    assert_ne!(rt.active_generation_for_test(), generation);
    assert!(actual.iter().all(|sample| sample.is_finite()));
}

#[test]
fn music_multicore_deadline_without_publication_renders_each_source_once() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = many_fixture(8);
    let master = project.mixer().master_track().unwrap();
    let mut service = service(project, media, dir.path());
    service.transport().play();
    let mut rt = explicit_pool(&mut service);
    // Worker-only mode keeps in-flight worker jobs deterministic for this contract.
    rt.set_worker_pool_rt_participation_for_test(false);
    let mut actual = [0.0; 1024];
    no_alloc(|| process_settled_worker_block(&mut rt, &mut actual));
    let previous = actual;
    assert_eq!(rt.worker_rendered_track_count(), 8);
    assert_eq!(rt.xrun_count(), 0);
    rt.active_graph_for_test().unwrap().take_track_meters();
    rt.hold_worker_pool_for_test(true);
    rt.set_worker_pool_deadline_spin_limit_for_test(usize::MAX);
    let missed_at = Instant::now();
    no_alloc(|| rt.process(&mut actual));
    assert!(
        missed_at.elapsed() >= Duration::from_millis(50),
        "exercise the absolute wall-clock deadline, not a poll-count miss"
    );
    assert_eq!(actual, previous);
    let watermark = rt.worker_submission_watermark_for_test();
    no_alloc(|| rt.process(&mut actual));
    assert_eq!(actual, [0.0; 1024]);
    assert_eq!(rt.worker_submission_watermark_for_test(), watermark);
    assert_eq!(rt.worker_rendered_track_count(), 8);
    rt.hold_worker_pool_for_test(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !rt.worker_job_quiescent_for_test() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(rt.worker_rendered_track_count(), 16);
    assert_eq!(
        rt.active_graph_for_test()
            .unwrap()
            .take_track_meters()
            .into_iter()
            .find(|meter| meter.0 == master)
            .unwrap(),
        (master, 0.0, 0.0),
        "fallback must not process Master again"
    );
    rt.set_worker_pool_deadline_spin_limit_for_test(100_000_000);
    no_alloc(|| process_settled_worker_block(&mut rt, &mut actual));
    assert_eq!(rt.worker_rendered_track_count(), 24);
    assert_eq!(rt.xrun_count(), 2);
}

#[test]
fn music_multicore_content_time_loop_seek_and_meters_match_serial() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (base, media, _, _) = track_fader_fixture();
    let project = Project::new(
        base.meta().clone(),
        vec![
            base.tracks()[3].clone(),
            base.tracks()[0].clone(),
            base.tracks()[1].clone(),
        ],
        MixerState::with_sends(base.mixer().master_track(), vec![]),
        base.pool().to_vec(),
    )
    .unwrap();
    let mut parallel = service(project.clone(), media.clone(), dir.path());
    let mut serial = service(project, media, dir.path());
    for service in [&mut parallel, &mut serial] {
        assert!(service.transport().set_loop(true, 0, 1024));
        service.transport().play();
    }
    let mut rt = explicit_pool(&mut parallel);
    let mut reference = serial
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(0, 1, 1, 0))
        .unwrap();
    let mut actual = [0.0; 300];
    let mut expected = [0.0; 300];
    for block in 0..24 {
        if block == 12 {
            assert!(parallel.transport().seek(511));
            assert!(serial.transport().seek(511));
        }
        no_alloc(|| {
            rt.process(&mut actual);
            reference.process(&mut expected);
        });
        assert_eq!(actual, expected, "content-time/loop block {block}");
        assert_eq!(
            rt.active_graph_for_test().unwrap().take_track_meters(),
            reference
                .active_graph_for_test()
                .unwrap()
                .take_track_meters()
        );
    }
    assert_eq!(rt.xrun_count(), 0);
    assert!(rt.worker_rendered_track_count() + rt.rt_rendered_track_count() >= 48);
}

// Real built-in delay processors and public service preparation: no synthetic map history.
fn long_lag_fixture(total_lag: u32) -> (Project, PlaybackMedia) {
    let (base, _, _, _) = track_fader_fixture();
    let media_id = base.pool()[0].id();
    let delay = |id, frames| {
        EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(id)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "test.latency".into(),
            },
            "History retention delay",
            frames,
        )
    };
    let master = &base.tracks()[3];
    let mut tracks = vec![Track::from_parts(
        master.id(),
        TrackKind::Master,
        "Master",
        vec![],
        vec![delay(0xe000, 32)],
        vec![],
        TrackMixState::default(),
    )];
    for index in 0..8 {
        let id = TrackId::from_uuid(uuid::Uuid::from_u128(0xe100 + index));
        let clip = Clip::new(
            ClipId::from_uuid(id.as_uuid()),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(200_704).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, 200_704, StretchMode::None)
                    .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let mut lane = serde_json::to_value(&base.tracks()[0].automation()[0]).unwrap();
        lane["id"] =
            serde_json::to_value(float_core::AutomationLaneId::from_uuid(id.as_uuid())).unwrap();
        lane["target"] =
            serde_json::to_value(float_core::AutomationTarget::TrackFader { track: id }).unwrap();
        let source_lag = total_lag - 32;
        tracks.push(Track::from_parts(
            id,
            TrackKind::Audio,
            format!("Long lag {index}"),
            vec![clip],
            vec![
                delay(0xe200 + index * 2, source_lag / 2),
                delay(0xe201 + index * 2, source_lag - source_lag / 2),
            ],
            vec![serde_json::from_value(lane).unwrap()],
            TrackMixState::default(),
        ));
    }
    let project = Project::new(
        base.meta().clone(),
        tracks,
        MixerState::with_sends(Some(master.id()), vec![]),
        base.pool().to_vec(),
    )
    .unwrap();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(vec![0.01; 200_704 * 2]), 2, 48_000).unwrap(),
    )]);
    (project, media)
}

#[test]
fn music_multicore_transport_history_long_lag_first_wrap_matches_serial() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = long_lag_fixture(129_600);
    let mut parallel = service(project.clone(), media.clone(), dir.path());
    let mut serial = service(project, media, dir.path());
    for service in [&mut parallel, &mut serial] {
        assert!(service.transport().set_loop(true, 0, 200_704));
        service.transport().play();
    }
    let mut rt = explicit_pool(&mut parallel);
    let mut reference = serial
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(0, 1, 1, 0))
        .unwrap();
    let mut actual = vec![0.0; 4096 * 2];
    let mut expected = actual.clone();
    for block in 0..51 {
        no_alloc(|| {
            rt.process(&mut actual);
            reference.process(&mut expected);
        });
        assert_eq!(rt.xrun_count(), 0);
        if block == 49 {
            eprintln!(
                "first-wrap workers={} watermark={} xruns={} actual={} serial={}",
                rt.worker_rendered_track_count(),
                rt.worker_submission_watermark_for_test(),
                rt.xrun_count(),
                actual[512 * 2],
                expected[512 * 2]
            );
            assert!(expected[512 * 2] > 0.01, "first-wrap PCM must be audible");
            assert_eq!(
                actual[512 * 2],
                expected[512 * 2],
                "first wrap own-fader content time"
            );
        }
        assert_eq!(actual, expected, "long-lag block {block}");
    }
    assert_eq!(
        rt.worker_rendered_track_count(),
        0,
        "unsafe full chunks use serial bounded chunks"
    );
    assert_eq!(rt.worker_submission_watermark_for_test(), 0);
}

#[test]
fn music_multicore_transport_history_boundary_and_normal_chunks() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    // Retention = 131072 - 129600 = 1472, including the 32-frame Master.
    // The last two cases protect normal 512/4096 worker execution above compile size 128.
    for (lag, frames) in [
        (129_600, 1471),
        (129_600, 1472),
        (129_600, 1473),
        (384, 512),
        (384, 4096),
    ] {
        let (project, media) = long_lag_fixture(lag);
        let mut parallel = service(project.clone(), media.clone(), dir.path());
        let mut serial = service(project, media, dir.path());
        for service in [&mut parallel, &mut serial] {
            assert!(service.transport().set_loop(true, 0, 200_704));
            service.transport().play();
        }
        let mut rt = explicit_pool(&mut parallel);
        let mut reference = serial
            .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(0, 1, 1, 0))
            .unwrap();
        let mut actual = vec![0.0; frames * 2];
        let mut expected = actual.clone();
        let mut position = 0;
        let mut worker_tracks = 0;
        let mut checked_wrap = false;
        for block in 0..(200_704 + frames * 2).div_ceil(frames) {
            let mut remaining = frames;
            while remaining > 0 {
                position %= 200_704;
                let segment = remaining.min(200_704 - position);
                if segment + lag as usize <= 131_072 {
                    worker_tracks += 8;
                }
                position += segment;
                remaining -= segment;
            }
            no_alloc(|| {
                rt.process(&mut actual);
                reference.process(&mut expected);
            });
            assert_eq!(
                rt.xrun_count(),
                0,
                "lag={lag} frames={frames} block={block}"
            );
            assert_eq!(
                rt.worker_rendered_track_count() + rt.rt_rendered_track_count(),
                worker_tracks,
                "only retained chunks may advance workers: lag={lag} frames={frames} block={block}"
            );
            let first_wrap_sample = 200_704 + 512;
            if (block * frames..(block + 1) * frames).contains(&first_wrap_sample) {
                assert!(expected[(first_wrap_sample - block * frames) * 2] > 0.01);
                checked_wrap = true;
            }
            assert_eq!(actual, expected, "lag={lag} frames={frames} block={block}");
            assert_eq!(
                rt.active_graph_for_test().unwrap().take_track_meters(),
                reference
                    .active_graph_for_test()
                    .unwrap()
                    .take_track_meters(),
                "source/Master must advance once: lag={lag} frames={frames} block={block}"
            );
        }
        assert!(checked_wrap);
        let graph = rt.active_graph_for_test().unwrap();
        assert!(graph.retains_parallel_transport_history(131_072 - lag as usize));
        assert!(!graph.retains_parallel_transport_history(131_073 - lag as usize));
        assert!(!graph.retains_parallel_transport_history(usize::MAX));
        assert!(!graph.retains_parallel_transport_history(131_073));
        eprintln!(
            "history boundary lag={lag} frames={frames} workers={worker_tracks} xruns={}",
            rt.xrun_count()
        );
    }
}

#[test]
fn music_multicore_identity_failure_cannot_replay_previous_epoch() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = many_fixture(8);
    let mut service = service(project, media, dir.path());
    service.transport().play();
    let mut rt = explicit_pool(&mut service);
    // Worker-only mode keeps in-flight worker jobs deterministic for this contract.
    rt.set_worker_pool_rt_participation_for_test(false);
    let mut actual = [0.0; 2048];
    process_settled_worker_block(&mut rt, &mut actual);
    assert!(actual.iter().any(|v| *v != 0.0));
    assert_eq!(rt.worker_rendered_track_count(), 8);
    assert!(service.transport().seek(0));
    rt.force_next_worker_pool_generation_mismatch_for_test();
    no_alloc(|| process_settled_worker_block(&mut rt, &mut actual));
    assert_eq!(actual, [0.0; 2048]);
    assert_eq!(rt.worker_rendered_track_count(), 8);
    assert_eq!(rt.xrun_count(), 1);
    no_alloc(|| process_settled_worker_block(&mut rt, &mut actual));
    assert_eq!(rt.worker_rendered_track_count(), 16);
    assert_eq!(rt.xrun_count(), 1);
}

/// Whole-process user+system CPU seconds, read through `ps` (this crate forbids unsafe).
fn bench_process_cpu_seconds() -> f64 {
    let output = std::process::Command::new("/bin/ps")
        .args(["-o", "time=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    // Formats: "[[dd-]hh:]mm:ss.cc".
    text.trim().split(':').fold(0.0, |total, part| {
        total * 60.0 + part.parse::<f64>().unwrap()
    })
}

#[test]
#[ignore = "release same-fixture timing; run serial and parallel in separate processes"]
fn music_multicore_release_benchmark() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    assert!(
        !std::hint::black_box(cfg!(debug_assertions)),
        "use --release"
    );
    let mode = std::env::var("FLOAT_ENGINE_BENCH_MODE").unwrap();
    // Run the callback loop like a CoreAudio IOProc thread, which is time-constrained;
    // a default-QoS benchmark thread can land on efficiency cores and understate both
    // serial and parallel callbacks unevenly.
    #[cfg(target_os = "macos")]
    let callback_thread_policy =
        (std::env::var("FLOAT_ENGINE_BENCH_THREAD_TC").as_deref() == Ok("1")).then(|| {
            float_plugin_sandbox::request_macos_worker_time_constraint(
                float_plugin_sandbox::MacTimeConstraint::for_callback_period(
                    512 * 1_000_000_000 / 48_000,
                ),
            )
        });
    #[cfg(target_os = "macos")]
    println!(
        "BENCH-THREAD time_constraint={:?}",
        callback_thread_policy.as_ref().map(|policy| policy.status)
    );
    let count: usize = std::env::var("FLOAT_ENGINE_BENCH_TRACKS")
        .unwrap()
        .parse()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = many_fixture(count);
    let mut reference_service = service(project.clone(), media.clone(), dir.path());
    let mut service = service(project, media, dir.path());
    assert!(reference_service.transport().set_loop(true, 0, 1024));
    reference_service.transport().play();
    let mut reference = reference_service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(0, 1, 1, 0))
        .unwrap();
    assert!(service.transport().set_loop(true, 0, 1024));
    service.transport().play();
    let mut rt = if mode == "parallel" {
        service.take_rt_processor().unwrap()
    } else if mode == "parallel-workers" {
        // The automatic profile with an explicit worker count, for core-count tuning.
        let workers = std::env::var("FLOAT_ENGINE_BENCH_WORKERS")
            .unwrap()
            .parse()
            .unwrap();
        let mut config = crate::runtime::automatic_worker_pool_config(workers);
        // Optional worker scheduling override: tc (default profile), qos, none.
        match std::env::var("FLOAT_ENGINE_BENCH_SCHED").as_deref() {
            Ok("qos") => {
                config.scheduling_request =
                    Some(crate::worker_pool::SchedulingLevel::MacOsUserInteractive);
            }
            Ok("none") => config.scheduling_request = None,
            _ => {}
        }
        service
            .take_rt_processor_with_live_budget_pool(config)
            .unwrap()
    } else if mode == "parallel-throughput" {
        // Isolate no-loss throughput from callback-deadline stress. This configured
        // 1-second test budget is deliberately not a device-qualified profile.
        service
            .take_rt_processor_with_worker_pool(
                WorkerPoolConfig::new(2, 4096, 256, usize::MAX)
                    .with_callback_budget(
                        1_000_000_000,
                        500_000_000,
                        crate::BudgetProvenance::Configured,
                    )
                    .unwrap(),
            )
            .unwrap()
    } else {
        service
            .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(0, 1, 1, 0))
            .unwrap()
    };
    let mut output = [0.0; 1024];
    let mut expected = [0.0; 1024];
    for _ in 0..16 {
        rt.process(&mut output);
        reference.process(&mut expected);
        assert_eq!(
            output, expected,
            "same-fixture preflight PCM mode={mode} tracks={count}"
        );
    }
    drop(reference);
    drop(reference_service);
    for _ in 0..64 {
        rt.process(&mut output);
    }
    let before = rt.worker_rendered_track_count();
    let rt_before = rt.rt_rendered_track_count();
    let xruns_before = rt.xrun_count();
    let started = Instant::now();
    let mut peak = 0.0_f32;
    let blocks = 4096_u32;
    for _ in 0..blocks {
        rt.process(&mut output);
        for sample in output {
            peak = peak.max(sample.abs());
        }
    }
    let elapsed = started.elapsed();
    let throughput_rendered =
        rt.worker_rendered_track_count() + rt.rt_rendered_track_count() - before - rt_before;
    let throughput_xruns = rt.xrun_count() - xruns_before;
    println!(
        "BENCH mode={mode} tracks={count} sample_rate=48000 frames=512 blocks={blocks} wall_ms={} callback_mean_us={} rendered_tracks={} rt_rendered_tracks={} xruns={} peak={peak}",
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_secs_f64() * 1_000_000.0 / f64::from(blocks),
        rt.worker_rendered_track_count() - before,
        rt.rt_rendered_track_count() - rt_before,
        rt.xrun_count() - xruns_before
    );
    assert!(peak > 0.0);
    // Device-paced phases: callbacks are issued on the 512-frame/48 kHz period, so
    // process CPU time over the phase is the real steady-state cost including idle
    // worker behaviour between callbacks. Playing and transport-stopped are separate.
    for phase in ["paced-playing", "paced-stopped"] {
        if phase == "paced-stopped" {
            service.transport().stop();
            for _ in 0..8 {
                rt.process(&mut output);
            }
        }
        let period = Duration::from_nanos(512 * 1_000_000_000 / 48_000);
        let callbacks = 282_u32; // About three seconds.
        let xruns_before = rt.xrun_count();
        let spins_before = rt.worker_idle_spin_count();
        let parks_before = rt.worker_park_count();
        let cpu_before = bench_process_cpu_seconds();
        let started = Instant::now();
        let mut max_callback = Duration::ZERO;
        let mut total_callback = Duration::ZERO;
        let mut over_deadline = 0_u32;
        for index in 0..callbacks {
            let due = started + period * index;
            while Instant::now() < due {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            let callback_start = Instant::now();
            rt.process(&mut output);
            let spent = callback_start.elapsed();
            if spent > period {
                over_deadline += 1;
            }
            max_callback = max_callback.max(spent);
            total_callback += spent;
        }
        let wall = started.elapsed().as_secs_f64();
        let cpu = bench_process_cpu_seconds() - cpu_before;
        println!(
            "BENCH-PACED mode={mode} tracks={count} phase={phase} callbacks={callbacks} wall_s={wall:.3} process_cpu_s={cpu:.3} cpu_percent={:.1} callback_mean_us={:.1} callback_max_us={:.1} over_deadline={over_deadline} xruns={} worker_idle_spins={} worker_parks={}",
            cpu / wall * 100.0,
            total_callback.as_secs_f64() * 1_000_000.0 / f64::from(callbacks),
            max_callback.as_secs_f64() * 1_000_000.0,
            rt.xrun_count() - xruns_before,
            rt.worker_idle_spin_count() - spins_before,
            rt.worker_park_count() - parks_before,
        );
    }
    if mode == "parallel" || mode == "parallel-workers" {
        assert!(rt.worker_rendered_track_count() + rt.rt_rendered_track_count() > before);
    } else if mode == "parallel-throughput" {
        assert_eq!(throughput_xruns, 0);
        assert_eq!(throughput_rendered, count as u64 * u64::from(blocks));
    }
}

#[test]
fn music_multicore_unsupported_bus_send_remains_serial() {
    let _budget = crate::worker_pool::m4_tests::test_budget_scope();
    let dir = tempfile::tempdir().unwrap();
    let (project, media, _, _, _) = production_fixture(false);
    let mut service = service(project, media, dir.path());
    let expected = service.render_current(0, 1024).unwrap().samples;
    service.transport().play();
    let mut rt = explicit_pool(&mut service);
    let mut actual = [0.0; 2048];
    no_alloc(|| rt.process(&mut actual));
    assert_eq!(rt.worker_rendered_track_count(), 0);
    assert_eq!(rt.worker_submission_watermark_for_test(), 0);
    assert_eq!(actual.as_slice(), expected);
}
