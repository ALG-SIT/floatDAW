use super::*;

#[cfg(target_os = "macos")]
#[test]
fn audio_worker_requests_time_constraint() {
    std::thread::spawn(|| {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let guard = AudioWorkerScheduling::enter_pro_audio(&transport);
        assert_eq!(macos_thread_is_time_constrained(), Ok(true));
        drop(guard);
        assert_eq!(macos_thread_is_time_constrained(), Ok(false));
    })
    .join()
    .unwrap();
}

#[test]
fn idle_child_blocks_instead_of_yielding() {
    let transport = SandboxTransport::anonymous(0).unwrap();
    if !transport.wait_primitive.available() {
        return; // pre-14.4 macOS deliberately retains the compatibility backoff
    }
    let mut idle = ChildWait::new();
    let start = Instant::now();
    idle.idle(&transport, 0);
    assert!(
        start.elapsed() >= Duration::from_millis(1),
        "idle must enter a bounded OS wait"
    );
    drop(transport);
}

#[test]
fn publication_skips_os_wake_without_advertised_waiter() {
    let transport = SandboxTransport::anonymous(0).unwrap();
    assert!(!transport.ring_audio_doorbell());
    assert_eq!(
        transport.atomic_u32(DOORBELL_BASE).load(Ordering::SeqCst),
        1
    );
    transport
        .atomic_u32(WAITER_OFFSET)
        .store(1, Ordering::SeqCst);
    assert!(transport.ring_audio_doorbell());
    assert!(!transport.ring_audio_doorbell());
}

#[test]
fn publication_at_each_wait_boundary_cannot_be_lost() {
    // Deterministic interleavings: publish before snapshot, between snapshot
    // and advertisement, after advertisement, and after the sequence recheck.
    for boundary in 0..4 {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let bell = transport.atomic_u32(DOORBELL_BASE);
        let waiter = transport.atomic_u32(WAITER_OFFSET);
        let publish = || {
            transport.input_sequence().store(1, Ordering::Release);
            transport.ring_audio_doorbell()
        };
        if boundary == 0 {
            assert!(!publish());
        }
        let expected = bell.load(Ordering::SeqCst);
        if boundary == 1 {
            assert!(!publish());
        }
        waiter.store(1, Ordering::SeqCst);
        if boundary == 2 {
            assert!(publish());
        }
        let sequence = transport.input_sequence().load(Ordering::Acquire);
        if boundary == 3 {
            assert!(publish());
        }
        // Either recheck finds the input or the OS compare-and-wait must
        // reject the stale expected value (Windows also has a latched event).
        assert!(sequence == 1 || bell.load(Ordering::SeqCst) != expected);
    }
}

#[test]
fn prepare_wait_rechecks_publication_and_disarms() {
    let transport = SandboxTransport::anonymous(0).unwrap();
    transport.input_sequence().store(1, Ordering::Release);
    assert_eq!(
        audio_wait::prepare(
            transport.atomic_u32(DOORBELL_BASE),
            transport.atomic_u32(WAITER_OFFSET),
            transport.input_sequence(),
            0
        ),
        None
    );
    assert_eq!(
        transport.atomic_u32(WAITER_OFFSET).load(Ordering::SeqCst),
        0
    );
}

#[test]
fn bounded_wait_returns_to_health_and_parent_polling() {
    let transport = SandboxTransport::anonymous(0).unwrap();
    let mut idle = ChildWait::new();
    #[cfg(unix)]
    let mut parent = ParentWatch {
        parent: 0,
        last_check: Instant::now() - ParentWatch::CHECK_PERIOD,
    };
    transport
        .health()
        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
    let start = Instant::now();
    idle.idle(&transport, 0); // no publication: it must time out
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(!child_process_health_allows_work(
        transport.health().load(Ordering::Acquire)
    ));
    #[cfg(unix)]
    assert!(parent.parent_is_gone());
    assert_eq!(
        transport.atomic_u32(WAITER_OFFSET).load(Ordering::SeqCst),
        0
    );
}

#[test]
fn doorbell_layout_and_old_mapping_handshake_are_rejected() {
    println!("doorbell={DOORBELL_BASE} waiter={WAITER_OFFSET} mapping_bytes={MAPPED_LEN}");
    assert_eq!(DOORBELL_BASE % 64, 0);
    assert_eq!(WAITER_OFFSET % std::mem::align_of::<AtomicU32>(), 0);
    let mut peer: serde_json::Value =
        serde_json::from_str(&ipc_v2_handshake_json(128).unwrap()).unwrap();
    // Use the serialized manifest so this also exercises startup validation.
    fn shorten_mapping(value: &mut serde_json::Value) -> bool {
        if let Some(object) = value.as_object_mut() {
            if let Some(bytes) = object.get_mut("mapping_bytes") {
                *bytes = serde_json::json!(DOORBELL_BASE);
                return true;
            }
            return object.values_mut().any(shorten_mapping);
        }
        false
    }
    assert!(shorten_mapping(&mut peer));
    assert!(validate_ipc_v2_startup(Some(&peer.to_string()), 128).is_err());
    // An older host creates a file that ends where the doorbell region begins.
    // Build that file directly: Windows cannot shrink a file while it is mapped.
    let path = unique_transport_path();
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(DOORBELL_BASE as u64).unwrap();
    drop(file);
    let opened = SandboxTransport::open(&path);
    std::fs::remove_file(&path).unwrap();
    assert!(opened.is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn time_constraint_period_uses_prepared_rate_and_frames() {
    let transport = SandboxTransport::anonymous(0).unwrap();
    transport.set_worker_preparation(SandboxPrepareOptions {
        sample_rate: 96_000.0,
        max_block_frames: 256,
        ..SandboxPrepareOptions::default()
    });
    assert_eq!(transport.worker_period_ns(), 2_666_666);
}
