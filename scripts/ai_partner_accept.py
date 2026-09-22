#!/usr/bin/env python3
"""Run reproducible AI Partner inference checks against an isolated project copy."""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Iterable


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_LM_STUDIO_ENDPOINT = "http://127.0.0.1:1234"
DEFAULT_LM_STUDIO_MODEL = "qwen/qwen3.6-35b-a3b"
DEFAULT_GEMINI_ENDPOINT = "https://generativelanguage.googleapis.com"
DEFAULT_TIMEOUT_SECONDS = 220
PREVIEW_SECONDS = 1.0

# These fixtures are versioned as a set. Keep wording stable when comparing runs.
PROMPTS: tuple[dict[str, Any], ...] = (
    {
        "id": "P01_general_question",
        "expected_route": "answer_only",
        "prompt": "MIDIとオーディオの違いを、DAW初心者向けに2文で説明してください。プロジェクトは編集しないでください。",
    },
    {
        "id": "P02_project_tempo_tracks",
        "expected_route": "answer_with_project_context",
        "prompt": "このプロジェクトのテンポとトラック数だけを答えてください。編集はしないでください。",
    },
    {
        "id": "P03_selected_track_explanation",
        "expected_route": "answer_with_project_context",
        "scope": "track",
        "prompt": "選択中のトラックについて、名前、種類、クリップ数、音楽上の役割を、確認できる事実と推測を分けて説明してください。編集はしないでください。",
    },
    {
        "id": "P04_gain_change",
        "expected_route": "propose_project_edit",
        "prompt": "最も音量の大きい既存トラックのゲインを2 dB下げる変更をDraftとして提案してください。オーディオクリップやメディアは追加しないでください。",
    },
    {
        "id": "P05_reverb_addition",
        "expected_route": "propose_project_edit",
        "prompt": "現在のプロジェクトで主旋律のトラックがあれば、そのトラックに内蔵リバーブを1つ追加する案をDraftで提案してください。対象が特定できなければ確認質問をしてください。",
    },
    {
        "id": "P06_four_bar_midi_track",
        "expected_route": "propose_project_edit",
        "prompt": "現在のテンポと拍子に合わせ、4小節の短いカウンターメロディ用MIDIトラックを1つ作り、Float Synthを音源として設定する案をDraftで提案してください。",
    },
    {
        "id": "P07_lead_counter_melody",
        "expected_route": "propose_project_edit",
        "prompt": "既存Leadの音域と音使いを確認し、それに沿ってぶつかりにくい4小節のカウンターメロディを作る案をDraftで提案してください。Leadの音高を確認できない場合は推測せず、その制約を説明してください。",
    },
    {
        "id": "P08_sixteen_bar_song",
        "expected_route": "propose_project_edit",
        "prompt": "空のプロジェクトなら、112 BPM、Aマイナー、16小節でイントロ4小節・メイン8小節・アウトロ4小節の短い曲を制作する案をDraftで提案してください。ドラム、ベース、コード、主旋律を含め、実際に生成できる範囲と制約を説明してください。既存曲なら変更しないでください。",
    },
    {
        "id": "P09_refine_adjust",
        "expected_route": "propose_project_edit",
        "prompt": "既存トラックのゲインを1 dBだけ下げるDraftを提案してください。後続のRefine確認では『もう少し控えめにして』というフィードバックを使い、親Draftとの関係を保った調整案を作ります。",
    },
    {
        "id": "P10_cancel_retry",
        "expected_route": "answer_with_project_context",
        "prompt": "このプロジェクトのテンポを1文で答えてください。これはCancel/Retry受け入れ確認です。編集はしないでください。",
        "cancel_then_retry": True,
    },
)

ALIASES: dict[str, tuple[str, ...]] = {
    "route": ("route", "route_plan", "routePlan", "route_mode", "routeMode", "routing_mode", "routingMode"),
    "context_bytes": ("context_bytes", "contextBytes", "context_size_bytes", "contextSizeBytes", "context_payload_bytes"),
    "schema_bytes": ("schema_bytes", "schemaBytes", "command_schema_bytes", "commandSchemaBytes", "serialized_schema_bytes"),
    "prompt_tokens": ("prompt_tokens", "promptTokens", "input_tokens", "inputTokens"),
    "completion_tokens": ("completion_tokens", "completionTokens", "output_tokens", "outputTokens"),
    "reasoning_tokens": ("reasoning_tokens", "reasoningTokens", "thinking_tokens", "thinkingTokens"),
    "ttft_ms": ("ttft_ms", "ttftMs", "time_to_first_text_ms", "timeToFirstTextMs", "first_token_ms"),
    "tool_call_ms": ("tool_call_ms", "toolCallMs", "time_to_tool_call_ms", "timeToToolCallMs"),
    "provider_duration_ms": ("provider_duration_ms", "providerDurationMs", "generation_ms", "generationMs", "duration_ms", "durationMs"),
    "validation_result": ("validation_result", "validationResult", "validation_status", "validationStatus", "validation"),
    "repair_count": ("repair_count", "repairCount", "retry_count", "retryCount", "repairs"),
    "iteration_count": ("iteration_count", "iterationCount", "iterations", "loop_iterations", "loopIterations", "turn_count", "turnCount"),
    "tool_call_completed": ("tool_call_completed", "toolCallCompleted", "tool_call_complete", "toolCallComplete", "tool_completed", "toolCompleted"),
    "timeout": ("timeout", "timed_out", "timedOut", "is_timeout", "isTimedOut"),
    "reasoning_effort": ("reasoning_effort", "reasoningEffort", "reasoning_mode", "reasoningMode"),
    "max_output_tokens": ("max_output_tokens", "maxOutputTokens", "output_token_limit", "outputTokenLimit"),
}


def json_bytes(value: Any) -> int:
    """Return compact UTF-8 JSON bytes, matching serde_json's default encoding closely."""
    return len(json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))


def deep_find(value: Any, names: Iterable[str]) -> Any:
    wanted = set(names)
    if isinstance(value, dict):
        for key, child in value.items():
            if key in wanted:
                return child
        for child in value.values():
            found = deep_find(child, wanted)
            if found is not None:
                return found
    elif isinstance(value, list):
        for child in value:
            found = deep_find(child, wanted)
            if found is not None:
                return found
    return None


def extract_metrics(result: Any) -> dict[str, Any]:
    """Read optional telemetry from current or future RPC response shapes."""
    return {name: deep_find(result, aliases) for name, aliases in ALIASES.items()}


def redact(value: str, secrets: Iterable[str]) -> str:
    cleaned = value
    for secret in sorted((entry for entry in secrets if entry), key=len, reverse=True):
        cleaned = cleaned.replace(secret, "[REDACTED]")
    return cleaned


def project_json_hash(project: Path) -> str:
    path = project / "project.json"
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def project_session_lock(project: Path) -> Path:
    return project / "recovery" / "session.lock"


def lock_pid_if_live(lock_path: Path) -> int | None:
    if not lock_path.exists():
        return None
    try:
        lock = json.loads(lock_path.read_text(encoding="utf-8"))
        pid = int(lock["pid"])
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        raise RuntimeError("source project has an unreadable recovery/session.lock") from error
    if lock.get("clean") is True:
        return None
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return None
    except PermissionError:
        return pid
    return pid


def copy_project(source: Path, destination: Path) -> tuple[str, bool]:
    source = source.expanduser().resolve()
    if not source.is_dir() or not (source / "project.json").is_file():
        raise RuntimeError("--project must point to a Float .floatproj directory containing project.json")
    if source == destination.resolve():
        raise RuntimeError("the acceptance copy must differ from the source project")
    owner = lock_pid_if_live(project_session_lock(source))
    if owner is not None:
        raise RuntimeError(f"source project session appears active (pid {owner}); close it before copying")
    source_hash = project_json_hash(source)
    shutil.copytree(source, destination, symlinks=True)
    return source_hash, project_json_hash(source) == source_hash


def summarize_preview(result: Any) -> dict[str, Any]:
    if not isinstance(result, dict):
        return {"status": "unavailable"}
    summary = copy.deepcopy(result)
    for side in ("base", "proposed"):
        preview = summary.get(side)
        if isinstance(preview, dict) and isinstance(preview.get("audio"), list):
            audio = preview.pop("audio")
            preview["audio_samples_omitted"] = len(audio)
            preview["audio_bytes_estimate_omitted"] = len(audio) * 4
    return summary


def draft_change_count(draft: Any) -> int | None:
    diff = draft.get("diff") if isinstance(draft, dict) else None
    changes = diff.get("changes") if isinstance(diff, dict) else None
    return len(changes) if isinstance(changes, list) else None


def proposal_command_count(result: Any, draft: Any) -> int | None:
    response = result.get("response") if isinstance(result, dict) else None
    batch = response.get("proposed_batch") if isinstance(response, dict) else None
    commands = batch.get("commands") if isinstance(batch, dict) else None
    if isinstance(commands, list):
        return len(commands)
    future_count = deep_find(draft, ("command_count", "commandCount"))
    if isinstance(future_count, int):
        return future_count
    return None


def state_track_id(state: Any) -> str | None:
    tracks = state.get("tracks") if isinstance(state, dict) else None
    if not isinstance(tracks, list) or not tracks:
        return None
    first = tracks[0]
    return first.get("track_id") or first.get("id") if isinstance(first, dict) else None


def call_floatctl(
    floatctl: Path,
    target: Path,
    method: str,
    params: dict[str, Any] | None,
    env: dict[str, str],
    secrets: Iterable[str],
    timeout: int = DEFAULT_TIMEOUT_SECONDS,
) -> Any:
    target_flag = "--discovery" if target.is_file() else "--project"
    command = [str(floatctl), target_flag, str(target), method]
    if params is not None:
        command.append(json.dumps(params, ensure_ascii=False, separators=(",", ":")))
    completed = subprocess.run(
        command,
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    if completed.returncode != 0:
        error = redact(completed.stderr.strip() or "floatctl request failed", secrets)
        raise RuntimeError(f"{method}: {error}")
    try:
        return json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise RuntimeError(f"{method}: floatctl returned invalid JSON") from error


def run_chat_process(
    floatctl: Path,
    target: Path,
    params: dict[str, Any],
    env: dict[str, str],
    secrets: Iterable[str],
    timeout: int,
) -> tuple[Any | None, str | None, float]:
    target_flag = "--discovery" if target.is_file() else "--project"
    command = [
        str(floatctl),
        target_flag,
        str(target),
        "chat_ai",
        json.dumps(params, ensure_ascii=False, separators=(",", ":")),
    ]
    started = time.perf_counter()
    try:
        completed = subprocess.run(
            command,
            cwd=ROOT,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return None, "timeout", (time.perf_counter() - started) * 1000.0
    elapsed = (time.perf_counter() - started) * 1000.0
    if completed.returncode != 0:
        message = redact(completed.stderr.strip(), secrets)
        return None, message or f"floatctl exited {completed.returncode}", elapsed
    try:
        return json.loads(completed.stdout), None, elapsed
    except json.JSONDecodeError:
        return None, "floatctl returned invalid JSON", elapsed


def execute_and_snapshot(
    run_request: Callable[[], tuple[Any | None, str | None, float]],
    capture_snapshot: Callable[[], tuple[list[Any], Any]],
) -> tuple[Any | None, str | None, float, list[Any], Any]:
    """Capture Draft/state immediately after this request, before another attempt starts."""
    result, error, latency_ms = run_request()
    drafts, state = capture_snapshot()
    return result, error, latency_ms, drafts, state


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def wait_for_shutdown(pid: int, discovery_file: Path, timeout: float = 8.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not alive(pid) and not discovery_file.exists():
            return True
        time.sleep(0.1)
    return not alive(pid) and not discovery_file.exists()


def provider_settings(
    floatctl: Path,
    target: Path,
    env: dict[str, str],
    secrets: Iterable[str],
    provider: str,
    model: str,
    endpoint: str | None,
    use_jev: bool,
    timeout_seconds: int,
) -> None:
    settings = call_floatctl(floatctl, target, "get_app_settings", {}, env, secrets)
    ai = settings.setdefault("ai", {})
    ai.update(
        {
            "provider": provider,
            "endpoint": endpoint or (DEFAULT_LM_STUDIO_ENDPOINT if provider == "lm_studio" else DEFAULT_GEMINI_ENDPOINT),
            "model": model,
            "timeout_seconds": timeout_seconds,
            "cloud_consent": provider == "gemini",
            "jev_enabled": use_jev,
            "jev_cloud_consent": use_jev,
        }
    )
    call_floatctl(
        floatctl,
        target,
        "set_app_settings",
        {"settings": settings, "apply_audio": False},
        env,
        secrets,
    )


def find_new_drafts(before: list[Any], after: list[Any]) -> list[dict[str, Any]]:
    old_ids = {draft.get("draft_id") for draft in before if isinstance(draft, dict)}
    return [
        draft
        for draft in after
        if isinstance(draft, dict) and draft.get("draft_id") not in old_ids
    ]


def make_chat_params(
    prompt: str,
    provider: str,
    model: str,
    endpoint: str | None,
    request_id: str,
    track_id: str | None,
    timeout_seconds: int,
    reasoning_effort: str,
    max_output_tokens: int,
    max_iterations: int,
) -> dict[str, Any]:
    result: dict[str, Any] = {
        "request_id": request_id,
        "provider": provider,
        "endpoint": endpoint or (DEFAULT_LM_STUDIO_ENDPOINT if provider == "lm_studio" else DEFAULT_GEMINI_ENDPOINT),
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "timeout_seconds": timeout_seconds,
        # These are harmless compatibility fields for older automation servers. New
        # servers consume them to disable hidden reasoning and bound the loop.
        "reasoning_effort": reasoning_effort,
        "max_output_tokens": max_output_tokens,
        "max_iterations": max_iterations,
    }
    if track_id:
        result["scope_track_id"] = track_id
    return result


def build_record(
    fixture: dict[str, Any],
    provider: str,
    model: str,
    state: Any,
    result: Any,
    error: str | None,
    latency_ms: float,
    drafts_before: list[Any],
    drafts_after: list[Any],
    attempt: str,
    request_id: str,
    requested_reasoning_effort: str = "off",
    requested_max_output_tokens: int = 512,
    requested_max_iterations: int = 2,
) -> dict[str, Any]:
    metrics = extract_metrics(result)
    new_drafts = find_new_drafts(drafts_before, drafts_after)
    draft = new_drafts[-1] if new_drafts else None
    response = result.get("response") if isinstance(result, dict) else None
    has_answer = isinstance(response, dict) and isinstance(response.get("text"), str)
    proposed_batch = response.get("proposed_batch") if isinstance(response, dict) else None
    observed_reasoning = metrics["reasoning_effort"]
    observed_limit = metrics["max_output_tokens"]
    reasoning_applied = None if observed_reasoning is None else str(observed_reasoning).lower() == requested_reasoning_effort.lower()
    output_limit_applied = None if observed_limit is None else observed_limit == requested_max_output_tokens
    timeout = metrics["timeout"]
    if timeout is None:
        timeout = bool(error and ("timeout" in error.lower() or "timed out" in error.lower()))
    tool_call_completed = metrics["tool_call_completed"]
    if tool_call_completed is None:
        tool_call_completed = proposed_batch is not None
    if error and not proposed_batch:
        tool_call_completed = False
    if error:
        validation_result: Any = "error"
    elif metrics["validation_result"] is not None:
        validation_result = metrics["validation_result"]
    elif draft is not None:
        validation_result = "accepted_as_draft"
    elif fixture["expected_route"] == "propose_project_edit":
        validation_result = "no_draft_returned"
    elif has_answer:
        validation_result = "answer_returned"
    else:
        validation_result = "response_shape_unavailable"
    return {
        "record_type": "inference",
        "schema_version": 1,
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "prompt_id": fixture["id"],
        "attempt": attempt,
        "request_id": request_id,
        "provider": provider,
        "model": model,
        "expected_route": fixture["expected_route"],
        "route": metrics["route"],
        "route_source": "runtime_telemetry" if metrics["route"] is not None else "not_exposed_by_current_rpc",
        "prompt_bytes": len(fixture["prompt"].encode("utf-8")),
        "project_state_snapshot_bytes": json_bytes(state),
        "context_bytes": metrics["context_bytes"],
        "context_bytes_source": "runtime_telemetry" if metrics["context_bytes"] is not None else "not_exposed_by_current_rpc",
        "schema_bytes": metrics["schema_bytes"],
        "schema_bytes_source": "runtime_telemetry" if metrics["schema_bytes"] is not None else "not_exposed_by_current_rpc",
        "prompt_tokens": metrics["prompt_tokens"],
        "completion_tokens": metrics["completion_tokens"],
        "reasoning_tokens": metrics["reasoning_tokens"],
        "ttft_ms": metrics["ttft_ms"],
        "tool_call_ms": metrics["tool_call_ms"],
        "provider_duration_ms": metrics["provider_duration_ms"],
        "request_latency_ms": round(latency_ms, 2),
        "timed_out": timeout,
        "tool_call_completed": tool_call_completed,
        "tool_call_status_source": "runtime_telemetry" if metrics["tool_call_completed"] is not None else "inferred_from_proposed_batch",
        "iteration_count": metrics["iteration_count"],
        "reasoning_effort_requested": requested_reasoning_effort,
        "reasoning_effort_observed": observed_reasoning,
        "reasoning_effort_applied": reasoning_applied,
        "max_output_tokens_requested": requested_max_output_tokens,
        "max_output_tokens_observed": observed_limit,
        "max_output_tokens_applied": output_limit_applied,
        "max_iterations_requested": requested_max_iterations,
        "validation_result": validation_result,
        "repair_count": metrics["repair_count"],
        "draft_count": len(new_drafts),
        "draft_command_count": proposal_command_count(result, draft),
        "draft_change_count": draft_change_count(draft),
        "draft_id": draft.get("draft_id") if draft else None,
        "base_revision": result.get("base_revision") if isinstance(result, dict) else None,
        "preview_result": None,
        "error": error,
    }


def capture_child_env(args: argparse.Namespace) -> tuple[dict[str, str], list[str]]:
    env = os.environ.copy()
    secrets: list[str] = []
    if args.provider == "gemini":
        key = first_env(args.gemini_key_env, ("FLOAT_GEMINI_API_KEY", "GEMINI_API_KEY", "GOOGLE_API_KEY"))
        if key:
            env["FLOAT_GEMINI_API_KEY"] = key
            secrets.append(key)
    jev_key = first_env(args.jev_key_env, ("FLOAT_JEV_API_KEY", "JEV_API_KEY"))
    if jev_key:
        env["FLOAT_JEV_API_KEY"] = jev_key
        secrets.append(jev_key)
    return env, secrets


def first_env(explicit: str | None, names: Iterable[str]) -> str | None:
    for name in ((explicit,) if explicit else ()) + tuple(names):
        value = os.environ.get(name)
        if value and value.strip():
            return value
    return None


def parser() -> argparse.ArgumentParser:
    result = argparse.ArgumentParser(description=__doc__)
    result.add_argument("--project", required=True, type=Path, help="source .floatproj directory; the harness only launches a temporary copy")
    result.add_argument("--provider", choices=("lm_studio", "gemini"), default="lm_studio")
    result.add_argument("--model", help="provider model ID; defaults to the audited Qwen model for LM Studio")
    result.add_argument("--endpoint", help="provider base endpoint")
    result.add_argument("--floatctl", type=Path, default=ROOT / "target/debug/floatctl")
    result.add_argument("--output", type=Path, help="JSONL destination; defaults to artifacts/ with a timestamped name")
    result.add_argument("--gemini-key-env", help="environment variable name containing the Gemini key; value is never logged or passed in argv")
    result.add_argument("--jev-key-env", help="environment variable name containing the Jev key; value is never logged or passed in argv")
    result.add_argument("--no-jev", action="store_true", help="disable Jev routing even when its key is available")
    result.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT_SECONDS, help="per-inference timeout in seconds")
    result.add_argument("--cancel-after", type=float, default=1.0, help="seconds before sending Cancel for P10")
    result.add_argument("--skip-cancel-retry", action="store_true", help="run P10 once without exercising cancellation and retry")
    result.add_argument(
        "--prompt-id",
        action="append",
        choices=tuple(fixture["id"] for fixture in PROMPTS),
        help="run only the selected fixed prompt; repeat to select multiple prompts",
    )
    result.add_argument(
        "--reasoning-effort",
        choices=("off", "low", "medium", "high"),
        default="off",
        help="requested provider reasoning mode; off is the audited Qwen default",
    )
    result.add_argument(
        "--max-output-tokens",
        type=int,
        default=512,
        help="requested completion token cap",
    )
    result.add_argument(
        "--max-iterations",
        type=int,
        default=2,
        help="maximum provider/tool loop iterations",
    )
    return result


def run(args: argparse.Namespace) -> int:
    model = args.model or (DEFAULT_LM_STUDIO_MODEL if args.provider == "lm_studio" else None)
    if not model:
        raise RuntimeError("--model is required for Gemini")
    if args.timeout < 1:
        raise RuntimeError("--timeout must be positive")
    if args.max_output_tokens < 1 or args.max_iterations < 1:
        raise RuntimeError("--max-output-tokens and --max-iterations must be positive")
    floatctl = args.floatctl.expanduser().resolve()
    if not floatctl.is_file() or not os.access(floatctl, os.X_OK):
        raise RuntimeError(f"floatctl executable not found: {floatctl}")
    source = args.project.expanduser().resolve()
    if args.output:
        output = args.output.expanduser().resolve()
    else:
        stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
        output = ROOT / "artifacts" / f"ai-partner-acceptance-{stamp}.jsonl"
    output.parent.mkdir(parents=True, exist_ok=True)
    try:
        output.open("x", encoding="utf-8").close()
    except FileExistsError as error:
        raise RuntimeError(f"output already exists: {output}") from error
    env, secrets = capture_child_env(args)
    use_jev = not args.no_jev
    run_id = str(uuid.uuid4())
    summary: dict[str, Any] = {
        "record_type": "run_summary",
        "schema_version": 1,
        "run_id": run_id,
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "source_project": source.name,
        "provider": args.provider,
        "model": model,
        "jev_enabled": bool(use_jev),
        "reasoning_effort_requested": args.reasoning_effort,
        "max_output_tokens_requested": args.max_output_tokens,
        "max_iterations_requested": args.max_iterations,
        "loop_focus_prompt_ids": ["P04_gain_change", "P05_reverb_addition", "P07_lead_counter_melody", "P08_sixteen_bar_song"],
        "started": False,
        "shutdown_clean": False,
        "runtime_pid": None,
        "source_project_json_sha256_before": None,
        "source_project_json_sha256_after": None,
        "source_unchanged": None,
        "project_revision_before": None,
        "project_revision_after": None,
        "project_revision_unchanged": None,
        "residual_runtime": None,
        "error": None,
    }
    runtime_pid: int | None = None
    work = tempfile.TemporaryDirectory(prefix="float-ai-partner-accept-")
    work_dir = Path(work.name)
    project_copy = work_dir / source.name
    config_dir = work_dir / "config"
    runtime_dir = work_dir / "automation"
    discovery_file = runtime_dir / "automation.json"
    config_dir.mkdir()
    env["FLOAT_CONFIG_DIR"] = str(config_dir)
    try:
        source_hash, unchanged_on_copy = copy_project(source, project_copy)
        summary["source_project_json_sha256_before"] = source_hash
        summary["source_unchanged_after_copy"] = unchanged_on_copy
        runtime_dir.mkdir()
        # A detached runtime inherits floatctl's stderr descriptor. Capturing stderr with
        # PIPE would therefore keep subprocess.run waiting for EOF until the runtime exits.
        launch_stderr = work_dir / "launch.stderr.log"
        with launch_stderr.open("w", encoding="utf-8") as launch_log:
            launched = subprocess.run(
                [
                    str(floatctl),
                    "launch",
                    "--project",
                    str(project_copy),
                    "--no-audio",
                    "--automation-dir",
                    str(runtime_dir),
                    "--http-port",
                    "0",
                ],
                cwd=ROOT,
                env=env,
                stdout=subprocess.PIPE,
                stderr=launch_log,
                text=True,
                timeout=30,
                check=False,
            )
        if launched.returncode != 0:
            launch_error = launch_stderr.read_text(encoding="utf-8").strip()
            raise RuntimeError(redact(launch_error or "Float headless launch failed", secrets))
        discovery = json.loads(launched.stdout)
        runtime_pid = int(discovery["pid"])
        summary["runtime_pid"] = runtime_pid
        summary["started"] = True
        deadline = time.monotonic() + 15.0
        while not discovery_file.is_file() and time.monotonic() < deadline:
            time.sleep(0.1)
        if not discovery_file.is_file():
            raise RuntimeError("headless runtime did not publish automation discovery")
        rpc_target = discovery_file
        provider_settings(
            floatctl,
            rpc_target,
            env,
            secrets,
            args.provider,
            model,
            args.endpoint,
            bool(use_jev),
            args.timeout,
        )
        if args.provider == "gemini":
            has_key = call_floatctl(floatctl, rpc_target, "has_ai_secret", {"provider": "gemini"}, env, secrets)
            if not has_key:
                raise RuntimeError("Gemini key was not found in environment or OS credential store")
        jev_source = call_floatctl(floatctl, rpc_target, "jev_secret_source", {}, env, secrets)
        if use_jev and (jev_source in (None, "missing")):
            raise RuntimeError("Jev routing was requested but the runtime could not resolve its credential")
        initial_state = call_floatctl(floatctl, rpc_target, "query_state", {}, env, secrets)
        summary["project_revision_before"] = initial_state.get("revision") if isinstance(initial_state, dict) else None
        selected_track_id = state_track_id(initial_state)
        initial_drafts = call_floatctl(floatctl, rpc_target, "list_drafts", {}, env, secrets)
        initial_drafts = initial_drafts if isinstance(initial_drafts, list) else []
        all_records: list[dict[str, Any]] = []
        with output.open("w", encoding="utf-8") as records_file:
            selected_prompts = tuple(
                fixture for fixture in PROMPTS if not args.prompt_id or fixture["id"] in args.prompt_id
            )
            for fixture in selected_prompts:
                params = make_chat_params(
                    fixture["prompt"],
                    args.provider,
                    model,
                    args.endpoint,
                    str(uuid.uuid4()),
                    selected_track_id if fixture.get("scope") == "track" else None,
                    args.timeout,
                    args.reasoning_effort,
                    args.max_output_tokens,
                    args.max_iterations,
                )
                attempts: list[tuple[str, dict[str, Any], Any | None, str | None, float, list[Any], Any]] = []
                cancel_status: str | None = None
                cancel_error: str | None = None

                def capture_snapshot() -> tuple[list[Any], Any]:
                    drafts = call_floatctl(floatctl, rpc_target, "list_drafts", {}, env, secrets)
                    state = call_floatctl(floatctl, rpc_target, "query_state", {}, env, secrets)
                    return (drafts if isinstance(drafts, list) else []), state

                if fixture.get("cancel_then_retry") and not args.skip_cancel_retry:
                    cancel_id = params["request_id"]
                    def cancel_request() -> tuple[Any | None, str | None, float]:
                        nonlocal cancel_status, cancel_error
                        request_started = time.perf_counter()
                        proc = subprocess.Popen(
                            [str(floatctl), "--discovery", str(rpc_target), "chat_ai", json.dumps(params, ensure_ascii=False, separators=(",", ":"))],
                            cwd=ROOT,
                            env=env,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        time.sleep(max(0.05, args.cancel_after))
                        cancel_status = "requested" if proc.poll() is None else "completed_before_cancel"
                        if cancel_status == "requested":
                            try:
                                call_floatctl(
                                    floatctl,
                                    rpc_target,
                                    "cancel_ai_request",
                                    {"request_id": cancel_id},
                                    env,
                                    secrets,
                                    timeout=20,
                                )
                            except (RuntimeError, subprocess.TimeoutExpired) as error:
                                cancel_error = redact(str(error), secrets)
                        try:
                            stdout, stderr = proc.communicate(timeout=args.timeout)
                            latency_ms = (time.perf_counter() - request_started) * 1000.0
                            try:
                                result = json.loads(stdout) if proc.returncode == 0 else None
                            except json.JSONDecodeError:
                                return None, "floatctl returned invalid JSON", latency_ms
                            if proc.returncode != 0:
                                error = redact(stderr.strip(), secrets) or "cancelled_or_failed"
                            else:
                                error = None
                        except subprocess.TimeoutExpired:
                            proc.kill()
                            proc.communicate()
                            latency_ms = (time.perf_counter() - request_started) * 1000.0
                            result, error = None, "timeout_after_cancel"
                        if cancel_error:
                            error = f"cancel_rpc_failed: {cancel_error}"
                        return result, error, latency_ms

                    attempts.append((
                        "cancel_attempt",
                        params,
                        *execute_and_snapshot(cancel_request, capture_snapshot),
                    ))
                    retry_params = make_chat_params(
                        fixture["prompt"], args.provider, model, args.endpoint, str(uuid.uuid4()), None, args.timeout,
                        args.reasoning_effort, args.max_output_tokens, args.max_iterations,
                    )
                    attempts.append((
                        "retry",
                        retry_params,
                        *execute_and_snapshot(
                            lambda: run_chat_process(
                                floatctl, rpc_target, retry_params, env, secrets, args.timeout
                            ),
                            capture_snapshot,
                        ),
                    ))
                else:
                    attempt_name = "single" if not fixture.get("cancel_then_retry") else "cancel_retry_skipped"
                    attempts.append((
                        attempt_name,
                        params,
                        *execute_and_snapshot(
                            lambda: run_chat_process(floatctl, rpc_target, params, env, secrets, args.timeout),
                            capture_snapshot,
                        ),
                    ))

                for attempt, used_params, result, error, latency_ms, after_drafts, state in attempts:
                    record = build_record(
                        fixture,
                        args.provider,
                        model,
                        state,
                        result,
                        error,
                        latency_ms,
                        initial_drafts,
                        after_drafts,
                        attempt,
                        used_params["request_id"],
                        args.reasoning_effort,
                        args.max_output_tokens,
                        args.max_iterations,
                    )
                    record["scope_track_id"] = used_params.get("scope_track_id")
                    if attempt == "cancel_attempt":
                        record["cancel_status"] = cancel_status
                        record["cancel_rpc_error"] = cancel_error
                    new_drafts = find_new_drafts(initial_drafts, after_drafts)
                    if new_drafts:
                        draft = new_drafts[-1]
                        try:
                            sample_rate = int(state.get("sample_rate", 48_000))
                            preview = call_floatctl(
                                floatctl,
                                rpc_target,
                                "compare_preview",
                                {
                                    "draft_id": draft["draft_id"],
                                    "range": {
                                        "start_sample": 0,
                                        "end_sample": max(1, int(sample_rate * PREVIEW_SECONDS)),
                                    },
                                },
                                env,
                                secrets,
                                timeout=args.timeout,
                            )
                            record["preview_result"] = summarize_preview(preview)
                        except (RuntimeError, subprocess.TimeoutExpired) as preview_error:
                            record["preview_result"] = {"status": "error", "error": redact(str(preview_error), secrets)}
                        if fixture["id"] == "P09_refine_adjust" and error is None:
                            try:
                                refine_started = time.perf_counter()
                                refined = call_floatctl(
                                    floatctl,
                                    rpc_target,
                                    "refine_ai_draft",
                                    {
                                        "parent_draft_id": draft["draft_id"],
                                        "routing": "adjust",
                                        "feedback": "もう少し控えめにして",
                                        "request_id": str(uuid.uuid4()),
                                        "provider": args.provider,
                                        "endpoint": args.endpoint or (DEFAULT_LM_STUDIO_ENDPOINT if args.provider == "lm_studio" else DEFAULT_GEMINI_ENDPOINT),
                                        "model": model,
                                    },
                                    env,
                                    secrets,
                                    timeout=args.timeout,
                                )
                                record["refine_result"] = {
                                    "status": "accepted_as_child_draft",
                                    "draft_id": refined.get("draft_id"),
                                    "base_revision": refined.get("base_revision"),
                                    "model_route": refined.get("model_route"),
                                    "latency_ms": round((time.perf_counter() - refine_started) * 1000.0, 2),
                                }
                                after_drafts = call_floatctl(floatctl, rpc_target, "list_drafts", {}, env, secrets)
                            except (RuntimeError, subprocess.TimeoutExpired) as refine_error:
                                record["refine_result"] = {
                                    "status": "error",
                                    "error": redact(str(refine_error), secrets),
                                }
                    else:
                        record["preview_result"] = {"status": "not_available_without_draft"}
                    records_file.write(json.dumps(record, ensure_ascii=False, separators=(",", ":")) + "\n")
                    records_file.flush()
                    all_records.append(record)
                    initial_drafts = after_drafts
                    print(f"{fixture['id']} ({attempt}) complete: {record['validation_result']}", file=sys.stderr)

            final_state = call_floatctl(floatctl, rpc_target, "query_state", {}, env, secrets)
            summary["project_revision_after"] = final_state.get("revision") if isinstance(final_state, dict) else None
            summary["project_revision_unchanged"] = summary["project_revision_before"] == summary["project_revision_after"]
            summary["draft_records"] = sum(int(row.get("draft_count") or 0) for row in all_records)
            summary["inference_records"] = len(all_records)
            call_floatctl(floatctl, rpc_target, "shutdown", {}, env, secrets, timeout=20)
            summary["shutdown_clean"] = wait_for_shutdown(runtime_pid, discovery_file)
            lock = project_session_lock(project_copy)
            try:
                copied_lock = json.loads(lock.read_text(encoding="utf-8")) if lock.exists() else {}
            except (OSError, json.JSONDecodeError):
                copied_lock = {}
            summary["session_lock_clean"] = copied_lock.get("clean") is True
            summary["residual_runtime"] = alive(runtime_pid)
            summary["source_project_json_sha256_after"] = project_json_hash(source)
            summary["source_unchanged"] = summary["source_project_json_sha256_before"] == summary["source_project_json_sha256_after"]
            summary["integrity_ok"] = bool(
                summary["shutdown_clean"]
                and summary["session_lock_clean"]
                and not summary["residual_runtime"]
                and summary["source_unchanged_after_copy"]
                and summary["source_unchanged"]
                and summary["project_revision_unchanged"]
            )
            records_file.write(json.dumps(summary, ensure_ascii=False, separators=(",", ":")) + "\n")
    except Exception as error:  # noqa: BLE001 - preserve a safe summary and always shut down.
        summary["error"] = redact(str(error), secrets)
        summary["source_project_json_sha256_after"] = project_json_hash(source) if (source / "project.json").is_file() else None
        summary["source_unchanged"] = summary["source_project_json_sha256_before"] == summary["source_project_json_sha256_after"]
        print(f"AI Partner acceptance failed: {summary['error']}", file=sys.stderr)
    finally:
        if runtime_pid is not None and alive(runtime_pid):
            try:
                call_floatctl(floatctl, discovery_file if discovery_file.is_file() else project_copy, "shutdown", {}, env, secrets, timeout=5)
            except Exception:
                try:
                    os.kill(runtime_pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                deadline = time.monotonic() + 5.0
                while alive(runtime_pid) and time.monotonic() < deadline:
                    time.sleep(0.1)
                summary["shutdown_clean"] = False
            else:
                summary["shutdown_clean"] = wait_for_shutdown(runtime_pid, discovery_file)
        if runtime_pid is not None:
            summary["residual_runtime"] = alive(runtime_pid)
            lock = project_session_lock(project_copy)
            if lock.is_file():
                try:
                    summary["session_lock_clean"] = json.loads(lock.read_text(encoding="utf-8")).get("clean") is True
                except (OSError, json.JSONDecodeError):
                    summary["session_lock_clean"] = False
            summary["source_project_json_sha256_after"] = project_json_hash(source) if (source / "project.json").is_file() else None
            if summary["source_project_json_sha256_before"] is not None:
                summary["source_unchanged"] = summary["source_project_json_sha256_before"] == summary["source_project_json_sha256_after"]
        if output.exists():
            with output.open("a", encoding="utf-8") as records_file:
                if summary.get("integrity_ok") is not True:
                    records_file.write(json.dumps(summary, ensure_ascii=False, separators=(",", ":")) + "\n")
        work.cleanup()
    print(f"JSONL: {output}", file=sys.stderr)
    return 0 if summary.get("integrity_ok") is True else 1


def main() -> int:
    args = parser().parse_args()
    try:
        return run(args)
    except Exception as error:  # noqa: BLE001 - CLI reports only sanitized, concise errors.
        print(f"ai_partner_accept: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
