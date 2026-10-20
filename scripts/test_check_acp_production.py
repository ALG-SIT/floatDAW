from __future__ import annotations

import json
import tempfile
import unittest
import wave
from pathlib import Path

import check_acp_production as oracle


def clip(kind: str, start: int, length: int, media_id: str | None = None) -> dict:
    if kind == "midi":
        content = {"type": "midi", "value": {"notes": [{"pitch": 60}]}}
        placement = {"type": "musical", "start": start}
        extent = {"type": "musical", "len": length}
    else:
        content = {"type": "audio", "value": {"media_id": media_id}}
        placement = {"type": "absolute", "start": start}
        extent = {"type": "samples", "len": length}
    return {"content": content, "placement": placement, "extent": extent}


class ProductionOracleTests(unittest.TestCase):
    def fixture_project(self, root: Path) -> None:
        (root / "media/proxy").mkdir(parents=True)
        for media_id in ("media-a", "media-b"):
            (root / f"media/proxy/{media_id}.wav").write_bytes(b"proxy")
        project = {
            "schema_version": 5,
            "project_revision": 17,
            "sample_rate": 48_000,
            "tempo_map": {"segments": [{"start_beat": 0, "start_sample": 0, "bpm": 120}]},
            "meter_map": {"segments": [{"start_beat": 0,
                                          "time_signature": {"numerator": 4, "denominator": 4}}]},
            "tracks": [
                {"id": "midi", "kind": "midi", "name": "Lead", "clips": [clip("midi", 0, 960_000)],
                 "chain": [{"plugin_id": {"backend": "vst3", "id": "synth"}}]},
                {"id": "audio", "kind": "audio", "name": "Loops", "clips": [
                    clip("audio", 0, 48_000, "media-a"), clip("audio", 48_000, 48_000, "media-b")], "chain": []},
                {"id": "bus", "kind": "bus", "name": "Bus", "clips": [], "chain": []},
                {"id": "master", "kind": "master", "name": "Master", "clips": [],
                 "chain": [{"plugin_id": {"backend": "built_in", "id": "float.limiter"}}]},
            ],
            "mixer": {"sends": [{"source": "midi", "destination": "bus"}]},
            "pool": [
                {"id": "media-a", "proxy_ref": "media/proxy/media-a.wav", "hash": "a" * 64},
                {"id": "media-b", "proxy_ref": "media/proxy/media-b.wav", "hash": "b" * 64},
            ],
        }
        (root / "project.json").write_text(json.dumps(project), encoding="utf-8")

    def test_project_oracle_checks_delivered_content_and_references(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            project = Path(temp)
            self.fixture_project(project)
            result = oracle.inspect_project(project)
            self.assertTrue(result["passed"], result["errors"])
            self.assertEqual(result["midi_clips_with_notes"], 1)
            self.assertEqual(result["distinct_audio_media"], 2)
            self.assertEqual(result["send_bus_routes"], 1)
            self.assertAlmostEqual(result["project_duration_estimate_seconds"], 2.0)
            self.assertEqual(result["estimated_bars"], 0.25)

    def test_missing_proxy_and_master_effect_fail_result(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            project = Path(temp)
            self.fixture_project(project)
            data = json.loads((project / "project.json").read_text(encoding="utf-8"))
            data["tracks"][-1]["chain"] = []
            data["pool"][0]["proxy_ref"] = "media/proxy/missing.wav"
            (project / "project.json").write_text(json.dumps(data), encoding="utf-8")
            result = oracle.inspect_project(project)
            self.assertFalse(result["passed"])
            self.assertFalse(result["checks"]["master_effect"])
            self.assertTrue(any("proxy is missing" in error for error in result["errors"]))

    def test_agent_summary_reports_failures_settled_events_and_model(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            report = root / "report.json"
            report.write_text(json.dumps({
                "agent": "claude", "requested_model": "Haiku 5.5", "finished": True,
                "model_choice": {"name": "Haiku 5.5", "value": "haiku"},
                "phases": [{"phase": 1, "completed_tools": 1, "tool_errors": [], "seconds": 3.2}],
            }), encoding="utf-8")
            (root / "phase-1-events.jsonl").write_text("\n".join([
                json.dumps({"type": "float_tool", "method": "edit_commands", "status": "failed"}),
                json.dumps({"type": "float_tool", "method": "repair_project", "status": "completed"}),
                json.dumps({"type": "float_tool", "method": "edit_commands", "status": "completed"}),
                json.dumps({"type": "settled", "result": {"ok": True}}),
            ]), encoding="utf-8")
            summary = oracle.summarize_agent_run(report)
            self.assertEqual(summary["failed_tool_events"], 1)
            self.assertEqual(len(summary["settled_events"]), 1)
            self.assertEqual(summary["advertised_model_choice"]["name"], "Haiku 5.5")
            self.assertEqual(summary["repair_related_tool_events"][0]["method"], "repair_project")
            self.assertEqual(summary["recovered_tool_failures"][0]["method"], "edit_commands")

    def test_stdlib_wav_fallback_does_not_mislabel_loudness_metrics(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            wav_path = Path(temp) / "tone.wav"
            with wave.open(str(wav_path), "wb") as wav:
                wav.setnchannels(1)
                wav.setsampwidth(2)
                wav.setframerate(48_000)
                wav.writeframes(b"\x00\x00" * 480)
            result = oracle.wav_metrics(wav_path, None, Path(temp))
            self.assertEqual(result["frames"], 480)
            self.assertEqual(result["rms"], 0.0)
            self.assertIsNone(result["integrated_lufs"])
            self.assertIsNone(result["true_peak_dbtp"])
            self.assertFalse(result["passed"])

    def test_summary_accepts_legacy_activity_report_shape(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            report = Path(temp) / "report.json"
            report.write_text(json.dumps({
                "activity": [
                    {"type": "float_tool", "method": "mix", "status": "failed"},
                    {"type": "float_tool", "method": "mix", "status": "completed"},
                    {"type": "settled", "result": {"revision": 3}},
                ],
                "stop": {"stopReason": "end_turn"},
                "before": {"track_count": 0}, "after": {"track_count": 4},
                "response": "Finished.",
            }), encoding="utf-8")
            summary = oracle.summarize_agent_run(report)
            self.assertTrue(summary["finished"])
            self.assertEqual(summary["failed_tool_events"], 1)
            self.assertEqual(summary["completed_tool_events"], 1)
            self.assertEqual(summary["after_state"]["track_count"], 4)
            self.assertEqual(len(summary["settled_events"]), 1)


if __name__ == "__main__":
    unittest.main()
