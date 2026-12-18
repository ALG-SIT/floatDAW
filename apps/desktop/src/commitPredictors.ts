import type { HoldApply } from "./commitHold";
import type {
  AutomationPoint, ClipDetail, ClipPlacement, MarkerDetail, MidiEvent, MidiNote, TempoChange, TrackDetail,
} from "./types";

/**
 * 確定後の姿を props へ重ねる純関数（`commitHold.ts` の `HoldApply`）。
 * どれも「すでに反映済みなら同じ参照を返す」ことで、反映の検出（保持の解除）を兼ねる。
 */

export function sameNote(a: MidiNote, b: MidiNote): boolean {
  return a.start === b.start && a.len === b.len && a.key === b.key
    && a.velocity === b.velocity && (a.channel ?? 0) === (b.channel ?? 0);
}

function sameEventKind(a: MidiEvent["kind"], b: MidiEvent["kind"]): boolean {
  const left = a as unknown as Record<string, unknown>;
  const right = b as unknown as Record<string, unknown>;
  const keys = new Set([...Object.keys(left), ...Object.keys(right)]);
  for (const key of keys) if (left[key] !== right[key]) return false;
  return true;
}

export function sameEvent(a: MidiEvent, b: MidiEvent): boolean {
  return a.at === b.at && (a.channel ?? 0) === (b.channel ?? 0) && sameEventKind(a.kind, b.kind);
}

/** すべての `to` が別々のノートとして存在し、削除だけの `from` が残っていなければ反映済み。 */
function editsApplied(notes: MidiNote[], edits: NoteEdit[]): boolean {
  const used = new Set<number>();
  for (const edit of edits) {
    if (!edit.to) continue;
    const index = notes.findIndex((note, i) => !used.has(i) && sameNote(note, edit.to!));
    if (index < 0) return false;
    used.add(index);
  }
  return edits.every(edit => edit.to || !edit.from
    || !notes.some((note, i) => !used.has(i) && sameNote(note, edit.from!)));
}

/** ノートの置換・追加・削除。`from` だけなら削除、`to` だけなら追加。 */
export interface NoteEdit { from?: MidiNote; to?: MidiNote }

/**
 * MIDIクリップのノート編集。複数の編集は元の配列に対して照合するため、
 * 和音を1ステップずつずらすような「ある編集の移動後が別の編集の移動前と同じ」場合も正しい。
 */
export function noteEdits(clipId: string, edits: NoteEdit[]): HoldApply<ClipDetail> {
  return (clip) => {
    if (clip.clip_id !== clipId || clip.content.type !== "midi") return clip;
    const notes = clip.content.value.notes;
    // 先に「確定後の姿がすでにそろっているか」を見る。元の値で照合すると、
    // 互いの位置へ動いた同一ノートを反映済みの結果に二重に適用してしまうため。
    if (editsApplied(notes, edits)) return clip;
    const used = new Set<number>();
    const replacements = new Map<number, MidiNote | null>();
    const additions: MidiNote[] = [];
    for (const edit of edits) {
      if (edit.from && edit.to && sameNote(edit.from, edit.to)) continue;
      if (edit.from) {
        const index = notes.findIndex((note, i) => !used.has(i) && sameNote(note, edit.from!));
        if (index < 0) continue;
        used.add(index);
        replacements.set(index, edit.to ?? null);
      } else if (edit.to && !notes.some(note => sameNote(note, edit.to!)) && !additions.some(note => sameNote(note, edit.to!))) {
        additions.push(edit.to);
      }
    }
    if (replacements.size === 0 && additions.length === 0) return clip;
    const next: MidiNote[] = [];
    notes.forEach((note, index) => {
      if (!replacements.has(index)) next.push(note);
      else {
        const replacement = replacements.get(index);
        if (replacement) next.push(replacement);
      }
    });
    next.push(...additions);
    return { ...clip, content: { type: "midi", value: { ...clip.content.value, notes: next } } };
  };
}

export interface EventEdit { from: MidiEvent; to: MidiEvent }

/** CC・ピッチベンド等のイベント置換。時刻が変わったら時刻順（安定）に並べ直す。 */
export function eventEdits(clipId: string, edits: EventEdit[]): HoldApply<ClipDetail> {
  return (clip) => {
    if (clip.clip_id !== clipId || clip.content.type !== "midi") return clip;
    const events = clip.content.value.events ?? [];
    const used = new Set<number>();
    const replacements = new Map<number, MidiEvent>();
    for (const edit of edits) {
      if (sameEvent(edit.from, edit.to)) continue;
      const index = events.findIndex((event, i) => !used.has(i) && sameEvent(event, edit.from));
      if (index < 0) continue;
      used.add(index);
      replacements.set(index, edit.to);
    }
    if (replacements.size === 0) return clip;
    const next = events.map((event, index) => replacements.get(index) ?? event);
    const order = next.map((event, index) => ({ event, index }));
    order.sort((a, b) => a.event.at - b.event.at || a.index - b.index);
    return { ...clip, content: { type: "midi", value: { ...clip.content.value, events: order.map(item => item.event) } } };
  };
}

/**
 * リージョンの確定後の姿。`patch` を現在のクリップへ重ね、`base` があれば（複製）無いときに追加する。
 * `trackId` を省くと現在のトラックのまま。
 */
export interface ClipHoldEdit {
  clipId: string;
  trackId?: string;
  patch?: Partial<ClipDetail>;
  base?: ClipDetail;
}

function samePlacement(a: ClipPlacement, b: ClipPlacement) {
  return a.type === b.type && a.start === b.start;
}

/** 位置・長さ・反復窓がすべて`patch`と同じか（中身の差は反映済みの判定に使わない）。 */
function clipMatches(clip: ClipDetail, patch: Partial<ClipDetail>): boolean {
  return (patch.placement === undefined || samePlacement(patch.placement, clip.placement))
    && (patch.extent === undefined || (patch.extent.type === clip.extent.type && patch.extent.len === clip.extent.len))
    && (patch.region_window === undefined || JSON.stringify(patch.region_window) === JSON.stringify(clip.region_window));
}

/** 移動・リサイズ・反復・複製・削除したリージョンをトラック配列へ重ねる。 */
export function clipEdits(edits: ClipHoldEdit[], removals: string[] = []): HoldApply<TrackDetail[]> {
  return (tracks) => {
    let next = tracks;
    const find = (clipId: string) => {
      for (let trackIndex = 0; trackIndex < next.length; trackIndex++) {
        const clip = next[trackIndex].clips.find(candidate => candidate.clip_id === clipId);
        if (clip) return { trackIndex, clip };
      }
      return null;
    };
    for (const id of removals) {
      const found = find(id);
      if (!found) continue;
      next = next.map((track, index) => index === found.trackIndex
        ? { ...track, clips: track.clips.filter(clip => clip.clip_id !== id) } : track);
    }
    for (const edit of edits) {
      const found = find(edit.clipId);
      const targetIndex = edit.trackId === undefined
        ? (found?.trackIndex ?? -1) : next.findIndex(track => track.track_id === edit.trackId);
      if (targetIndex < 0) continue;
      if (!found) {
        if (!edit.base) continue;
        const added = { ...edit.base, ...edit.patch };
        next = next.map((track, index) => index === targetIndex ? { ...track, clips: [...track.clips, added] } : track);
        continue;
      }
      const patch = edit.patch ?? {};
      if (found.trackIndex === targetIndex && clipMatches(found.clip, patch)) continue;
      const updated = { ...found.clip, ...patch };
      next = next.map((track, index) => {
        if (index === found.trackIndex && index === targetIndex) {
          return { ...track, clips: track.clips.map(clip => clip.clip_id === edit.clipId ? updated : clip) };
        }
        if (index === found.trackIndex) return { ...track, clips: track.clips.filter(clip => clip.clip_id !== edit.clipId) };
        if (index === targetIndex) return { ...track, clips: [...track.clips, updated] };
        return track;
      });
    }
    return next;
  };
}

/**
 * 重なり解消のコマンド（削除と末尾トリム）を重ねる対象へ変換する。
 * 先頭トリムと分割は、移動したリージョンの下に隠れるため予測せずバックエンドの結果を待つ。
 */
export function overlapPrediction(commands: readonly { kind: string; payload: unknown }[]): { edits: ClipHoldEdit[]; removals: string[] } {
  const edits: ClipHoldEdit[] = [];
  const removals: string[] = [];
  for (const command of commands) {
    if (command.kind === "delete_clip") removals.push((command.payload as { clip: string }).clip);
    if (command.kind === "trim_clip") {
      const payload = command.payload as { clip: string; edge: string; new_length: { type: ClipDetail["extent"]["type"]; value: number } };
      if (payload.edge === "end") edits.push({ clipId: payload.clip, patch: { extent: { type: payload.new_length.type, len: payload.new_length.value } } });
    }
  }
  return { edits, removals };
}

export function markerPosition(markerId: string, position: ClipPlacement): HoldApply<MarkerDetail[]> {
  return (markers) => {
    const index = markers.findIndex(marker => marker.id === markerId);
    if (index < 0 || samePlacement(markers[index].position, position)) return markers;
    return markers.map((marker, i) => i === index ? { ...marker, position } : marker);
  };
}

export interface LoopRegionState { enabled: boolean; start: number; end: number }

export function loopRegion(next: LoopRegionState): HoldApply<LoopRegionState> {
  return (current) => current.enabled === next.enabled && current.start === next.start && current.end === next.end
    ? current : next;
}

/** オートメーション点の移動。`expected`（確定前の点）がまだ props にある間だけ重ねる。 */
export function automationPoint(index: number, expected: AutomationPoint, at: ClipPlacement, value: number): HoldApply<AutomationPoint[]> {
  return (points) => {
    const point = points[index];
    if (!point || !samePlacement(point.at, expected.at) || point.value !== expected.value) return points;
    if (samePlacement(point.at, at) && point.value === value) return points;
    return points.map((candidate, i) => i === index ? { ...candidate, at, value } : candidate);
  };
}

export interface TempoChangeEdit { id: string; start_beat?: number; bpm?: number }

/** テンポ点の移動・BPM変更。 */
export function tempoChangeEdit(edit: TempoChangeEdit): HoldApply<TempoChange[]> {
  return (changes) => {
    const index = changes.findIndex(change => change.id === edit.id);
    if (index < 0) return changes;
    const change = changes[index];
    const beat = edit.start_beat ?? change.start_beat;
    const bpm = edit.bpm ?? change.bpm;
    if (change.start_beat === beat && change.bpm === bpm) return changes;
    return changes.map((candidate, i) => i === index ? { ...candidate, start_beat: beat, bpm } : candidate);
  };
}

/** トラック名の変更。 */
export function trackName(trackId: string, name: string): HoldApply<TrackDetail[]> {
  return (tracks) => {
    const index = tracks.findIndex(track => track.track_id === trackId);
    if (index < 0 || tracks[index].name === name) return tracks;
    return tracks.map((track, i) => i === index ? { ...track, name } : track);
  };
}
