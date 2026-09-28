#!/usr/bin/env python3
"""Measure a real Float runtime; keep device and NullBackend results distinct.

Creates an isolated project/config and records raw metrics plus process CPU/RSS.
No CPU percentage is asserted: compare equal conditions before/after. Audio/xrun
gates are reported explicitly, including failures. Requires built floatctl/desktop.
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import time
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--build-revision", required=True, help="Commit actually used to build these binaries")
    parser.add_argument("--tracks", type=int, choices=[1, 8, 32], default=8)
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--sample-rate", type=int, default=48000)
    parser.add_argument("--buffer-size", type=int, default=256)
    parser.add_argument("--device", help="Exact output device ID; omitted means NullBackend")
    parser.add_argument("--plugin-id", help="Qualified external AU/VST3 ID inserted on every track")
    parser.add_argument("--role", choices=["instrument", "effect"], default="effect",
                        help="External plugin role; effects follow the built-in synth (default: effect)")
    args = parser.parse_args()
    if args.seconds <= 0:
        parser.error("seconds must be positive")
    if args.plugin_id and not args.plugin_id.startswith(("au:", "vst3:")):
        parser.error("--plugin-id must use an external 'au:' or 'vst3:' plugin ID")
    if args.role == "instrument" and not args.plugin_id:
        parser.error("--role instrument requires --plugin-id")
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    config = output / "config"
    config.mkdir()
    (config / "settings.json").write_text(json.dumps({
        "general": {"language": "en", "terminology_mode": "technical"},
        "audio": {"output_device": args.device, "sample_rate": args.sample_rate,
                  "buffer_size": args.buffer_size, "default_input_device": None,
                  "metronome_volume": 0.0},
    }))
    env = dict(os.environ, FLOAT_CONFIG_DIR=str(config))
    project = output / "load.floatproj"
    cli = str(args.bin_dir.resolve() / "floatctl")
    # Redirect child stderr into a file: a detached child's inherited PIPE would
    # otherwise keep subprocess.run(capture_output=True) waiting for its EOF.
    with (output / "runtime.log").open("w") as stderr:
        command = [cli, "launch", "--project", str(project), "--new-project", "--http-port", "0"]
        if not args.device:
            command.append("--no-audio")
        discovery = json.loads(subprocess.check_output(command, env=env, stderr=stderr, text=True, timeout=60))

    def call(method, params=None):
        raw = subprocess.check_output([cli, "--project", str(project), method, json.dumps(params or {})], env=env, text=True, timeout=30)
        return json.loads(raw)

    report = {
        "conditions": {**vars(args), "backend": "device" if args.device else "null",
                       "plugin_track_gain_db": (-6.0 * math.log2(args.tracks)
                                                if args.plugin_id and (args.role == "instrument" or args.tracks >= 32)
                                                else 0.0),
                       "platform": platform.platform(), "machine": platform.machine(),
                       "git_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                       "binary_mtime": Path(cli).stat().st_mtime,
                       "binary_sha256": {
                           name: hashlib.sha256((args.bin_dir.resolve() / name).read_bytes()).hexdigest()
                           for name in ("floatctl", "float-desktop", "float-plugin-host")
                           if (args.bin_dir.resolve() / name).is_file()
                       }},
        "metrics": [], "processes": [], "completed": False,
    }
    try:
        plugin_instances = []
        for index in range(args.tracks):
            track, instrument_instance, clip = (str(uuid.uuid4()) for _ in range(3))
            # Persisted content repeats for the entire measurement without seek
            # discontinuities; 960000 ticks = one quarter note, 120 BPM.
            beats = (args.seconds + 12) * 2
            notes = [{"start": step * 960000, "len": 480000,
                      "key": 48 + index % 12, "velocity": 64} for step in range(beats)]
            commands = [
                {"kind": "add_track", "payload": {"id": track, "kind": "midi", "name": f"Synth {index + 1}"}},
            ]
            if not args.plugin_id or args.role == "effect":
                commands.extend([
                    {"kind": "insert_effect", "payload": {"track": track, "instance": instrument_instance, "plugin_id": "builtin:float.synth", "at": 0}},
                    {"kind": "set_effect_param", "payload": {"instance": instrument_instance, "param_id": "gain_db", "value": -24.0 if args.plugin_id else -42.0}},
                ])
            if args.plugin_id:
                plugin_instance = str(uuid.uuid4())
                plugin_instances.append(plugin_instance)
                commands.append({"kind": "insert_effect", "payload": {
                    "track": track, "instance": plugin_instance, "plugin_id": args.plugin_id,
                    "at": 1 if args.role == "effect" else 0,
                }})
                if (args.role == "instrument" or args.tracks >= 32) and args.tracks > 1:
                    commands.append({"kind": "set_track_param", "payload": {
                        "track": track, "value": {"type": "volume", "value": report["conditions"]["plugin_track_gain_db"]},
                    }})
            commands.append(
                {"kind": "add_clip", "payload": {"track": track, "clip": clip, "placement": {"type": "musical", "start": 0},
                    "extent": {"type": "musical", "len": beats * 960000},
                    "content": {"type": "midi", "value": {"notes": notes, "events": [], "local_start": 0, "local_len": beats * 960000}}}})
            call("apply_batch", {"batch": {"label": "Load measurement", "commands": commands}})
        if plugin_instances:
            state = call("state")
            report["plugin_health_before"] = [
                health for track_state in state["tracks"] for health in track_state["plugin_health"]
                if health["instance_id"] in plugin_instances
            ]
            report["plugin_health_pass"] = (
                len(report["plugin_health_before"]) == len(plugin_instances)
                and all(health["status"] == "available" for health in report["plugin_health_before"])
            )
            if not report["plugin_health_pass"]:
                raise RuntimeError("one or more requested plugins are unavailable before measurement")
        call("save_project")
        call("play")
        time.sleep(2)
        report["before"] = call("runtime_metrics")
        call("capture_start", {"path": str(output / "output.wav")})
        start = time.monotonic()
        while time.monotonic() - start < args.seconds:
            rows = subprocess.check_output(["ps", "-axo", "pid=,ppid=,%cpu=,rss="], text=True)
            processes = [line.split() for line in rows.splitlines()]
            owned = {int(discovery["pid"])}
            for _ in range(4):
                owned.update(int(row[0]) for row in processes if int(row[1]) in owned)
            selected = [row for row in processes if int(row[0]) in owned]
            report["processes"].append({"elapsed": time.monotonic() - start,
                "cpu_percent": sum(float(row[2]) for row in selected),
                "rss_kib": sum(int(row[3]) for row in selected), "pids": sorted(owned)})
            report["metrics"].append(call("runtime_metrics"))
            time.sleep(min(1, max(0, args.seconds - (time.monotonic() - start))))
        report["capture"] = call("capture_stop")
        report["after"] = call("runtime_metrics")
        if plugin_instances:
            state = call("state")
            report["plugin_health_after"] = [
                health for track_state in state["tracks"] for health in track_state["plugin_health"]
                if health["instance_id"] in plugin_instances
            ]
            report["plugin_health_pass"] = report["plugin_health_pass"] and (
                len(report["plugin_health_after"]) == len(plugin_instances)
                and all(health["status"] == "available" for health in report["plugin_health_after"])
            )
        call("stop")
        report["completed"] = True
        report["cpu_percent_median"] = statistics.median(p["cpu_percent"] for p in report["processes"])
        report["rss_kib_max"] = max(p["rss_kib"] for p in report["processes"])
        capture = report["capture"]
        report["capture_pass"] = (capture["dropped_samples"] == 0 and capture["non_finite"] == 0
                                  and 0 < capture["peak"] <= 1.0 and capture["rms"] > 0)
        report["xrun_delta"] = report["after"]["engine"]["xrun_count"] - report["before"]["engine"]["xrun_count"]
        actual = report["after"]["backend"]
        deadline = actual["actual_buffer_size"] / actual["actual_sample_rate"] * 1e9
        report["callback_deadline_ns"] = deadline
        # Backend-native callback timestamps can land a few nanoseconds on
        # either side of the nominal period. One sample period is a bounded
        # comparison tolerance; the engine counts actual processing overruns
        # separately from a whole skipped callback period.
        report["callback_interval_tolerance_ns"] = 1e9 / actual["actual_sample_rate"]
        report["timing_pass"] = (report["xrun_delta"] == 0
            and max(m["engine"]["callback_p99_ns"] for m in report["metrics"])
                <= deadline + report["callback_interval_tolerance_ns"])
    finally:
        try:
            call("shutdown")
        finally:
            (output / "report.json").write_text(json.dumps(report, indent=2, default=str))
    print(json.dumps({"report": str(output / "report.json"), "completed": report["completed"], "capture_pass": report.get("capture_pass")}))
    if (not report.get("capture_pass") or not report.get("timing_pass")
            or report.get("plugin_health_pass") is False):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
