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

BUILD_SOURCE_PATHS = (
    "crates/float-plugin-sandbox/src/lib.rs",
    "crates/float-vst3/build.rs",
    "crates/float-vst3/src/bridge.cpp",
)
ENGINE_SOURCE_PATH = "crates/float-engine/src/graph.rs"


def source_fingerprint(repo: Path) -> dict:
    """Fingerprint the repository checkout visible when a benchmark starts."""
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, text=True).strip()
    tracked_diff = subprocess.check_output(["git", "diff", "--binary", "HEAD"], cwd=repo)
    untracked_paths = subprocess.check_output(
        ["git", "ls-files", "--others", "--exclude-standard"], cwd=repo, text=True
    ).splitlines()
    untracked_hash = hashlib.sha256()
    combined_hash = hashlib.sha256()
    combined_hash.update(head.encode())
    combined_hash.update(tracked_diff)
    untracked = []
    for relative_path in sorted(untracked_paths):
        content = (repo / relative_path).read_bytes()
        content_hash = hashlib.sha256(content).hexdigest()
        path_bytes = relative_path.encode()
        untracked_hash.update(path_bytes)
        untracked_hash.update(b"\0")
        untracked_hash.update(content)
        combined_hash.update(path_bytes)
        combined_hash.update(b"\0")
        combined_hash.update(content)
        untracked.append({"path": relative_path, "sha256": content_hash})
    return {
        "head": head,
        "tracked_diff_sha256": hashlib.sha256(tracked_diff).hexdigest(),
        "untracked_sha256": untracked_hash.hexdigest(),
        "untracked_files": untracked,
        "combined_sha256": combined_hash.hexdigest(),
    }


def build_source_fingerprint(repo: Path) -> str:
    """Hash the bridge/sandbox source files used to build release binaries."""
    digest = hashlib.sha256()
    for relative_path in BUILD_SOURCE_PATHS:
        digest.update(relative_path.encode())
        digest.update(b"\0")
        digest.update((repo / relative_path).read_bytes())
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--build-revision", required=True,
                        help="Commit/ref used to build these binaries; checkout_at_run records dirty changes")
    parser.add_argument("--build-source-sha", help="SHA-256 of bridge/sandbox sources captured before the build")
    parser.add_argument("--engine-source-build-sha",
                        help="SHA-256 of graph.rs captured before the release build, if included")
    parser.add_argument("--engine-source-binary-status", choices=["included", "excluded", "unknown"],
                        default="unknown", help="Whether graph.rs changes are reflected in these binaries")
    parser.add_argument("--tracks", type=int, choices=[1, 8, 32, 64], default=8)
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--song-seconds", type=float,
                        help="MIDI note/clip duration, independent of measured runtime (default: seconds + 12)")
    parser.add_argument("--sample-rate", type=int, default=48000)
    parser.add_argument("--buffer-size", type=int, default=256)
    parser.add_argument("--device", help="Exact output device ID; omitted means NullBackend")
    parser.add_argument("--plugin-id", help="Qualified external AU/VST3 ID inserted on every track")
    parser.add_argument("--role", choices=["instrument", "effect"], default="effect",
                        help="External plugin role; effects follow the built-in synth (default: effect)")
    args = parser.parse_args()
    if args.seconds <= 0:
        parser.error("seconds must be positive")
    song_seconds = args.song_seconds if args.song_seconds is not None else args.seconds + 12
    if song_seconds <= 0:
        parser.error("song-seconds must be positive")
    if args.plugin_id and not args.plugin_id.startswith(("au:", "vst3:")):
        parser.error("--plugin-id must use an external 'au:' or 'vst3:' plugin ID")
    if args.role == "instrument" and not args.plugin_id:
        parser.error("--role instrument requires --plugin-id")
    repo_root = Path(__file__).resolve().parents[1]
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
    build_source_at_run = build_source_fingerprint(repo_root)
    engine_source_at_run = hashlib.sha256((repo_root / ENGINE_SOURCE_PATH).read_bytes()).hexdigest()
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
        "conditions": {**vars(args), "song_seconds": song_seconds,
                       "song_beats": math.ceil(song_seconds * 2),
                       "backend": "device" if args.device else "null",
                       "plugin_track_gain_db": (-6.0 * math.log2(args.tracks)
                                                if args.plugin_id and (args.role == "instrument" or args.tracks >= 32)
                                                else 0.0),
                       "platform": platform.platform(), "machine": platform.machine(),
                       "git_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                       "checkout_at_run": source_fingerprint(repo_root),
                       "build_source": {
                           "sha256": args.build_source_sha,
                           "paths": list(BUILD_SOURCE_PATHS),
                           "sha256_at_run": build_source_at_run,
                           "sha256_provided": args.build_source_sha is not None,
                           "verified": (args.build_source_sha == build_source_at_run
                                        if args.build_source_sha else None),
                           "matches_run_checkout": (args.build_source_sha == build_source_at_run
                                                     if args.build_source_sha else None),
                       },
                       "engine_source": {
                           "path": ENGINE_SOURCE_PATH,
                           "build_sha256": args.engine_source_build_sha,
                           "sha256_at_run": engine_source_at_run,
                           "matches_run_checkout": (args.engine_source_build_sha == engine_source_at_run
                                                    if args.engine_source_build_sha else None),
                           "binary_status": args.engine_source_binary_status,
                       },
                       "binary_mtime": Path(cli).stat().st_mtime,
                       "binary_sha256": {
                           name: hashlib.sha256((args.bin_dir.resolve() / name).read_bytes()).hexdigest()
                           for name in ("floatctl", "float-desktop", "float-plugin-host")
                           if (args.bin_dir.resolve() / name).is_file()
                       }},
        "metrics": [], "processes": [], "completed": False,
        "sandbox_child_pids": [], "sandbox_crashes": [],
    }
    observed_child_pids = set()
    started_at = time.time()

    def plugin_host_descendants(parent_pid):
        """Find sandbox plugin-host children while they are still parented."""
        rows = subprocess.check_output(
            ["ps", "-axo", "pid=,ppid=,comm="], text=True).splitlines()
        processes = []
        for row in rows:
            fields = row.strip().split(maxsplit=2)
            if len(fields) == 3:
                processes.append((int(fields[0]), int(fields[1]), fields[2]))
        descendants = {parent_pid}
        for _ in range(8):
            descendants.update(pid for pid, ppid, _ in processes if ppid in descendants)
        return sorted(pid for pid, _, command_name in processes
                      if pid in descendants and Path(command_name).name == "float-plugin-host")

    def sandbox_crash_reports():
        """Correlate macOS crash reports to plugin-host PIDs observed in this run."""
        if not observed_child_pids or platform.system() != "Darwin":
            return []
        crash_dir = Path.home() / "Library/Logs/DiagnosticReports"
        crashes = []
        for path in crash_dir.glob("float-plugin-host-*.ips"):
            try:
                if path.stat().st_mtime < started_at - 1:
                    continue
                payload = json.loads(path.read_text().split("\n", 1)[1])
            except (OSError, ValueError, IndexError):
                continue
            if payload.get("pid") in observed_child_pids:
                crashes.append({"pid": payload["pid"], "path": str(path),
                                "exception": payload.get("exception"),
                                "termination": payload.get("termination")})
        return crashes

    try:
        plugin_instances = []
        for index in range(args.tracks):
            track, instrument_instance, clip = (str(uuid.uuid4()) for _ in range(3))
            # Persisted content repeats for the entire measurement without seek
            # discontinuities; 960000 ticks = one quarter note, 120 BPM.
            beats = math.ceil(song_seconds * 2)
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
            rows = subprocess.check_output(["ps", "-axo", "pid=,ppid=,%cpu=,rss=,comm="], text=True)
            processes = [line.split(maxsplit=4) for line in rows.splitlines()]
            owned = {int(discovery["pid"])}
            for _ in range(4):
                owned.update(int(row[0]) for row in processes if int(row[1]) in owned)
            selected = [row for row in processes if int(row[0]) in owned]
            child_pids = sorted(int(row[0]) for row in selected
                                if Path(row[4]).name == "float-plugin-host")
            observed_child_pids.update(child_pids)
            report["processes"].append({"elapsed": time.monotonic() - start,
                "cpu_percent": sum(float(row[2]) for row in selected),
                "rss_kib": sum(int(row[3]) for row in selected), "pids": sorted(owned),
                "sandbox_child_pids": child_pids})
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
        report["rss_kib_start"] = report["processes"][0]["rss_kib"]
        report["rss_kib_end"] = report["processes"][-1]["rss_kib"]
        report["rss_kib_delta"] = report["rss_kib_end"] - report["rss_kib_start"]
        elapsed = report["processes"][-1]["elapsed"] - report["processes"][0]["elapsed"]
        report["rss_growth_kib_per_second"] = report["rss_kib_delta"] / elapsed if elapsed > 0 else 0.0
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
        shutdown_started = time.monotonic()
        shutdown_report = {"pid": discovery["pid"], "request_succeeded": False,
                           "process_exited": False, "sandbox_children_exited": None,
                           "duration_seconds": None}
        try:
            observed_child_pids.update(plugin_host_descendants(discovery["pid"]))
            report["sandbox_child_pids"] = sorted(observed_child_pids)
            call("shutdown")
            shutdown_report["request_succeeded"] = True
            deadline_at = time.monotonic() + 30
            while time.monotonic() < deadline_at:
                try:
                    os.kill(discovery["pid"], 0)
                except ProcessLookupError:
                    shutdown_report["process_exited"] = True
                    break
                except PermissionError:
                    break
                time.sleep(0.1)
            if not shutdown_report["process_exited"]:
                shutdown_report["error"] = "runtime process did not exit within 30 seconds"
            child_deadline = time.monotonic() + 10
            def living_plugin_hosts(pids):
                if not pids:
                    return []
                rows = subprocess.run(["ps", "-p", ",".join(map(str, pids)),
                                       "-o", "pid=,comm="], text=True,
                                      capture_output=True, check=False).stdout.splitlines()
                return sorted(int(fields[0]) for row in rows
                              if len(fields := row.strip().split(maxsplit=1)) == 2
                              and Path(fields[1]).name == "float-plugin-host")
            remaining = living_plugin_hosts(sorted(observed_child_pids))
            while remaining and time.monotonic() < child_deadline:
                time.sleep(0.05)
                remaining = living_plugin_hosts(sorted(observed_child_pids))
            shutdown_report["sandbox_children_exited"] = (
                not remaining if observed_child_pids else not bool(args.plugin_id))
            shutdown_report["sandbox_children_remaining"] = remaining
        except Exception as error:
            try:
                os.kill(discovery["pid"], 0)
            except ProcessLookupError:
                shutdown_report["process_exited"] = True
            shutdown_report["error"] = str(error)
        finally:
            shutdown_report["duration_seconds"] = time.monotonic() - shutdown_started
            if report.get("sandbox_child_pids") and platform.system() == "Darwin":
                time.sleep(1)
                report["sandbox_crashes"] = sandbox_crash_reports()
            shutdown_report["passed"] = (shutdown_report["request_succeeded"]
                and shutdown_report["process_exited"]
                and shutdown_report["sandbox_children_exited"] is True
                and not report.get("sandbox_crashes"))
            report["shutdown"] = shutdown_report
            (output / "report.json").write_text(json.dumps(report, indent=2, default=str))
    print(json.dumps({"report": str(output / "report.json"), "completed": report["completed"], "capture_pass": report.get("capture_pass")}))
    if (not report.get("capture_pass") or not report.get("timing_pass")
            or report.get("plugin_health_pass") is False
            or report.get("sandbox_crashes")
            or not report.get("shutdown", {}).get("passed")):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
