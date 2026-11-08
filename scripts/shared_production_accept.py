#!/usr/bin/env python3
"""Exercise shared production operations against an isolated real headless runtime."""

from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug")
    parser.add_argument("--work", type=Path, help="use this work directory and retain its report")
    parser.add_argument("--keep", action="store_true", help="retain an automatically-created work directory")
    return parser.parse_args()


def require(condition: bool, message: str) -> None:
    if not condition:
        raise RuntimeError(message)


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def run(argv: list[str], *, env: dict[str, str], timeout: int = 60) -> str:
    completed = subprocess.run(
        argv,
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    if completed.returncode:
        # Do not echo runtime logs: they can contain discovery credentials.
        raise RuntimeError(f"{Path(argv[0]).name} {argv[1] if len(argv) > 1 else ''} failed (exit {completed.returncode})")
    return completed.stdout


def floatctl_call(cli: Path, project: Path, method: str, params: dict | None, env: dict[str, str]) -> object:
    argv = [str(cli), "--project", str(project), method]
    if params is not None:
        argv.append(json.dumps(params, ensure_ascii=False, separators=(",", ":")))
    output = run(argv, env=env)
    try:
        return json.loads(output)
    except json.JSONDecodeError as error:
        raise RuntimeError(f"{method} returned invalid JSON") from error


def agent_call(cli: Path, project: Path, method: str, params: dict, env: dict[str, str]) -> object:
    return floatctl_call(cli, project, "agent_call", {"method": method, "params": params}, env)


def field(value: object, *path: str):
    current = value
    for part in path:
        if not isinstance(current, dict):
            return None
        current = current.get(part)
    return current


def track_id_of(track: dict) -> object:
    return track.get("track_id", track.get("id"))


def content_tracks(overview: object) -> list[dict]:
    """Tracks a production command can add or remove; the Music Master is mixer structure."""
    if not isinstance(overview, dict):
        return []
    return [track for track in overview.get("tracks", [])
            if isinstance(track, dict) and track.get("kind") != "master"]


def master_track_ids(overview: object) -> set[object]:
    if not isinstance(overview, dict):
        return set()
    return {track_id_of(track) for track in overview.get("tracks", [])
            if isinstance(track, dict) and track.get("kind") == "master"}


def band_rms_dbfs(bands: dict) -> float:
    """Combine the five disjoint band RMS energies into an overall RMS estimate."""
    values = [float(bands[key]) for key in ("low_db", "low_mid_db", "mid_db", "high_mid_db", "high_db")]
    return 10.0 * math.log10(sum(10.0 ** (value / 10.0) for value in values))


def main() -> int:
    args = parse_args()
    bin_dir = args.bin_dir.expanduser().resolve()
    suffix = ".exe" if os.name == "nt" else ""
    cli = bin_dir / f"floatctl{suffix}"
    audio_lab = bin_dir / f"float-audio-lab{suffix}"
    if not cli.is_file() or not audio_lab.is_file():
        raise RuntimeError(f"missing floatctl or float-audio-lab in {bin_dir}; build float-desktop and float-tools first")

    created_temp = args.work is None
    if created_temp:
        work_dir = Path(tempfile.mkdtemp(prefix="float-shared-production-"))
    else:
        work_dir = args.work.expanduser().resolve()
        work_dir.mkdir(parents=True, exist_ok=True)
    project = work_dir / "project"
    config = work_dir / "config"
    audio = work_dir / "tone.wav"
    report_path = work_dir / "shared-production-report.json"
    config.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    for name in (
        "FLOAT_DESKTOP_BIN", "FLOAT_PLUGIN_HOST", "FLOAT_PLUGIN_HOST_PATH",
        "FLOAT_DISABLED_PLUGIN_BACKENDS", "FLOAT_VST3_SEARCH_PATHS",
    ):
        env.pop(name, None)
    env["FLOAT_CONFIG_DIR"] = str(config)

    launched = False
    runtime_pid: int | None = None
    report: dict[str, object] = {
        "passed": False,
        "runtime": "floatctl headless / NullBackend",
        "project_path": str(project),
        "sample_rate": 48_000,
        "audio_source": "float-audio-lab generated sine WAV imported through shared Agent API",
    }
    try:
        run([
            str(audio_lab), "synth", "--out", str(audio), "--freq", "440", "--seconds", "1",
            "--sample-rate", "48000", "--amplitude", "0.35", "--channels", "1", "--kind", "sine",
        ], env=env)
        launch_out = run([
            str(cli), "launch", "--project", str(project), "--new-project", "--no-audio", "--http-port", "0",
        ], env=env, timeout=30)
        try:
            discovery = json.loads(launch_out)
            runtime_pid = int(discovery["pid"])
        except (json.JSONDecodeError, KeyError, TypeError, ValueError) as error:
            raise RuntimeError("headless launch did not return valid runtime metadata") from error
        launched = True
        report["runtime_pid"] = runtime_pid
        # Never store, print, or report discovery credentials.

        import_job = str(uuid.uuid4())
        agent_call(cli, project, "import_media_new_track", {
            "path": str(audio), "start_sample": 0, "job_id": import_job,
        }, env)
        deadline = time.monotonic() + 30
        overview = None
        while time.monotonic() < deadline:
            try:
                overview = agent_call(cli, project, "get_project_overview", {}, env)
                # Music projects already expose their explicit Master before the
                # import commits, so wait for the imported content track itself.
                if content_tracks(overview):
                    break
            except RuntimeError:
                pass
            time.sleep(0.2)
        require(isinstance(overview, dict) and len(content_tracks(overview)) == 1,
                "import_media_new_track did not commit one track")
        initial_masters = master_track_ids(overview)
        require(len(initial_masters) <= 1, "project overview exposed more than one Master track")
        initial_revision = int(overview["revision"])
        track = content_tracks(overview)[0]
        track_id = track_id_of(track)
        require(isinstance(track_id, str), "project overview did not expose imported track ID")
        report["import_revision"] = initial_revision
        report["master_track_count"] = len(initial_masters)

        catalog = agent_call(cli, project, "get_agent_tools", {}, env)
        require(isinstance(catalog, list), "get_agent_tools did not return an operation list")
        descriptions = {entry.get("method"): entry for entry in catalog if isinstance(entry, dict)}
        required_operations = {
            "list_production_skills", "read_production_skill", "get_project_overview",
            "analyze_audio", "render_preview", "create_production_session", "create_work_branch",
            "apply_branch_commands", "select_branch_changes", "render_work_branch",
            "merge_work_branch", "request_history_confirmation", "confirm_history",
            "get_factory_instrument_catalog", "load_factory_instrument", "load_factory_drum_kit",
            "load_instrument_sample", "clear_instrument_sample", "arm_recording",
            "start_recording", "stop_recording", "inject_midi", "recording_inputs",
            "get_runtime_state", "query_master_meter", "query_master_spectrum",
        }
        missing = sorted(required_operations - descriptions.keys())
        require(not missing, "shared operation catalog is missing: " + ", ".join(missing))
        require(all(isinstance(descriptions[name].get("parameters"), dict) for name in required_operations),
                "shared operation catalog omitted a parameter schema")
        runtime_state = agent_call(cli, project, "get_runtime_state", {}, env)
        require(field(runtime_state, "revision") == initial_revision,
                "shared runtime state disagrees with project overview")
        factory = agent_call(cli, project, "get_factory_instrument_catalog", {}, env)
        require(isinstance(factory, list) and bool(factory), "bundled instrument catalog is empty")
        for method in ("recording_inputs", "query_master_meter", "query_master_spectrum"):
            agent_call(cli, project, method, {}, env)
        report["runtime_read_operations"] = "passed"
        skills = agent_call(cli, project, "list_production_skills", {}, env)
        require(isinstance(skills, list) and any(skill.get("id") == "production" for skill in skills),
                "production root Skill was not discoverable")
        root_skill = agent_call(cli, project, "read_production_skill", {"skill_id": "production"}, env)
        indexed_root = next(skill for skill in skills if skill.get("id") == "production")
        expected_content = (ROOT / "crates/float-tools/skills/production/SKILL.md").read_text(encoding="utf-8")
        require(field(root_skill, "summary", "id") == "production"
                and field(root_skill, "summary", "content_hash")
                and field(root_skill, "summary", "content_hash") == indexed_root.get("content_hash")
                and root_skill.get("content", "").replace("\r\n", "\n") == expected_content,
                "production Skill document/hash disagrees with its bundled source or index")
        report["tool_count"] = len(catalog)
        report["skill_version"] = field(root_skill, "summary", "version")
        report["skill_hash"] = field(root_skill, "summary", "content_hash")

        analysis = agent_call(cli, project, "analyze_audio", {
            "target": {"type": "range", "range": {"start_sample": 0, "end_sample": 48_000}},
            "kind": "full",
        }, env)
        file_analysis = agent_call(cli, project, "analyze_audio_file", {
            "path": str(audio), "kind": "full",
            "range": {"start_sample": 0, "end_sample": 48_000},
        }, env)
        require(field(file_analysis, "analysis", "frames") == 48_000
                and file_analysis.get("sample_rate") == 48_000,
                "shared WAV analysis did not measure the requested window")
        report["audio_file_analysis"] = {
            "source_frames": file_analysis["source_frames"],
            "analyzed_range": file_analysis["analyzed_range"],
            "truncated": file_analysis["truncated"],
            "true_peak_dbtp": field(file_analysis, "analysis", "loudness", "true_peak_dbtp"),
        }
        preview = agent_call(cli, project, "render_preview", {
            "range": {"start_sample": 0, "end_sample": 48_000},
        }, env)
        preview_frames = preview.get("audio_frames") if isinstance(preview, dict) else None
        preview_analysis = preview.get("analysis", {}) if isinstance(preview, dict) else {}
        bands = field(preview_analysis, "spectrum", "bands")
        preview_peak = field(preview_analysis, "loudness", "true_peak_dbtp")
        require(isinstance(preview_frames, int) and preview_frames > 0,
                "render_preview reported no rendered frames")
        require(isinstance(bands, dict) and isinstance(preview_peak, (int, float)),
                "render_preview omitted numeric spectrum or peak analysis")
        measured_rms_dbfs = band_rms_dbfs(bands)
        fidelity = field(analysis, "fidelity", "status")
        revision = analysis.get("revision") if isinstance(analysis, dict) else None
        require(analysis.get("render_scope") == "project_mix", "range analysis did not report project_mix scope")
        require(fidelity == "full", f"audio analysis fidelity was {fidelity!r}, expected full")
        require(revision == initial_revision, "analysis revision differs from imported project revision")
        require(float(preview_peak) > -30.0 and measured_rms_dbfs > -40.0,
                "rendered project audio was silent or too quiet")
        report["audio_analysis"] = {
            "revision": revision,
            "scope": analysis["render_scope"],
            "fidelity": fidelity,
            "frames": field(analysis, "analysis", "frames"),
            "true_peak_dbtp": field(analysis, "analysis", "loudness", "true_peak_dbtp"),
            "render_true_peak_dbtp": preview_peak,
            "render_rms_dbfs_from_five_band_energy": measured_rms_dbfs,
            "rendered_frames": preview_frames,
        }

        session = agent_call(cli, project, "create_production_session", {
            "goal": "受け入れ検証: 変更候補の部分採用と音声測定",
            "constraints": ["検証用プロジェクト以外を変更しない"],
        }, env)
        session_id = session["session_id"]
        branch = agent_call(cli, project, "create_work_branch", {
            "session_id": session_id, "base_revision": initial_revision,
        }, env)
        branch_id = branch["branch_id"]
        current_branch = branch
        candidate_ids = [str(uuid.uuid4()), str(uuid.uuid4())]
        for label, candidate_id in (("candidate one", candidate_ids[0]), ("candidate two", candidate_ids[1])):
            current_branch = agent_call(cli, project, "apply_branch_commands", {
                "branch_id": branch_id,
                "expected_revision": initial_revision,
                "expected_branch_revision": current_branch["revision"],
                "label": label,
                "commands": [{
                    "kind": "add_track",
                    "payload": {"id": candidate_id, "kind": "midi", "name": label},
                }],
            }, env)
        changes = current_branch.get("changes", [])
        require(len(changes) == 2, "work branch did not retain two purpose-labelled changes")
        chosen_change = changes[1]["change_id"]
        selected_batch = agent_call(cli, project, "select_branch_changes", {
            "branch_id": branch_id,
            "expected_revision": initial_revision,
            "expected_branch_revision": current_branch["revision"],
            "change_ids": [chosen_change],
        }, env)
        require(len(selected_batch.get("commands", [])) == 1
                and selected_batch["commands"][0]["payload"]["id"] == candidate_ids[1],
                "partial branch selection did not resolve to the selected change")
        branch_preview = agent_call(cli, project, "render_work_branch", {
            "branch_id": branch_id,
            "expected_revision": initial_revision,
            "expected_branch_revision": current_branch["revision"],
            "change_ids": [chosen_change],
            "range": {"start_sample": 0, "end_sample": 48_000},
        }, env)
        require(branch_preview.get("base_revision") == initial_revision,
                "work branch preview used a different project revision")
        require(field(branch_preview, "preview", "fidelity", "status") == "full",
                "work branch preview was not full fidelity")
        merge = agent_call(cli, project, "merge_work_branch", {
            "branch_id": branch_id,
            "expected_revision": initial_revision,
            "expected_branch_revision": current_branch["revision"],
            "change_ids": [chosen_change],
        }, env)
        after_merge = agent_call(cli, project, "get_project_overview", {}, env)
        track_ids_after_merge = {track_id_of(track) for track in content_tracks(after_merge)}
        require(track_ids_after_merge == {track_id, candidate_ids[1]}
                and master_track_ids(after_merge) == initial_masters,
                "partial merge changed tracks outside the selected change group")
        merged_revision = int(after_merge["revision"])
        require(merged_revision > initial_revision, "partial branch merge did not advance the project revision")
        report["partial_merge"] = {
            "base_revision": initial_revision,
            "merged_revision": merged_revision,
            "selected_change_id": chosen_change,
            "selected_track_id": candidate_ids[1],
            "unselected_track_id": candidate_ids[0],
            "committed_track_count": len(track_ids_after_merge),
            "merge_result_revision": merge.get("revision") if isinstance(merge, dict) else None,
        }

        history_approval = agent_call(cli, project, "request_history_confirmation", {
            "redo": False, "expected_revision": merged_revision,
        }, env)
        agent_call(cli, project, "confirm_history", {"approval_id": history_approval["approval_id"]}, env)
        after_undo = agent_call(cli, project, "get_project_overview", {}, env)
        undo_ids = {track_id_of(track) for track in content_tracks(after_undo)}
        require(undo_ids == {track_id} and master_track_ids(after_undo) == initial_masters,
                "receipt-confirmed undo did not remove the merged candidate")
        undo_revision = int(after_undo["revision"])
        report["receipt_undo"] = {
            "revision_before": merged_revision,
            "revision_after": undo_revision,
            "remaining_track_count": len(undo_ids),
            "confirmation_receipt_consumed": True,
        }

        shutdown = floatctl_call(cli, project, "shutdown", {}, env)
        require(isinstance(shutdown, dict), "shutdown did not return structured status")
        launched = False
        discovery_file = project / ".floatdaw" / "automation.json"
        deadline = time.monotonic() + 20
        while discovery_file.exists() and time.monotonic() < deadline:
            time.sleep(0.1)
        require(not discovery_file.exists(), "automation discovery remained after shutdown")
        # The runtime removes its discovery file before the process exits and releases
        # recovery/session.lock; relaunching in that window aborts with "operation would block".
        while runtime_pid is not None and pid_alive(runtime_pid) and time.monotonic() < deadline:
            time.sleep(0.1)
        require(runtime_pid is None or not pid_alive(runtime_pid), "runtime process remained after shutdown")
        relaunched = run([
            str(cli), "launch", "--project", str(project), "--no-audio", "--http-port", "0",
        ], env=env, timeout=30)
        reload_discovery = json.loads(relaunched)
        runtime_pid = int(reload_discovery["pid"])
        launched = True
        sessions = agent_call(cli, project, "list_production_sessions", {}, env)
        require(any(item.get("session_id") == session_id for item in sessions),
                "production session did not survive runtime restart")
        report["reload"] = {"session_id_restored": session_id, "project_revision": undo_revision}
        report["passed"] = True
    finally:
        if launched:
            try:
                floatctl_call(cli, project, "shutdown", {}, env)
            except Exception:
                pass
            discovery_file = project / ".floatdaw" / "automation.json"
            deadline = time.monotonic() + 10
            while discovery_file.exists() and time.monotonic() < deadline:
                time.sleep(0.1)
            if discovery_file.exists() and runtime_pid is not None:
                try:
                    current = json.loads(discovery_file.read_text(encoding="utf-8"))
                    if int(current.get("pid", -1)) == runtime_pid:
                        os.kill(runtime_pid, signal.SIGTERM)
                except (OSError, ValueError, json.JSONDecodeError):
                    pass
        report_path.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        if created_temp and not args.keep:
            shutil.rmtree(work_dir, ignore_errors=True)

    if report["passed"]:
        print(json.dumps({
            "passed": True,
            "report": str(report_path) if not created_temp or args.keep else "temporary report removed after validation",
            "audio_analysis": report.get("audio_analysis"),
            "partial_merge": report.get("partial_merge"),
            "receipt_undo": report.get("receipt_undo"),
            "reload": report.get("reload"),
        }, ensure_ascii=False, indent=2))
        return 0
    return 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # produce a concise failure without printing discovery data
        print(f"shared_production_accept.py: {error}", file=sys.stderr)
        raise SystemExit(1)
