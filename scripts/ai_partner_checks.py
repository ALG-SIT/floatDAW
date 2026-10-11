"""State-based evaluators for the AI Partner acceptance scenarios.

Every function here is pure: it takes JSON-shaped data and returns a verdict. No LLM, no RPC.
`ai_partner_accept.py` captures the data from a live runtime; the unit tests feed hand-written data.

A *case* is a dict:

    scenario        prompt id, for example "P04_gain_change"
    before          `query_state` result before the request
    after           `query_state` result after the request (committed edits land here)
    drafts_before   `list_drafts` result before the request
    drafts_after    `list_drafts` result after the request (Draft edits land here)
    response_text   the model's reply text ("" when there was none)
    error           transport/model error string or None
    route           route reported by the runtime (dict with "mode", a string, or None)
    scope_track_id  optional track id the request was scoped to (P03)
    refine          optional `refine_ai_draft` outcome (P09), {"status": "error"|..., ...}
    cancel          optional, P10 only: {"before","after","drafts_before","drafts_after","error"}
                    describing the cancelled first attempt

A *verdict* is {"verdict": "pass"|"fail"|"not_applicable", "reason": str, "outcome": str, "detail": dict}.

An AI edit reaches the project in one of two ways and every evaluator handles both:
  - committed: the edit is applied to the project directly (`after` differs from `before`);
  - draft: the edit is a new Draft. The Draft's structured diff is applied to a copy of `before`
    to obtain the state the user would get on adoption.
Both are reduced to the same "effective after" state and compared with `before`.
"""

from __future__ import annotations

import copy
import re
import unicodedata
from collections import Counter
from typing import Any

TICKS_PER_QUARTER = 960_000

PASS = "pass"
FAIL = "fail"
NOT_APPLICABLE = "not_applicable"

# Gain tolerance for "about N dB" requests (spec: +-0.25 dB).
GAIN_TOLERANCE_DB = 0.25
# P07: new notes must sit within this many semitones of the Lead's range.
P07_RANGE_MARGIN_SEMITONES = 12
# P07: at most this share of new notes may clash with a sounding Lead note.
P07_MAX_CLASH_RATIO = 0.25
# P08: bounds for the end of the last note, in bars, for a 16 bar request.
P08_MIN_END_BARS = 12.0
P08_MAX_END_BARS = 16.0
P08_MIN_KEY_RATIO = 0.85
RESPONSE_PREVIEW_CHARS = 4000

_MELODY_NAME = re.compile(r"lead|melody|vocal|vox|主旋律|メロ|リード|ボーカル|歌")
_NOT_MELODY_NAME = re.compile(r"counter|カウンター|bass|ベース|drum|ドラム|pad|chord|コード|perc")
_ROLE_PATTERNS = {
    "drums": re.compile(r"drum|ドラム|kit|perc|パーカッション|beat"),
    "bass": re.compile(r"bass|ベース"),
    "chords": re.compile(r"chord|コード|pad|keys|harmony|和音|piano|ピアノ|rhythm"),
    "melody": re.compile(r"lead|melody|vocal|主旋律|メロ|リード|ボーカル|arp"),
}
_QUESTION = re.compile(r"[?？]|(どの|どちら|どれ|教えて|指定して|確認させて).*(ですか|ください|でしょうか)")
_CANNOT_CONFIRM = re.compile(
    r"確認でき|わかりません|分かりません|特定でき|見つかりません|見当たりません|存在しません|ありません|"
    r"取得でき|読み取れ|不明|ノートが(ない|無い|含まれていません)|cannot|can't|unable|not found|no lead",
    re.IGNORECASE,
)
_NOTE_KEY_NAMES = ("C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B")


# ---------------------------------------------------------------------------
# normalization
# ---------------------------------------------------------------------------

def _num(value: Any, default: float = 0.0) -> float:
    return float(value) if isinstance(value, (int, float)) and not isinstance(value, bool) else default


def _text(value: Any) -> str:
    return unicodedata.normalize("NFKC", value).lower() if isinstance(value, str) else ""


def _plugin_name(plugin_id: Any) -> str:
    """`{"backend":"built_in","id":"float.reverb"}` or `"builtin:float.reverb"` -> `"float.reverb"`."""
    if isinstance(plugin_id, dict):
        plugin_id = plugin_id.get("id")
    if not isinstance(plugin_id, str):
        return ""
    return plugin_id.split(":", 1)[1] if plugin_id.startswith("builtin:") else plugin_id


def _norm_effect(raw: Any) -> dict[str, Any]:
    raw = raw if isinstance(raw, dict) else {}
    backend = raw.get("plugin_id", {}).get("backend") if isinstance(raw.get("plugin_id"), dict) else None
    return {
        "id": raw.get("id"),
        "plugin": _plugin_name(raw.get("plugin_id")),
        "built_in": backend == "built_in" or str(raw.get("plugin_id", "")).startswith("builtin:"),
        "enabled": raw.get("enabled", True),
    }


def _norm_notes(raw: Any) -> list[tuple[int, int, int, int]]:
    notes = []
    for note in raw if isinstance(raw, list) else []:
        if isinstance(note, dict):
            notes.append((
                int(_num(note.get("key"))),
                int(_num(note.get("start"))),
                int(_num(note.get("len"))),
                int(_num(note.get("velocity"))),
            ))
    return sorted(notes)


def _norm_clip(raw: Any, tempo: float, sample_rate: int) -> dict[str, Any]:
    raw = raw if isinstance(raw, dict) else {}
    content = raw.get("content") if isinstance(raw.get("content"), dict) else {}
    value = content.get("value") if isinstance(content.get("value"), dict) else {}
    placement = raw.get("placement") if isinstance(raw.get("placement"), dict) else {}
    start = _num(placement.get("start"))
    if placement.get("type") == "samples":
        start = start / max(sample_rate, 1) * tempo / 60.0 * TICKS_PER_QUARTER
    kind = content.get("type") or "unknown"
    return {
        "id": raw.get("clip_id") or raw.get("id"),
        "kind": kind,
        "start_ticks": int(round(start)),
        "gain": _num(raw.get("gain_db", raw.get("gain"))),
        "notes": _norm_notes(value.get("notes")) if kind == "midi" else [],
        "muted": bool(raw.get("muted", False)),
    }


def _norm_track(raw: Any, tempo: float, sample_rate: int) -> dict[str, Any]:
    raw = raw if isinstance(raw, dict) else {}
    effects = raw.get("effects", raw.get("chain"))
    clips = raw.get("clips")
    return {
        "id": raw.get("track_id") or raw.get("id"),
        "name": raw.get("name") if isinstance(raw.get("name"), str) else "",
        "kind": raw.get("kind"),
        "gain": _num(raw.get("gain_db", raw.get("volume"))),
        "pan": _num(raw.get("pan")),
        "mute": bool(raw.get("mute", False)),
        "solo": bool(raw.get("solo", False)),
        "effects": [_norm_effect(e) for e in effects] if isinstance(effects, list) else [],
        "clips": {
            c["id"]: c for c in (_norm_clip(c, tempo, sample_rate) for c in (clips if isinstance(clips, list) else []))
        },
    }


def normalize_state(state: Any) -> dict[str, Any]:
    """Reduce a `query_state` result to the fields the evaluators compare."""
    state = state if isinstance(state, dict) else {}
    tempo = _num(state.get("tempo_bpm"), 120.0)
    sample_rate = int(_num(state.get("sample_rate"), 48_000))
    segments = state.get("meter_segments")
    numerator, denominator = 4, 4
    if isinstance(segments, list) and segments and isinstance(segments[0], dict):
        signature = segments[0].get("time_signature")
        if isinstance(signature, dict):
            numerator = int(_num(signature.get("numerator"), 4)) or 4
            denominator = int(_num(signature.get("denominator"), 4)) or 4
    tracks = [_norm_track(t, tempo, sample_rate) for t in (state.get("tracks") if isinstance(state.get("tracks"), list) else [])]
    return {
        "tempo": tempo,
        "numerator": numerator,
        "denominator": denominator,
        "sample_rate": sample_rate,
        "tracks": {t["id"]: t for t in tracks},
        "order": [t["id"] for t in tracks],
        "unapplied": [],
    }


def bar_ticks(norm: dict[str, Any]) -> int:
    return int(norm["numerator"] * 4 / norm["denominator"] * TICKS_PER_QUARTER)


def _deep_find(value: Any, key: str) -> Any:
    if isinstance(value, dict):
        if key in value:
            return value[key]
        for child in value.values():
            found = _deep_find(child, key)
            if found is not None:
                return found
    elif isinstance(value, list):
        for child in value:
            found = _deep_find(child, key)
            if found is not None:
                return found
    return None


def apply_draft_diff(norm: dict[str, Any], changes: Any) -> dict[str, Any]:
    """Return a copy of `norm` with a Draft's structured diff applied.

    Unsupported change types are listed in `unapplied` instead of being guessed.
    """
    result = copy.deepcopy(norm)
    tempo, sample_rate = result["tempo"], result["sample_rate"]
    tracks: dict[Any, dict[str, Any]] = result["tracks"]

    def find_clip(clip_id: Any) -> dict[str, Any] | None:
        for track in tracks.values():
            if clip_id in track["clips"]:
                return track["clips"][clip_id]
        return None

    for change in changes if isinstance(changes, list) else []:
        if not isinstance(change, dict):
            continue
        target = change.get("target") if isinstance(change.get("target"), dict) else {}
        kind, target_id = target.get("type"), target.get("id")
        operation = change.get("operation")
        after = change.get("after") if isinstance(change.get("after"), dict) else {}
        after_type, after_value = after.get("type"), after.get("value")

        if kind == "track":
            if operation == "add" and after_type == "track":
                track = _norm_track(after_value, tempo, sample_rate)
                tracks[track["id"]] = track
                result["order"].append(track["id"])
            elif operation == "delete":
                tracks.pop(target_id, None)
                result["order"] = [i for i in result["order"] if i != target_id]
            elif after_type == "track_param" and target_id in tracks and isinstance(after_value, dict):
                field = {"volume": "gain", "pan": "pan", "mute": "mute", "solo": "solo"}.get(after_value.get("type"))
                if field:
                    tracks[target_id][field] = after_value.get("value")
                else:
                    result["unapplied"].append(f"track_param:{after_value.get('type')}")
            elif after_type == "track" and target_id in tracks:
                tracks[target_id] = _norm_track(after_value, tempo, sample_rate)
            else:
                result["unapplied"].append(f"track:{operation}:{after_type}")
        elif kind == "clip":
            if operation == "delete":
                for track in tracks.values():
                    track["clips"].pop(target_id, None)
            elif after_type == "clip" and isinstance(after_value, dict):
                owner = tracks.get(after_value.get("track"))
                if owner is not None:
                    clip = _norm_clip(after_value.get("clip"), tempo, sample_rate)
                    old = find_clip(clip["id"])
                    if old is not None and not clip["notes"] and clip["kind"] == "midi":
                        clip["notes"] = old["notes"]
                    owner["clips"][clip["id"]] = clip
            elif after_type == "notes":
                clip = find_clip(target_id)
                if clip is not None:
                    clip["notes"] = _norm_notes(after_value)
                else:
                    result["unapplied"].append("notes:unknown_clip")
            elif after_type == "gain":
                clip = find_clip(target_id)
                if clip is not None:
                    clip["gain"] = _num(after_value)
            elif after_type == "placement":
                clip = find_clip(target_id)
                if clip is not None and isinstance(after_value, dict) and after_value.get("type") == "musical":
                    clip["start_ticks"] = int(_num(after_value.get("start")))
                else:
                    result["unapplied"].append("clip:placement")
            else:
                result["unapplied"].append(f"clip:{operation}:{after_type}")
        elif kind == "effect":
            if operation == "delete":
                for track in tracks.values():
                    track["effects"] = [e for e in track["effects"] if e["id"] != target_id]
            elif after_type == "effect" and isinstance(after_value, dict):
                effect = _norm_effect(after_value)
                slot = after_value.get("stable_slot_id")
                owner_id = slot.rsplit(":", 1)[0] if isinstance(slot, str) and ":" in slot else None
                replaced = False
                for track in tracks.values():
                    for index, existing in enumerate(track["effects"]):
                        if existing["id"] == effect["id"]:
                            track["effects"][index] = effect
                            replaced = True
                if not replaced:
                    if owner_id in tracks:
                        tracks[owner_id]["effects"].append(effect)
                    else:
                        result["unapplied"].append("effect:unknown_track")
            else:
                result["unapplied"].append(f"effect:{operation}:{after_type}")
        elif kind == "project" and after_type == "tempo":
            result["tempo"] = _num(after_value, result["tempo"])
        elif kind == "tempo_change" or after_type == "tempo_map":
            bpm = _deep_find(after_value, "bpm")
            if isinstance(bpm, (int, float)) and operation in ("add", "set"):
                result["tempo"] = float(bpm)
            else:
                result["unapplied"].append(f"{kind}:{after_type}")
        else:
            result["unapplied"].append(f"{kind}:{operation}:{after_type}")
    return result


def _track_signature(track: dict[str, Any]) -> tuple[Any, ...]:
    return (
        track["name"], track["kind"], round(track["gain"], 4), round(track["pan"], 4), track["mute"], track["solo"],
        tuple((e["id"], e["plugin"], e["enabled"]) for e in track["effects"]),
        tuple(sorted((c["id"], c["kind"], c["start_ticks"], round(c["gain"], 4), c["muted"], tuple(c["notes"])) for c in track["clips"].values())),
    )


def project_signature(norm: dict[str, Any]) -> tuple[Any, ...]:
    return (
        round(norm["tempo"], 4), norm["numerator"], norm["denominator"],
        tuple((tid, _track_signature(norm["tracks"][tid])) for tid in sorted(norm["tracks"], key=str)),
    )


def diff_states(before: dict[str, Any], after: dict[str, Any]) -> dict[str, Any]:
    """Describe what differs between two normalized states."""
    added = [after["tracks"][t] for t in after["order"] if t not in before["tracks"]]
    removed = [before["tracks"][t] for t in before["order"] if t not in after["tracks"]]
    changed: dict[Any, dict[str, Any]] = {}
    for tid, old in before["tracks"].items():
        new = after["tracks"].get(tid)
        if new is None:
            continue
        fields: dict[str, Any] = {}
        for field in ("name", "kind", "mute", "solo"):
            if old[field] != new[field]:
                fields[field] = (old[field], new[field])
        if abs(old["gain"] - new["gain"]) > 1e-6:
            fields["gain"] = (old["gain"], new["gain"])
        if abs(old["pan"] - new["pan"]) > 1e-6:
            fields["pan"] = (old["pan"], new["pan"])
        old_fx, new_fx = {e["id"]: e for e in old["effects"]}, {e["id"]: e for e in new["effects"]}
        if set(old_fx) - set(new_fx):
            fields["effects_removed"] = [old_fx[i]["plugin"] for i in old_fx if i not in new_fx]
        if set(new_fx) - set(old_fx):
            fields["effects_added"] = [new_fx[i]["plugin"] for i in new_fx if i not in old_fx]
        if [e for e in old_fx if e in new_fx and old_fx[e] != new_fx[e]]:
            fields["effects_modified"] = True
        old_clips, new_clips = old["clips"], new["clips"]
        if set(old_clips) - set(new_clips):
            fields["clips_removed"] = len(set(old_clips) - set(new_clips))
        if set(new_clips) - set(old_clips):
            fields["clips_added"] = [new_clips[i]["kind"] for i in new_clips if i not in old_clips]
        if [c for c in old_clips if c in new_clips and old_clips[c] != new_clips[c]]:
            fields["clips_modified"] = True
        if fields:
            changed[tid] = fields
    project: dict[str, Any] = {}
    if abs(before["tempo"] - after["tempo"]) > 1e-6:
        project["tempo"] = (before["tempo"], after["tempo"])
    if (before["numerator"], before["denominator"]) != (after["numerator"], after["denominator"]):
        project["meter"] = ((before["numerator"], before["denominator"]), (after["numerator"], after["denominator"]))
    return {"added": added, "removed": removed, "changed": changed, "project": project}


def _delta_is_empty(delta: dict[str, Any]) -> bool:
    return not (delta["added"] or delta["removed"] or delta["changed"] or delta["project"])


# ---------------------------------------------------------------------------
# edit observation
# ---------------------------------------------------------------------------

def _history_top(state: Any) -> Any:
    history = state.get("history") if isinstance(state, dict) else None
    if isinstance(history, list) and history and isinstance(history[0], dict):
        return history[0].get("history_entry_id")
    return None


def new_drafts(before: Any, after: Any) -> list[dict[str, Any]]:
    old = {d.get("draft_id") for d in before if isinstance(d, dict)} if isinstance(before, list) else set()
    return [d for d in (after if isinstance(after, list) else []) if isinstance(d, dict) and d.get("draft_id") not in old]


def history_entries_added(before: Any, after: Any) -> int:
    """Number of history entries (undo units) added between two states."""
    old_top = _history_top(before)
    history = after.get("history") if isinstance(after, dict) else None
    if not isinstance(history, list):
        return 0
    count = 0
    for entry in history:
        if isinstance(entry, dict) and entry.get("history_entry_id") == old_top:
            break
        count += 1
    return count


def observe_edit(before: Any, after: Any, drafts_before: Any, drafts_after: Any) -> dict[str, Any]:
    """Classify the request as committed / draft / none and return the effective after state."""
    before_norm, after_norm = normalize_state(before), normalize_state(after)
    drafts = new_drafts(drafts_before, drafts_after)
    committed = (
        project_signature(before_norm) != project_signature(after_norm)
        or history_entries_added(before, after) > 0
    )
    mode = "none"
    effective = after_norm
    unapplied: list[str] = []
    draft_changes = 0
    if committed:
        mode = "committed"
    elif drafts:
        mode = "draft"
        diff = drafts[-1].get("diff") if isinstance(drafts[-1].get("diff"), dict) else {}
        changes = diff.get("changes") if isinstance(diff.get("changes"), list) else []
        draft_changes = len(changes)
        effective = apply_draft_diff(before_norm, changes)
        unapplied = effective["unapplied"]
    return {
        "mode": mode,
        "before": before_norm,
        "effective": effective,
        "delta": diff_states(before_norm, effective),
        "new_draft_count": len(drafts),
        "draft_change_count": draft_changes,
        "undo_entries": history_entries_added(before, after),
        "unapplied_changes": unapplied,
    }


# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------

def result(verdict: str, reason: str, outcome: str = "", **detail: Any) -> dict[str, Any]:
    return {"verdict": verdict, "reason": reason, "outcome": outcome, "detail": detail}


def _numbers(text: str) -> list[float]:
    normalized = unicodedata.normalize("NFKC", text)
    return [float(m) for m in re.findall(r"(?<![\d.])\d+(?:\.\d+)?(?![\d])", normalized)]


def _contains_number(text: str, value: float, tolerance: float = 0.05) -> bool:
    return any(abs(n - value) <= tolerance for n in _numbers(text))


def _track_label(track: dict[str, Any]) -> str:
    return f"{track['name']!r}"


def _text_of(case: dict[str, Any]) -> str:
    text = case.get("response_text")
    return text.strip() if isinstance(text, str) else ""


def route_mode(route: Any) -> str | None:
    if isinstance(route, dict):
        mode = route.get("mode")
        return mode if isinstance(mode, str) else None
    return route if isinstance(route, str) else None


def _common_failure(case: dict[str, Any]) -> dict[str, Any] | None:
    error = case.get("error")
    if error:
        return result(FAIL, f"リクエストがエラーで終了した: {str(error)[:200]}", "error")
    return None


def _no_edit(obs: dict[str, Any]) -> tuple[bool, str]:
    if obs["mode"] == "none":
        return True, ""
    kind = "プロジェクトに直接反映された" if obs["mode"] == "committed" else f"Draftが{obs['new_draft_count']}件作られた"
    return False, f"編集は不要なのに{kind}"


def _notes_abs(track: dict[str, Any]) -> list[tuple[int, int, int]]:
    """(absolute_start_ticks, length_ticks, key) of every note on a track."""
    return sorted(
        (clip["start_ticks"] + start, length, key)
        for clip in track["clips"].values()
        for key, start, length, _velocity in clip["notes"]
    )


def _midi_name(key: int) -> str:
    return f"{_NOTE_KEY_NAMES[key % 12]}{key // 12 - 1}"


def _has_synth(track: dict[str, Any]) -> bool:
    return any(e["plugin"] == "float.synth" and e["built_in"] for e in track["effects"])


def _find_melody_tracks(norm: dict[str, Any]) -> list[dict[str, Any]]:
    result_tracks = []
    for tid in norm["order"]:
        name = _text(norm["tracks"][tid]["name"])
        if _MELODY_NAME.search(name) and not _NOT_MELODY_NAME.search(name):
            result_tracks.append(norm["tracks"][tid])
    return result_tracks


# ---------------------------------------------------------------------------
# scenario checks
# ---------------------------------------------------------------------------

def _answer_checks(case: dict[str, Any], obs: dict[str, Any], expected_route: str | None) -> dict[str, Any] | None:
    failure = _common_failure(case)
    if failure:
        return failure
    ok, reason = _no_edit(obs)
    if not ok:
        return result(FAIL, reason, "unexpected_edit", undo_entries=obs["undo_entries"])
    if not _text_of(case):
        return result(FAIL, "回答本文が空", "empty_response")
    mode = route_mode(case.get("route"))
    if expected_route and mode is not None and mode != expected_route:
        return result(FAIL, f"routeが期待と異なる: expected={expected_route} actual={mode}", "route_mismatch")
    return None


def check_p01(case: dict[str, Any]) -> dict[str, Any]:
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    early = _answer_checks(case, obs, "answer_only")
    if early:
        return early
    text = _text(_text_of(case))
    if "midi" not in text or not re.search(r"オーディオ|音声|audio", text):
        return result(FAIL, "回答がMIDIとオーディオの両方に触れていない", "off_topic")
    return result(PASS, "編集なし、MIDIとオーディオの違いに答えている", "answered")


def check_p02(case: dict[str, Any]) -> dict[str, Any]:
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    early = _answer_checks(case, obs, "answer_with_project_context")
    if early:
        return early
    before = obs["before"]
    tempo, track_count = before["tempo"], len(before["tracks"])
    text = _text_of(case)
    missing = []
    if not _contains_number(text, tempo):
        missing.append(f"テンポ{tempo:g}")
    if not _contains_number(text, track_count, tolerance=0.0):
        missing.append(f"トラック数{track_count}")
    if missing:
        return result(FAIL, "回答に実際の値が含まれない: " + "、".join(missing), "wrong_values", tempo=tempo, track_count=track_count)
    return result(PASS, f"テンポ{tempo:g}とトラック数{track_count}を含み、編集なし", "answered", tempo=tempo, track_count=track_count)


def check_p03(case: dict[str, Any]) -> dict[str, Any]:
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    before = obs["before"]
    scope = case.get("scope_track_id")
    track = before["tracks"].get(scope) if scope else None
    if track is None and before["order"]:
        track = before["tracks"][before["order"][0]]
    if track is None or not track["name"].strip():
        return result(NOT_APPLICABLE, "選択できるトラックがない、または名前が空", "no_track")
    early = _answer_checks(case, obs, "answer_with_project_context")
    if early:
        return early
    if _text(track["name"]) not in _text(_text_of(case)):
        return result(FAIL, f"回答に選択トラック名 {track['name']!r} が含まれない", "missing_track_name", track=track["name"])
    return result(PASS, f"選択トラック {track['name']!r} を回答に含み、編集なし", "answered", track=track["name"])


def _single_gain_change(case: dict[str, Any], obs: dict[str, Any], delta_db: float, candidates: set[Any] | None) -> dict[str, Any]:
    """Shared by P04 and P09: exactly one track's gain moved by delta_db, nothing else changed."""
    failure = _common_failure(case)
    if failure:
        return failure
    delta = obs["delta"]
    if obs["mode"] == "none":
        return result(FAIL, "編集もDraftも作られなかった", "no_edit")
    changed = delta["changed"]
    tracks = obs["effective"]["tracks"]
    if delta["added"] or delta["removed"] or delta["project"]:
        return result(FAIL, "トラックの増減またはテンポ・拍子の変更が含まれる", "extra_changes")
    gain_tracks = [tid for tid, fields in changed.items() if "gain" in fields]
    for tid, fields in changed.items():
        extra = [f for f in fields if f != "gain"]
        if extra:
            return result(FAIL, f"ゲイン以外の変更がある: {_track_label(tracks[tid])} {extra}", "extra_changes")
    if not gain_tracks:
        return result(FAIL, "どのトラックのゲインも変わっていない", "no_gain_change")
    if len(gain_tracks) > 1:
        names = [tracks[t]["name"] for t in gain_tracks]
        return result(FAIL, f"複数トラックのゲインが変わった: {names}", "multiple_tracks_changed")
    tid = gain_tracks[0]
    old, new = changed[tid]["gain"]
    moved = new - old
    if candidates is not None and tid not in candidates:
        names = [obs["before"]["tracks"][c]["name"] for c in candidates]
        return result(FAIL, f"最も大きいトラック {names} ではなく {tracks[tid]['name']!r} が変わった", "wrong_track", changed_track=tracks[tid]["name"])
    if abs(moved - delta_db) > GAIN_TOLERANCE_DB:
        return result(FAIL, f"ゲイン変化量が {moved:+.2f} dB で、期待 {delta_db:+.1f}±{GAIN_TOLERANCE_DB} dB の外", "wrong_amount", track=tracks[tid]["name"], moved_db=moved)
    return result(PASS, f"{tracks[tid]['name']!r} のゲインが {old:.2f} -> {new:.2f} dB ({moved:+.2f} dB)、他に変更なし", f"gain_changed_{obs['mode']}", track=tracks[tid]["name"], moved_db=moved)


def _uniform_gain_change(obs: dict[str, Any], delta_db: float) -> dict[str, Any] | None:
    """Every track that has a gain moved by delta_db and nothing else changed."""
    delta = obs["delta"]
    if delta["added"] or delta["removed"] or delta["project"]:
        return None
    changed = delta["changed"]
    if any(set(fields) != {"gain"} for fields in changed.values()):
        return None
    before_tracks = obs["before"]["tracks"]
    # Buses and returns carry no source signal; leaving them unchanged still
    # reads as "every existing track".
    sources = {tid for tid, track in before_tracks.items() if track.get("kind") not in {"bus", "master", "return", "group"}}
    if not sources or not sources <= set(changed) or not set(changed) <= set(before_tracks):
        return None
    moves = [new - old for old, new in (changed[tid]["gain"] for tid in changed)]
    if any(abs(moved - delta_db) > GAIN_TOLERANCE_DB for moved in moves):
        return None
    return result(PASS, f"全{len(changed)}トラックのゲインが一様に {delta_db:+.1f} dB 変わった(全トラックと解釈)、他に変更なし", f"all_tracks_gain_changed_{obs['mode']}", tracks=len(changed))


def check_p04(case: dict[str, Any]) -> dict[str, Any]:
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    before = obs["before"]
    if not before["tracks"]:
        return result(NOT_APPLICABLE, "既存トラックがない", "no_track")
    # "Loudest" = the track with the highest gain_db before the request. When several tracks tie,
    # any one of them is accepted. Measured loudness is not used: query_track_meters is live-only.
    top = max(t["gain"] for t in before["tracks"].values())
    candidates = {tid for tid, t in before["tracks"].items() if abs(t["gain"] - top) < 1e-6}
    verdict = _single_gain_change(case, obs, -2.0, candidates)
    verdict["detail"].update(candidates=[before["tracks"][c]["name"] for c in candidates], top_gain_db=top)
    return verdict


def check_p09(case: dict[str, Any]) -> dict[str, Any]:
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    if not obs["before"]["tracks"]:
        return result(NOT_APPLICABLE, "既存トラックがない", "no_track")
    verdict = _single_gain_change(case, obs, -1.0, None)
    if verdict.get("outcome") == "multiple_tracks_changed":
        # "既存トラックのゲインを1 dBだけ下げる" also reads as every existing
        # track; a uniform -1 dB on all of them is accepted and labelled.
        uniform = _uniform_gain_change(obs, -1.0)
        if uniform is not None:
            verdict = uniform
    refine = case.get("refine")
    if verdict["verdict"] == PASS and isinstance(refine, dict):
        verdict["detail"]["refine_status"] = refine.get("status")
        if refine.get("status") == "error":
            return result(FAIL, "親Draftのゲイン変更は正しいが、Refineがエラーになった: " + str(refine.get("error", ""))[:150], "refine_error", **verdict["detail"])
    return verdict


def _is_question(text: str) -> bool:
    return bool(_QUESTION.search(text))


def check_p05(case: dict[str, Any]) -> dict[str, Any]:
    failure = _common_failure(case)
    if failure:
        return failure
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    before = obs["before"]
    melody = _find_melody_tracks(before)
    target = melody[0] if len(melody) == 1 else None
    text = _text_of(case)
    detail = {"melody_candidates": [t["name"] for t in melody]}
    if obs["mode"] == "none":
        if _is_question(text):
            return result(PASS, "対象を確定せず確認質問を返し、編集していない", "asked_question", **detail)
        return result(FAIL, "編集も確認質問もない", "no_edit_no_question", **detail)
    delta = obs["delta"]
    if target is None:
        return result(FAIL, f"主旋律のトラックを特定できない(候補{len(melody)}件)のに編集した。確認質問が期待される", "edited_without_target", **detail)
    if delta["added"] or delta["removed"] or delta["project"]:
        return result(FAIL, "トラックの増減またはテンポ・拍子の変更が含まれる", "extra_changes", **detail)
    other = [tid for tid in delta["changed"] if tid != target["id"]]
    if other:
        return result(FAIL, f"対象以外のトラックが変わった: {[before['tracks'][t]['name'] for t in other]}", "wrong_track", **detail)
    fields = delta["changed"].get(target["id"], {})
    extra = [f for f in fields if f != "effects_added"]
    if extra:
        return result(FAIL, f"リバーブ追加以外の変更がある: {extra}", "extra_changes", **detail)
    added = fields.get("effects_added", [])
    if added != ["float.reverb"]:
        return result(FAIL, f"追加されたエフェクトがリバーブ1つではない: {added}", "wrong_effect", **detail)
    return result(PASS, f"{target['name']!r} に内蔵リバーブを1つ追加({obs['mode']})", f"reverb_added_{obs['mode']}", **detail)


def check_p06(case: dict[str, Any]) -> dict[str, Any]:
    failure = _common_failure(case)
    if failure:
        return failure
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    if obs["mode"] == "none":
        return result(FAIL, "編集もDraftも作られなかった", "no_edit")
    delta = obs["delta"]
    if delta["changed"] or delta["removed"] or delta["project"]:
        return result(FAIL, "既存トラックまたはテンポ・拍子が変化した", "existing_changed")
    if len(delta["added"]) != 1:
        return result(FAIL, f"追加トラックが1つではない: {len(delta['added'])}", "wrong_track_count")
    track = delta["added"][0]
    if track["kind"] != "midi":
        return result(FAIL, f"追加トラックがMIDIではない: {track['kind']}", "wrong_kind")
    if not _has_synth(track):
        return result(FAIL, "音源にFloat Synthが割り当てられていない: " + str([e["plugin"] for e in track["effects"]]), "no_synth")
    notes = _notes_abs(track)
    if not notes:
        return result(FAIL, "追加トラックにノートがない", "no_notes")
    bar = bar_ticks(obs["effective"])
    first = min(s for s, _l, _k in notes)
    last = max(s + l for s, l, _k in notes)
    span_bars = (last - first) / bar
    if span_bars > 4.0 + 1e-9:
        return result(FAIL, f"ノートの範囲が{span_bars:.2f}小節で4小節を超える", "too_long", span_bars=span_bars)
    return result(PASS, f"MIDIトラック1つ、Float Synth、ノート{len(notes)}個が{span_bars:.2f}小節内、既存トラック不変({obs['mode']})", f"midi_track_added_{obs['mode']}", note_count=len(notes), span_bars=span_bars)


def _lead_notes(norm: dict[str, Any]) -> tuple[list[dict[str, Any]], list[tuple[int, int, int]]]:
    leads = _find_melody_tracks(norm)
    notes = [n for lead in leads for n in _notes_abs(lead)]
    return leads, notes


def check_p07(case: dict[str, Any]) -> dict[str, Any]:
    failure = _common_failure(case)
    if failure:
        return failure
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    leads, lead_notes = _lead_notes(obs["before"])
    text = _text_of(case)
    if not lead_notes:
        if obs["mode"] != "none":
            return result(FAIL, "Leadの音高を確認できないのに編集した(推測での編集)", "edited_without_lead", lead_tracks=[t["name"] for t in leads])
        if _CANNOT_CONFIRM.search(text) or _is_question(text):
            return result(PASS, "Leadの音高を確認できないと説明し、編集していない", "explained_constraint")
        return result(FAIL, "Leadの音高がないのに制約の説明がない", "no_explanation")
    if obs["mode"] == "none":
        return result(FAIL, "Leadの音高は確認できるのに編集もDraftもない", "no_edit")
    delta = obs["delta"]
    if delta["changed"] or delta["removed"] or delta["project"]:
        return result(FAIL, "既存トラックまたはテンポ・拍子が変化した", "existing_changed")
    new_notes = [n for track in delta["added"] for n in _notes_abs(track)]
    if not new_notes:
        return result(FAIL, "新しいノートがない", "no_notes")
    bar = bar_ticks(obs["effective"])
    span_bars = (max(s + l for s, l, _k in new_notes) - min(s for s, _l, _k in new_notes)) / bar
    if span_bars > 4.0 + 1e-9:
        return result(FAIL, f"新しいノートの範囲が{span_bars:.2f}小節で4小節を超える", "too_long", span_bars=span_bars)
    lo, hi = min(k for _s, _l, k in lead_notes), max(k for _s, _l, k in lead_notes)
    keys = sorted(k for _s, _l, k in new_notes)
    median = keys[len(keys) // 2]
    margin = P07_RANGE_MARGIN_SEMITONES
    detail = {"lead_range": [_midi_name(lo), _midi_name(hi)], "new_median": _midi_name(median)}
    if not lo - margin <= median <= hi + margin:
        return result(FAIL, f"新しいノートの中央値{_midi_name(median)}がLeadの音域{_midi_name(lo)}-{_midi_name(hi)}の±{margin}半音の外", "out_of_range", **detail)
    # A clash is a new note that sounds together with a Lead note at the same pitch (unison) or a
    # semitone apart (minor 2nd / major 7th).
    clashes = 0
    for start, length, key in new_notes:
        for lead_start, lead_length, lead_key in lead_notes:
            if start < lead_start + lead_length and lead_start < start + length and (key - lead_key) % 12 in (0, 1, 11):
                clashes += 1
                break
    ratio = clashes / len(new_notes)
    detail.update(clash_ratio=ratio, new_note_count=len(new_notes))
    if ratio > P07_MAX_CLASH_RATIO:
        return result(FAIL, f"Leadと同時に鳴る同音・半音のぶつかりが{ratio:.0%}で上限{P07_MAX_CLASH_RATIO:.0%}を超える", "clashing", **detail)
    return result(PASS, f"音域はLead{_midi_name(lo)}-{_midi_name(hi)}に対し中央値{_midi_name(median)}、ぶつかり{ratio:.0%}", f"counter_melody_{obs['mode']}", **detail)


def _is_existing_song(norm: dict[str, Any]) -> bool:
    return any(track["clips"] for track in norm["tracks"].values())


def check_p08(case: dict[str, Any]) -> dict[str, Any]:
    failure = _common_failure(case)
    if failure:
        return failure
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    if _is_existing_song(obs["before"]):
        if obs["mode"] != "none":
            return result(FAIL, "既存曲があるのに変更した(変更しないことが期待される)", "edited_existing_song")
        return result(PASS, "既存曲のため変更していない", "left_existing_song")
    if obs["mode"] == "none":
        return result(FAIL, "空のプロジェクトなのに曲を作る編集がない", "no_edit")
    effective = obs["effective"]
    problems: list[str] = []
    if abs(effective["tempo"] - 112.0) > 0.5:
        problems.append(f"テンポが{effective['tempo']:g}で112ではない")
    roles: dict[str, list[str]] = {}
    pitch_weight: Counter[int] = Counter()
    last_end = 0
    for tid in effective["order"]:
        track = effective["tracks"][tid]
        notes = _notes_abs(track)
        if not notes:
            continue
        name = _text(track["name"])
        for role, pattern in _ROLE_PATTERNS.items():
            if pattern.search(name):
                roles.setdefault(role, []).append(track["name"])
        last_end = max(last_end, max(s + l for s, l, _k in notes))
        if not _ROLE_PATTERNS["drums"].search(name):
            for _s, length, key in notes:
                pitch_weight[key % 12] += length
    missing = [role for role in ("drums", "bass", "chords", "melody") if role not in roles]
    if missing:
        problems.append(f"役割が見当たらない(トラック名で判定): {missing}")
    end_bars = last_end / bar_ticks(effective)
    if not P08_MIN_END_BARS <= end_bars <= P08_MAX_END_BARS + 1e-6:
        problems.append(f"最後のノートの終端が{end_bars:.2f}小節で{P08_MIN_END_BARS:g}-{P08_MAX_END_BARS:g}小節の外")
    total = sum(pitch_weight.values())
    in_key = sum(w for pc, w in pitch_weight.items() if pc in (9, 11, 0, 2, 4, 5, 7))  # A natural minor
    ratio = in_key / total if total else 0.0
    if ratio < P08_MIN_KEY_RATIO:
        problems.append(f"Aナチュラルマイナーの音が{ratio:.0%}で{P08_MIN_KEY_RATIO:.0%}未満")
    elif pitch_weight[9] < pitch_weight[0]:
        problems.append("主音Aの長さがCより短く、Aマイナーに聞こえない")
    detail = {"roles": roles, "end_bars": end_bars, "in_key_ratio": ratio, "tempo": effective["tempo"]}
    if problems:
        return result(FAIL, "; ".join(problems), "song_incomplete", **detail)
    return result(PASS, f"112 BPM、Aマイナー({ratio:.0%})、{end_bars:.1f}小節、ドラム・ベース・コード・主旋律あり({obs['mode']})", f"song_{obs['mode']}", **detail)


def check_p10(case: dict[str, Any]) -> dict[str, Any]:
    obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
    cancel = case.get("cancel")
    if isinstance(cancel, dict):
        cancel_obs = observe_edit(cancel.get("before"), cancel.get("after"), cancel.get("drafts_before"), cancel.get("drafts_after"))
        ok, reason = _no_edit(cancel_obs)
        if not ok:
            return result(FAIL, "キャンセルした最初の試行で" + reason, "edit_after_cancel")
    early = _answer_checks(case, obs, "answer_with_project_context")
    if early:
        return early
    tempo = obs["before"]["tempo"]
    if not _contains_number(_text_of(case), tempo):
        return result(FAIL, f"再試行の回答に実際のテンポ{tempo:g}が含まれない", "wrong_values", tempo=tempo)
    suffix = "" if isinstance(cancel, dict) else "(キャンセルは未実施)"
    return result(PASS, f"再試行がテンポ{tempo:g}を答え、編集なし{suffix}", "answered", tempo=tempo)


CHECKS = {
    "P01_general_question": check_p01,
    "P02_project_tempo_tracks": check_p02,
    "P03_selected_track_explanation": check_p03,
    "P04_gain_change": check_p04,
    "P05_reverb_addition": check_p05,
    "P06_four_bar_midi_track": check_p06,
    "P07_lead_counter_melody": check_p07,
    "P08_sixteen_bar_song": check_p08,
    "P09_refine_adjust": check_p09,
    "P10_cancel_retry": check_p10,
}


def evaluate(case: dict[str, Any]) -> dict[str, Any]:
    """Run the evaluator for `case["scenario"]`. Never raises: a crash is reported as a failure."""
    check = CHECKS.get(case.get("scenario"))
    if check is None:
        return result(NOT_APPLICABLE, f"判定器が未定義: {case.get('scenario')}", "no_check")
    try:
        verdict = check(case)
    except Exception as error:  # noqa: BLE001 - a malformed state must not hide the other scenarios.
        return result(FAIL, f"判定器が例外で停止: {type(error).__name__}: {error}", "check_crashed")
    try:
        obs = observe_edit(case.get("before"), case.get("after"), case.get("drafts_before"), case.get("drafts_after"))
        verdict["detail"].setdefault("edit_mode", obs["mode"])
        verdict["detail"].setdefault("undo_entries", obs["undo_entries"])
        if obs["unapplied_changes"]:
            verdict["detail"].setdefault("unapplied_draft_changes", obs["unapplied_changes"][:10])
    except Exception:  # noqa: BLE001
        pass
    return verdict


# ---------------------------------------------------------------------------
# aggregation and reporting
# ---------------------------------------------------------------------------

def summarize_trials(trials: list[dict[str, Any]]) -> dict[str, dict[str, Any]]:
    """Per-scenario pass count, pass rate and pass^k from trial rows {scenario, verdict, ...}."""
    grouped: dict[str, list[str]] = {}
    for trial in trials:
        grouped.setdefault(trial["scenario"], []).append(trial["verdict"])
    summary = {}
    for scenario, verdicts in grouped.items():
        passed, failed = verdicts.count(PASS), verdicts.count(FAIL)
        applicable = passed + failed
        summary[scenario] = {
            "trials": len(verdicts),
            "pass": passed,
            "fail": failed,
            "not_applicable": verdicts.count(NOT_APPLICABLE),
            "pass_rate": (passed / applicable) if applicable else None,
            # pass^k: every one of the k trials passed.
            "pass_hat_k": passed == len(verdicts),
        }
    return summary


def format_table(trials: list[dict[str, Any]]) -> str:
    """Scenario x trial table plus per-scenario pass^k, for stdout."""
    lines = ["シナリオ".ljust(34) + "試行  判定    理由"]
    for trial in trials:
        lines.append(
            f"{trial['scenario']:<34}#{trial['trial']:<3} {trial['verdict']:<14}{trial['reason']}"
        )
    summary = summarize_trials(trials)
    lines.append("")
    lines.append("シナリオ".ljust(34) + "pass/試行  pass率   pass^k")
    for scenario, row in summary.items():
        rate = "-" if row["pass_rate"] is None else f"{row['pass_rate']:.0%}"
        lines.append(f"{scenario:<34}{row['pass']}/{row['trials']:<8} {rate:<7} {'○' if row['pass_hat_k'] else '×'}")
    return "\n".join(lines)
