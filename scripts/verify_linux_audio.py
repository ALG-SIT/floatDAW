#!/usr/bin/env python3
"""Verify installed Linux Float DAW audio rendering, mixer controls, and WAV export.

Runs against an installed portable or package layout without display or audio
hardware, using only the Python standard library and the installed `floatctl`.
"""

import argparse
import hashlib
import json
import math
import os
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import uuid
from array import array
from pathlib import Path

SAMPLE_RATES = (44100, 48000, 96000)
PREVIEW_SAMPLE_RATE = 48000
PREVIEW_FRAMES = 96000  # 2.0 s at 48 kHz (4 beats at 120 BPM)
CLIP_TICKS = 3840000  # 4 beats (960,000 ticks/beat)
TAIL_SECONDS = 0.5
EXPECTED_EXPORT_SECONDS = 2.0 + TAIL_SECONDS
MINUS_6DB_LINEAR = 10.0 ** (-6.0 / 20.0)
MINUS_6DB_TOLERANCE = 0.02
# Tolerance rationale (kept loose on purpose to avoid false negatives):
# - PAN_ACTIVE_RATIO: a hard-panned channel keeps the source level up to the pan law
#   and float rounding; +/-5% absorbs law differences without hiding a missing pan.
# - PAN_BLEED_RATIO_MAX: the opposite channel must be effectively silent (<0.5% of RMS).
# - WAV_PREVIEW_RATIO: render_preview and the 48 kHz WAV prefix share one render path,
#   but WAV quantisation to --bits-per-sample (16-bit worst case) and tail handling
#   can shift metrics slightly; +/-2% is well above quantisation error.
# - RATE_RMS_RATIO: 44.1/96 kHz resample the same notes, so RMS differs by sample
#   alignment and filter/oscillator band limiting; +/-10% catches level or length bugs.
# - The repeat-export SHA check is deliberately exact: same binary, project and rate
#   must be deterministic. Relax it only if the engine stops being bit-deterministic.
PAN_ACTIVE_RATIO_MIN = 0.95
PAN_ACTIVE_RATIO_MAX = 1.05
PAN_BLEED_RATIO_MAX = 0.005
SILENCE_PEAK_MAX = 1e-6
MIN_ACTIVE_PEAK = 1e-3
MIN_ACTIVE_RMS = 1e-4
RATE_RMS_RATIO_MIN = 0.90
RATE_RMS_RATIO_MAX = 1.10
WAV_PREVIEW_RATIO_MIN = 0.98
WAV_PREVIEW_RATIO_MAX = 1.02
NATIVE_FRAME_TOLERANCE = 64
EXPORT_RPC_GRACE_MAX_SECONDS = 15.0


class _InterruptedSignal(BaseException):
    """Raised when the script receives SIGINT or SIGTERM."""

    def __init__(self, signum: int) -> None:
        super().__init__(f"interrupted by signal {signum}")
        self.signum = signum


def _positive_finite_float(raw: str) -> float:
    try:
        value = float(raw)
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"invalid float value: {raw!r}") from exc
    if not math.isfinite(value) or value <= 0.0:
        raise argparse.ArgumentTypeError(
            f"must be a positive finite number, got {raw!r}"
        )
    return value


def _accumulate_stereo_metrics(
    samples,
    *,
    scale: float = 1.0,
    compute_hash: bool = False,
    prefix_frames: int | None = None,
) -> dict:
    """Compute finite/peak/RMS (and optional sha256 / prefix) metrics for interleaved stereo samples."""
    non_finite = 0
    peak = 0.0
    sum_sq = 0.0
    sum_sq_l = 0.0
    sum_sq_r = 0.0
    finite_count = 0
    finite_l = 0
    finite_r = 0
    packed = array("f") if compute_hash else None

    prefix_limit = prefix_frames * 2 if prefix_frames is not None else None
    prefix_peak = 0.0
    prefix_sum_sq = 0.0
    prefix_sum_sq_l = 0.0
    prefix_sum_sq_r = 0.0
    prefix_finite = 0
    prefix_finite_l = 0
    prefix_finite_r = 0

    count = 0
    for idx, raw_val in enumerate(samples):
        count += 1
        val = float(raw_val) * scale
        if not math.isfinite(val):
            non_finite += 1
            if packed is not None:
                packed.append(0.0)
            continue
        if packed is not None:
            packed.append(val)
        aval = abs(val)
        peak = max(peak, aval)
        sq = val * val
        sum_sq += sq
        finite_count += 1
        is_left = idx % 2 == 0
        if is_left:
            sum_sq_l += sq
            finite_l += 1
        else:
            sum_sq_r += sq
            finite_r += 1
        if prefix_limit is not None and idx < prefix_limit:
            prefix_peak = max(prefix_peak, aval)
            prefix_sum_sq += sq
            prefix_finite += 1
            if is_left:
                prefix_sum_sq_l += sq
                prefix_finite_l += 1
            else:
                prefix_sum_sq_r += sq
                prefix_finite_r += 1

    if count == 0 or count % 2 != 0:
        raise RuntimeError(
            f"stereo interleaved sample count must be positive and even (got {count})"
        )

    metrics: dict = {
        "frames": count // 2,
        "samples": count,
        "non_finite": non_finite,
        "peak": peak,
        "rms": math.sqrt(sum_sq / max(1, finite_count)),
        "rms_l": math.sqrt(sum_sq_l / max(1, finite_l)),
        "rms_r": math.sqrt(sum_sq_r / max(1, finite_r)),
    }
    if packed is not None:
        if sys.byteorder != "little":
            packed.byteswap()
        metrics["sha256"] = hashlib.sha256(packed.tobytes()).hexdigest()
    if prefix_limit is not None:
        metrics["prefix"] = {
            "frames": min(prefix_frames or 0, count // 2),
            "peak": prefix_peak,
            "rms": math.sqrt(prefix_sum_sq / max(1, prefix_finite)),
            "rms_l": math.sqrt(prefix_sum_sq_l / max(1, prefix_finite_l)),
            "rms_r": math.sqrt(prefix_sum_sq_r / max(1, prefix_finite_r)),
        }
    return metrics


def analyze_interleaved_samples(samples: list[float]) -> dict:
    """Compute finite/peak/RMS/hash metrics for interleaved stereo float samples."""
    if not isinstance(samples, list) or len(samples) == 0 or len(samples) % 2 != 0:
        detail = len(samples) if isinstance(samples, list) else type(samples).__name__
        raise RuntimeError(
            f"preview audio must be non-empty stereo interleaved samples (got {detail})"
        )
    return _accumulate_stereo_metrics(samples, compute_hash=True)


WAVE_FORMAT_EXTENSIBLE = 0xFFFE
_GUID_TAIL = bytes.fromhex("00001000800000aa00389b71")
_GUID_PCM = struct.pack("<I", 1) + _GUID_TAIL
_GUID_IEEE_FLOAT = struct.pack("<I", 3) + _GUID_TAIL


def _decode_wav_chunks(data: bytes) -> tuple[int, int, int, int, bytes]:
    if len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise RuntimeError("WAV file has invalid RIFF/WAVE header")
    offset = 12
    fmt_chunk = None
    data_chunk = None
    total_len = len(data)
    while offset + 8 <= total_len:
        chunk_id = data[offset : offset + 4]
        chunk_size = struct.unpack_from("<I", data, offset + 4)[0]
        chunk_start = offset + 8
        chunk_end = chunk_start + chunk_size
        if chunk_end > total_len:
            raise RuntimeError(f"WAV chunk {chunk_id!r} exceeds file size")
        if chunk_id == b"fmt ":
            fmt_chunk = data[chunk_start:chunk_end]
        elif chunk_id == b"data":
            data_chunk = data[chunk_start:chunk_end]
        offset = chunk_end + (chunk_size & 1)
    if fmt_chunk is None or len(fmt_chunk) < 16:
        raise RuntimeError("WAV file is missing a valid fmt chunk")
    if data_chunk is None:
        raise RuntimeError("WAV file is missing a data chunk")
    audio_format, channels, sample_rate, _byte_rate, _block_align, bits_per_sample = (
        struct.unpack_from("<HHIIHH", fmt_chunk, 0)
    )
    if audio_format == WAVE_FORMAT_EXTENSIBLE:
        # WAVE_FORMAT_EXTENSIBLE support was removed in an earlier review, but real
        # release builds need it: Float DAW (hound) writes 24-bit WAV as EXTENSIBLE
        # (format=65534), which made this script fail. Accept it only after checking
        # cbSize >= 22 and the SubFormat GUID, then analyse by the real format.
        # Unknown GUIDs still fail.
        if len(fmt_chunk) < 40:
            raise RuntimeError("WAV EXTENSIBLE fmt chunk is truncated (need 40 bytes)")
        cb_size = struct.unpack_from("<H", fmt_chunk, 16)[0]
        if cb_size < 22:
            raise RuntimeError(f"WAV EXTENSIBLE cbSize must be >= 22, got {cb_size}")
        sub_format = fmt_chunk[24:40]
        if sub_format == _GUID_PCM:
            audio_format = 1
        elif sub_format == _GUID_IEEE_FLOAT:
            audio_format = 3
        else:
            raise RuntimeError(
                f"unsupported WAV EXTENSIBLE SubFormat GUID: {uuid.UUID(bytes_le=sub_format)}"
            )
    return audio_format, channels, sample_rate, bits_per_sample, data_chunk


def _iter_pcm24(pcm: bytes):
    for offset in range(0, len(pcm), 3):
        raw_val = pcm[offset] | (pcm[offset + 1] << 8) | (pcm[offset + 2] << 16)
        if raw_val & 0x800000:
            raw_val -= 0x1000000
        yield raw_val


def inspect_wav(
    path: Path,
    expected_sample_rate: int,
    expected_bits_per_sample: int | None = None,
    expected_duration_seconds: float | None = EXPECTED_EXPORT_SECONDS,
    prefix_frames: int | None = None,
) -> dict:
    """Parse standard stereo RIFF/WAVE (16/24-bit PCM or 32-bit IEEE float) and verify metrics."""
    if not path.is_file():
        raise RuntimeError(f"WAV file is missing: {path}")
    raw = path.read_bytes()
    if len(raw) < 44:
        raise RuntimeError(f"WAV file is unexpectedly small ({len(raw)} bytes): {path}")
    audio_format, channels, sample_rate, bits_per_sample, pcm = _decode_wav_chunks(raw)
    if channels != 2:
        raise RuntimeError(f"WAV channel count mismatch: expected 2, got {channels}")
    if sample_rate != expected_sample_rate:
        raise RuntimeError(
            f"WAV sample rate mismatch: expected {expected_sample_rate}, got {sample_rate}"
        )
    if (
        expected_bits_per_sample is not None
        and bits_per_sample != expected_bits_per_sample
    ):
        raise RuntimeError(
            f"WAV bit depth mismatch: expected {expected_bits_per_sample}, got {bits_per_sample}"
        )
    if (audio_format, bits_per_sample) not in ((1, 16), (1, 24), (3, 32)):
        raise RuntimeError(
            f"unsupported WAV encoding (format={audio_format}, bits={bits_per_sample}) in {path}"
        )

    frame_bytes = channels * (bits_per_sample // 8)
    if len(pcm) == 0 or len(pcm) % frame_bytes != 0:
        raise RuntimeError(
            f"WAV data payload ({len(pcm)} bytes) is empty or not aligned to {frame_bytes}-byte frames"
        )

    if audio_format == 1 and bits_per_sample == 16:
        samples = array("h")
        samples.frombytes(pcm)
        if sys.byteorder != "little":
            samples.byteswap()
        metrics = _accumulate_stereo_metrics(
            samples, scale=1.0 / 32768.0, prefix_frames=prefix_frames
        )
    elif audio_format == 1 and bits_per_sample == 24:
        metrics = _accumulate_stereo_metrics(
            _iter_pcm24(pcm), scale=1.0 / 8388608.0, prefix_frames=prefix_frames
        )
    else:
        samples = array("f")
        samples.frombytes(pcm)
        if sys.byteorder != "little":
            samples.byteswap()
        metrics = _accumulate_stereo_metrics(
            samples, scale=1.0, prefix_frames=prefix_frames
        )

    actual_frames = metrics["frames"]
    duration_seconds = actual_frames / sample_rate
    peak = metrics["peak"]
    rms = metrics["rms"]
    rms_l = metrics["rms_l"]
    rms_r = metrics["rms_r"]
    non_finite = metrics["non_finite"]

    info: dict = {
        "path": str(path),
        "bytes": len(raw),
        "sha256": hashlib.sha256(raw).hexdigest(),
        "audio_format": "ieee_float" if audio_format == 3 else "pcm",
        "channels": channels,
        "sample_rate": sample_rate,
        "bits_per_sample": bits_per_sample,
        "actual_frames": actual_frames,
        "duration_seconds": duration_seconds,
        "non_finite": non_finite,
        "peak": peak,
        "rms": rms,
        "rms_l": rms_l,
        "rms_r": rms_r,
    }
    if "prefix" in metrics:
        info["prefix"] = metrics["prefix"]

    if non_finite > 0:
        raise RuntimeError(f"WAV contains {non_finite} non-finite sample(s): {path}")
    if actual_frames <= 0:
        raise RuntimeError(f"WAV contains zero audio frames: {path}")
    if expected_duration_seconds is not None:
        expected_frames = round(expected_duration_seconds * sample_rate)
        tolerance_frames = (
            NATIVE_FRAME_TOLERANCE
            if sample_rate == PREVIEW_SAMPLE_RATE
            else max(256, int(sample_rate * 0.005))
        )
        if abs(actual_frames - expected_frames) > tolerance_frames:
            raise RuntimeError(
                f"WAV frame count out of range at {sample_rate} Hz: "
                f"expected ~{expected_frames} (+/-{tolerance_frames}), got {actual_frames}"
            )
    if not (
        math.isfinite(peak)
        and math.isfinite(rms)
        and math.isfinite(rms_l)
        and math.isfinite(rms_r)
    ):
        raise RuntimeError(f"WAV metrics are non-finite: {path}")
    if (
        peak < MIN_ACTIVE_PEAK
        or rms < MIN_ACTIVE_RMS
        or rms_l < MIN_ACTIVE_RMS
        or rms_r < MIN_ACTIVE_RMS
    ):
        raise RuntimeError(
            f"WAV audio is silent or unexpectedly weak at {sample_rate} Hz "
            f"(peak={peak:.6g}, rms={rms:.6g}, rms_l={rms_l:.6g}, rms_r={rms_r:.6g})"
        )
    if peak > 1.0001:
        raise RuntimeError(
            f"WAV peak exceeds full scale ({peak:.6g}) at {sample_rate} Hz"
        )
    return info


def _is_expected_float_desktop(pid: int, project: Path) -> bool:
    """Verify via /proc/<pid>/cmdline that pid is our float-desktop process for this project."""
    if pid <= 0:
        return False
    cmdline_path = Path(f"/proc/{pid}/cmdline")
    try:
        raw = cmdline_path.read_bytes()
    except OSError:
        return False
    args = [
        part.decode("utf-8", errors="replace") for part in raw.split(b"\x00") if part
    ]
    if not args:
        return False
    exe_name = Path(args[0]).name
    if exe_name != "float-desktop":
        return False
    return str(project) in args


def _wait_pid_exit(pid: int, project: Path, timeout_seconds: float) -> bool:
    """Wait until pid exits or is no longer our float-desktop process. Returns True if gone."""
    deadline = time.monotonic() + timeout_seconds
    while time.monotonic() < deadline:
        if not _is_expected_float_desktop(pid, project):
            return True
        time.sleep(0.05)
    return not _is_expected_float_desktop(pid, project)


def _terminate_pid(pid: int, project: Path, grace_seconds: float = 5.0) -> None:
    """Safely terminate our float-desktop process after verifying /proc/<pid>/cmdline."""
    if not _is_expected_float_desktop(pid, project):
        return
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        return
    if _wait_pid_exit(pid, project, grace_seconds):
        return
    if not _is_expected_float_desktop(pid, project):
        return
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        return
    _wait_pid_exit(pid, project, 5.0)


def _find_project_float_desktops(project: Path) -> list[int]:
    """Return pids of float-desktop processes owned by us that were opened on project.

    Matches only processes with our uid whose argv[0] is float-desktop and whose
    argv contains the exact (unique, mkdtemp-based) project path, so unrelated
    processes are never selected.
    """
    pids: list[int] = []
    my_uid = os.getuid()
    me = os.getpid()
    try:
        entries = list(Path("/proc").iterdir())
    except OSError:
        return pids
    for entry in entries:
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        if pid == me:
            continue
        try:
            if entry.stat().st_uid != my_uid:
                continue
        except OSError:
            continue
        if _is_expected_float_desktop(pid, project):
            pids.append(pid)
    return pids


def build_isolated_env(work_dir: Path) -> tuple[dict[str, str], Path]:
    isolated_path = work_dir / "empty-system-path"
    isolated_path.mkdir(parents=True, exist_ok=True)
    tmp_dir = work_dir / "tmp"
    runtime_dir = work_dir / "runtime"
    tmp_dir.mkdir(parents=True, exist_ok=True)
    runtime_dir.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    for key in (
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "FLOAT_DESKTOP_BIN",
        "FLOAT_PLUGIN_HOST",
        "FLOAT_PLUGIN_HOST_PATH",
        "FLOAT_VST3_SCANNER",
        "FLOAT_DISABLED_PLUGIN_BACKENDS",
        "FLOAT_VST3_SEARCH_PATHS",
        "FLOAT_MP3_ENCODER_PATH",
        "FLOAT_MUSIC_MAKING_ENGINE",
        "FLOAT_HEADLESS_STOP_FILE",
    ):
        env.pop(key, None)
    # Keep runtime scratch (floatctl logs, headless work dir) inside work_dir so it is
    # removed with it and cannot collide with other runs in the shared /tmp.
    env.update(
        TMPDIR=str(tmp_dir),
        FLOAT_WORK_DIR=str(runtime_dir),
        FLOAT_CONFIG_DIR=str(work_dir / "config"),
        FLOAT_VST3_CACHE_DIR=str(work_dir / "scan-cache"),
        PATH=str(isolated_path),
    )
    return env, isolated_path


def _track_map(state: dict) -> dict[str, dict]:
    tracks = state.get("tracks")
    if not isinstance(tracks, list):
        raise TypeError(
            f"query_state returned invalid tracks list: {type(tracks).__name__}"
        )
    result: dict[str, dict] = {}
    for track in tracks:
        if isinstance(track, dict) and isinstance(track.get("track_id"), str):
            result[track["track_id"]] = track
    return result


def _assert_ratio(
    label: str, actual: float, expected: float, min_ratio: float, max_ratio: float
) -> float:
    if expected <= 0.0:
        raise RuntimeError(
            f"{label}: reference value must be positive (got {expected})"
        )
    ratio = actual / expected
    if not (min_ratio <= ratio <= max_ratio):
        raise RuntimeError(
            f"{label} ratio out of range: got {ratio:.4f} (expected {min_ratio}..{max_ratio}, "
            f"actual={actual:.6g}, ref={expected:.6g})"
        )
    return ratio


def run_verification(args: argparse.Namespace) -> tuple[dict, int]:
    install = args.install_root.resolve()
    cli = install / "floatctl"

    started_at = time.monotonic()
    total_deadline = started_at + args.total_timeout
    active_pid: int | None = None
    export_in_progress = False
    exit_code = 1

    output_dir: Path | None = None
    report_path: Path | None = None
    work_dir: Path | None = None
    project: Path | None = None

    report: dict = {
        "passed": False,
        "install_root": str(install),
        "installed_cli": str(cli),
        "plugin_id": args.plugin_id,
        "bits_per_sample": args.bits_per_sample,
        "sample_rates": list(SAMPLE_RATES),
        "timeout_seconds": args.timeout,
        "export_timeout_seconds": args.export_timeout,
        "total_timeout_seconds": args.total_timeout,
        "headless": True,
        "no_audio": True,
        "system_path_isolated": True,
        "checks": {},
    }

    if args.output is not None:
        output_dir = args.output.resolve()
        try:
            output_dir.mkdir(parents=True, exist_ok=False)
        except FileExistsError:
            report["error"] = (
                f"output directory already exists (refusing to reuse): {output_dir}"
            )
            report["elapsed_seconds"] = round(time.monotonic() - started_at, 3)
            return report, 1
        report_path = (
            args.report.resolve()
            if args.report is not None
            else (output_dir / "report.json")
        )
    elif args.report is not None:
        report_path = args.report.resolve()

    env: dict[str, str] = {}
    exports_dir: Path = Path()

    def remaining_budget(requested: float) -> float:
        remaining = total_deadline - time.monotonic()
        if remaining <= 0.0:
            raise TimeoutError(
                f"overall verification timeout ({args.total_timeout}s) exceeded"
            )
        return min(requested, remaining)

    def invoke(
        arguments: list[str], timeout: float | None = None, ignore_budget: bool = False
    ) -> str:
        limit = args.timeout if timeout is None else timeout
        if not ignore_budget:
            limit = remaining_budget(limit)
        try:
            result = subprocess.run(
                [str(cli), *arguments],
                check=False,
                cwd=work_dir,
                env=env,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=limit,
            )
        except subprocess.TimeoutExpired as exc:
            raise TimeoutError(
                f"floatctl {arguments[0]} timed out after {limit:.1f}s"
            ) from exc
        if result.returncode != 0:
            stderr = result.stderr.strip() or result.stdout.strip()
            raise RuntimeError(
                f"floatctl {arguments[0]} failed (exit {result.returncode}): {stderr[:400]}"
            )
        return result.stdout

    def call(
        method: str,
        params: dict | None = None,
        timeout: float | None = None,
        ignore_budget: bool = False,
    ):
        stdout = invoke(
            ["--project", str(project), method, json.dumps(params or {})],
            timeout=timeout,
            ignore_budget=ignore_budget,
        )
        try:
            return json.loads(stdout)
        except json.JSONDecodeError as exc:
            raise RuntimeError(
                f"{method} returned invalid JSON: {stdout[:200]}"
            ) from exc

    def batch(label: str, commands: list[dict]):
        return call("apply_batch", {"batch": {"label": label, "commands": commands}})

    def query_state() -> dict:
        state = call("query_state")
        if not isinstance(state, dict) or not isinstance(state.get("revision"), int):
            raise TypeError(f"query_state returned unexpected payload: {state!r}")
        return state

    def render_preview(end_sample: int = PREVIEW_FRAMES) -> dict:
        rendered = call(
            "render_preview", {"range": {"start_sample": 0, "end_sample": end_sample}}
        )
        if not isinstance(rendered, dict):
            raise TypeError(
                f"render_preview returned non-object payload: {type(rendered).__name__}"
            )
        fidelity = rendered.get("fidelity")
        if not isinstance(fidelity, dict) or fidelity.get("status") != "full":
            raise RuntimeError(f"render_preview fidelity is not full: {fidelity!r}")
        audio = rendered.get("audio")
        stats = analyze_interleaved_samples(audio)
        if stats["non_finite"] > 0:
            raise RuntimeError(
                f"render_preview produced {stats['non_finite']} non-finite sample(s)"
            )
        if stats["frames"] != end_sample:
            raise RuntimeError(
                f"render_preview frame count mismatch: expected {end_sample}, got {stats['frames']}"
            )
        stats["fidelity"] = "full"
        return stats

    def assert_undo_restores(
        base: dict,
        step_name: str,
        *,
        revision_before_undo: int,
        expected_track_ids: set[str],
        expected_track_mix: dict[str, dict[str, object]],
    ) -> dict:
        call("undo")
        after_state = query_state()
        after_revision = after_state["revision"]
        if after_revision == revision_before_undo:
            raise RuntimeError(
                f"undo after {step_name} did not change project revision (stayed at {after_revision})"
            )
        tracks = _track_map(after_state)
        if set(tracks.keys()) != expected_track_ids:
            raise RuntimeError(
                f"undo after {step_name} did not restore track set: "
                f"expected {sorted(expected_track_ids)}, got {sorted(tracks.keys())}"
            )
        for tid, expected_fields in expected_track_mix.items():
            track = tracks[tid]
            for field, expected_val in expected_fields.items():
                actual_val = track.get(field)
                if isinstance(expected_val, float):
                    if (
                        not isinstance(actual_val, (int, float))
                        or abs(float(actual_val) - expected_val) > 1e-4
                    ):
                        raise RuntimeError(
                            f"undo after {step_name} did not restore {field} on track {tid}: "
                            f"expected {expected_val}, got {actual_val!r}"
                        )
                elif actual_val != expected_val:
                    raise RuntimeError(
                        f"undo after {step_name} did not restore {field} on track {tid}: "
                        f"expected {expected_val!r}, got {actual_val!r}"
                    )
        restored = render_preview()
        if restored["sha256"] != base["sha256"]:
            raise RuntimeError(
                f"undo after {step_name} did not restore baseline audio "
                f"(expected sha256={base['sha256'][:16]}, got {restored['sha256'][:16]})"
            )
        return {
            "restored_sha256": restored["sha256"],
            "matched_baseline": True,
            "revision_before_undo": revision_before_undo,
            "revision_after_undo": after_revision,
            "track_count": len(tracks),
        }

    def export_wav_wait(
        output_path: Path, sample_rate: int, *, prefix_frames: int | None = None
    ) -> dict:
        nonlocal export_in_progress
        remaining_total = total_deadline - time.monotonic()
        if remaining_total <= 0.0:
            raise TimeoutError(
                f"overall verification timeout ({args.total_timeout}s) exceeded"
            )
        rpc_grace = min(EXPORT_RPC_GRACE_MAX_SECONDS, remaining_total * 0.25)
        wait_seconds = min(args.export_timeout, remaining_total - rpc_grace)
        if wait_seconds <= 0.0:
            wait_seconds = remaining_total * 0.5
            rpc_grace = remaining_total - wait_seconds
        timeout_ms = max(1, int(wait_seconds * 1000))
        subprocess_timeout = (timeout_ms / 1000.0) + max(0.5, rpc_grace)
        if subprocess_timeout > remaining_total:
            subprocess_timeout = remaining_total
            timeout_ms = max(1, int(max(0.001, subprocess_timeout * 0.75) * 1000))

        export_in_progress = True
        status = call(
            "export_audio",
            {
                "config": {
                    "output_path": str(output_path),
                    "target_hz": sample_rate,
                    "bits_per_sample": args.bits_per_sample,
                    "range_kind": "all",
                    "is_stem": False,
                    "tail_seconds": TAIL_SECONDS,
                },
                "wait": True,
                "timeout_ms": timeout_ms,
            },
            timeout=subprocess_timeout,
            ignore_budget=True,
        )
        export_in_progress = False
        if not isinstance(status, dict) or not status.get("done"):
            raise RuntimeError(
                f"export_audio(wait=true) did not return done=true at {sample_rate} Hz: {status!r}"
            )
        if status.get("error"):
            raise RuntimeError(
                f"export_audio failed at {sample_rate} Hz: {status['error']}"
            )
        if status.get("degraded"):
            raise RuntimeError(
                f"export_audio reported degraded output at {sample_rate} Hz: "
                f"warnings={status.get('warnings')!r}"
            )
        warnings = status.get("warnings") or []
        if warnings:
            raise RuntimeError(
                f"export_audio reported warnings at {sample_rate} Hz: {warnings!r}"
            )
        readiness_notes = status.get("readiness_notes") or []
        if readiness_notes:
            raise RuntimeError(
                f"export_audio reported readiness_notes at {sample_rate} Hz: {readiness_notes!r}"
            )
        wav_info = inspect_wav(
            output_path,
            expected_sample_rate=sample_rate,
            expected_bits_per_sample=args.bits_per_sample,
            expected_duration_seconds=EXPECTED_EXPORT_SECONDS,
            prefix_frames=prefix_frames,
        )
        wav_info["export_status"] = {
            "done": bool(status.get("done")),
            "progress": status.get("progress"),
            "degraded": False,
            "warnings": [],
        }
        return wav_info

    def launch_new() -> int:
        nonlocal active_pid
        discovery_path = project / ".floatdaw/automation.json"
        if discovery_path.exists():
            raise RuntimeError(
                f"unexpected pre-existing automation.json: {discovery_path}"
            )
        try:
            discovery = json.loads(
                invoke(
                    [
                        "launch",
                        "--project",
                        str(project),
                        "--new-project",
                        "--no-audio",
                        "--http-port",
                        "0",
                    ]
                )
            )
        except BaseException:
            if discovery_path.exists():
                try:
                    candidate_pid = int(
                        json.loads(discovery_path.read_text(encoding="utf-8")).get(
                            "pid", -1
                        )
                    )
                except (OSError, ValueError, TypeError):
                    candidate_pid = -1
                active_pid = (
                    candidate_pid
                    if _is_expected_float_desktop(candidate_pid, project)
                    else None
                )
            else:
                active_pid = None
            raise
        candidate_pid = int(discovery["pid"])
        if not _is_expected_float_desktop(candidate_pid, project):
            raise RuntimeError(
                f"launched pid {candidate_pid} is not float-desktop for {project}"
            )
        active_pid = candidate_pid
        return active_pid

    def shutdown_runtime() -> None:
        nonlocal active_pid
        if active_pid is None:
            return
        pid = active_pid
        discovery_path = project / ".floatdaw/automation.json"
        shutdown_err: Exception | None = None
        if discovery_path.exists():
            try:
                call("shutdown", timeout=20.0, ignore_budget=True)
                deadline = time.monotonic() + 20.0
                while discovery_path.exists() and time.monotonic() < deadline:
                    time.sleep(0.05)
                if discovery_path.exists():
                    shutdown_err = RuntimeError(
                        "installed runtime did not remove automation.json on shutdown"
                    )
            except (RuntimeError, TimeoutError, OSError, ValueError, TypeError) as exc:
                shutdown_err = exc
        elif _is_expected_float_desktop(pid, project):
            shutdown_err = RuntimeError(
                "automation.json missing while float-desktop is still running"
            )

        if shutdown_err is None and not _wait_pid_exit(pid, project, 10.0):
            shutdown_err = RuntimeError(
                f"float-desktop (pid {pid}) did not exit after shutdown"
            )

        if shutdown_err is not None:
            _terminate_pid(pid, project)
        active_pid = None
        if shutdown_err is not None:
            raise shutdown_err

    try:
        # Created inside try so an interrupt cannot leak work_dir before cleanup.
        work_dir = Path(tempfile.mkdtemp(prefix="float-verify-linux-audio-")).resolve()
        env, isolated_path = build_isolated_env(work_dir)
        project = work_dir / "linux-audio-verification.floatproj"
        exports_dir = work_dir / "exports"
        exports_dir.mkdir(parents=True, exist_ok=True)
        report["isolated_path_directory"] = str(isolated_path)
        if not cli.is_file():
            raise RuntimeError(f"installed floatctl binary not found: {cli}")

        report["pid"] = launch_new()

        track_id, synth_id, clip_id = (str(uuid.uuid4()) for _ in range(3))
        notes = [
            {"start": idx * 960000, "len": 720000, "key": key, "velocity": 90}
            for idx, key in enumerate((60, 64, 67, 72))
        ]
        batch(
            "linux-audio-setup",
            [
                {
                    "kind": "add_track",
                    "payload": {"id": track_id, "kind": "midi", "name": "Verify Synth"},
                },
                {
                    "kind": "insert_effect",
                    "payload": {
                        "track": track_id,
                        "instance": synth_id,
                        "plugin_id": args.plugin_id,
                        "at": 0,
                    },
                },
                {
                    "kind": "add_clip",
                    "payload": {
                        "track": track_id,
                        "clip": clip_id,
                        "placement": {"type": "musical", "start": 0},
                        "extent": {"type": "musical", "len": CLIP_TICKS},
                        "content": {
                            "type": "midi",
                            "value": {
                                "notes": notes,
                                "events": [],
                                "local_start": 0,
                                "local_len": CLIP_TICKS,
                            },
                        },
                    },
                },
            ],
        )

        base_state = query_state()
        base_tracks = _track_map(base_state)
        if track_id not in base_tracks:
            raise RuntimeError(f"setup track {track_id} missing from query_state")
        base_track_ids = set(base_tracks.keys())
        base_mix = {
            track_id: {
                "gain_db": float(base_tracks[track_id]["gain_db"]),
                "pan": float(base_tracks[track_id]["pan"]),
                "mute": bool(base_tracks[track_id]["mute"]),
                "solo": bool(base_tracks[track_id]["solo"]),
            }
        }

        # 1. Baseline render & repeat determinism
        base = render_preview()
        if base["peak"] < MIN_ACTIVE_PEAK or base["rms"] < MIN_ACTIVE_RMS:
            raise RuntimeError(
                f"baseline render is silent or too weak: peak={base['peak']}, rms={base['rms']}"
            )
        if base["rms_l"] < MIN_ACTIVE_RMS or base["rms_r"] < MIN_ACTIVE_RMS:
            raise RuntimeError(
                f"baseline stereo channels are not both active: rms_l={base['rms_l']}, rms_r={base['rms_r']}"
            )
        report["checks"]["baseline_render"] = base

        repeat = render_preview()
        if repeat["sha256"] != base["sha256"]:
            raise RuntimeError(
                f"repeat render_preview mismatch: {base['sha256'][:16]} != {repeat['sha256'][:16]}"
            )
        report["checks"]["repeat_render"] = {
            "matched": True,
            "sha256": repeat["sha256"],
        }

        undo_checks: dict[str, dict] = {}

        # 2. -6 dB gain ratio + Undo restore
        batch(
            "gain-minus-6db",
            [
                {
                    "kind": "set_track_param",
                    "payload": {
                        "track": track_id,
                        "value": {"type": "volume", "value": -6.0},
                    },
                }
            ],
        )
        state_gain = query_state()
        minus_6db = render_preview()
        rms_ratio = minus_6db["rms"] / base["rms"]
        peak_ratio = minus_6db["peak"] / base["peak"]
        if (
            abs(rms_ratio - MINUS_6DB_LINEAR) > MINUS_6DB_TOLERANCE
            or abs(peak_ratio - MINUS_6DB_LINEAR) > MINUS_6DB_TOLERANCE
        ):
            raise RuntimeError(
                f"-6 dB gain ratio out of tolerance: expected ~{MINUS_6DB_LINEAR:.4f}, "
                f"got rms_ratio={rms_ratio:.4f}, peak_ratio={peak_ratio:.4f}"
            )
        report["checks"]["gain_minus_6db"] = {
            **minus_6db,
            "expected_ratio": MINUS_6DB_LINEAR,
            "rms_ratio": rms_ratio,
            "peak_ratio": peak_ratio,
        }
        undo_checks["gain_minus_6db"] = assert_undo_restores(
            base,
            "gain_minus_6db",
            revision_before_undo=state_gain["revision"],
            expected_track_ids=base_track_ids,
            expected_track_mix=base_mix,
        )

        # 3. Hard Left pan + Undo restore
        batch(
            "pan-left",
            [
                {
                    "kind": "set_track_param",
                    "payload": {
                        "track": track_id,
                        "value": {"type": "pan", "value": -1.0},
                    },
                }
            ],
        )
        state_pan_l = query_state()
        pan_left = render_preview()
        left_active_ratio = _assert_ratio(
            "pan_left rms_l vs baseline",
            pan_left["rms_l"],
            base["rms_l"],
            PAN_ACTIVE_RATIO_MIN,
            PAN_ACTIVE_RATIO_MAX,
        )
        left_bleed_ratio = pan_left["rms_r"] / pan_left["rms_l"]
        if left_bleed_ratio > PAN_BLEED_RATIO_MAX:
            raise RuntimeError(
                f"left pan bleed too high: rms_l={pan_left['rms_l']:.6g}, "
                f"rms_r={pan_left['rms_r']:.6g}, bleed_ratio={left_bleed_ratio:.6g}"
            )
        report["checks"]["pan_left"] = {
            **pan_left,
            "active_ratio": left_active_ratio,
            "bleed_ratio": left_bleed_ratio,
        }
        undo_checks["pan_left"] = assert_undo_restores(
            base,
            "pan_left",
            revision_before_undo=state_pan_l["revision"],
            expected_track_ids=base_track_ids,
            expected_track_mix=base_mix,
        )

        # 4. Hard Right pan + Undo restore
        batch(
            "pan-right",
            [
                {
                    "kind": "set_track_param",
                    "payload": {
                        "track": track_id,
                        "value": {"type": "pan", "value": 1.0},
                    },
                }
            ],
        )
        state_pan_r = query_state()
        pan_right = render_preview()
        right_active_ratio = _assert_ratio(
            "pan_right rms_r vs baseline",
            pan_right["rms_r"],
            base["rms_r"],
            PAN_ACTIVE_RATIO_MIN,
            PAN_ACTIVE_RATIO_MAX,
        )
        right_bleed_ratio = pan_right["rms_l"] / pan_right["rms_r"]
        if right_bleed_ratio > PAN_BLEED_RATIO_MAX:
            raise RuntimeError(
                f"right pan bleed too high: rms_l={pan_right['rms_l']:.6g}, "
                f"rms_r={pan_right['rms_r']:.6g}, bleed_ratio={right_bleed_ratio:.6g}"
            )
        report["checks"]["pan_right"] = {
            **pan_right,
            "active_ratio": right_active_ratio,
            "bleed_ratio": right_bleed_ratio,
        }
        undo_checks["pan_right"] = assert_undo_restores(
            base,
            "pan_right",
            revision_before_undo=state_pan_r["revision"],
            expected_track_ids=base_track_ids,
            expected_track_mix=base_mix,
        )

        # 5. Mute + Undo restore
        batch(
            "mute",
            [
                {
                    "kind": "set_track_param",
                    "payload": {
                        "track": track_id,
                        "value": {"type": "mute", "value": True},
                    },
                }
            ],
        )
        state_mute = query_state()
        muted = render_preview()
        if muted["peak"] > SILENCE_PEAK_MAX or muted["rms"] > SILENCE_PEAK_MAX:
            raise RuntimeError(
                f"mute did not silence audio: peak={muted['peak']:.6g}, rms={muted['rms']:.6g}"
            )
        report["checks"]["mute"] = muted
        undo_checks["mute"] = assert_undo_restores(
            base,
            "mute",
            revision_before_undo=state_mute["revision"],
            expected_track_ids=base_track_ids,
            expected_track_mix=base_mix,
        )

        # 6. Solo (silent track silences mix; synth track preserves baseline) + Undo restore
        silent_track_id = str(uuid.uuid4())
        batch(
            "add-silent-track",
            [
                {
                    "kind": "add_track",
                    "payload": {
                        "id": silent_track_id,
                        "kind": "audio",
                        "name": "Silent Track",
                    },
                }
            ],
        )
        state_with_silent = query_state()
        two_track_ids = base_track_ids | {silent_track_id}
        if set(_track_map(state_with_silent).keys()) != two_track_ids:
            raise RuntimeError(
                "add-silent-track did not register auxiliary track in query_state"
            )
        two_track_unsolo_mix = {
            **base_mix,
            silent_track_id: {"solo": False, "mute": False},
        }

        batch(
            "solo-silent",
            [
                {
                    "kind": "set_track_param",
                    "payload": {
                        "track": silent_track_id,
                        "value": {"type": "solo", "value": True},
                    },
                }
            ],
        )
        state_solo_silent = query_state()
        if not _track_map(state_solo_silent)[silent_track_id].get("solo"):
            raise RuntimeError("solo-silent did not set solo=true on silent track")
        solo_silent = render_preview()
        if (
            solo_silent["peak"] > SILENCE_PEAK_MAX
            or solo_silent["rms"] > SILENCE_PEAK_MAX
        ):
            raise RuntimeError(
                f"soloing silent track did not silence mix: peak={solo_silent['peak']:.6g}, rms={solo_silent['rms']:.6g}"
            )
        report["checks"]["solo_silent"] = solo_silent
        undo_checks["solo_silent"] = assert_undo_restores(
            base,
            "solo_silent",
            revision_before_undo=state_solo_silent["revision"],
            expected_track_ids=two_track_ids,
            expected_track_mix=two_track_unsolo_mix,
        )

        batch(
            "solo-synth",
            [
                {
                    "kind": "set_track_param",
                    "payload": {
                        "track": track_id,
                        "value": {"type": "solo", "value": True},
                    },
                }
            ],
        )
        state_solo_synth = query_state()
        if not _track_map(state_solo_synth)[track_id].get("solo"):
            raise RuntimeError("solo-synth did not set solo=true on synth track")
        solo_synth = render_preview()
        if solo_synth["sha256"] != base["sha256"]:
            raise RuntimeError(
                f"soloing synth track changed baseline audio "
                f"(expected sha256={base['sha256'][:16]}, got {solo_synth['sha256'][:16]})"
            )
        report["checks"]["solo_synth"] = solo_synth
        undo_checks["solo_synth"] = assert_undo_restores(
            base,
            "solo_synth",
            revision_before_undo=state_solo_synth["revision"],
            expected_track_ids=two_track_ids,
            expected_track_mix=two_track_unsolo_mix,
        )

        # Undo adding the auxiliary silent track so exports reflect the clean baseline project.
        state_before_remove_silent = query_state()
        undo_checks["remove_silent_track"] = assert_undo_restores(
            base,
            "add_silent_track",
            revision_before_undo=state_before_remove_silent["revision"],
            expected_track_ids=base_track_ids,
            expected_track_mix=base_mix,
        )
        report["checks"]["undo_restore"] = undo_checks

        # 7. WAV exports at 44.1 / 48 / 96 kHz with wait=true + preview/rate cross-checks + repeat 48 kHz
        wav_exports: dict[str, dict] = {}
        for rate in SAMPLE_RATES:
            wav_path = exports_dir / f"verify-{rate}.wav"
            wav_exports[str(rate)] = export_wav_wait(
                wav_path,
                rate,
                prefix_frames=PREVIEW_FRAMES if rate == PREVIEW_SAMPLE_RATE else None,
            )
        report["checks"]["wav_exports"] = wav_exports

        ref_wav = wav_exports[str(PREVIEW_SAMPLE_RATE)]
        ref_prefix = ref_wav["prefix"]
        if ref_prefix["frames"] != PREVIEW_FRAMES:
            raise RuntimeError(
                f"48000 Hz WAV prefix shorter than preview ({ref_prefix['frames']} < {PREVIEW_FRAMES})"
            )
        report["checks"]["wav_48000_vs_preview"] = {
            metric: _assert_ratio(
                f"48000 Hz WAV prefix {metric} vs render_preview",
                ref_prefix[metric],
                base[metric],
                WAV_PREVIEW_RATIO_MIN,
                WAV_PREVIEW_RATIO_MAX,
            )
            for metric in ("peak", "rms", "rms_l", "rms_r")
        }

        rate_ratios: dict[str, dict[str, float]] = {}
        for rate_key in ("44100", "96000"):
            rate_ratios[rate_key] = {
                metric: _assert_ratio(
                    f"WAV {metric} at {rate_key} Hz vs {PREVIEW_SAMPLE_RATE} Hz",
                    wav_exports[rate_key][metric],
                    ref_wav[metric],
                    RATE_RMS_RATIO_MIN,
                    RATE_RMS_RATIO_MAX,
                )
                for metric in ("rms", "rms_l", "rms_r")
            }
        report["checks"]["wav_rate_ratios"] = rate_ratios

        repeat_wav_path = exports_dir / "verify-48000-repeat.wav"
        repeat_wav = export_wav_wait(repeat_wav_path, PREVIEW_SAMPLE_RATE)
        if repeat_wav["sha256"] != ref_wav["sha256"]:
            raise RuntimeError(
                f"repeat 48000 Hz WAV export mismatch: "
                f"{ref_wav['sha256'][:16]} != {repeat_wav['sha256'][:16]}"
            )
        report["checks"]["repeat_export_48000"] = {
            "matched": True,
            "sha256": repeat_wav["sha256"],
            "actual_frames": repeat_wav["actual_frames"],
        }

        shutdown_runtime()
        report["passed"] = True
        exit_code = 0
    except _InterruptedSignal as sig_exc:
        report["error"] = str(sig_exc)
        exit_code = 128 + sig_exc.signum
    except KeyboardInterrupt:
        report["error"] = "interrupted by KeyboardInterrupt"
        exit_code = 130
    except (
        RuntimeError,
        TimeoutError,
        OSError,
        ValueError,
        TypeError,
        LookupError,
    ) as exc:
        report["error"] = f"{type(exc).__name__}: {exc}"
        exit_code = 1
    finally:
        prev_sigint = signal.getsignal(signal.SIGINT)
        prev_sigterm = signal.getsignal(signal.SIGTERM)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        try:
            if export_in_progress and active_pid is not None:
                try:
                    call("cancel_export", timeout=10.0, ignore_budget=True)
                except (
                    RuntimeError,
                    TimeoutError,
                    OSError,
                    ValueError,
                    TypeError,
                    LookupError,
                ) as cancel_exc:
                    report["cancel_export_error"] = str(cancel_exc)
            if active_pid is not None:
                try:
                    shutdown_runtime()
                except (
                    RuntimeError,
                    TimeoutError,
                    OSError,
                    ValueError,
                    TypeError,
                    LookupError,
                ) as shutdown_exc:
                    report["shutdown_error"] = str(shutdown_exc)
                    report["passed"] = False
                    if exit_code == 0:
                        exit_code = 1
            if project is not None:
                # A launch that timed out before automation.json appeared leaves a
                # detached float-desktop that active_pid never tracked. Reap only our
                # own float-desktop processes opened on this unique project path.
                orphans = _find_project_float_desktops(project)
                for orphan_pid in orphans:
                    _terminate_pid(orphan_pid, project)
                if orphans:
                    report["reaped_orphan_pids"] = orphans
                (project / ".floatdaw/automation.json").unlink(missing_ok=True)
            report["elapsed_seconds"] = round(time.monotonic() - started_at, 3)
            if args.keep_artifacts and work_dir is not None:
                report["work_dir"] = str(work_dir)
            try:
                if report_path is not None:
                    report_path.parent.mkdir(parents=True, exist_ok=True)
                    report_path.write_text(
                        json.dumps(report, indent=2) + "\n", encoding="utf-8"
                    )
            finally:
                if work_dir is not None and not args.keep_artifacts:
                    shutil.rmtree(work_dir, ignore_errors=True)
        finally:
            signal.signal(signal.SIGINT, prev_sigint)
            signal.signal(signal.SIGTERM, prev_sigterm)

    return report, exit_code


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--install-root",
        type=Path,
        required=True,
        help="Installed Float DAW directory (portable dir or <prefix>/bin).",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="Unused directory path to write report.json (refuses existing directories).",
    )
    parser.add_argument(
        "--report",
        type=Path,
        default=None,
        help="Explicit JSON report path (defaults to <output>/report.json when --output is set).",
    )
    parser.add_argument(
        "--plugin-id",
        default="builtin:float.synth",
        help="Instrument plugin ID to test (default: builtin:float.synth).",
    )
    parser.add_argument(
        "--bits-per-sample",
        type=int,
        choices=(16, 24, 32),
        default=24,
        help="WAV export bit depth (default: 24).",
    )
    parser.add_argument(
        "--timeout",
        type=_positive_finite_float,
        default=120.0,
        help="Per-command floatctl timeout in seconds (default: 120).",
    )
    parser.add_argument(
        "--export-timeout",
        type=_positive_finite_float,
        default=180.0,
        help="Per-export wait timeout in seconds (default: 180).",
    )
    parser.add_argument(
        "--total-timeout",
        type=_positive_finite_float,
        default=600.0,
        help="Overall test budget in seconds (default: 600); cleanup after it may add ~70 s.",
    )
    parser.add_argument(
        "--keep-artifacts",
        action="store_true",
        help="Keep temporary working directory (automation.json is always removed).",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    def _handle_signal(signum: int, _frame) -> None:
        raise _InterruptedSignal(signum)

    signal.signal(signal.SIGINT, _handle_signal)
    signal.signal(signal.SIGTERM, _handle_signal)

    args = parse_args(argv)
    report, exit_code = run_verification(args)
    print(json.dumps(report, indent=2))
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
