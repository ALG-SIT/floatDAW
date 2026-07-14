# 0068 設計 — MIDI CC / ピッチベンド編集・再生 (語彙拡張)

作成: Claude (主任開発者, Fable 自身の設計)。対象 HEAD (0067/0069/0072 マージ後)。
本書が正典。Codex は core+engine+synth+plugin を、Antigravity は UI を実装する。

## 1. 問題
`MidiClipContent` (clip.rs) は `notes: Vec<Note>` のみで、ピッチベンド/CC/チャンネル
プレッシャの表現・編集・再生ができない。ピアノロールは 0063 で刷新済で受け皿はある。
「人間とAIが同じ編集言語を共有する」理念に対し、演奏表現の語彙が欠落している。

## 2. データモデル (core, clip.rs)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MidiEventKind {
    /// 14bit ピッチベンド (0..=16383, 8192=中央)。
    PitchBend { value: u16 },
    /// コントロールチェンジ。controller 0..=127, value 0..=127。
    ControlChange { controller: u8, value: u8 },
    /// チャンネルプレッシャ 0..=127。
    ChannelPressure { value: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MidiEvent {
    /// クリップローカルの musical 位置。
    pub at: BeatTick,
    pub kind: MidiEventKind,
}

pub struct MidiClipContent {
    pub notes: Vec<Note>,
    #[serde(default)]              // 旧データ(events無し)は空
    pub events: Vec<MidiEvent>,
    pub local_start: BeatTick,
    pub local_len: BeatTick,
}
```
`validate()` に events の位置検証を追加。後方互換は `#[serde(default)]` で担保。

## 3. Command 層 (command.rs)
既存 Notes 系 (AddNotes/DeleteNotes/MoveNotes/SetNoteVelocity) の規約に合わせ:
- `AddMidiEvents { clip, events: Vec<MidiEvent> }`
- `DeleteMidiEvents { clip, indices }` (または一致削除)
- `MoveMidiEvents { clip, indices, delta_ticks }`
- `SetMidiEventValue { clip, index, value }` (kind に応じた値域で検証)
undo/diff/capability は Notes 系と同一クラス。値域外は既存の検証エラー種を流用/追加。

## 4. エンジン (engine)
- `RtEvent` に追加 (event.rs):
  - `PitchBend { track: TrackId, value: u16 }`
  - `ControlChange { track: TrackId, controller: u8, value: u8 }`
  - `ChannelPressure { track: TrackId, value: u8 }`
- processor 側メソッド追加 (BuiltIn 内蔵 + external 系):
  - `pitch_bend(value)`, `control_change(cc, v)`, `channel_pressure(v)`
  - CLAP/VST3/AU 向け `*_external(...)` (0064 の note_on_external と同じSHM/配送経路を拡張)。
- clip 再生ループ (graph.rs の queue_midi_events / queue_external_midi_events 付近) で
  notes と同様に events を時刻順にディスパッチ。0064 のチェイス機構と整合させ、seek/開始/
  ループ折返し時は**直近のCC/PB状態を再送**(ノートチェイスと同型の「コントローラチェイス」)。
- RT 制約: alloc 0、既存 SPSC event queue に載せる。値は typed 範囲で clamp。

## 5. 内蔵シンセ float.synth の応答 (dsp/plugin)
- **PitchBend**: 全発音中ボイスのピッチに ±2半音 (既定レンジ) を適用。ベンドレンジは
  定数でよい (RPN 対応は将来)。
- **CC**: 最低限 CC64(sustain) と CC1(modwheel→ビブラート or フィルタ) を実装。未対応 CC は
  無害に無視。ChannelPressure は任意 (無害無視可)。
- 目的は「PB/CC が実際に音に効く」ことの検証点を最低1つ以上作ること (PB 必須)。

## 6. schema / MCP
- persist SCHEMA_VERSION +1 (events 無し→空の移行 + 回帰テスト)。
- MCP COMMAND_SCHEMA_VERSION を現行 +1。新コマンド4種の schema を公開・回帰テスト追加。

## 7. UI (0068b, Antigravity, 別タスク・core着地後)
- PianoRoll.tsx 下部に CC/PB レーン (0062 オートメーションレーンの描画機構を流用)。
  レーン種別選択 (PitchBend / CC番号)、点の追加/ドラッグ/削除、既存 command batch 経由。

## 8. 受け入れ条件 (中核が閉じないと partial=失敗)
1. クリップに PitchBend/CC イベントを追加でき、**再生で内蔵シンセの音に PB が実際に効く**
   (数値/レンダリングテストで音高変化を検証)。CC64/CC1 の効果も1つ以上テスト。
2. seek/ループ折返しで直近 PB/CC 状態が再送される (コントローラチェイス) 数値テスト。
3. 旧プロジェクト (events 無し) の後方互換ロード移行テストが緑。
4. CLAP/VST3/AU 経路へ PB/CC が配送される (配送のユニット/契約テスト)。
5. `cargo build / clippy --workspace -- -D warnings / fmt --check / test` 全緑、RT alloc 0。
   MCP schema +1、回帰テスト更新。

## 9. 対象外 / 変更禁止
- UI (0068b は別タスク)。0067 automation・0069 crossfade・0064 cycle のロジック変更。
- RPN/NRPN、MPE、ベンドレンジ可変 (将来)。App.tsx 大規模分割。

## 10. リスクと Fable 判断
- external MIDI (VST3 SHM) の PB/CC 追加が最リスク → 0064 の note event ブロック配送を
  そのまま拡張し新規経路を作らない。契約テストで配送を固定。
- 内蔵シンセの PB 適用がボイス管理と絡む → 「全ボイスにベンド適用」の最小実装に限定し
  数値テストで音高変化を担保 (過度な機能追加をしない)。
