#include <cstdint>
#include "audio_ipc_v2_generated.h"
#if defined(_MSC_VER)
#include <windows.h>
static_assert(sizeof(LONG) == sizeof(std::uint32_t));
static_assert(alignof(LONG) >= alignof(std::uint32_t));
extern "C" std::uint32_t float_audio_ipc_v2_owner_load(const std::uint32_t* word) {
  return static_cast<std::uint32_t>(InterlockedCompareExchange(
      reinterpret_cast<volatile LONG*>(const_cast<std::uint32_t*>(word)), 0, 0));
}
extern "C" bool float_audio_ipc_v2_owner_cas(std::uint32_t* word, std::uint32_t expected, std::uint32_t desired) {
  return static_cast<std::uint32_t>(InterlockedCompareExchange(
      reinterpret_cast<volatile LONG*>(word), static_cast<LONG>(desired), static_cast<LONG>(expected))) == expected;
}
extern "C" void float_audio_ipc_v2_owner_store(std::uint32_t* word, std::uint32_t value) {
  InterlockedExchange(reinterpret_cast<volatile LONG*>(word), static_cast<LONG>(value));
}
#else
static_assert(__atomic_always_lock_free(sizeof(std::uint32_t), nullptr), "shared owner atomics must be lock-free");
static_assert(alignof(std::uint32_t) >= 4);
extern "C" std::uint32_t float_audio_ipc_v2_owner_load(const std::uint32_t* word) {
  return __atomic_load_n(word, __ATOMIC_ACQUIRE);
}
extern "C" bool float_audio_ipc_v2_owner_cas(std::uint32_t* word, std::uint32_t expected, std::uint32_t desired) {
  return __atomic_compare_exchange_n(word, &expected, desired, false, __ATOMIC_ACQ_REL, __ATOMIC_RELAXED);
}
extern "C" void float_audio_ipc_v2_owner_store(std::uint32_t* word, std::uint32_t value) {
  __atomic_store_n(word, value, __ATOMIC_RELEASE);
}
#endif

namespace {
void put32(std::uint8_t* out, std::uint32_t offset, std::uint32_t value) {
  for (std::uint32_t i = 0; i < 4; ++i) out[offset + i] = static_cast<std::uint8_t>(value >> (8 * i));
}
void put64(std::uint8_t* out, std::uint32_t offset, std::uint64_t value) {
  for (std::uint32_t i = 0; i < 8; ++i) out[offset + i] = static_cast<std::uint8_t>(value >> (8 * i));
}
}  // namespace

extern "C" void float_audio_ipc_v2_encode_event(
    std::uint32_t sample_offset, std::uint32_t kind, std::uint32_t port_id,
    std::uint32_t key, std::uint64_t value_bits, std::uint32_t extra_offset,
    std::uint32_t extra_bytes, std::uint64_t producer_sequence,
    std::uint8_t out[FLOAT_AUDIO_IPC_V2_EVENT_BYTES]) {
  put32(out, 0, sample_offset);
  put32(out, 4, kind);
  put32(out, 8, port_id);
  put32(out, 12, key);
  put64(out, 16, value_bits);
  put32(out, 24, extra_offset);
  put32(out, 28, extra_bytes);
  put64(out, 32, producer_sequence);
}

extern "C" void float_audio_ipc_v2_encode_header(
    std::uint64_t request_id, std::uint64_t session_id,
    std::uint64_t stream_epoch, std::uint64_t transport_epoch,
    std::uint64_t plan_revision, std::uint64_t state_epoch,
    std::uint64_t input_render_start, std::uint64_t delivery_render_start,
    std::uint32_t frames, std::uint32_t bus_count, std::uint32_t event_count,
    std::uint32_t subspan_count, std::uint32_t payload_bytes,
    std::uint32_t flags, std::uint32_t status, std::uint64_t layout_id,
    std::uint8_t out[FLOAT_AUDIO_IPC_V2_HEADER_BYTES]) {
  for (std::uint32_t i = 0; i < FLOAT_AUDIO_IPC_V2_HEADER_BYTES; ++i) out[i] = 0;
  put32(out, 128, FLOAT_AUDIO_IPC_V2_MAJOR);
  put32(out, 132, FLOAT_AUDIO_IPC_V2_HEADER_BYTES);
  put64(out, 136, request_id); put64(out, 144, session_id);
  put64(out, 152, stream_epoch); put64(out, 160, transport_epoch);
  put64(out, 168, plan_revision); put64(out, 176, state_epoch);
  put64(out, 184, input_render_start); put64(out, 192, delivery_render_start);
  put32(out, 200, frames); put32(out, 204, bus_count);
  put32(out, 208, event_count); put32(out, 212, subspan_count);
  put32(out, 216, payload_bytes); put32(out, 220, flags);
  put32(out, 224, status); put64(out, 232, layout_id);
}

extern "C" void float_audio_ipc_v2_encode_bus(
    std::uint32_t bus_id, std::uint32_t channels,
    std::uint32_t capacity_frames, std::uint32_t format,
    std::uint64_t audio_offset, std::uint32_t channel_stride_bytes,
    std::uint32_t flags, std::uint8_t out[FLOAT_AUDIO_IPC_V2_BUS_BYTES]) {
  put32(out, 0, bus_id); put32(out, 4, channels);
  put32(out, 8, capacity_frames); put32(out, 12, format);
  put64(out, 16, audio_offset); put32(out, 24, channel_stride_bytes);
  put32(out, 28, flags);
}

extern "C" void float_audio_ipc_v2_encode_subspan(
    std::uint32_t frame_offset, std::uint32_t frames,
    std::uint64_t content_start_bits, std::uint64_t loop_iteration,
    std::uint64_t beat_f64_bits, std::uint64_t tempo_f64_bits,
    std::uint32_t signature_numerator, std::uint32_t signature_denominator,
    std::uint32_t transport_flags, std::uint32_t context_validity,
    std::uint8_t out[FLOAT_AUDIO_IPC_V2_SUBSPAN_BYTES]) {
  for (std::uint32_t i = 0; i < FLOAT_AUDIO_IPC_V2_SUBSPAN_BYTES; ++i) out[i] = 0;
  put32(out, 0, frame_offset); put32(out, 4, frames);
  put64(out, 8, content_start_bits); put64(out, 16, loop_iteration);
  put64(out, 24, beat_f64_bits); put64(out, 32, tempo_f64_bits);
  put32(out, 40, signature_numerator); put32(out, 44, signature_denominator);
  put32(out, 48, transport_flags); put32(out, 52, context_validity);
}
