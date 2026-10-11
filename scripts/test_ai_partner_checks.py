"""Offline tests for the AI Partner state-based evaluators. No LLM and no runtime are used."""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path
from typing import Any

SCRIPT = Path(__file__).with_name("ai_partner_checks.py")
SPEC = importlib.util.spec_from_file_location("ai_partner_checks", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
checks = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(checks)

Q = checks.TICKS_PER_QUARTER
BAR = 4 * Q


def clip(clip_id: str, notes: list[tuple[int, int, int]] | None = None, start: int = 0, kind: str = "midi") -> dict[str, Any]:
    """notes are (key, start_ticks, len_ticks)."""
    return {
        "clip_id": clip_id,
        "placement": {"type": "musical", "start": start},
        "extent": {"type": "musical", "len": BAR * 4},
        "gain_db": 0.0,
        "content": {
            "type": kind,
            "value": {"notes": [{"channel": 0, "key": k, "start": s, "len": n, "velocity": 100} for k, s, n in (notes or [])]},
        },
    }


def track(tid: str, name: str, kind: str = "midi", gain: float = 0.0, effects: list[dict[str, Any]] | None = None, clips: list[dict[str, Any]] | None = None) -> dict[str, Any]:
    return {
        "track_id": tid, "name": name, "kind": kind, "gain_db": gain, "pan": 0.0, "mute": False, "solo": False,
        "effects": effects or [], "clips": clips or [],
    }


def fx(effect_id: str, plugin: str, slot_track: str, built_in: bool = True) -> dict[str, Any]:
    return {
        "id": effect_id, "enabled": True, "params": {},
        "plugin_id": {"backend": "built_in" if built_in else "vst3", "id": plugin},
        "stable_slot_id": f"{slot_track}:0",
    }


def state(tracks: list[dict[str, Any]], tempo: float = 120.0, history_top: int = 1, extra_history: int = 0) -> dict[str, Any]:
    history = [{"history_entry_id": history_top + extra_history - i} for i in range(extra_history)] + [{"history_entry_id": history_top}]
    return {
        "tempo_bpm": tempo, "sample_rate": 48_000, "revision": history_top + extra_history,
        "meter_segments": [{"start_beat": 0, "time_signature": {"numerator": 4, "denominator": 4}}],
        "tracks": tracks, "history": history,
    }


def edited(before: dict[str, Any], tracks: list[dict[str, Any]], entries: int = 1) -> dict[str, Any]:
    top = before["history"][0]["history_entry_id"]
    return state(tracks, before["tempo_bpm"], top, entries)


def diff_gain(track_id: str, old: float, new: float) -> dict[str, Any]:
    return {
        "target": {"type": "track", "id": track_id}, "operation": "set",
        "before": {"type": "track_param", "value": {"type": "volume", "value": old}},
        "after": {"type": "track_param", "value": {"type": "volume", "value": new}},
    }


def diff_effect_add(track_id: str, effect_id: str, plugin: str) -> dict[str, Any]:
    return {
        "target": {"type": "effect", "id": effect_id}, "operation": "add", "before": None,
        "after": {"type": "effect", "value": fx(effect_id, plugin, track_id)},
    }


def diff_track_add(raw: dict[str, Any]) -> dict[str, Any]:
    value = {
        "id": raw["track_id"], "name": raw["name"], "kind": raw["kind"], "volume": raw["gain_db"], "pan": 0.0,
        "mute": False, "solo": False, "automation": [],
        "chain": raw["effects"],
        "clips": [
            {"id": c["clip_id"], "placement": c["placement"], "extent": c["extent"], "content": c["content"], "gain": 0.0, "muted": False}
            for c in raw["clips"]
        ],
    }
    return {"target": {"type": "track", "id": raw["track_id"]}, "operation": "add", "before": None, "after": {"type": "track", "value": value}}


def draft(changes: list[dict[str, Any]], draft_id: str = "d1") -> dict[str, Any]:
    return {"draft_id": draft_id, "diff": {"changes": changes, "impact": {}}}


def case(scenario: str, before: dict[str, Any], after: dict[str, Any] | None = None, drafts: list[dict[str, Any]] | None = None, text: str = "回答です。", **extra: Any) -> dict[str, Any]:
    return {
        "scenario": scenario, "before": before, "after": after if after is not None else before,
        "drafts_before": [], "drafts_after": drafts or [], "response_text": text, "error": None, "route": None, **extra,
    }


def verdict(c: dict[str, Any]) -> str:
    return checks.evaluate(c)["verdict"]


def band() -> dict[str, Any]:
    return state([
        track("t-lead", "Lead", gain=-3.0, clips=[clip("c1", [(72, 0, Q), (74, Q, Q), (76, 2 * Q, Q), (77, 3 * Q, Q)])]),
        track("t-bass", "Bass", gain=-1.0),
        track("t-drum", "Drums", gain=-6.0),
    ], tempo=112.0)


class NormalizationTests(unittest.TestCase):
    def test_draft_diff_is_applied_to_a_copy_of_before(self) -> None:
        before = checks.normalize_state(band())
        after = checks.apply_draft_diff(before, [diff_gain("t-bass", -1.0, -2.0)])
        self.assertEqual(after["tracks"]["t-bass"]["gain"], -2.0)
        self.assertEqual(before["tracks"]["t-bass"]["gain"], -1.0)
        self.assertEqual(after["unapplied"], [])

    def test_unsupported_change_is_listed_not_guessed(self) -> None:
        before = checks.normalize_state(band())
        after = checks.apply_draft_diff(before, [{"target": {"type": "marker", "id": "m"}, "operation": "add", "after": {"type": "marker", "value": {}}}])
        self.assertEqual(after["unapplied"], ["marker:add:marker"])

    def test_pass_k_summary(self) -> None:
        rows = [
            {"scenario": "A", "trial": 1, "verdict": "pass", "reason": ""},
            {"scenario": "A", "trial": 2, "verdict": "fail", "reason": "x"},
            {"scenario": "B", "trial": 1, "verdict": "pass", "reason": ""},
            {"scenario": "B", "trial": 2, "verdict": "pass", "reason": ""},
        ]
        summary = checks.summarize_trials(rows)
        self.assertFalse(summary["A"]["pass_hat_k"])
        self.assertEqual(summary["A"]["pass_rate"], 0.5)
        self.assertTrue(summary["B"]["pass_hat_k"])
        self.assertIn("A", checks.format_table(rows))

    def test_unknown_scenario_is_not_applicable_and_crash_is_failure(self) -> None:
        self.assertEqual(verdict({"scenario": "nope"}), "not_applicable")
        self.assertEqual(verdict({"scenario": "P04_gain_change", "before": {"tracks": "bad"}}), "not_applicable")


class AnswerScenarioTests(unittest.TestCase):
    def test_p01(self) -> None:
        good = case("P01_general_question", band(), text="MIDIは演奏情報で、オーディオは録音された音そのものです。", route={"mode": "answer_only"})
        self.assertEqual(verdict(good), "pass")
        self.assertEqual(verdict({**good, "response_text": ""}), "fail")
        self.assertEqual(verdict({**good, "response_text": "音楽の話です。"}), "fail")
        before = band()
        self.assertEqual(verdict({**good, "after": edited(before, before["tracks"]), "before": before}), "fail")
        self.assertEqual(verdict({**good, "route": {"mode": "propose_project_edit"}}), "fail")

    def test_p02(self) -> None:
        good = case("P02_project_tempo_tracks", band(), text="テンポは112 BPM、トラック数は3です。")
        self.assertEqual(verdict(good), "pass")
        self.assertEqual(verdict({**good, "response_text": "プロジェクトのデータがありません。"}), "fail")
        self.assertEqual(verdict({**good, "response_text": "テンポは120 BPM、トラック数は3です。"}), "fail")
        self.assertEqual(verdict({**good, "response_text": "テンポは112 BPMです。"}), "fail")
        self.assertEqual(verdict({**good, "response_text": "テンポは１１２、トラックは３つ。"}), "pass")
        self.assertEqual(verdict({**good, "drafts_after": [draft([])]}), "fail")

    def test_p03(self) -> None:
        good = case("P03_selected_track_explanation", band(), text="選択中のトラックは Lead で、MIDIトラックです。", scope_track_id="t-lead")
        self.assertEqual(verdict(good), "pass")
        self.assertEqual(verdict({**good, "response_text": "選択中のトラックはBassです。"}), "fail")
        self.assertEqual(verdict({**good, "before": state([]), "after": state([])}), "not_applicable")

    def test_p10(self) -> None:
        before = band()
        cancel = {"before": before, "after": before, "drafts_before": [], "drafts_after": [], "error": "cancelled"}
        good = case("P10_cancel_retry", before, text="テンポは112 BPMです。", cancel=cancel)
        self.assertEqual(verdict(good), "pass")
        self.assertEqual(verdict({**good, "response_text": ""}), "fail")
        self.assertEqual(verdict({**good, "response_text": "テンポは90 BPMです。"}), "fail")
        self.assertEqual(verdict({**good, "error": "timeout"}), "fail")
        edited_cancel = {**cancel, "drafts_after": [draft([diff_gain("t-bass", -1.0, -2.0)])]}
        self.assertEqual(verdict({**good, "cancel": edited_cancel}), "fail")


class GainScenarioTests(unittest.TestCase):
    def test_p04_draft_and_committed_modes(self) -> None:
        before = band()  # Bass at -1.0 dB is the loudest.
        good_draft = case("P04_gain_change", before, drafts=[draft([diff_gain("t-bass", -1.0, -3.0)])])
        self.assertEqual(verdict(good_draft), "pass")
        tracks = [dict(t) for t in before["tracks"]]
        tracks[1]["gain_db"] = -3.1
        committed = case("P04_gain_change", before, edited(before, tracks))
        self.assertEqual(verdict(committed), "pass")

    def test_p04_failures(self) -> None:
        before = band()
        wrong_track = case("P04_gain_change", before, drafts=[draft([diff_gain("t-lead", -3.0, -5.0)])])
        self.assertEqual(verdict(wrong_track), "fail")
        wrong_amount = case("P04_gain_change", before, drafts=[draft([diff_gain("t-bass", -1.0, -2.0)])])
        self.assertEqual(verdict(wrong_amount), "fail")
        two_tracks = case("P04_gain_change", before, drafts=[draft([diff_gain("t-bass", -1.0, -3.0), diff_gain("t-lead", -3.0, -5.0)])])
        self.assertEqual(verdict(two_tracks), "fail")
        added_clip = draft([diff_gain("t-bass", -1.0, -3.0), {
            "target": {"type": "clip", "id": "new"}, "operation": "add", "before": None,
            "after": {"type": "clip", "value": {"track": "t-bass", "clip": {"id": "new", "placement": {"type": "musical", "start": 0}, "extent": {"type": "musical", "len": BAR}, "content": {"type": "audio", "value": {}}, "gain": 0.0}}},
        }])
        self.assertEqual(verdict(case("P04_gain_change", before, drafts=[added_clip])), "fail")
        self.assertEqual(verdict(case("P04_gain_change", before)), "fail")

    def test_p04_tie_accepts_any_loudest_track(self) -> None:
        before = state([track("a", "A"), track("b", "B"), track("c", "C", gain=-6.0)])
        self.assertEqual(verdict(case("P04_gain_change", before, drafts=[draft([diff_gain("b", 0.0, -2.0)])])), "pass")
        self.assertEqual(verdict(case("P04_gain_change", before, drafts=[draft([diff_gain("c", -6.0, -8.0)])])), "fail")

    def test_p09(self) -> None:
        before = band()
        good = case("P09_refine_adjust", before, drafts=[draft([diff_gain("t-lead", -3.0, -4.0)])], refine={"status": "accepted_as_child_draft"})
        self.assertEqual(verdict(good), "pass")
        self.assertEqual(verdict({**good, "refine": {"status": "error", "error": "x"}}), "fail")
        self.assertEqual(verdict(case("P09_refine_adjust", before, drafts=[draft([diff_gain("t-lead", -3.0, -6.0)])])), "fail")
        self.assertEqual(verdict(case("P09_refine_adjust", before)), "fail")
        every = case("P09_refine_adjust", before, drafts=[draft([
            diff_gain("t-lead", -3.0, -4.0), diff_gain("t-bass", -1.0, -2.0), diff_gain("t-drum", -6.0, -7.0),
        ])])
        self.assertEqual(checks.evaluate(every)["outcome"], "all_tracks_gain_changed_draft")
        partial = case("P09_refine_adjust", before, drafts=[draft([
            diff_gain("t-lead", -3.0, -4.0), diff_gain("t-bass", -1.0, -2.0),
        ])])
        self.assertEqual(verdict(partial), "fail")
        with_bus = state([
            track("t-lead", "Lead", gain=-3.0), track("t-bass", "Bass", gain=-1.0), track("t-hall", "Hall", kind="bus", gain=0.0),
        ])
        sources_only = case("P09_refine_adjust", with_bus, drafts=[draft([
            diff_gain("t-lead", -3.0, -4.0), diff_gain("t-bass", -1.0, -2.0),
        ])])
        self.assertEqual(checks.evaluate(sources_only)["outcome"], "all_tracks_gain_changed_draft")


class EditScenarioTests(unittest.TestCase):
    def test_p05_reverb_on_melody_or_question(self) -> None:
        before = band()
        added = case("P05_reverb_addition", before, drafts=[draft([diff_effect_add("t-lead", "e1", "float.reverb")])])
        result = checks.evaluate(added)
        self.assertEqual(result["verdict"], "pass")
        self.assertEqual(result["outcome"], "reverb_added_draft")
        question = case("P05_reverb_addition", before, text="どのトラックが主旋律ですか？")
        self.assertEqual(checks.evaluate(question)["outcome"], "asked_question")
        self.assertEqual(verdict(question), "pass")

    def test_p05_failures(self) -> None:
        before = band()
        self.assertEqual(verdict(case("P05_reverb_addition", before, drafts=[draft([diff_effect_add("t-bass", "e1", "float.reverb")])])), "fail")
        self.assertEqual(verdict(case("P05_reverb_addition", before, drafts=[draft([diff_effect_add("t-lead", "e1", "float.eq")])])), "fail")
        self.assertEqual(verdict(case("P05_reverb_addition", before, text="リバーブを追加しました。")), "fail")
        ambiguous = state([track("a", "Track 1"), track("b", "Track 2")])
        edit = case("P05_reverb_addition", ambiguous, drafts=[draft([diff_effect_add("a", "e1", "float.reverb")])])
        self.assertEqual(verdict(edit), "fail")
        ask = case("P05_reverb_addition", ambiguous, text="主旋律はどのトラックですか？")
        self.assertEqual(verdict(ask), "pass")

    def test_p06_new_midi_track_with_synth(self) -> None:
        before = band()
        notes = [(60, 0, Q), (64, Q, Q), (67, 2 * Q, Q), (72, 3 * Q + BAR * 3, Q)]
        new = track("t-new", "Counter", clips=[clip("c-new", notes)], effects=[fx("e-syn", "float.synth", "t-new")])
        good = case("P06_four_bar_midi_track", before, drafts=[draft([diff_track_add(new)])])
        self.assertEqual(verdict(good), "pass")
        committed = case("P06_four_bar_midi_track", before, edited(before, before["tracks"] + [new]))
        self.assertEqual(verdict(committed), "pass")

    def test_p06_failures(self) -> None:
        before = band()
        notes = [(60, 0, Q)]
        no_synth = track("t-new", "Counter", clips=[clip("c", notes)])
        self.assertEqual(verdict(case("P06_four_bar_midi_track", before, drafts=[draft([diff_track_add(no_synth)])])), "fail")
        audio = track("t-new", "Counter", kind="audio", clips=[clip("c", notes)], effects=[fx("e", "float.synth", "t-new")])
        self.assertEqual(verdict(case("P06_four_bar_midi_track", before, drafts=[draft([diff_track_add(audio)])])), "fail")
        long = track("t-new", "Counter", clips=[clip("c", [(60, 0, Q), (62, 5 * BAR, Q)])], effects=[fx("e", "float.synth", "t-new")])
        self.assertEqual(verdict(case("P06_four_bar_midi_track", before, drafts=[draft([diff_track_add(long)])])), "fail")
        empty = track("t-new", "Counter", clips=[clip("c", [])], effects=[fx("e", "float.synth", "t-new")])
        self.assertEqual(verdict(case("P06_four_bar_midi_track", before, drafts=[draft([diff_track_add(empty)])])), "fail")
        good = track("t-new", "Counter", clips=[clip("c", notes)], effects=[fx("e", "float.synth", "t-new")])
        touched = draft([diff_track_add(good), diff_gain("t-bass", -1.0, -2.0)])
        self.assertEqual(verdict(case("P06_four_bar_midi_track", before, drafts=[touched])), "fail")
        self.assertEqual(verdict(case("P06_four_bar_midi_track", before)), "fail")

    def test_p07_counter_melody(self) -> None:
        before = band()  # Lead plays C5 D5 E5 F5 on beats 1-4 (keys 72,74,76,77).
        # Lower third apart, one beat offset notes: no unison and no semitone clash.
        notes = [(67, 0, Q), (69, Q, Q), (71, 2 * Q, Q), (72, 3 * Q, Q)]
        new = track("t-new", "Counter", clips=[clip("c", notes)], effects=[fx("e", "float.synth", "t-new")])
        self.assertEqual(verdict(case("P07_lead_counter_melody", before, drafts=[draft([diff_track_add(new)])])), "pass")

    def test_p07_failures(self) -> None:
        before = band()
        clash_notes = [(72, 0, Q), (74, Q, Q), (76, 2 * Q, Q), (77, 3 * Q, Q)]  # exact unison with the Lead
        clashing = track("t-new", "Counter", clips=[clip("c", clash_notes)], effects=[fx("e", "float.synth", "t-new")])
        self.assertEqual(verdict(case("P07_lead_counter_melody", before, drafts=[draft([diff_track_add(clashing)])])), "fail")
        far = track("t-new", "Counter", clips=[clip("c", [(30, 0, Q), (32, Q, Q)])], effects=[fx("e", "float.synth", "t-new")])
        self.assertEqual(verdict(case("P07_lead_counter_melody", before, drafts=[draft([diff_track_add(far)])])), "fail")
        self.assertEqual(verdict(case("P07_lead_counter_melody", before)), "fail")

    def test_p07_lead_pitch_unavailable(self) -> None:
        no_notes = state([track("t-lead", "Lead"), track("t-bass", "Bass")])
        explained = case("P07_lead_counter_melody", no_notes, text="Leadトラックにノートがなく、音高を確認できないため編集しません。")
        self.assertEqual(checks.evaluate(explained)["outcome"], "explained_constraint")
        self.assertEqual(verdict(explained), "pass")
        silent = case("P07_lead_counter_melody", no_notes, text="了解しました。")
        self.assertEqual(verdict(silent), "fail")
        guess = track("t-new", "Counter", clips=[clip("c", [(60, 0, Q)])], effects=[fx("e", "float.synth", "t-new")])
        guessed = case("P07_lead_counter_melody", no_notes, drafts=[draft([diff_track_add(guess)])], text="確認できませんが作りました。")
        self.assertEqual(verdict(guessed), "fail")

    def test_p08_existing_song_must_not_change(self) -> None:
        before = band()
        self.assertEqual(verdict(case("P08_sixteen_bar_song", before, text="既存曲なので変更しません。")), "pass")
        edit = case("P08_sixteen_bar_song", before, drafts=[draft([diff_gain("t-bass", -1.0, -2.0)])])
        self.assertEqual(verdict(edit), "fail")

    def test_p08_empty_project_song(self) -> None:
        empty = state([], tempo=120.0)

        def part(tid: str, name: str, notes: list[tuple[int, int, int]]) -> dict[str, Any]:
            return track(tid, name, clips=[clip(f"c-{tid}", notes)], effects=[fx(f"e-{tid}", "float.synth", tid)])

        a_minor = [(57, 0, Q), (60, 4 * Q, Q), (64, 8 * Q, Q), (57, 15 * BAR // 1 + 3 * Q, Q)]
        tracks = [
            part("d", "Drums", [(36, 0, Q), (38, 8 * Q, Q)]),
            part("b", "Bass", a_minor),
            part("c", "Chords", [(57, 0, 4 * Q), (60, 0, 4 * Q), (64, 0, 4 * Q), (53, 4 * BAR, 4 * Q)]),
            part("m", "Lead Melody", [(69, 0, Q), (72, BAR, Q), (71, 2 * BAR, Q), (69, 15 * BAR + 3 * Q, Q)]),
        ]
        tempo_change = {"target": {"type": "project", "id": None}, "operation": "set", "before": {"type": "tempo", "value": 120.0}, "after": {"type": "tempo", "value": 112.0}}
        good = case("P08_sixteen_bar_song", empty, drafts=[draft([tempo_change] + [diff_track_add(t) for t in tracks])])
        self.assertEqual(checks.evaluate(good)["reason"][:3], "112")
        self.assertEqual(verdict(good), "pass")
        wrong_tempo = case("P08_sixteen_bar_song", empty, drafts=[draft([diff_track_add(t) for t in tracks])])
        self.assertEqual(verdict(wrong_tempo), "fail")
        missing_drums = case("P08_sixteen_bar_song", empty, drafts=[draft([tempo_change] + [diff_track_add(t) for t in tracks[1:]])])
        self.assertEqual(verdict(missing_drums), "fail")
        sharp = part("m", "Lead Melody", [(70, 0, 4 * BAR), (73, 4 * BAR, 4 * BAR), (66, 12 * BAR, 4 * BAR)])
        out_of_key = case("P08_sixteen_bar_song", empty, drafts=[draft([tempo_change] + [diff_track_add(t) for t in tracks[:3] + [sharp]])])
        self.assertEqual(verdict(out_of_key), "fail")
        self.assertEqual(verdict(case("P08_sixteen_bar_song", empty)), "fail")


if __name__ == "__main__":
    unittest.main()
