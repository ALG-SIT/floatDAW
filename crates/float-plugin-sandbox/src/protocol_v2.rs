//! Fixed-width Audio IPC v2 metadata schema and validation.

use thiserror::Error;

/// Audio IPC wire major version.
pub const PROTOCOL_MAJOR: u32 = GENERATED_PROTOCOL_MAJOR;
/// Fixed header size in bytes.
pub const HEADER_BYTES: usize = GENERATED_HEADER_BYTES;
/// Header alignment required by the ownership word.
pub const HEADER_ALIGNMENT: usize = 128;
include!(concat!(env!("OUT_DIR"), "/audio_ipc_v2_generated.rs"));

/// Wire-level incompatibility or validation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum IpcError {
    /// Peer protocol major does not match v2.
    #[error("audio IPC major version mismatch")]
    MajorVersion,
    /// Peer schema digest differs from the compiled schema.
    #[error("audio IPC schema hash mismatch")]
    SchemaHash,
    /// Host and helper ABI declarations differ.
    #[error("audio IPC ABI mismatch")]
    Abi,
    /// Manifest region bounds, overlap, or alignment are invalid.
    #[error("audio IPC manifest bounds are invalid")]
    ManifestBounds,
    /// Fixed record has a different byte length.
    #[error("audio IPC record has an invalid byte length")]
    RecordSize,
    /// Reserved bytes or fields are nonzero.
    #[error("audio IPC reserved field is nonzero")]
    Reserved,
    /// Slot ownership transition is not permitted.
    #[error("audio IPC slot ownership transition is invalid")]
    Ownership,
    /// Epoch transition is not at a quiescent barrier.
    #[error("audio IPC epoch barrier is not quiescent")]
    EpochBarrier,
}

/// Process ABI qualification state reported by a helper.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum AbiStatus {
    /// Native host/helper ABI pair passed runtime validation.
    NativeValidated = 1,
    /// Target-pair values were checked, but runtime qualification is absent.
    TargetPairUnverified = 2,
}

/// One immutable region of the actual host/helper mapping (not a fixture).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MappingRegion {
    /// Stable region registry name.
    pub name: String,
    /// Byte offset from the mapping base.
    pub offset: u64,
    /// Full region capacity across the ring.
    pub bytes: u64,
    /// Per-slot stride; zero for the legacy control envelope.
    pub slot_stride_bytes: u64,
    /// Required byte alignment.
    pub alignment: u32,
}

/// Actual mapping agreement included in both startup and Ready messages.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutManifest {
    /// Layout registry key used by packet headers.
    pub layout_id: u64,
    /// Exact file/mapping length.
    pub mapping_bytes: u64,
    /// Ring slots used by every per-slot region.
    pub ring_slots: u32,
    /// All control/header/record/pool/audio regions in offset order.
    pub regions: Vec<MappingRegion>,
}

impl LayoutManifest {
    /// Checked bounds, disjointness, stride, and alignment validation.
    pub fn validate(&self) -> Result<(), IpcError> {
        if self.layout_id == 0
            || self.mapping_bytes == 0
            || self.ring_slots == 0
            || self.regions.is_empty()
        {
            return Err(IpcError::ManifestBounds);
        }
        let mut previous_end = 0;
        for (index, region) in self.regions.iter().enumerate() {
            let end = region
                .offset
                .checked_add(region.bytes)
                .ok_or(IpcError::ManifestBounds)?;
            let required = region
                .slot_stride_bytes
                .checked_mul(u64::from(self.ring_slots))
                .ok_or(IpcError::ManifestBounds)?;
            if region.name.is_empty()
                || region.bytes == 0
                || !region.alignment.is_power_of_two()
                || !region.offset.is_multiple_of(u64::from(region.alignment))
                || region.offset < previous_end
                || end > self.mapping_bytes
                || required > region.bytes
                || (index != 0 && region.slot_stride_bytes == 0)
                || self.regions[..index]
                    .iter()
                    .any(|prior| prior.name == region.name)
            {
                return Err(IpcError::ManifestBounds);
            }
            previous_end = end;
        }
        if previous_end != self.mapping_bytes {
            return Err(IpcError::ManifestBounds);
        }
        Ok(())
    }
}

/// Control-plane handshake copied into the helper Ready reply.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IpcHandshake {
    /// Immutable actual mapping agreement validated before mmap.
    pub layout_manifest: LayoutManifest,
    /// Protocol major version.
    pub protocol_major: u32,
    /// Data-plane profile actually implemented by this helper.
    pub data_plane_profile: u32,
    /// Whether planar bus payloads are exchanged using v2 records.
    pub planar_bus_payloads: bool,
    /// Whether v2 event records are exchanged by the helper.
    pub event_payloads: bool,
    /// Whether v2 subspan records are exchanged by the helper.
    pub subspan_payloads: bool,
    /// SHA-256 digest of the source schema, encoded as lowercase hexadecimal.
    pub schema_hash: String,
    /// Stable target OS/CPU/ABI pair identifier.
    pub abi_id: u32,
    /// ABI qualification status registry value.
    pub abi_status: u32,
    /// Maximum frames in one helper transaction.
    pub max_block_frames: u32,
    /// Number of ring slots.
    pub ring_slots: u32,
    /// Maximum audio buses.
    pub max_buses: u32,
    /// Maximum channels per bus.
    pub max_channels: u32,
    /// Maximum event records per slot.
    pub event_capacity: u32,
    /// Maximum subspan records per slot.
    pub subspan_capacity: u32,
}

impl IpcHandshake {
    /// Compiled helper profile for the requested block capacity.
    pub fn current(max_block_frames: u32) -> Self {
        Self {
            layout_manifest: super::ipc_v2_layout_manifest(),
            protocol_major: PROTOCOL_MAJOR,
            data_plane_profile: PROFILE,
            planar_bus_payloads: true,
            event_payloads: true,
            subspan_payloads: true,
            schema_hash: SCHEMA_HASH
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            abi_id: target_abi_id(),
            abi_status: AbiStatus::TargetPairUnverified as u32,
            max_block_frames,
            ring_slots: 8,
            max_buses: 16,
            max_channels: 2,
            event_capacity: 512,
            subspan_capacity: 16,
        }
    }

    /// Validates protocol, schema, target ABI status, and every fixed capacity.
    pub fn validate(&self, expected: &Self) -> Result<(), IpcError> {
        self.layout_manifest.validate()?;
        expected.layout_manifest.validate()?;
        if self.layout_manifest != expected.layout_manifest {
            return Err(IpcError::ManifestBounds);
        }
        if self.protocol_major != PROTOCOL_MAJOR {
            return Err(IpcError::MajorVersion);
        }
        if self.schema_hash != expected.schema_hash
            || expected.schema_hash
                != SCHEMA_HASH
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
        {
            return Err(IpcError::SchemaHash);
        }
        if self.abi_id == 0
            || self.abi_id != expected.abi_id
            || self.abi_status != expected.abi_status
        {
            return Err(IpcError::Abi);
        }
        if self.data_plane_profile != expected.data_plane_profile
            || self.planar_bus_payloads != expected.planar_bus_payloads
            || self.event_payloads != expected.event_payloads
            || self.subspan_payloads != expected.subspan_payloads
        {
            return Err(IpcError::ManifestBounds);
        }
        if self.max_block_frames == 0
            || self.max_block_frames > 1024
            || self.max_block_frames != expected.max_block_frames
            || self.ring_slots != expected.ring_slots
            || self.max_buses != expected.max_buses
            || self.max_channels != expected.max_channels
            || self.event_capacity != expected.event_capacity
            || self.subspan_capacity != expected.subspan_capacity
        {
            return Err(IpcError::ManifestBounds);
        }
        Ok(())
    }
}

fn target_abi_id() -> u32 {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => 1,
        ("macos", "x86_64") => 2,
        ("windows", "x86_64") => 3,
        ("windows", "aarch64") => 4,
        ("linux", "x86_64") => 5,
        ("linux", "aarch64") => 6,
        _ => 0,
    }
}

/// Fixed-capacity layout agreement for one mapping.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioIpcManifest {
    /// Mapping byte length.
    pub mapping_bytes: u64,
    /// Start of planar F32 audio data.
    pub audio_offset: u64,
    /// Audio region capacity in bytes.
    pub audio_bytes: u64,
    /// Start of fixed event records.
    pub event_offset: u64,
    /// Event region capacity in bytes.
    pub event_bytes: u64,
    /// Start of fixed subspan records.
    pub subspan_offset: u64,
    /// Subspan region capacity in bytes.
    pub subspan_bytes: u64,
    /// Ring slot count.
    pub ring_slots: u32,
    /// Bytes per slot, including all records and payload pools.
    pub slot_stride: u32,
    /// Maximum events per slot.
    pub event_capacity: u32,
    /// Maximum subspans per slot.
    pub subspan_capacity: u32,
    /// Runtime ABI status.
    pub abi: AbiStatus,
    /// Schema digest shared by both peers.
    pub schema_hash: [u8; 32],
}

impl AudioIpcManifest {
    /// Small valid fixture for codec and manifest tests.
    pub fn fixture() -> Self {
        Self {
            mapping_bytes: 65_536,
            audio_offset: 256,
            audio_bytes: 32_768,
            event_offset: 33_024,
            event_bytes: 16_000,
            subspan_offset: 49_024,
            subspan_bytes: 16_384,
            ring_slots: 8,
            slot_stride: 4_096,
            event_capacity: 50,
            subspan_capacity: 16,
            abi: AbiStatus::TargetPairUnverified,
            schema_hash: SCHEMA_HASH,
        }
    }

    /// Rejects overflow, overlap, bad alignment, and capacities beyond regions.
    pub fn validate(&self) -> Result<(), IpcError> {
        let regions = [
            (self.audio_offset, self.audio_bytes),
            (self.event_offset, self.event_bytes),
            (self.subspan_offset, self.subspan_bytes),
        ];
        if self.mapping_bytes < HEADER_BYTES as u64
            || self.ring_slots == 0
            || self.slot_stride == 0
            || self.event_capacity == 0
            || self.subspan_capacity == 0
            || !self.audio_offset.is_multiple_of(4)
            || !self.event_offset.is_multiple_of(8)
            || !self.subspan_offset.is_multiple_of(8)
        {
            return Err(IpcError::ManifestBounds);
        }
        let mut sorted = regions;
        sorted.sort_unstable_by_key(|region| region.0);
        let mut previous_end = HEADER_BYTES as u64;
        for (offset, size) in sorted {
            let end = offset.checked_add(size).ok_or(IpcError::ManifestBounds)?;
            if offset < previous_end || end > self.mapping_bytes {
                return Err(IpcError::ManifestBounds);
            }
            previous_end = end;
        }
        let required_events = u64::from(self.ring_slots)
            .checked_mul(u64::from(self.event_capacity))
            .and_then(|n| n.checked_mul(40))
            .ok_or(IpcError::ManifestBounds)?;
        let required_subspans = u64::from(self.ring_slots)
            .checked_mul(u64::from(self.subspan_capacity))
            .and_then(|n| n.checked_mul(64))
            .ok_or(IpcError::ManifestBounds)?;
        let required_audio = u64::from(self.ring_slots)
            .checked_mul(u64::from(self.slot_stride))
            .ok_or(IpcError::ManifestBounds)?;
        if required_audio > self.audio_bytes
            || required_events > self.event_bytes
            || required_subspans > self.subspan_bytes
        {
            return Err(IpcError::ManifestBounds);
        }
        Ok(())
    }
}

/// Validates the peer's protocol claims before the helper enters Ready state.
pub fn validate_handshake(
    major: u32,
    schema_hash: [u8; 32],
    abi: AbiStatus,
    manifest: &AudioIpcManifest,
) -> Result<(), IpcError> {
    if major != PROTOCOL_MAJOR {
        return Err(IpcError::MajorVersion);
    }
    if schema_hash != SCHEMA_HASH || manifest.schema_hash != schema_hash {
        return Err(IpcError::SchemaHash);
    }
    if abi != manifest.abi {
        return Err(IpcError::Abi);
    }
    manifest.validate()
}

/// Fixed 256-byte audio packet header for the negotiated planar data plane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Header {
    /// Request sequence.
    pub request_id: u64,
    /// Session identifier.
    pub session_id: u64,
    /// Audio stream generation.
    pub stream_epoch: u64,
    /// Transport discontinuity generation.
    pub transport_epoch: u64,
    /// Plan generation.
    pub plan_revision: u64,
    /// DSP state generation.
    pub state_epoch: u64,
    /// Input content frame.
    pub input_render_start: u64,
    /// Output delivery frame.
    pub delivery_render_start: u64,
    /// Frames in the audio payload.
    pub frames: u32,
    /// Number of active buses.
    pub bus_count: u32,
    /// Number of event records.
    pub event_count: u32,
    /// Number of subspan records.
    pub subspan_count: u32,
    /// Bytes used by payload pools.
    pub payload_bytes: u32,
    /// Packet flags.
    pub flags: u32,
    /// Result status.
    pub status: u32,
    /// Key into the locally validated manifest table.
    pub layout_id: u64,
}

impl Header {
    /// Deterministic fixture matching the fixed header offsets.
    pub fn fixture() -> Self {
        Self {
            request_id: 1,
            session_id: 2,
            stream_epoch: 3,
            transport_epoch: 4,
            plan_revision: 5,
            state_epoch: 6,
            input_render_start: 7,
            delivery_render_start: 8,
            frames: 128,
            bus_count: 2,
            event_count: 3,
            subspan_count: 1,
            payload_bytes: 16,
            flags: 0,
            status: 0,
            layout_id: 9,
        }
    }

    /// Serializes to the fixed header with reserved bytes zeroed.
    pub fn encode(&self) -> [u8; HEADER_BYTES] {
        let mut out = [0; HEADER_BYTES];
        put_u32(&mut out, 128, PROTOCOL_MAJOR);
        put_u32(&mut out, 132, HEADER_BYTES as u32);
        for (offset, value) in [
            (136, self.request_id),
            (144, self.session_id),
            (152, self.stream_epoch),
            (160, self.transport_epoch),
            (168, self.plan_revision),
            (176, self.state_epoch),
            (184, self.input_render_start),
            (192, self.delivery_render_start),
            (232, self.layout_id),
        ] {
            put_u64(&mut out, offset, value);
        }
        for (offset, value) in [
            (200, self.frames),
            (204, self.bus_count),
            (208, self.event_count),
            (212, self.subspan_count),
            (216, self.payload_bytes),
            (220, self.flags),
            (224, self.status),
        ] {
            put_u32(&mut out, offset, value);
        }
        out
    }

    /// Parses a fixed header, rejecting version and reserved-byte drift.
    pub fn decode(bytes: &[u8]) -> Result<Self, IpcError> {
        if bytes.len() != HEADER_BYTES {
            return Err(IpcError::RecordSize);
        }
        if get_u32(bytes, 128)? != PROTOCOL_MAJOR {
            return Err(IpcError::MajorVersion);
        }
        if get_u32(bytes, 132)? != HEADER_BYTES as u32 {
            return Err(IpcError::RecordSize);
        }
        // Bytes 0..4 are the live cross-process owner word. Ownership is
        // acquired separately with the platform atomic shim before decoding.
        if bytes[4..128].iter().any(|byte| *byte != 0)
            || bytes[228..232].iter().any(|byte| *byte != 0)
            || bytes[240..].iter().any(|byte| *byte != 0)
        {
            return Err(IpcError::Reserved);
        }
        Ok(Self {
            request_id: get_u64(bytes, 136)?,
            session_id: get_u64(bytes, 144)?,
            stream_epoch: get_u64(bytes, 152)?,
            transport_epoch: get_u64(bytes, 160)?,
            plan_revision: get_u64(bytes, 168)?,
            state_epoch: get_u64(bytes, 176)?,
            input_render_start: get_u64(bytes, 184)?,
            delivery_render_start: get_u64(bytes, 192)?,
            frames: get_u32(bytes, 200)?,
            bus_count: get_u32(bytes, 204)?,
            event_count: get_u32(bytes, 208)?,
            subspan_count: get_u32(bytes, 212)?,
            payload_bytes: get_u32(bytes, 216)?,
            flags: get_u32(bytes, 220)?,
            status: get_u32(bytes, 224)?,
            layout_id: get_u64(bytes, 232)?,
        })
    }
}

/// Fixed-width event wire record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventRecord {
    /// Offset within the audio block.
    pub sample_offset: u32,
    /// Schema event kind.
    pub kind: u32,
    /// Parameter or MIDI port identifier.
    pub port_id: u32,
    /// Parameter key or MIDI note key.
    pub key: u32,
    /// F64 value bit pattern.
    pub value_bits: u64,
    /// Offset into the fixed extra-data pool.
    pub extra_offset: u32,
    /// Extra-data byte count.
    pub extra_bytes: u32,
    /// Stable producer sequence.
    pub producer_sequence: u64,
}

impl EventRecord {
    /// Serializes the 40-byte event record in little-endian order.
    pub fn encode(self) -> [u8; 40] {
        let mut out = [0; 40];
        put_u32(&mut out, 0, self.sample_offset);
        put_u32(&mut out, 4, self.kind);
        put_u32(&mut out, 8, self.port_id);
        put_u32(&mut out, 12, self.key);
        put_u64(&mut out, 16, self.value_bits);
        put_u32(&mut out, 24, self.extra_offset);
        put_u32(&mut out, 28, self.extra_bytes);
        put_u64(&mut out, 32, self.producer_sequence);
        out
    }

    /// Parses a fixed-width little-endian event record.
    pub fn decode(bytes: &[u8]) -> Result<Self, IpcError> {
        if bytes.len() != 40 {
            return Err(IpcError::RecordSize);
        }
        Ok(Self {
            sample_offset: get_u32(bytes, 0)?,
            kind: get_u32(bytes, 4)?,
            port_id: get_u32(bytes, 8)?,
            key: get_u32(bytes, 12)?,
            value_bits: get_u64(bytes, 16)?,
            extra_offset: get_u32(bytes, 24)?,
            extra_bytes: get_u32(bytes, 28)?,
            producer_sequence: get_u64(bytes, 32)?,
        })
    }

    /// Checks the record's frame and variable-payload range before dereferencing it.
    pub fn validate(self, frames: u32, extra_pool_bytes: u32) -> Result<(), IpcError> {
        if self.sample_offset >= frames {
            return Err(IpcError::ManifestBounds);
        }
        let end = self
            .extra_offset
            .checked_add(self.extra_bytes)
            .ok_or(IpcError::ManifestBounds)?;
        if end > extra_pool_bytes || !self.extra_offset.is_multiple_of(4) {
            return Err(IpcError::ManifestBounds);
        }
        Ok(())
    }
}

/// Validates ordered subspans that cover the whole audio block without gaps.
pub fn validate_subspan_coverage(records: &[SubspanRecord], frames: u32) -> Result<(), IpcError> {
    if frames == 0 || records.is_empty() {
        return Err(IpcError::ManifestBounds);
    }
    let mut expected_offset = 0_u32;
    for record in records {
        if record.frames == 0 || record.frame_offset != expected_offset {
            return Err(IpcError::ManifestBounds);
        }
        expected_offset = expected_offset
            .checked_add(record.frames)
            .ok_or(IpcError::ManifestBounds)?;
    }
    if expected_offset != frames {
        return Err(IpcError::ManifestBounds);
    }
    Ok(())
}

/// Fixed-width audio bus descriptor record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BusRecord {
    /// Stable bus identifier.
    pub bus_id: u32,
    /// Channel count.
    pub channels: u32,
    /// Maximum frames carried by this bus.
    pub capacity_frames: u32,
    /// Audio format registry value.
    pub format: u32,
    /// Offset from the mapping base.
    pub audio_offset: u64,
    /// Bytes between adjacent planar channels.
    pub channel_stride_bytes: u32,
    /// Bus flags.
    pub flags: u32,
}

impl BusRecord {
    /// Serializes the 32-byte bus record in little-endian order.
    pub fn encode(self) -> [u8; 32] {
        let mut out = [0; 32];
        for (offset, value) in [
            (0, self.bus_id),
            (4, self.channels),
            (8, self.capacity_frames),
            (12, self.format),
        ] {
            put_u32(&mut out, offset, value);
        }
        put_u64(&mut out, 16, self.audio_offset);
        put_u32(&mut out, 24, self.channel_stride_bytes);
        put_u32(&mut out, 28, self.flags);
        out
    }

    /// Parses a fixed-width little-endian bus descriptor.
    pub fn decode(bytes: &[u8]) -> Result<Self, IpcError> {
        if bytes.len() != 32 {
            return Err(IpcError::RecordSize);
        }
        Ok(Self {
            bus_id: get_u32(bytes, 0)?,
            channels: get_u32(bytes, 4)?,
            capacity_frames: get_u32(bytes, 8)?,
            format: get_u32(bytes, 12)?,
            audio_offset: get_u64(bytes, 16)?,
            channel_stride_bytes: get_u32(bytes, 24)?,
            flags: get_u32(bytes, 28)?,
        })
    }
}

/// Fixed-width timeline/context subspan record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubspanRecord {
    /// First frame in the packet.
    pub frame_offset: u32,
    /// Frames covered by this subspan.
    pub frames: u32,
    /// Signed content position.
    pub content_start: i64,
    /// Loop iteration at this boundary.
    pub loop_iteration: u64,
    /// Beat position as an F64 bit pattern.
    pub beat_f64_bits: u64,
    /// Tempo as an F64 bit pattern.
    pub tempo_f64_bits: u64,
    /// Time signature numerator.
    pub signature_numerator: u32,
    /// Time signature denominator.
    pub signature_denominator: u32,
    /// Transport flag registry.
    pub transport_flags: u32,
    /// Context validity bitset.
    pub context_validity: u32,
}

impl SubspanRecord {
    /// Serializes the 64-byte record with reserved bytes set to zero.
    pub fn encode(self) -> [u8; 64] {
        let mut out = [0; 64];
        put_u32(&mut out, 0, self.frame_offset);
        put_u32(&mut out, 4, self.frames);
        put_u64(&mut out, 8, self.content_start as u64);
        put_u64(&mut out, 16, self.loop_iteration);
        put_u64(&mut out, 24, self.beat_f64_bits);
        put_u64(&mut out, 32, self.tempo_f64_bits);
        put_u32(&mut out, 40, self.signature_numerator);
        put_u32(&mut out, 44, self.signature_denominator);
        put_u32(&mut out, 48, self.transport_flags);
        put_u32(&mut out, 52, self.context_validity);
        out
    }

    /// Parses a subspan and rejects a nonzero reserved tail.
    pub fn decode(bytes: &[u8]) -> Result<Self, IpcError> {
        if bytes.len() != 64 {
            return Err(IpcError::RecordSize);
        }
        if bytes[56..64].iter().any(|byte| *byte != 0) {
            return Err(IpcError::Reserved);
        }
        Ok(Self {
            frame_offset: get_u32(bytes, 0)?,
            frames: get_u32(bytes, 4)?,
            content_start: get_u64(bytes, 8)? as i64,
            loop_iteration: get_u64(bytes, 16)?,
            beat_f64_bits: get_u64(bytes, 24)?,
            tempo_f64_bits: get_u64(bytes, 32)?,
            signature_numerator: get_u32(bytes, 40)?,
            signature_denominator: get_u32(bytes, 44)?,
            transport_flags: get_u32(bytes, 48)?,
            context_validity: get_u32(bytes, 52)?,
        })
    }
}

/// Slot owner values from the wire registry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum SlotOwner {
    /// No process owns the slot.
    Empty = OWNER_EMPTY,
    /// Producer is writing the slot.
    Writing = OWNER_WRITING,
    /// Slot is ready for the consumer.
    Ready = OWNER_READY,
    /// Consumer owns the slot.
    Reading = OWNER_READING,
}

impl SlotOwner {
    /// Applies only legal producer/consumer ownership transitions.
    pub fn transition(&mut self, next: Self) -> Result<(), IpcError> {
        let valid = matches!(
            (*self, next),
            (Self::Empty, Self::Writing)
                | (Self::Writing, Self::Ready)
                | (Self::Ready, Self::Reading)
                | (Self::Reading, Self::Empty)
        );
        if !valid {
            return Err(IpcError::Ownership);
        }
        *self = next;
        Ok(())
    }
}

/// Epoch barrier states enforced by the helper lifecycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpochBarrier {
    /// Old requests may still be completing.
    ProcessingOld,
    /// Old Ready inputs are retired without processing.
    RetiringOldReady,
    /// State reset and transport chase are in progress.
    Resetting,
    /// New epoch is accepted and acknowledged.
    AcceptingNew,
}

impl EpochBarrier {
    /// Advances the epoch barrier in the required order.
    pub fn advance(&mut self, in_flight: u32, old_ready: u32) -> Result<(), IpcError> {
        *self = match (*self, in_flight, old_ready) {
            (Self::ProcessingOld, 0, _) => Self::RetiringOldReady,
            (Self::RetiringOldReady, 0, 0) => Self::Resetting,
            (Self::Resetting, 0, 0) => Self::AcceptingNew,
            (Self::AcceptingNew, _, _) => return Ok(()),
            _ => return Err(IpcError::EpochBarrier),
        };
        Ok(())
    }
}

fn put_u32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn put_u64(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
fn get_u32(bytes: &[u8], offset: usize) -> Result<u32, IpcError> {
    let b = bytes.get(offset..offset + 4).ok_or(IpcError::RecordSize)?;
    Ok(u32::from_le_bytes(
        b.try_into().map_err(|_| IpcError::RecordSize)?,
    ))
}
fn get_u64(bytes: &[u8], offset: usize) -> Result<u64, IpcError> {
    let b = bytes.get(offset..offset + 8).ok_or(IpcError::RecordSize)?;
    Ok(u64::from_le_bytes(
        b.try_into().map_err(|_| IpcError::RecordSize)?,
    ))
}
