use super::protocol_v2::{
    AudioIpcManifest, BusRecord, EventRecord, Header, IpcError, IpcHandshake, SlotOwner,
    SubspanRecord, validate_handshake, validate_subspan_coverage,
};

fn publish_input(transport: &super::SandboxTransport, sequence: u64, frames: u32) {
    let block = sequence as usize % super::SANDBOX_RING_BLOCKS;
    assert!(transport.reserve_input_slot(sequence));
    transport
        .input_frame_count(block)
        .store(frames, std::sync::atomic::Ordering::Release);
    transport
        .input_generation(block)
        .store(sequence, std::sync::atomic::Ordering::SeqCst);
    transport
        .input_stream_epoch(block)
        .store(sequence, std::sync::atomic::Ordering::Release);
    transport
        .input_render_start(block)
        .store(0, std::sync::atomic::Ordering::Release);
    transport
        .atomic_u64(super::INPUT_DELIVERY_RENDER_BASE + block * 8)
        .store(
            u64::from(frames) * u64::from(super::SANDBOX_TRANSPORT_LATENCY_BLOCKS),
            std::sync::atomic::Ordering::Release,
        );
    transport.write_v2_input(sequence, frames as usize, None);
    assert!(transport.input_owner_cas(block, SlotOwner::Writing, SlotOwner::Ready));
}

unsafe extern "C" {
    fn float_audio_ipc_v2_encode_header(
        request_id: u64,
        session_id: u64,
        stream_epoch: u64,
        transport_epoch: u64,
        plan_revision: u64,
        state_epoch: u64,
        input_render_start: u64,
        delivery_render_start: u64,
        frames: u32,
        bus_count: u32,
        event_count: u32,
        subspan_count: u32,
        payload_bytes: u32,
        flags: u32,
        status: u32,
        layout_id: u64,
        out: *mut u8,
    );
    fn float_audio_ipc_v2_encode_bus(
        bus_id: u32,
        channels: u32,
        capacity_frames: u32,
        format: u32,
        audio_offset: u64,
        channel_stride_bytes: u32,
        flags: u32,
        out: *mut u8,
    );
    fn float_audio_ipc_v2_encode_subspan(
        frame_offset: u32,
        frames: u32,
        content_start_bits: u64,
        loop_iteration: u64,
        beat_f64_bits: u64,
        tempo_f64_bits: u64,
        signature_numerator: u32,
        signature_denominator: u32,
        transport_flags: u32,
        context_validity: u32,
        out: *mut u8,
    );
    fn float_audio_ipc_v2_encode_event(
        sample_offset: u32,
        kind: u32,
        port_id: u32,
        key: u32,
        value_bits: u64,
        extra_offset: u32,
        extra_bytes: u32,
        producer_sequence: u64,
        out: *mut u8,
    );
}

#[test]
fn header_codec_matches_profile_one_fixture() {
    let header = Header::fixture();
    assert_eq!(header.encode().len(), 256);
    assert_eq!(Header::decode(&header.encode()).unwrap(), header);
}

#[test]
fn handshake_rejects_v1_and_mismatched_schema_before_ready() {
    let manifest = AudioIpcManifest::fixture();
    assert_eq!(
        validate_handshake(1, manifest.schema_hash, manifest.abi, &manifest),
        Err(IpcError::MajorVersion)
    );
    assert_eq!(
        validate_handshake(2, [0; 32], manifest.abi, &manifest),
        Err(IpcError::SchemaHash)
    );
}

#[test]
fn live_helper_handshake_rejects_version_hash_abi_and_capacity_mismatch() {
    let expected = IpcHandshake::current(512);
    expected.validate(&expected).unwrap();
    let mut peer = expected.clone();
    peer.protocol_major = 1;
    assert_eq!(peer.validate(&expected), Err(IpcError::MajorVersion));
    let mut peer = expected.clone();
    peer.schema_hash = "00".repeat(32);
    assert_eq!(peer.validate(&expected), Err(IpcError::SchemaHash));
    let mut peer = expected.clone();
    peer.abi_id = 0;
    assert_eq!(peer.validate(&expected), Err(IpcError::Abi));
    let mut peer = expected.clone();
    peer.max_block_frames = 1024;
    assert_eq!(peer.validate(&expected), Err(IpcError::ManifestBounds));
    let mut peer = expected.clone();
    peer.data_plane_profile = 0;
    peer.planar_bus_payloads = false;
    assert_eq!(peer.validate(&expected), Err(IpcError::ManifestBounds));
}

#[test]
fn helper_startup_requires_parent_handshake_before_mapping_open() {
    let encoded = super::ipc_v2_handshake_json(512).unwrap();
    assert!(super::validate_ipc_v2_startup(Some(&encoded), 512).is_ok());
    assert!(super::validate_ipc_v2_startup(None, 512).is_err());
    let mut peer: IpcHandshake = serde_json::from_str(&encoded).unwrap();
    peer.protocol_major = 1;
    let encoded_peer = serde_json::to_string(&peer).unwrap();
    assert!(super::validate_ipc_v2_startup(Some(&encoded_peer), 512).is_err());
}

#[test]
fn manifest_rejects_overlapping_or_out_of_bounds_regions() {
    let mut manifest = AudioIpcManifest::fixture();
    manifest.audio_offset = manifest.event_offset - 4;
    assert_eq!(manifest.validate(), Err(IpcError::ManifestBounds));
}

#[test]
fn event_codec_is_fixed_width_little_endian() {
    let event = EventRecord {
        sample_offset: 0x0102_0304,
        kind: 2,
        port_id: 3,
        key: 4,
        value_bits: 5,
        extra_offset: 6,
        extra_bytes: 7,
        producer_sequence: 8,
    };
    let bytes = event.encode();
    assert_eq!(&bytes[..4], &[4, 3, 2, 1]);
    assert_eq!(EventRecord::decode(&bytes).unwrap(), event);
    let mut cpp_bytes = [0; 40];
    // SAFETY: the codec writes exactly one 40-byte record to this stack buffer.
    unsafe {
        float_audio_ipc_v2_encode_event(
            event.sample_offset,
            event.kind,
            event.port_id,
            event.key,
            event.value_bits,
            event.extra_offset,
            event.extra_bytes,
            event.producer_sequence,
            cpp_bytes.as_mut_ptr(),
        );
    }
    assert_eq!(
        cpp_bytes, bytes,
        "independent C++ codec must match Rust wire bytes"
    );
}

#[test]
fn slot_state_machine_and_epoch_barrier_are_exclusive() {
    let mut owner = SlotOwner::Empty;
    owner.transition(SlotOwner::Writing).unwrap();
    owner.transition(SlotOwner::Ready).unwrap();
    assert_eq!(owner.transition(SlotOwner::Reading), Ok(()));
    assert_eq!(
        owner.transition(SlotOwner::Writing),
        Err(IpcError::Ownership)
    );
}

#[test]
fn epoch_barrier_waits_for_old_processing_and_retires_old_ready_without_processing() {
    use super::protocol_v2::EpochBarrier;
    let mut barrier = EpochBarrier::ProcessingOld;
    assert_eq!(barrier.advance(1, 0), Err(IpcError::EpochBarrier));
    barrier.advance(0, 2).unwrap();
    assert_eq!(barrier, EpochBarrier::RetiringOldReady);
    assert_eq!(barrier.advance(0, 1), Err(IpcError::EpochBarrier));
    barrier.advance(0, 0).unwrap();
    barrier.advance(0, 0).unwrap();
    assert_eq!(barrier, EpochBarrier::AcceptingNew);
}

#[test]
fn schema_digest_matches_checked_in_source() {
    use sha2::{Digest, Sha256};
    let source = include_bytes!("../schema/audio_ipc_v2.schema.json");
    assert_eq!(
        <[u8; 32]>::from(Sha256::digest(source)),
        super::protocol_v2::SCHEMA_HASH
    );
}

#[test]
fn handshake_subspan_capacity_matches_preallocated_mapping_region() {
    let handshake = IpcHandshake::current(128);
    assert_eq!(
        handshake.subspan_capacity as usize,
        super::V2_SUBSPAN_CAPACITY
    );
    let region = handshake
        .layout_manifest
        .regions
        .iter()
        .find(|region| region.name == "subspan_records")
        .expect("subspan region is in the actual mapping manifest");
    assert_eq!(
        region.bytes as usize,
        super::SANDBOX_RING_BLOCKS * super::V2_SUBSPAN_BYTES
    );
    assert_eq!(region.slot_stride_bytes as usize, super::V2_SUBSPAN_BYTES);
}

#[test]
fn bus_and_subspan_records_have_fixed_width_little_endian_codecs() {
    let bus = BusRecord {
        bus_id: 1,
        channels: 2,
        capacity_frames: 128,
        format: 1,
        audio_offset: 256,
        channel_stride_bytes: 512,
        flags: 0,
    };
    let bus_wire = bus.encode();
    assert_eq!(bus_wire.len(), 32);
    assert_eq!(BusRecord::decode(&bus_wire).unwrap(), bus);
    let mut cpp_bus = [0; 32];
    // SAFETY: the C++ codec writes exactly one 32-byte bus record.
    unsafe {
        float_audio_ipc_v2_encode_bus(
            bus.bus_id,
            bus.channels,
            bus.capacity_frames,
            bus.format,
            bus.audio_offset,
            bus.channel_stride_bytes,
            bus.flags,
            cpp_bus.as_mut_ptr(),
        );
    }
    assert_eq!(cpp_bus, bus_wire);
    let subspan = SubspanRecord {
        frame_offset: 0,
        frames: 128,
        content_start: -4,
        loop_iteration: 2,
        beat_f64_bits: 3.0f64.to_bits(),
        tempo_f64_bits: 120.0f64.to_bits(),
        signature_numerator: 4,
        signature_denominator: 4,
        transport_flags: 1,
        context_validity: 7,
    };
    let subspan_wire = subspan.encode();
    assert_eq!(subspan_wire.len(), 64);
    assert_eq!(SubspanRecord::decode(&subspan_wire).unwrap(), subspan);
    let mut cpp_subspan = [0; 64];
    // SAFETY: the C++ codec writes exactly one 64-byte subspan record.
    unsafe {
        float_audio_ipc_v2_encode_subspan(
            subspan.frame_offset,
            subspan.frames,
            subspan.content_start as u64,
            subspan.loop_iteration,
            subspan.beat_f64_bits,
            subspan.tempo_f64_bits,
            subspan.signature_numerator,
            subspan.signature_denominator,
            subspan.transport_flags,
            subspan.context_validity,
            cpp_subspan.as_mut_ptr(),
        );
    }
    assert_eq!(cpp_subspan, subspan_wire);
    assert_eq!(validate_subspan_coverage(&[subspan], 128), Ok(()));
    assert_eq!(
        validate_subspan_coverage(&[subspan], 129),
        Err(IpcError::ManifestBounds)
    );
}

#[test]
fn cpp_header_codec_matches_the_rust_header_fixture() {
    let header = Header::fixture();
    let mut cpp = [0; 256];
    // SAFETY: the C++ codec writes exactly one 256-byte packet header.
    unsafe {
        float_audio_ipc_v2_encode_header(
            header.request_id,
            header.session_id,
            header.stream_epoch,
            header.transport_epoch,
            header.plan_revision,
            header.state_epoch,
            header.input_render_start,
            header.delivery_render_start,
            header.frames,
            header.bus_count,
            header.event_count,
            header.subspan_count,
            header.payload_bytes,
            header.flags,
            header.status,
            header.layout_id,
            cpp.as_mut_ptr(),
        );
    }
    assert_eq!(cpp, header.encode());
}

#[test]
fn helper_epoch_barrier_quiesces_host_publication_and_retires_ready_sequence() {
    let chain = super::SandboxGainChain::local_fallback(0);
    let before = chain
        .input_sequence
        .load(std::sync::atomic::Ordering::Acquire);
    chain.transport.begin_epoch_barrier();
    assert!(!chain.process_block_rt(32));
    assert_eq!(
        chain
            .input_sequence
            .load(std::sync::atomic::Ordering::Acquire),
        before
    );
    chain.transport.retire_ready_inputs();
    assert_eq!(
        chain
            .transport
            .retired_input_sequence()
            .load(std::sync::atomic::Ordering::Acquire),
        before
    );
}

#[test]
fn shared_epoch_gate_blocks_new_publications_while_waiting_for_existing_users() {
    use std::sync::mpsc;
    use std::time::Duration;

    let transport = super::SandboxTransport::anonymous(0).unwrap();
    let publication = transport.begin_epoch_publication().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            started_tx.send(()).unwrap();
            done_tx.send(transport.begin_epoch_barrier()).unwrap();
        });
        started_rx.recv().unwrap();
        // The single CAS word sets its barrier bit before waiting for the
        // existing publisher, so this publication must fail immediately.
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while transport
            .epoch_gate()
            .load(std::sync::atomic::Ordering::Acquire)
            & super::EPOCH_GATE_BARRIER
            == 0
            && std::time::Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert_ne!(
            transport
                .epoch_gate()
                .load(std::sync::atomic::Ordering::Acquire)
                & super::EPOCH_GATE_BARRIER,
            0,
            "barrier must become visible before it waits"
        );
        assert!(transport.begin_epoch_publication().is_none());
        assert!(
            done_rx.try_recv().is_err(),
            "barrier waits for prior publisher"
        );
        drop(publication);
        assert!(done_rx.recv_timeout(Duration::from_secs(1)).unwrap());
        assert!(transport.begin_epoch_publication().is_none());
        transport.end_epoch_barrier();
        assert!(transport.begin_epoch_publication().is_some());
    });
}

#[test]
fn helper_reserves_output_before_processing_and_requires_consumer_release() {
    let transport = super::SandboxTransport::anonymous(0).unwrap();
    publish_input(&transport, 1, 4);
    assert!(transport.begin_output_block(1));
    assert!(!transport.begin_output_block(1));
    transport.publish_output_block(1);
    assert!(transport.has_output_block(1));
    assert!(!transport.begin_output_block(1));
    let header = transport.read_output_header(1).unwrap();
    assert_eq!(header.request_id, 1);
    assert_eq!(header.session_id, transport.session_id);
    assert_ne!(header.stream_epoch, 0);
    assert!(header.frames > 0 && header.frames <= super::MAX_SANDBOX_BLOCK_FRAMES as u32);
    assert_eq!(
        header.delivery_render_start,
        header.input_render_start + u64::from(header.frames)
    );
    assert_eq!(header.status, 0);
    assert_eq!(header.layout_id, 1);
    assert_eq!(header.stream_epoch, 1);
    assert_eq!(
        header.frames as usize,
        transport
            .input_frame_count(1)
            .load(std::sync::atomic::Ordering::Acquire) as usize
    );
    assert!(transport.begin_output_read(1));
    transport.end_output_read(1);
    publish_input(&transport, 9, 4);
    assert!(transport.begin_output_block(9));
}

#[test]
fn wrapped_output_reclaims_late_ready_generation_under_reader_ownership() {
    let transport = super::SandboxTransport::anonymous(0).unwrap();
    publish_input(&transport, 1, 4);
    assert!(transport.begin_output_block(1));
    transport.publish_output_block(1);
    transport.reclaim_late_output_blocks(9);
    assert_eq!(transport.output_owner_load(1), SlotOwner::Empty as u32);
    publish_input(&transport, 9, 4);
    assert!(transport.begin_output_block(9));
    assert_eq!(
        transport.output_owner_load(1),
        super::protocol_v2::SlotOwner::Writing as u32
    );
}

#[test]
fn epoch_retirement_releases_ready_input_without_allowing_old_processing() {
    let transport = super::SandboxTransport::anonymous(0).unwrap();
    publish_input(&transport, 1, 4);
    transport.retire_ready_inputs();
    assert_eq!(transport.input_owner_load(1), SlotOwner::Empty as u32);
    assert!(!transport.begin_input_read(1));
    assert!(!transport.begin_output_block(1));
}

#[test]
fn skipped_input_recovery_owns_each_ready_slot_then_releases_it() {
    let transport = super::SandboxTransport::anonymous(0).unwrap();
    publish_input(&transport, 2, 4);
    let mut notes = [super::SandboxMidiEvent {
        sample_offset: 0,
        data: [0; 3],
    }; super::MAX_BLOCK_PARAM_EVENTS];
    let mut params = [super::InputParamEvent::default(); super::MAX_BLOCK_PARAM_EVENTS];
    assert_eq!(
        transport.read_input_events(2, &mut notes, &mut params),
        Some((0, 0, false))
    );
    assert_eq!(transport.input_owner_load(2), SlotOwner::Empty as u32);
    assert!(transport.reset_input_slot(2));
    assert!(transport.reserve_input_slot(10));
    assert!(!transport.reset_input_slot(2));
    transport.abort_input_write(10);
}

#[test]
fn helper_epoch_change_requires_reset_ack_before_accepting_new_timeline() {
    let transport = super::SandboxTransport::anonymous(0).unwrap();
    assert!(!transport.observe_timeline_epoch(4));
    assert!(!transport.observe_timeline_epoch(4));
    assert!(transport.observe_timeline_epoch(5));
    assert!(transport.begin_epoch_barrier());
    transport.request_epoch_reset(5);
    assert_eq!(transport.pending_epoch_reset(), Some(5));
    transport.complete_epoch_reset(5);
    assert_eq!(transport.pending_epoch_reset(), None);
    assert!(!transport.observe_timeline_epoch(5));
}

#[test]
fn plugin_generated_midi_routing_is_explicitly_unsupported() {
    let chain = super::SandboxGainChain::local_fallback(0);
    assert_eq!(
        chain.generated_midi_routing(),
        super::GeneratedMidiRouting::Unsupported
    );
}

#[test]
fn contiguous_render_blocks_do_not_increment_the_stream_epoch() {
    let chain = super::SandboxGainChain::local_fallback(0);
    chain.capture_legacy_context(77, 128);
    chain.capture_legacy_context(78, 128);
    use std::sync::atomic::Ordering;
    let a = 77 % super::SANDBOX_RING_BLOCKS;
    let b = 78 % super::SANDBOX_RING_BLOCKS;
    assert_ne!(
        chain
            .transport
            .input_stream_epoch(a)
            .load(Ordering::Acquire),
        0
    );
    assert_eq!(
        chain
            .transport
            .input_stream_epoch(a)
            .load(Ordering::Acquire),
        chain
            .transport
            .input_stream_epoch(b)
            .load(Ordering::Acquire)
    );
    assert_eq!(
        chain
            .transport
            .input_render_start(a)
            .load(Ordering::Acquire),
        0
    );
    assert_eq!(
        chain
            .transport
            .input_render_start(b)
            .load(Ordering::Acquire),
        128
    );
}

#[test]
fn production_readers_reject_unknown_layout_and_reserved_packet_capabilities() {
    let mutations: [fn(&mut Header); 3] = [
        |h| h.layout_id = 2,
        |h| h.bus_count = 17,
        |h| h.payload_bytes = u32::MAX,
    ];
    for mutate in mutations {
        let transport = super::SandboxTransport::anonymous(0).unwrap();
        publish_input(&transport, 1, 16);
        let base = super::v2_header_offset(1);
        let mut header = Header::decode(&transport.mmap[base..base + 256]).unwrap();
        mutate(&mut header);
        transport.write_v2_bytes(base + 4, &header.encode()[4..]);
        assert!(
            !transport.begin_input_read(1),
            "invalid input accepted: {header:?}"
        );
        let transport = super::SandboxTransport::anonymous(0).unwrap();
        publish_input(&transport, 1, 16);
        assert!(transport.begin_output_block(1));
        transport.publish_output_block(1);
        let base = super::output_header_offset(1);
        let mut header = transport.read_output_header(1).unwrap();
        mutate(&mut header);
        transport.write_v2_bytes(base + 4, &header.encode()[4..]);
        assert!(
            !transport.begin_output_read(1),
            "invalid output accepted: {header:?}"
        );
    }
}

#[test]
fn live_input_owner_word_is_at_the_schema_header_offset_zero() {
    let transport = super::SandboxTransport::anonymous(0).unwrap();
    assert!(transport.reserve_input_slot(1));
    let offset = super::v2_header_offset(1);
    // SAFETY: exact aligned schema owner word, observed through the platform shim.
    let owner =
        unsafe { super::float_audio_ipc_v2_owner_load(transport.mmap.as_ptr().add(offset).cast()) };
    assert_eq!(owner, SlotOwner::Writing as u32);
    transport.write_v2_input(1, 16, None);
    assert_eq!(
        transport.input_owner_load(1),
        SlotOwner::Writing as u32,
        "metadata encoding cannot overwrite the live owner word"
    );
}

#[test]
fn input_parameter_events_are_not_advertised_as_plugin_generated_output() {
    use std::sync::atomic::Ordering;
    let transport = super::SandboxTransport::anonymous(0).unwrap();
    transport.param_event_count(1).store(1, Ordering::Release);
    transport.param_event_id(1, 0).store(0, Ordering::Release);
    transport
        .param_event_offset(1, 0)
        .store(0, Ordering::Release);
    transport
        .param_event_value(1, 0)
        .store(0.5_f64.to_bits(), Ordering::Release);
    publish_input(&transport, 1, 16);
    assert!(transport.begin_output_block(1));
    assert_eq!(transport.read_output_header(1).unwrap().event_count, 0);
}

#[test]
fn engine_context_route_rejects_a_ready_result_from_the_previous_identity() {
    use super::{SandboxBlockContext, SandboxBusBuffer, SandboxGainChain};
    let mutations: [fn(&mut SandboxBlockContext); 6] = [
        |c| c.session_id += 1,
        |c| c.stream_epoch += 1,
        |c| c.transport_epoch += 1,
        |c| c.plan_revision += 1,
        |c| c.state_epoch += 1,
        |c| {
            c.render_start += 16;
            c.delivery_render_start += 16;
        },
    ];
    for mutate in mutations {
        let chain = SandboxGainChain::local_fallback(0);
        let inputs = [SandboxBusBuffer::new(0, 2, 128)];
        let outputs = [SandboxBusBuffer::new(0, 2, 128)];
        let mut context = SandboxBlockContext {
            session_id: chain.transport.session_id,
            stream_epoch: 9,
            transport_epoch: 0,
            plan_revision: 3,
            state_epoch: 4,
            render_start: 0,
            delivery_render_start: 16,
        };
        assert!(
            !chain
                .process_bus_buffers_rt_block_with_context(16, &inputs, &outputs, context)
                .ready
        );
        context.render_start += 16;
        context.delivery_render_start += 16;
        assert!(
            chain
                .process_bus_buffers_rt_block_with_context(16, &inputs, &outputs, context)
                .ready
        );
        context.render_start += 16;
        context.delivery_render_start += 16;
        mutate(&mut context);
        chain.push_transport_info(super::SandboxTransportInfo {
            timeline_epoch: context.transport_epoch,
            ..Default::default()
        });
        assert!(
            !chain
                .process_bus_buffers_rt_block_with_context(16, &inputs, &outputs, context)
                .ready,
            "old output identity was adopted after context change: {context:?}"
        );
    }
}
