#!/usr/bin/env python3
"""Check an ACP production result from the saved project and optional export."""
from __future__ import annotations

import argparse
import json
import math
import re
import shutil
import struct
import subprocess
import sys
import wave
from pathlib import Path
from typing import Any


def load_json(path: Path) -> Any:
    with path.open(encoding="utf-8") as source:
        return json.load(source)


def as_map(value: Any) -> dict[str, Any]:
    return value if isinstance(value, dict) else {}


def as_list(value: Any) -> list[Any]:
    return value if isinstance(value, list) else []


def file_hash(path: Path) -> str | None:
    try:
        import blake3  # type: ignore[import-not-found]
    except ImportError:
        return None
    digest = blake3.blake3()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def hash_support_available() -> bool:
    try:
        import blake3  # type: ignore[import-not-found]  # noqa: F401
    except ImportError:
        return False
    return True


def resolve_reference(project: Path, reference: Any) -> Path | None:
    if not isinstance(reference, str) or not reference:
        return None
    path = Path(reference)
    return path if path.is_absolute() else project / path


def beat_to_sample(tick: int, tempo_map: dict[str, Any], sample_rate: int) -> float:
    segments = as_list(tempo_map.get("segments"))
    parsed = [as_map(segment) for segment in segments]
    parsed = [segment for segment in parsed if isinstance(segment.get("start_beat"), int)
              and isinstance(segment.get("start_sample"), int)
              and isinstance(segment.get("bpm"), (int, float))
              and float(segment["bpm"]) > 0]
    if not parsed:
        return 0.0
    segment = parsed[0]
    for candidate in parsed:
        if candidate["start_beat"] <= tick:
            segment = candidate
        else:
            break
    ticks_per_quarter = 960_000
    samples_per_tick = sample_rate * 60.0 / (float(segment["bpm"]) * ticks_per_quarter)
    return float(segment["start_sample"]) + (tick - segment["start_beat"]) * samples_per_tick


def clip_bounds(clip: dict[str, Any], tempo_map: dict[str, Any], sample_rate: int) -> tuple[float, float] | None:
    placement = as_map(clip.get("placement"))
    extent = as_map(clip.get("extent"))
    placement_kind = placement.get("type")
    extent_kind = extent.get("type")
    if placement_kind == "absolute" and extent_kind == "samples":
        start = placement.get("start")
        length = extent.get("len")
        if isinstance(start, int) and isinstance(length, int):
            return float(start), float(start + length)
    if placement_kind == "musical" and extent_kind == "musical":
        start_tick = placement.get("start")
        length_tick = extent.get("len")
        if isinstance(start_tick, int) and isinstance(length_tick, int):
            start = beat_to_sample(start_tick, tempo_map, sample_rate)
            end = beat_to_sample(start_tick + length_tick, tempo_map, sample_rate)
            return start, end
    return None


def musical_end_tick(clips: list[tuple[dict[str, Any], dict[str, Any]]]) -> int:
    ends: list[int] = []
    for _, clip in clips:
        placement = as_map(clip.get("placement"))
        extent = as_map(clip.get("extent"))
        if placement.get("type") == "musical" and extent.get("type") == "musical":
            start = placement.get("start")
            length = extent.get("len")
            if isinstance(start, int) and isinstance(length, int):
                ends.append(start + length)
    return max(ends, default=0)


def ticks_to_bars(tick: int, meter_map: dict[str, Any]) -> float:
    segments = [as_map(item) for item in as_list(meter_map.get("segments"))]
    parsed = []
    for segment in segments:
        start = segment.get("start_beat")
        signature = as_map(segment.get("time_signature"))
        numerator, denominator = signature.get("numerator"), signature.get("denominator")
        if (isinstance(start, int) and isinstance(numerator, int) and numerator > 0
                and isinstance(denominator, int) and denominator > 0):
            parsed.append((start, numerator, denominator))
    if not parsed:
        return 0.0
    parsed.sort()
    bars = 0.0
    for index, (start, numerator, denominator) in enumerate(parsed):
        end = parsed[index + 1][0] if index + 1 < len(parsed) else tick
        if start >= tick:
            break
        active_end = min(end, tick)
        ticks_per_bar = 960_000 * numerator * 4 / denominator
        if ticks_per_bar > 0:
            bars += max(0, active_end - start) / ticks_per_bar
    return bars


def inspect_project(project_dir: Path, min_tracks: int = 0, min_bars: float = 0.0) -> dict[str, Any]:
    errors: list[str] = []
    warnings: list[str] = []
    project_file = project_dir / "project.json"
    try:
        project = as_map(load_json(project_file))
    except (OSError, json.JSONDecodeError) as error:
        return {"passed": False, "errors": [f"project.json could not be read: {error}"], "warnings": []}

    sample_rate = project.get("sample_rate", 0)
    sample_rate = sample_rate if isinstance(sample_rate, int) and sample_rate > 0 else 0
    tempo_map = as_map(project.get("tempo_map"))
    tracks = [as_map(track) for track in as_list(project.get("tracks"))]
    pool = [as_map(asset) for asset in as_list(project.get("pool"))]
    media_by_id = {str(asset.get("id")): asset for asset in pool if asset.get("id") is not None}
    all_clips = [(track, as_map(clip)) for track in tracks for clip in as_list(track.get("clips"))]
    midi_clips = [(track, clip) for track, clip in all_clips
                  if as_map(clip.get("content")).get("type") == "midi"
                  and as_list(as_map(as_map(clip.get("content")).get("value")).get("notes"))]
    audio_clips = [(track, clip) for track, clip in all_clips
                   if as_map(clip.get("content")).get("type") == "audio"]
    audio_media_ids = {
        str(as_map(as_map(clip.get("content")).get("value")).get("media_id"))
        for _, clip in audio_clips
        if as_map(as_map(clip.get("content")).get("value")).get("media_id") is not None
    }

    external_instruments = []
    master_effects: list[dict[str, Any]] = []
    for track in tracks:
        chain = [as_map(effect) for effect in as_list(track.get("chain"))]
        if track.get("kind") == "midi" and chain:
            plugin = as_map(chain[0].get("plugin_id"))
            if plugin.get("backend") not in (None, "built_in", "builtin"):
                external_instruments.append({"track": track.get("name"), "plugin": plugin})
        if track.get("kind") == "master":
            master_effects.extend(chain)

    track_by_id = {str(track.get("id")): track for track in tracks if track.get("id") is not None}
    mixer = as_map(project.get("mixer"))
    sends = [as_map(route) for route in as_list(mixer.get("sends"))]
    bus_routes = [route for route in sends
                  if as_map(track_by_id.get(str(route.get("destination")))).get("kind") == "bus"]

    state_refs: list[dict[str, Any]] = []
    for track in tracks:
        for effect in as_list(track.get("chain")):
            state = as_map(as_map(effect).get("state_ref"))
            if not state:
                continue
            digest = state.get("hash")
            digest_valid = isinstance(digest, str) and re.fullmatch(r"[0-9a-f]{64}", digest) is not None
            path = project_dir / "blobs" / "plugin_state" / digest if digest_valid else project_dir / "blobs" / "plugin_state" / "invalid-hash"
            record: dict[str, Any] = {"hash": digest, "exists": path.is_file(), "hash_verified": None}
            if not digest_valid:
                errors.append("plug-in state reference is not a lowercase 64-character BLAKE3 digest")
            elif not record["exists"]:
                errors.append(f"plug-in state blob is missing: {digest}")
            elif isinstance(digest, str):
                actual = file_hash(path)
                record["hash_verified"] = actual == digest if actual is not None else None
                if actual is not None and actual != digest:
                    errors.append(f"plug-in state blob hash does not match: {digest}")
            state_refs.append(record)
    if state_refs and any(item["hash_verified"] is None for item in state_refs):
        warnings.append("BLAKE3 verification for some plug-in state blobs was unavailable; file existence was checked.")

    media_refs: list[dict[str, Any]] = []
    for media_id in sorted(media_by_id):
        asset = media_by_id.get(media_id)
        if asset is None:
            errors.append(f"audio clip refers to media absent from the project pool: {media_id}")
            media_refs.append({"media_id": media_id, "pool_entry": False})
            continue
        proxy = resolve_reference(project_dir, asset.get("proxy_ref"))
        original = resolve_reference(project_dir, asset.get("original_ref"))
        proxy_exists = bool(proxy and proxy.is_file())
        original_exists = bool(original and original.is_file())
        record = {"media_id": media_id, "pool_entry": True,
                  "proxy_ref": asset.get("proxy_ref"), "proxy_exists": proxy_exists,
                  "original_ref": asset.get("original_ref"), "original_exists": original_exists,
                  "hash_verified": None}
        if not proxy_exists:
            errors.append(f"media proxy is missing for asset {media_id}")
        media_hash = asset.get("hash")
        if not isinstance(media_hash, str) or re.fullmatch(r"[0-9a-f]{64}", media_hash) is None:
            errors.append(f"media hash is not a lowercase 64-character BLAKE3 digest for asset {media_id}")
        if original_exists and isinstance(media_hash, str):
            actual = file_hash(original) if original else None
            record["hash_verified"] = actual == media_hash if actual is not None else None
            if actual is not None and actual != media_hash:
                errors.append(f"media original hash does not match for asset {media_id}")
        if original is not None and not original_exists:
            warnings.append(f"original media is unavailable for asset {media_id}; proxy presence was checked")
        media_refs.append(record)
    if media_refs and any(item.get("hash_verified") is None for item in media_refs):
        warnings.append("BLAKE3 verification for some media originals was unavailable; proxy existence was checked.")

    sample_ends: list[float] = []
    invalid_timebases = 0
    if sample_rate:
        for _, clip in all_clips:
            bounds = clip_bounds(clip, tempo_map, sample_rate)
            if bounds is None:
                invalid_timebases += 1
            else:
                sample_ends.append(bounds[1])
    else:
        errors.append("project sample_rate is missing or invalid")
    if invalid_timebases:
        warnings.append(f"Could not convert {invalid_timebases} clip(s) to project samples.")
    project_frames = max(sample_ends, default=0.0)
    duration_seconds = project_frames / sample_rate if sample_rate else None
    end_tick = musical_end_tick(all_clips)
    estimated_bars = ticks_to_bars(end_tick, as_map(project.get("meter_map")))

    checks = {
        "midi_clip_with_notes": bool(midi_clips),
        "audio_clips": bool(audio_clips),
        "external_instrument": bool(external_instruments),
        "two_distinct_audio_media": len(audio_media_ids) >= 2,
        "send_bus_route": bool(bus_routes),
        "master_effect": bool(master_effects),
        "positive_project_duration": bool(duration_seconds and duration_seconds > 0),
        "minimum_track_count": len(tracks) >= min_tracks,
        "minimum_project_bars": estimated_bars >= min_bars,
    }
    for check, passed in checks.items():
        if not passed:
            errors.append(f"required production result is absent: {check}")
    if len(audio_media_ids) >= 2:
        warnings.append("The project contains two distinct audio-media assets; loop identity is not encoded by project.json.")
    return {
        "passed": not errors,
        "checks": checks,
        "schema_version": project.get("schema_version"),
        "project_revision": project.get("project_revision"),
        "sample_rate": sample_rate or None,
        "midi_clips_with_notes": len(midi_clips),
        "audio_clips": len(audio_clips),
        "distinct_audio_media": len(audio_media_ids),
        "external_instruments": external_instruments,
        "send_bus_routes": len(bus_routes),
        "master_effect_count": len(master_effects),
        "track_count": len(tracks),
        "estimated_project_frames": round(project_frames) if project_frames else 0,
        "project_duration_estimate_seconds": duration_seconds,
        "project_duration_method": "Approximate BeatTick conversion; exported WAV duration is the acceptance measurement.",
        "musical_end_tick": end_tick,
        "estimated_bars": estimated_bars,
        "state_references": state_refs,
        "media_references": media_refs,
        "blake3_hash_verification_available": hash_support_available(),
        "errors": errors,
        "warnings": warnings,
    }


def summarize_agent_run(report_path: Path) -> dict[str, Any]:
    report = as_map(load_json(report_path))
    phase_summaries = []
    observed_errors: list[dict[str, Any]] = []
    completed_tools = 0
    failed_tools = 0
    settled: list[dict[str, Any]] = []
    failed_methods: set[str] = set()
    recovered_failures: list[dict[str, Any]] = []
    repairs: list[dict[str, Any]] = []
    phases = as_list(report.get("phases"))
    if not phases and isinstance(report.get("activity"), list):
        phases = [{"phase": 1, "activity": report["activity"],
                   "seconds": None, "tool_errors": []}]
    for phase in phases:
        phase = as_map(phase)
        events_path = report_path.parent / f"phase-{phase.get('phase')}-events.jsonl"
        events: list[dict[str, Any]] = []
        if events_path.is_file():
            for line in events_path.read_text(encoding="utf-8").splitlines():
                try:
                    event = as_map(json.loads(line))
                except json.JSONDecodeError:
                    continue
                events.append(event)
        if not events:
            events = [as_map(event) for event in as_list(phase.get("activity"))]
        tool_events = [event for event in events
                       if event.get("type") == "float_tool" or
                       (event.get("method") is not None and event.get("status") is not None)]
        settled.extend(event for event in events if event.get("type") == "settled")
        phase_errors = [event for event in tool_events if event.get("status") == "failed"]
        if not phase_errors:
            phase_errors = [as_map(event) for event in as_list(phase.get("tool_errors"))]
        observed_errors.extend(phase_errors)
        completed_tools += sum(event.get("status") == "completed" for event in tool_events)
        failed_tools += len(phase_errors)
        for event in tool_events:
            method = str(event.get("method", "")).lower()
            if event.get("status") == "failed":
                failed_methods.add(method)
            elif event.get("status") == "completed" and method in failed_methods:
                recovered_failures.append({"phase": phase.get("phase"),
                                           "method": event.get("method"),
                                           "status": "completed_after_failure"})
                failed_methods.remove(method)
            if any(token in method for token in ("repair", "undo", "redo", "restore")):
                repairs.append({"phase": phase.get("phase"), "method": event.get("method"),
                                "status": event.get("status")})
        phase_summaries.append({
            "phase": phase.get("phase"), "seconds": phase.get("seconds"),
            "completed_tools_reported": phase.get("completed_tools", 0),
            "failed_tools_reported": len(as_list(phase.get("tool_errors"))),
            "observed_tool_events": len(tool_events),
            "observed_settled_events": sum(event.get("type") == "settled" for event in events),
            "permission_requested": bool(phase.get("permission_requested", False)),
        })
    return {
        "agent": report.get("agent"),
        "requested_model": report.get("requested_model"),
        "advertised_model_choice": report.get("model_choice"),
        "selected_config": report.get("selected_config"),
        "finished": report.get("finished", as_map(report.get("stop")).get("stopReason") in
                                 ("end_turn", "completed", "stop")),
        "phase_count": len(phase_summaries),
        "phases": phase_summaries,
        "completed_tool_events": completed_tools,
        "failed_tool_events": failed_tools,
        "tool_errors": observed_errors,
        "repair_related_tool_events": repairs,
        "recovered_tool_failures": recovered_failures,
        "settled_events": settled,
        "stop_reason": as_map(report.get("stop")).get("stopReason"),
        "advertised_agent_tools": report.get("agent_tools"),
        "before_state": report.get("before"),
        "after_state": report.get("after"),
        "assistant_response": report.get("response"),
    }


def wav_metrics(wav_path: Path, audio_lab: Path | None, out_dir: Path,
                min_seconds: float = 0.0) -> dict[str, Any]:
    result: dict[str, Any] = {"path": str(wav_path), "analysis_method": None}
    if not wav_path.is_file():
        return {**result, "passed": False, "errors": ["WAV file does not exist"]}
    if audio_lab:
        analysis_file = out_dir / "wav-analysis.json"
        try:
            completed = subprocess.run(
                [str(audio_lab), "analyze", "--wav", str(wav_path), "--kind", "full",
                 "--report-json", str(analysis_file)],
                check=True, capture_output=True, text=True, timeout=180,
            )
            data = load_json(analysis_file) if analysis_file.is_file() else json.loads(completed.stdout)
            analysis = as_map(as_map(data).get("analysis"))
            loudness = as_map(analysis.get("loudness"))
            lufs = loudness.get("integrated_lufs")
            true_peak = loudness.get("true_peak_dbtp")
            errors = []
            if data.get("non_finite", 0) != 0:
                errors.append("WAV contains non-finite samples")
            finite = data.get("non_finite", 0) == 0
            lufs_pass = isinstance(lufs, (int, float)) and -16.0 <= float(lufs) <= -12.0
            peak_pass = isinstance(true_peak, (int, float)) and float(true_peak) <= -1.0
            duration = data.get("duration_ms", 0) / 1000
            duration_pass = duration >= min_seconds
            result.update({
                "analysis_method": "float-audio-lab analyze --kind full",
                "sample_rate": data.get("sample_rate"), "channels": data.get("channels"),
                "frames": data.get("frames"), "duration_seconds": duration,
                "finite": finite, "non_finite_samples": data.get("non_finite"),
                "peak": data.get("peak"), "rms": data.get("rms"),
                "integrated_lufs": lufs, "true_peak_dbtp": true_peak,
                "lufs_target": {"range": [-16.0, -12.0], "passed": lufs_pass},
                "true_peak_target": {"maximum_dbtp": -1.0, "passed": peak_pass},
                "duration_target": {"minimum_seconds": min_seconds, "passed": duration_pass},
                "passed": finite and lufs_pass and peak_pass and duration_pass and not errors,
                "errors": errors,
            })
            if not lufs_pass:
                result.setdefault("warnings", []).append("Integrated loudness is outside the requested -16 to -12 LUFS target or unavailable.")
            if not peak_pass:
                result.setdefault("warnings", []).append("True peak exceeds -1 dBTP or is unavailable.")
            if not duration_pass:
                result.setdefault("warnings", []).append(f"Export duration is shorter than the requested {min_seconds:g} seconds.")
            return result
        except (OSError, subprocess.SubprocessError, json.JSONDecodeError, TypeError) as error:
            result["analysis_error"] = str(error)

    # Fallback uses Python's standard-library WAV reader. It deliberately leaves
    # LUFS and true peak unknown because sample RMS/peak are not those measures.
    try:
        with wave.open(str(wav_path), "rb") as source:
            frames = source.getnframes()
            channels = source.getnchannels()
            rate = source.getframerate()
            width = source.getsampwidth()
            raw = source.readframes(frames)
            values: list[float] = []
            if width == 1:
                values = [(sample - 128) / 128.0 for sample in raw]
            elif width == 2:
                values = [sample[0] / 32768.0 for sample in struct.iter_unpack("<h", raw)]
            elif width == 3:
                for index in range(0, len(raw) - 2, 3):
                    sample = int.from_bytes(raw[index:index + 3], "little", signed=True)
                    values.append(sample / 8388608.0)
            elif width == 4:
                values = [sample[0] / 2147483648.0 for sample in struct.iter_unpack("<i", raw)]
            else:
                raise ValueError(f"unsupported PCM sample width: {width} bytes")
        finite_values = [value for value in values if math.isfinite(value)]
        non_finite = len(values) - len(finite_values)
        peak = max((abs(value) for value in finite_values), default=0.0)
        rms = math.sqrt(sum(value * value for value in finite_values) / len(finite_values)) if finite_values else 0.0
        duration = frames / rate if rate else None
        result.update({
            "analysis_method": "Python stdlib WAV PCM fallback",
            "sample_rate": rate, "channels": channels, "frames": frames,
            "duration_seconds": duration,
            "finite": non_finite == 0, "non_finite_samples": non_finite,
            "peak": peak, "sample_peak_dbtp": 20.0 * math.log10(peak) if peak else None,
            "rms": rms, "integrated_lufs": None, "true_peak_dbtp": None,
            "lufs_target": {"range": [-16.0, -12.0], "passed": None},
            "true_peak_target": {"maximum_dbtp": -1.0, "passed": None},
            "duration_target": {"minimum_seconds": min_seconds,
                                "passed": duration is not None and duration >= min_seconds},
            "passed": False,
            "errors": [] if non_finite == 0 else ["WAV contains non-finite samples"],
            "warnings": ["LUFS and true peak are unavailable without float-audio-lab; fallback peak is sample peak."],
        })
    except (OSError, wave.Error, ValueError, struct.error) as error:
        result.update({"passed": False, "errors": [f"WAV analysis failed: {error}"]})
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path, required=True, help="Saved project directory containing project.json")
    parser.add_argument("--report", type=Path, required=True, help="report.json written by acp_production_accept.py")
    parser.add_argument("--wav", type=Path, help="Optional exported WAV to analyze")
    parser.add_argument("--out", type=Path, required=True, help="Output JSON report path")
    parser.add_argument("--audio-lab", type=Path, help="float-audio-lab executable")
    parser.add_argument("--min-tracks", type=int, default=6,
                        help="Minimum required project tracks (default: 6)")
    parser.add_argument("--min-seconds", type=float, default=120.0,
                        help="Minimum required exported WAV duration in seconds (default: 120)")
    parser.add_argument("--min-bars", type=float, default=48.0,
                        help="Minimum musical arrangement length in bars (default: 48)")
    args = parser.parse_args()
    out_file = args.out.resolve()
    out_file.parent.mkdir(parents=True, exist_ok=True)
    project_dir = args.project.resolve()
    audio_lab = args.audio_lab
    if audio_lab is None:
        candidate = Path(__file__).resolve().parents[1] / "target" / "debug" / "float-audio-lab"
        audio_lab = candidate if candidate.is_file() else (Path(shutil.which("float-audio-lab")) if shutil.which("float-audio-lab") else None)
    try:
        result = {
            "project": inspect_project(project_dir, min_tracks=max(0, args.min_tracks),
                                        min_bars=max(0.0, args.min_bars)),
            "agent_run": summarize_agent_run(args.report.resolve()),
            "audio": wav_metrics(args.wav.resolve(), audio_lab, out_file.parent,
                                 min_seconds=max(0.0, args.min_seconds)) if args.wav else None,
            "acceptance_targets": {
                "minimum_tracks": max(0, args.min_tracks),
                "minimum_export_seconds": max(0.0, args.min_seconds),
                "minimum_bars": max(0.0, args.min_bars),
                "export_duration_assessed": args.wav is not None,
            },
            "subjective_quality_assessed": False,
        }
    except (OSError, json.JSONDecodeError) as error:
        result = {"project": {"passed": False, "errors": [str(error)]}, "agent_run": None,
                  "audio": None, "subjective_quality_assessed": False}
    out_file.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    passed = result["project"].get("passed", False)
    if result["audio"] is not None:
        passed = passed and result["audio"].get("passed", False)
    print(json.dumps({"passed": passed, "out": str(out_file),
                      "project_errors": result["project"].get("errors", []),
                      "audio_errors": as_map(result["audio"]).get("errors", [])}, ensure_ascii=False))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
