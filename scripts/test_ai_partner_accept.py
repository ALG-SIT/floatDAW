"""Offline contract tests for the live AI Partner acceptance harness."""

from __future__ import annotations

import importlib.util
import json
import os
import tempfile
import unittest
from unittest.mock import patch
from types import SimpleNamespace
from pathlib import Path


SCRIPT = Path(__file__).with_name("ai_partner_accept.py")
SPEC = importlib.util.spec_from_file_location("ai_partner_accept", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
accept = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(accept)


class AcceptanceHarnessTests(unittest.TestCase):
    def test_grouped_cleanup_stops_before_undoing_fixture_history(self) -> None:
        baseline = {"history": [{"history_entry_id": 1}]}
        states = iter([([], {"history": [{"history_entry_id": 3}, {"history_entry_id": 2}, {"history_entry_id": 1}]}), ([], baseline), ([], baseline)])
        ctx = SimpleNamespace(floatctl="mock", target="mock", env={}, secrets=[], capture_snapshot=lambda: next(states))
        with patch.object(accept.checks, "history_entries_added", return_value=2), \
             patch.object(accept.checks, "normalize_state", side_effect=lambda x: x), \
             patch.object(accept.checks, "project_signature", side_effect=lambda x: x), \
             patch.object(accept, "call_floatctl") as call:
            result = accept.restore_baseline(ctx, baseline, [])
        self.assertEqual(call.call_count, 1)
        self.assertEqual(result["undone"], 1)
        self.assertTrue(result["baseline_restored"])

    def test_cleanup_does_not_undo_when_content_is_already_restored(self) -> None:
        baseline = {"history": [{"history_entry_id": 1}]}
        ctx = SimpleNamespace(floatctl="mock", target="mock", env={}, secrets=[], capture_snapshot=lambda: ([], baseline))
        with patch.object(accept.checks, "history_entries_added", return_value=2), \
             patch.object(accept.checks, "normalize_state", side_effect=lambda x: x), \
             patch.object(accept.checks, "project_signature", side_effect=lambda x: x), \
             patch.object(accept, "call_floatctl") as call:
            result = accept.restore_baseline(ctx, baseline, [])
        call.assert_not_called()
        self.assertTrue(result["baseline_restored"])

    def test_cleanup_undoes_edits_hidden_by_evaluator_signature(self) -> None:
        for field, value in [("markers", [{"name": "new"}]), ("sends", [{"gain": -6}]),
                             ("tracks", [{"chain": [{"params": {"gain": 2}}]}])]:
            baseline = {"history": [{"history_entry_id": 1}], field: []}
            changed = {"history": [{"history_entry_id": 2}, {"history_entry_id": 1}], field: value}
            states = iter([([], changed), ([], baseline), ([], baseline)])
            ctx = SimpleNamespace(floatctl="mock", target="mock", env={}, secrets=[], capture_snapshot=lambda: next(states))
            with patch.object(accept.checks, "project_signature", return_value={}), \
                 patch.object(accept, "call_floatctl") as call:
                result = accept.restore_baseline(ctx, baseline, [])
            self.assertEqual(call.call_count, 1)
            self.assertTrue(result["baseline_restored"])

    def test_fixed_prompt_set_has_ten_unique_scenarios(self) -> None:
        self.assertEqual(len(accept.PROMPTS), 10)
        self.assertEqual(len({prompt["id"] for prompt in accept.PROMPTS}), 10)
        self.assertEqual(accept.PROMPTS[-1]["id"], "P10_cancel_retry")

    def test_future_nested_metrics_are_collected(self) -> None:
        result = {
            "response": {"text": "ok"},
            "telemetry": {
                "route_plan": {"mode": "answer_with_project_context"},
                "context_bytes": 2314,
                "schemaBytes": 512,
                "usage": {"prompt_tokens": 709},
                "ttft_ms": 125.5,
                "repair_count": 1,
            },
        }
        metrics = accept.extract_metrics(result)
        self.assertEqual(metrics["route"], {"mode": "answer_with_project_context"})
        self.assertEqual(metrics["context_bytes"], 2314)
        self.assertEqual(metrics["schema_bytes"], 512)
        self.assertEqual(metrics["prompt_tokens"], 709)
        self.assertEqual(metrics["ttft_ms"], 125.5)
        self.assertEqual(metrics["repair_count"], 1)

    def test_qwen_controls_are_sent_and_applied_state_is_machine_checkable(self) -> None:
        params = accept.make_chat_params(
            "gain",
            "lm_studio",
            "qwen/test",
            None,
            "request-1",
            None,
            220,
            "off",
            384,
            2,
        )
        self.assertEqual(params["reasoning_effort"], "off")
        self.assertEqual(params["max_output_tokens"], 384)
        self.assertEqual(params["max_iterations"], 2)
        record = accept.build_record(
            accept.PROMPTS[3],
            "lm_studio",
            "qwen/test",
            {"revision": 1},
            {
                "telemetry": {
                    "reasoning_effort": "off",
                    "max_output_tokens": 384,
                    "prompt_tokens": 141,
                    "completion_tokens": 44,
                    "reasoning_tokens": 0,
                    "iteration_count": 2,
                    "tool_call_completed": True,
                },
                "response": {"text": "hidden reasoning and answer", "proposed_batch": {"commands": []}},
            },
            None,
            2100.0,
            [],
            [],
            "single",
            "request-1",
            "off",
            384,
            2,
        )
        self.assertTrue(record["reasoning_effort_applied"])
        self.assertTrue(record["max_output_tokens_applied"])
        self.assertEqual(record["prompt_tokens"], 141)
        self.assertEqual(record["iteration_count"], 2)
        self.assertTrue(record["tool_call_completed"])
        # The response text is recorded (truncated) so failures can be diagnosed afterwards.
        self.assertEqual(record["response_text"], "hidden reasoning and answer")
        self.assertFalse(record["response_text_truncated"])
        self.assertEqual(record["plan_artifacts"], [])

    def test_legacy_rpc_records_unavailable_fields_as_null(self) -> None:
        fixture = accept.PROMPTS[1]
        state = {"revision": 4, "tempo_bpm": 112.0, "tracks": []}
        record = accept.build_record(
            fixture,
            "lm_studio",
            "qwen/test",
            state,
            {"response": {"text": "112 BPM、6トラックです。"}, "draft_id": None},
            None,
            1200.0,
            [],
            [],
            "single",
            "request-1",
        )
        self.assertIsNone(record["route"])
        self.assertIsNone(record["context_bytes"])
        self.assertIsNone(record["schema_bytes"])
        self.assertEqual(record["route_source"], "not_exposed_by_current_rpc")
        self.assertEqual(record["project_state_snapshot_bytes"], accept.json_bytes(state))
        self.assertNotEqual(record["project_state_snapshot_bytes"], record["context_bytes"])

    def test_p08_fallback_cannot_pass_as_a_conditional_no_change(self) -> None:
        fixture = next(item for item in accept.PROMPTS if item["id"] == "P08_sixteen_bar_song")
        existing = {
            "tempo_bpm": 120.0,
            "sample_rate": 48_000,
            "meter_segments": [{"start_beat": 0, "time_signature": {"numerator": 4, "denominator": 4}}],
            "tracks": [{
                "track_id": "t-lead", "name": "Lead", "kind": "midi", "gain_db": 0.0,
                "effects": [], "clips": [{
                    "clip_id": "c-lead", "placement": {"type": "musical", "start": 0},
                    "extent": {"type": "musical", "len": 1920}, "gain_db": 0.0,
                    "content": {"type": "midi", "value": {"notes": [
                        {"channel": 0, "key": 60, "start": 0, "len": 120, "velocity": 100}
                    ]}},
                }],
            }],
        }
        evaluation = accept.checks.evaluate({
            "scenario": fixture["id"], "before": existing, "after": existing,
            "drafts_before": [], "drafts_after": [], "response_text": "I couldn't classify this request safely.",
        })
        self.assertEqual(evaluation["outcome"], "left_existing_song")
        fallback_record = {
            "route": {"source": "fallback", "mode": "ask_clarifying_question"},
            "partner_run_status": None,
            "completion_outcome": None,
        }
        rejected = accept.validate_conditional_no_change_evidence(fixture, fallback_record, evaluation)
        self.assertEqual(rejected["verdict"], "fail")
        self.assertEqual(rejected["outcome"], "unverified_no_change")

        guard = {"kind": "conditional", "condition": {"op": "compare", "fact": {"fact": "project_track_count"}, "operator": "gt", "value": {"type": "number", "value": 0}}}
        proof = {"guard": guard, "initial_evaluation": True, "current_evaluation": True, "evaluated_revision": 7, "current_revision": 7}
        result = {
            "response": {"text": "The project was not changed."},
            "telemetry": {"route_plan": {"mode": "propose_project_edit", "source": "llm", "no_change_guard": guard}},
            "plan_artifacts": [{
                "stage": "partner_run", "status": "completed",
                "content": {"completion_outcome": "no_change", "no_change_guard_proof": proof},
            }],
        }
        valid_record = accept.build_record(
            fixture, "lm_studio", "qwen/test", existing, result, None, 200.0, [], [],
            "single", "request-2",
        )
        self.assertEqual(valid_record["partner_run_status"], "completed")
        self.assertEqual(valid_record["completion_outcome"], "no_change")
        accepted = accept.validate_conditional_no_change_evidence(fixture, valid_record, evaluation)
        self.assertEqual(accepted["verdict"], "pass")

        for invalid_proof in (None, {**proof, "current_evaluation": False}, {**proof, "current_revision": 8}, {**proof, "guard": {"kind": "unconditional"}}):
            rejected = accept.validate_conditional_no_change_evidence(fixture, {**valid_record, "no_change_guard_proof": invalid_proof}, evaluation)
            self.assertEqual(rejected["verdict"], "fail")

        missing_artifact = {**valid_record, "completion_outcome": None}
        self.assertEqual(
            accept.validate_conditional_no_change_evidence(fixture, missing_artifact, evaluation)["verdict"],
            "fail",
        )

    def test_preview_audio_is_omitted_without_mutating_input(self) -> None:
        original = {
            "fidelity": "full",
            "base": {"audio": [0.0, 0.1, -0.2], "analysis": {"peak": 0.2}},
            "proposed": {"audio": [0.0, 0.3], "analysis": {"peak": 0.3}},
        }
        summary = accept.summarize_preview(original)
        self.assertEqual(summary["base"]["audio_samples_omitted"], 3)
        self.assertEqual(summary["proposed"]["audio_bytes_estimate_omitted"], 8)
        self.assertNotIn("audio", summary["base"])
        self.assertEqual(len(original["base"]["audio"]), 3)

    def test_draft_change_count_and_proposal_command_count_are_distinct(self) -> None:
        draft = {"diff": {"changes": [{"kind": "track"}, {"kind": "clip"}]}}
        result = {"response": {"proposed_batch": {"commands": [{"kind": "add_track"}]}}}
        self.assertEqual(accept.draft_change_count(draft), 2)
        self.assertEqual(accept.proposal_command_count(result, draft), 1)
        self.assertIsNone(accept.draft_change_count({"diff": {}}))
        self.assertIsNone(accept.proposal_command_count({}, draft))

    def test_cancel_and_retry_drafts_are_attributed_to_their_own_attempt(self) -> None:
        events: list[str] = []
        drafts: list[dict[str, object]] = []
        state = {"revision": 7, "sample_rate": 48_000}

        def cancel_request() -> tuple[None, str, float]:
            events.append("cancel")
            return None, "AI request was cancelled by user", 12.0

        def snapshot() -> tuple[list[dict[str, object]], dict[str, int]]:
            events.append("snapshot")
            return list(drafts), state

        cancel_attempt = accept.execute_and_snapshot(cancel_request, snapshot)
        draft = {
            "draft_id": "retry-draft",
            "diff": {"changes": [{"kind": "track"}]},
        }
        drafts.append(draft)

        def retry_request() -> tuple[dict[str, object], None, float]:
            events.append("retry")
            return {
                "response": {
                    "text": "retry completed",
                    "proposed_batch": {"commands": [{"kind": "add_track"}]},
                },
                "draft_id": "retry-draft",
            }, None, 80.0

        retry_attempt = accept.execute_and_snapshot(retry_request, snapshot)
        fixture = accept.PROMPTS[-1]
        cancel_record = accept.build_record(
            fixture, "lm_studio", "qwen/test", cancel_attempt[4], cancel_attempt[0], cancel_attempt[1],
            cancel_attempt[2], [], cancel_attempt[3], "cancel_attempt", "cancel-id",
        )
        retry_record = accept.build_record(
            fixture, "lm_studio", "qwen/test", retry_attempt[4], retry_attempt[0], retry_attempt[1],
            retry_attempt[2], cancel_attempt[3], retry_attempt[3], "retry", "retry-id",
        )

        self.assertEqual(events, ["cancel", "snapshot", "retry", "snapshot"])
        self.assertEqual(cancel_record["draft_count"], 0)
        self.assertIsNone(cancel_record["draft_id"])
        self.assertEqual(retry_record["draft_count"], 1)
        self.assertEqual(retry_record["draft_id"], "retry-draft")

    def test_response_text_is_truncated_redacted_and_artifacts_summarized(self) -> None:
        long_text = "secret-key " + "あ" * (accept.checks.RESPONSE_PREVIEW_CHARS + 50)
        result = {
            "response": {"text": long_text},
            "plan_artifacts": [{"stage": "song_structure", "status": "valid", "content": {"large": "payload"}}],
            "proposal_status": "ready",
            "validation_errors": [{"code": "note_out_of_range", "message": "x"}],
        }
        record = accept.build_record(
            accept.PROMPTS[0], "lm_studio", "qwen/test", {}, result, None, 1.0, [], [], "single", "r1",
            secrets=["secret-key"],
        )
        self.assertTrue(record["response_text_truncated"])
        self.assertEqual(len(record["response_text"]), accept.checks.RESPONSE_PREVIEW_CHARS)
        self.assertNotIn("secret-key", record["response_text"])
        self.assertEqual(record["plan_artifacts"], [{"stage": "song_structure", "status": "valid"}])
        self.assertEqual(record["validation_error_codes"], ["note_out_of_range"])
        self.assertNotIn("payload", json.dumps(record))

    def test_preview_range_covers_the_clip_a_draft_adds(self) -> None:
        state = {"sample_rate": 48_000, "tempo_bpm": 120.0}
        draft = {"diff": {"changes": [{"after": {"type": "clip", "value": {"clip": {
            "placement": {"type": "musical", "start": 4 * 960_000},
            "extent": {"type": "musical", "len": 8 * 960_000},
        }}}}]}}
        window = accept.preview_range_for_draft(draft, state)
        self.assertEqual(window["start_sample"], 2 * 48_000)  # 4 quarters at 120 BPM = 2 s
        self.assertEqual(window["end_sample"], 6 * 48_000)  # 8 quarters = 4 s
        fallback = accept.preview_range_for_draft({"diff": {"changes": []}}, state)
        self.assertEqual(fallback, {"start_sample": 0, "end_sample": int(accept.PREVIEW_FALLBACK_SECONDS * 48_000)})

    def test_secret_redaction_is_longest_first(self) -> None:
        self.assertEqual(accept.redact("prefix abcdef suffix", ["abc", "abcdef"]), "prefix [REDACTED] suffix")

    def test_live_runtime_is_not_mistaken_for_clean_shutdown(self) -> None:
        with tempfile.TemporaryDirectory() as temp_name:
            discovery = Path(temp_name) / "automation.json"
            self.assertFalse(accept.wait_for_shutdown(os.getpid(), discovery, timeout=0.01))

    def test_copy_project_rejects_live_session_and_preserves_source(self) -> None:
        with tempfile.TemporaryDirectory() as temp_name:
            base = Path(temp_name)
            source = base / "source.floatproj"
            source.mkdir()
            (source / "project.json").write_text('{"revision":1}', encoding="utf-8")
            lock = source / "recovery" / "session.lock"
            lock.parent.mkdir()
            lock.write_text(json.dumps({"pid": os.getpid(), "clean": False}), encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "session appears active"):
                accept.copy_project(source, base / "copy.floatproj")
            lock.write_text(json.dumps({"pid": os.getpid(), "clean": True}), encoding="utf-8")
            original_hash, unchanged = accept.copy_project(source, base / "copy.floatproj")
            self.assertTrue(unchanged)
            self.assertEqual(original_hash, accept.project_json_hash(source))
            self.assertEqual((base / "copy.floatproj/project.json").read_text(encoding="utf-8"), '{"revision":1}')


if __name__ == "__main__":
    unittest.main()
