# 0068a MIDI CC / ピッチベンド — core/engine/synth/plugin (UI除く)

担当: Codex (gpt-5.6-sol, high) / 設計責任: Fable
設計書: `docs/design/0068_midi_cc_pitchbend.md` (正典。忠実に実装せよ)
前提: 0067/0069/0072 マージ済 HEAD。UI (PianoRoll レーン) は別タスク 0068b。

## 目的
MIDI クリップに CC / ピッチベンド / チャンネルプレッシャの語彙を追加し、編集(コマンド)・
永続化・再生(内蔵シンセ + CLAP/VST3/AU 配送)まで実装する。理念中核の演奏表現語彙拡張。

## 背景 (Fable 確認済み)
- `MidiClipContent` (crates/float-core/src/clip.rs) は `notes: Vec<Note>` のみ。
- エンジンの MIDI 配送: `RtEvent`(NoteOn/NoteOff) (crates/float-engine/src/event.rs)、
  processor の `note_on/note_off` と `note_on_external/note_off_external`、clip 再生の
  `queue_midi_events`/`queue_external_midi_events` (graph.rs 1479-1740 付近)、0064 の
  note-chase 機構 (note_chase_enabled)。
- persist SCHEMA_VERSION、MCP COMMAND_SCHEMA_VERSION (現行値を確認して +1)。

## 実装対象 (設計書 §2-§6)
1. core: `MidiEvent{at,kind}` + `MidiEventKind`(PitchBend{value:u16}/ControlChange{controller,value}/
   ChannelPressure{value}) を追加し `MidiClipContent.events: Vec<MidiEvent>` (`#[serde(default)]`)。
   validate 追加。
2. command: `AddMidiEvents/DeleteMidiEvents/MoveMidiEvents/SetMidiEventValue` を Notes 系規約で
   追加 (undo/diff/capability/値域検証)。
3. engine: `RtEvent` に PitchBend/ControlChange/ChannelPressure(track付) 追加、processor に
   `pitch_bend/control_change/channel_pressure` と external 版、clip 再生で events を時刻順
   ディスパッチ、seek/開始/ループ折返しで直近状態を再送(コントローラチェイス)。RT alloc 0。
4. 内蔵シンセ float.synth: PitchBend を全ボイスに ±2半音適用(必須)、CC64(sustain)/CC1 を実装。
   未対応 CC/pressure は無害無視。
5. CLAP/VST3/AU: 0064 の外部 MIDI 配送経路を拡張し PB/CC を配送 (新規経路を作らない)。
6. persist SCHEMA_VERSION +1 (移行+回帰)、MCP COMMAND_SCHEMA_VERSION +1 (schema+回帰)。

## 対象外 / 変更禁止
- UI (apps/desktop) は変更しない。read API 追加のみ可。
- 0067/0069/0064 のロジック変更。RPN/NRPN/MPE/ベンドレンジ可変。無関係な変更全般。

## 受け入れ条件 (中核が閉じないと partial=失敗)
1. PitchBend を追加→**再生で内蔵シンセの音高が実際に変化** (数値/レンダリングテスト)。
2. CC64 か CC1 の効果を1つ以上テスト。
3. seek/ループ折返しで直近 PB/CC が再送される数値テスト。
4. 旧プロジェクト(events無し)の後方互換ロード移行テスト緑。
5. CLAP/VST3/AU への PB/CC 配送の契約/ユニットテスト。
6. `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check &&
   cargo test` 全緑、RT alloc 0。MCP schema +1、回帰更新。

## 運用ルール
- cargo build/clippy -D warnings/fmt --check/test を自分で実行しログ報告。
- 既存の未コミット変更を壊さない。無関係変更なし。commit/push/reset/clean しない。
- 終了時 `docs/reports/0068a_midi_cc_pitchbend_core_report.md` を規約形式で作成
  (使用モデル/実施内容/設計判断/変更ファイル/コマンド/テスト結果/残課題/
  git status --short 要約/git diff --stat 要約)。
